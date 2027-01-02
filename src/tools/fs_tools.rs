//! Filesystem tools: Read, Write, Edit, MultiEdit, NotebookEdit, Glob, Grep.

use super::{checkpoint_file, thousands, truncate_text, ToolContext, ToolOutcome};
use crate::config::resolve_user_path;
use globset::{GlobBuilder, GlobMatcher};
use ignore::{WalkBuilder, WalkState};
use regex::RegexBuilder;
use serde_json::{json, Value};
use similar::TextDiff;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

const SKIP_DIRS: &[&str] = &[
    ".git", "node_modules", "target", "dist", "build", ".next", ".venv", "venv",
    "__pycache__", ".mypy_cache", ".pytest_cache", ".idea", ".vscode", ".tox",
];

fn required_str<'a>(input: &'a Value, key: &str) -> Result<&'a str, ToolOutcome> {
    input
        .get(key)
        .and_then(|v| v.as_str())
        .ok_or_else(|| ToolOutcome::err(format!("Missing required string argument '{key}'.")))
}

fn path_arg(ctx: &ToolContext, input: &Value, key: &str) -> Result<PathBuf, ToolOutcome> {
    let raw = required_str(input, key)?;
    if raw.trim().is_empty() {
        return Err(ToolOutcome::err(format!("Argument '{key}' must not be empty.")));
    }
    Ok(resolve_user_path(raw, &ctx.cwd))
}

/// Longest line Read shows in full; longer lines are cut with a note.
pub const MAX_READ_LINE_CHARS: usize = 2_000;
/// Longest matching line Grep shows in full.
pub const MAX_GREP_LINE_CHARS: usize = 500;
/// Most entries Grep collects before it stops searching.
const GREP_SCAN_CAP: usize = 10_000;
/// Most paths Glob collects before it stops walking, and shows per call.
const GLOB_SCAN_CAP: usize = 20_000;
const GLOB_PAGE: usize = 500;

/// Characters of output a search or read may return: what the agent keeps
/// inline for this context window (so its output is never spilled to a
/// file and previewed instead), within `cap`, leaving room for the footer.
pub(crate) fn output_budget(ctx: &ToolContext, cap: usize) -> usize {
    ctx.runtime.inline_output_limit().min(cap).saturating_sub(400).max(1_000)
}

/// `line`, cut to `max` characters with a note saying how long it was.
fn clip_line(line: &str, max: usize) -> (std::borrow::Cow<'_, str>, bool) {
    let count = line.chars().count();
    if count <= max {
        return (std::borrow::Cow::Borrowed(line), false);
    }
    let head: String = line.chars().take(max).collect();
    (std::borrow::Cow::Owned(format!("{head}… [line cut: {} of {} chars shown]", thousands(max), thousands(count))), true)
}

/// Why a path does not exist, and where the file may be instead: names in
/// the same directory that differ only in case or extension, or a missing
/// parent directory.
fn not_found(ctx: &ToolContext, path: &Path, what: &str) -> ToolOutcome {
    let shown = rel_display(&ctx.cwd, path);
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let Some(parent) = path.parent() else {
        return ToolOutcome::err(format!("{what} not found: {shown}."));
    };
    if !parent.is_dir() {
        let mut missing = parent;
        while let Some(up) = missing.parent() {
            if up.is_dir() {
                break;
            }
            missing = up;
        }
        return ToolOutcome::err(format!(
            "{what} not found: {shown} (directory {} does not exist). Check the path, or find the file with Glob(pattern=\"**/{name}\").",
            rel_display(&ctx.cwd, missing)
        ));
    }
    let stem = |n: &str| n.split('.').next().unwrap_or(n).to_ascii_lowercase();
    let mut similar: Vec<String> = fs::read_dir(parent)
        .map(|entries| {
            entries
                .filter_map(|e| e.ok())
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| n.eq_ignore_ascii_case(name) || (!stem(name).is_empty() && stem(n) == stem(name)))
                .collect()
        })
        .unwrap_or_default();
    similar.sort();
    similar.truncate(5);
    if similar.is_empty() {
        ToolOutcome::err(format!(
            "{what} not found: {shown}. Check the path, or find the file with Glob(pattern=\"**/{name}\")."
        ))
    } else {
        let names: Vec<String> = similar.iter().map(|n| rel_display(&ctx.cwd, &parent.join(n))).collect();
        ToolOutcome::err(format!("{what} not found: {shown}. Similar names in that directory: {}.", names.join(", ")))
    }
}

/// Where an `old_string` that matched nothing nearly matches: the same
/// text with different whitespace or indentation, or the line its first
/// line is on. Lets the model fix the call without re-reading the file.
fn near_miss(content: &str, old_string: &str) -> Option<String> {
    let squash = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    let wanted = squash(old_string);
    if wanted.is_empty() {
        return None;
    }
    let lines: Vec<&str> = content.lines().collect();
    let span = old_string.lines().count().max(1);
    for start in 0..lines.len() {
        let end = (start + span).min(lines.len());
        if squash(&lines[start..end].join("\n")) == wanted {
            return Some(format!(
                "The same text with different whitespace or indentation is at lines {}–{}; copy it exactly from there.",
                start + 1,
                end
            ));
        }
    }
    let first = old_string.lines().map(str::trim).find(|l| !l.is_empty())?;
    let at: Vec<usize> = lines.iter().enumerate().filter(|(_, l)| l.trim() == first).map(|(i, _)| i + 1).take(3).collect();
    match at.as_slice() {
        [] => None,
        [line] => Some(format!("Its first line is at line {line}, but the lines after it differ; Read from offset={line} to copy the current text.")),
        lines => Some(format!(
            "Its first line appears at lines {}, but the text after it differs; Read around them to copy the current text.",
            lines.iter().map(|l| l.to_string()).collect::<Vec<_>>().join(", ")
        )),
    }
}

/// A `.env` file (not a template): its values are secrets.
pub fn blocked_secret_file(path: &Path) -> bool {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let is_env = name == ".env" || name.starts_with(".env.");
    let is_template = matches!(name.as_str(), ".env.example" | ".env.sample" | ".env.template" | ".env.dist");
    is_env && !is_template
}

pub fn rel_display(cwd: &Path, path: &Path) -> String {
    let resolved = crate::config::normalize_path(path);
    resolved
        .strip_prefix(cwd)
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or_else(|_| resolved.to_string_lossy().replace('\\', "/"))
}

/// Largest image file shown to the model: base64 must stay under the 5 MB a
/// request image may take on common APIs.
pub(crate) const MAX_IMAGE_BYTES: usize = 3_750_000;
/// Longest image side shown to the model. Vision models downscale anything
/// larger anyway, and a bigger picture only costs context.
pub(crate) const MAX_IMAGE_SIDE: u32 = 2_048;

/// The media type and pixel size of a PNG, JPEG, GIF or WebP file, read
/// from its header.
pub fn image_info(bytes: &[u8]) -> Option<(&'static str, u32, u32)> {
    let be32 = |at: usize| bytes.get(at..at + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]));
    let le16 = |at: usize| bytes.get(at..at + 2).map(|b| u16::from_le_bytes([b[0], b[1]]) as u32);
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") && bytes.get(12..16) == Some(b"IHDR") {
        return Some(("image/png", be32(16)?, be32(20)?));
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Some(("image/gif", le16(6)?, le16(8)?));
    }
    if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        let le24 = |at: usize| bytes.get(at..at + 3).map(|b| u32::from_le_bytes([b[0], b[1], b[2], 0]));
        return match bytes.get(12..16)? {
            b"VP8 " => Some(("image/webp", le16(26)? & 0x3fff, le16(28)? & 0x3fff)),
            b"VP8L" => {
                let bits = u32::from_le_bytes(bytes.get(21..25)?.try_into().ok()?);
                Some(("image/webp", (bits & 0x3fff) + 1, ((bits >> 14) & 0x3fff) + 1))
            }
            b"VP8X" => Some(("image/webp", le24(24)? + 1, le24(27)? + 1)),
            _ => None,
        };
    }
    if bytes.starts_with(&[0xff, 0xd8]) {
        // Walk the segments to the frame header (SOF0..SOF15 but not DHT,
        // JPG or DAC), which holds the size.
        let mut at = 2;
        while at + 9 < bytes.len() {
            if bytes[at] != 0xff {
                return None;
            }
            let marker = bytes[at + 1];
            if marker == 0xff {
                at += 1;
                continue;
            }
            let len = u16::from_be_bytes([bytes[at + 2], bytes[at + 3]]) as usize;
            if (0xc0..=0xcf).contains(&marker) && !matches!(marker, 0xc4 | 0xc8 | 0xcc) {
                let h = u16::from_be_bytes([bytes[at + 5], bytes[at + 6]]) as u32;
                let w = u16::from_be_bytes([bytes[at + 7], bytes[at + 8]]) as u32;
                return Some(("image/jpeg", w, h));
            }
            at += 2 + len;
        }
    }
    None
}

pub(crate) fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = (chunk[0] as u32) << 16 | (*chunk.get(1).unwrap_or(&0) as u32) << 8 | *chunk.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ALPHABET[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

pub(crate) const IMAGE_ATTACHED: &str = "The image is attached below.";

/// How the transcript sums up a Read of an image: `Viewed image (640x480)`
/// or `Image too large to view (3840x2160)`. `None` for other reads.
pub fn image_read_summary(out: &str) -> Option<String> {
    let first = out.lines().next()?.strip_prefix("Image ")?;
    let size = first.split(", ").find(|part| part.ends_with(" pixels"))?.trim_end_matches(" pixels");
    Some(if out.contains(IMAGE_ATTACHED) {
        format!("Viewed image ({size})")
    } else {
        format!("Image too large to view ({size})")
    })
}

/// Read of an image file: the picture itself goes to the model when it is
/// small enough; otherwise the size, and how to get a viewable copy.
fn read_image(ctx: &ToolContext, path: &Path, bytes: &[u8], (media_type, width, height): (&'static str, u32, u32)) -> ToolOutcome {
    let shown = rel_display(&ctx.cwd, path);
    let kind = media_type.trim_start_matches("image/").to_ascii_uppercase();
    let about = format!("Image {shown}: {kind}, {width}x{height} pixels, {} bytes", bytes.len());
    if width.max(height) > MAX_IMAGE_SIDE || bytes.len() > MAX_IMAGE_BYTES {
        return ToolOutcome::ok(format!(
            "{about}. Too large to view (the limit is {MAX_IMAGE_SIDE} pixels on the longest side and {} MB). To look at it, save a downscaled copy or a crop within those limits (with the program that made it, or any image tool at hand) and Read that.",
            MAX_IMAGE_BYTES as f64 / 1e6
        ));
    }
    ctx.state.read_files.lock().unwrap().insert(path.to_path_buf());
    let picture = super::picture::whole(bytes, media_type, shown, width, height);
    let scaled = match &picture {
        crate::provider::Block::Image { width: w, height: h, .. } if w.max(h) > &width.max(height) => format!(" Shown {} times as large, every pixel as a square; a region is given in the pixels of the file.", w.max(h) / width.max(height)),
        crate::provider::Block::Image { width: w, height: h, .. } if w.max(h) < &width.max(height) => format!(" Shown at {w}x{h}; Read it with a region (in the pixels of the file) to see a part in full."),
        _ => String::new(),
    };
    ToolOutcome { output: format!("{about}. {IMAGE_ATTACHED}{scaled}"), is_error: false, image: Some(picture) }
}

fn looks_binary(bytes: &[u8]) -> bool {
    let probe = &bytes[..bytes.len().min(8192)];
    probe.contains(&0)
}

/// Largest file Read holds in memory whole; of a larger text it reads the
/// lines asked for.
const MAX_READ_BYTES: u64 = 32 * 1024 * 1024;

/// A device, pipe or socket: reading it may never end (`/dev/zero`) or
/// never begin (a FIFO with no writer), and writing it may block forever.
fn not_regular(ctx: &ToolContext, path: &Path, meta: &fs::Metadata) -> Option<ToolOutcome> {
    if meta.is_file() {
        return None;
    }
    let what = meccha_sys::fs::special_kind(meta);
    Some(ToolOutcome::err(format!(
        "{} is {what}, not a regular file: reading or writing it could block or never end. Use Bash with a bound (`head -c 4096 FILE`, `timeout 5 cat FILE`) if you need its data.",
        rel_display(&ctx.cwd, path)
    )))
}

/// Replace a file's contents so a failure part way (a full disk, a crash)
/// leaves the old contents whole: a temporary file renamed over it, with
/// its permissions kept. Writes through symbolic links to their target.
/// Files with other hard links, or owned by someone else, are written in
/// place (a rename would split the links or change the owner), as is a
/// file whose directory does not let us create the temporary file.
fn replace_contents(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink()) && meccha_sys::path::canonicalize(path).is_err() {
        // A dangling link: create its target, as a plain write would.
        return fs::write(path, bytes);
    }
    let target = meccha_sys::path::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if meccha_sys::fs::write_in_place(&target) {
        return fs::write(&target, bytes);
    }
    match crate::durable::write_atomic(&target, bytes, None) {
        Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => fs::write(&target, bytes),
        other => other,
    }
}

/// Start offsets of the non-overlapping occurrences of `needle`.
fn find_all(hay: &[u8], needle: &[u8], utf8: bool) -> Vec<usize> {
    if needle.is_empty() {
        return Vec::new();
    }
    if utf8 {
        // Both sides are UTF-8: the fast string search.
        let (hay, needle) = (std::str::from_utf8(hay).unwrap_or(""), std::str::from_utf8(needle).unwrap_or(""));
        return hay.match_indices(needle).map(|(at, _)| at).collect();
    }
    let mut out = Vec::new();
    let mut at = 0;
    while at + needle.len() <= hay.len() {
        match hay[at..].iter().position(|b| *b == needle[0]) {
            Some(off) if hay[at + off..].starts_with(needle) => {
                out.push(at + off);
                at += off + needle.len();
            }
            Some(off) => at += off + 1,
            None => break,
        }
    }
    out
}

/// `hay` with the first `limit` occurrences of `needle` replaced.
fn replace_bytes(hay: &[u8], needle: &[u8], with: &[u8], starts: &[usize], limit: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(hay.len() + with.len());
    let mut from = 0;
    for start in starts.iter().take(limit) {
        out.extend_from_slice(&hay[from..*start]);
        out.extend_from_slice(with);
        from = start + needle.len();
    }
    out.extend_from_slice(&hay[from..]);
    out
}

/// One replacement in a file's bytes. Line endings follow the file: Read
/// shows CRLF files with plain newlines, so an `old_string` copied from it
/// matches the `\r\n` text, and its replacement gets `\r\n` too. Bytes
/// that are not UTF-8 elsewhere in the file are kept exactly.
struct Replacement {
    content: Vec<u8>,
    count: usize,
}

fn apply_edit(content: &[u8], old_string: &str, new_string: &str, replace_all: bool) -> Result<Replacement, usize> {
    let utf8 = std::str::from_utf8(content).is_ok();
    let mut starts = find_all(content, old_string.as_bytes(), utf8);
    let mut pair = (std::borrow::Cow::Borrowed(old_string), std::borrow::Cow::Borrowed(new_string));
    let crlf_file = content.windows(2).any(|w| w == b"\r\n");
    if starts.is_empty() && crlf_file && old_string.contains('\n') && !old_string.contains("\r\n") {
        let crlf = |s: &str| s.replace("\r\n", "\n").replace('\n', "\r\n");
        let (old_crlf, new_crlf) = (crlf(old_string), crlf(new_string));
        starts = find_all(content, old_crlf.as_bytes(), utf8);
        pair = (old_crlf.into(), new_crlf.into());
    }
    let count = starts.len();
    if count == 0 || (count > 1 && !replace_all) {
        return Err(count);
    }
    let limit = if replace_all { usize::MAX } else { 1 };
    Ok(Replacement { content: replace_bytes(content, pair.0.as_bytes(), pair.1.as_bytes(), &starts, limit), count })
}

/// The bytes to write after an edit. For a UTF-8 file, the text the memory
/// guard returned (it may stamp memory notes). For one that is not, the
/// edited bytes as they are, as long as the guard changed nothing (it
/// works on text and would lose the invalid bytes).
fn edited_bytes(utf8: bool, edited: Vec<u8>, guarded: &str) -> Option<Vec<u8>> {
    if utf8 {
        return Some(guarded.as_bytes().to_vec());
    }
    (String::from_utf8_lossy(&edited) == guarded).then_some(edited)
}

/// The note for an edit of a file that is not UTF-8 whose `old_string`
/// holds the replacement character Read shows for such bytes.
fn invalid_bytes_hint(content: &[u8], old_string: &str) -> Option<String> {
    (std::str::from_utf8(content).is_err() && old_string.contains('\u{FFFD}')).then(|| {
        "The file is not valid UTF-8: Read shows its invalid bytes as \u{FFFD}, which matches nothing. Choose an old_string from the text around them (it is kept byte for byte), or edit those bytes with Bash.".to_string()
    })
}

pub fn read_file(ctx: &ToolContext, input: &Value) -> ToolOutcome {
    let path = match path_arg(ctx, input, "file_path") {
        Ok(p) => p,
        Err(outcome) => return outcome,
    };
    // An env file is read like any file (V11: blocking Read only sent the
    // agent to `cat`); its values are registered as secrets first, so the
    // model and the transcript see stand-ins the agent can still use.
    if blocked_secret_file(&path) {
        crate::security::secrets::register_env_file(&path);
    }
    if !path.exists() {
        return not_found(ctx, &path, "File");
    }
    if path.is_dir() {
        return ToolOutcome::err(format!(
            "'{}' is a directory, not a file. List it with Glob(pattern=\"*\", path=\"{}\") or Bash `ls`, then Read a file in it.",
            meccha_sys::path::shown(&path),
            meccha_sys::path::shown(&path)
        ));
    }
    let metadata = match fs::metadata(&path) {
        Ok(m) => m,
        Err(err) => return ToolOutcome::err(format!("Cannot stat {}: {err}", meccha_sys::path::shown(&path))),
    };
    if let Some(outcome) = not_regular(ctx, &path, &metadata) {
        return outcome;
    }
    let big = metadata.len() > MAX_READ_BYTES;
    let first = if big { head(&path) } else { Vec::new() };
    if big && !looks_binary(&first) && !first.starts_with(b"%PDF") {
        return match big_lines(&path, input) {
            Ok((bytes, first, total)) => show_lines(ctx, &path, &bytes, first, total, input),
            Err(err) => ToolOutcome::err(format!("Cannot read {}: {err}", path.display())),
        };
    }
    // A picture or a document is held in memory whole: as large as fits.
    let most = if big { super::free_memory().map_or(MAX_READ_BYTES, |free| (free / 4).max(MAX_READ_BYTES)) } else { MAX_READ_BYTES };
    let too_much = |size: u64| {
        ToolOutcome::err(format!(
            "{} is {} of data that is not text, more than this machine has memory for now ({}). Open it with a program that reads it in parts.",
            rel_display(&ctx.cwd, &path),
            super::human_bytes(size),
            super::human_bytes(most)
        ))
    };
    if metadata.len() > most {
        return too_much(metadata.len());
    }
    // Bounded even when the size said otherwise: /proc files report 0, and
    // a file may grow while it is read.
    let bytes = {
        use std::io::Read as _;
        let mut bytes = Vec::new();
        match fs::File::open(&path).and_then(|f| f.take(most + 1).read_to_end(&mut bytes)) {
            Ok(_) => bytes,
            Err(err) => return ToolOutcome::err(format!("Cannot read {}: {err}", meccha_sys::path::shown(&path))),
        }
    };
    if bytes.len() as u64 > most {
        return too_much(bytes.len() as u64);
    }
    if let Some(info) = image_info(&bytes) {
        if let Some(viewed) = super::readers::view_image(ctx, &path, &bytes, info, input) {
            return viewed;
        }
        return read_image(ctx, &path, &bytes, info);
    }
    if let Some(document) = super::readers::read_document(ctx, &path, &bytes, input) {
        return document;
    }
    if looks_binary(&bytes) {
        ctx.state.read_files.lock().unwrap().insert(path.clone());
        return ToolOutcome::ok(format!(
            "[binary file: {} ({} bytes); not shown as text]",
            rel_display(&ctx.cwd, &path),
            bytes.len()
        ));
    }
    let total = String::from_utf8_lossy(&bytes).lines().count();
    show_lines(ctx, &path, &bytes, 0, total, input)
}

/// The first bytes of a file, enough to tell text from anything else.
fn head(path: &Path) -> Vec<u8> {
    use std::io::Read as _;
    let mut bytes = Vec::new();
    let _ = fs::File::open(path).and_then(|f| f.take(8_192).read_to_end(&mut bytes));
    bytes
}

/// The first line asked for and how many.
fn asked_lines(input: &Value) -> (usize, usize) {
    let number = |key: &str| input.get(key).and_then(|v| v.as_u64()).map(|v| v.max(1) as usize);
    (number("offset").unwrap_or(1), number("limit").unwrap_or(2000))
}

/// The lines asked for of a file too large to hold: their bytes, how many
/// lines come before them, and how many the file has.
fn big_lines(path: &Path, input: &Value) -> std::io::Result<(Vec<u8>, usize, usize)> {
    use std::io::Read as _;
    let (offset, limit) = asked_lines(input);
    let wanted = offset - 1..(offset - 1).saturating_add(limit);
    let mut file = fs::File::open(path)?;
    let mut chunk = vec![0u8; 1 << 20];
    let (mut kept, mut ended, mut open) = (Vec::new(), 0usize, false);
    loop {
        let n = file.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        let part = &chunk[..n];
        open = part[n - 1] != b'\n';
        // Far more than is ever shown at once.
        if ended < wanted.end && kept.len() < 8 << 20 {
            for line in part.split_inclusive(|b| *b == b'\n') {
                if wanted.contains(&ended) {
                    kept.extend_from_slice(line);
                }
                ended += usize::from(line.ends_with(b"\n"));
            }
        } else {
            ended += part.iter().filter(|b| **b == b'\n').count();
        }
    }
    Ok((kept, wanted.start, ended + usize::from(open)))
}

/// The lines asked for, numbered. `bytes` begin after `before` lines of the
/// file, which has `total`.
fn show_lines(ctx: &ToolContext, path: &Path, bytes: &[u8], before: usize, total: usize, input: &Value) -> ToolOutcome {
    let text = String::from_utf8_lossy(bytes);
    let lines: Vec<&str> = text.lines().collect();
    if total == 0 {
        ctx.state.read_files.lock().unwrap().insert(path.to_path_buf());
        return ToolOutcome::ok(format!("{} (empty file)", rel_display(&ctx.cwd, path)));
    }
    let (offset, limit) = asked_lines(input);
    if offset > total {
        return ToolOutcome::err(format!(
            "offset {offset} is past the end of {} ({} lines). Use an offset from 1 to {total}; offset={} shows the last 100 lines.",
            rel_display(&ctx.cwd, path),
            thousands(total),
            total.saturating_sub(99).max(1)
        ));
    }
    // Whole lines up to the output budget, so the footer's offset is exact
    // (never a cut in the middle of the text).
    let asked = input.get("limit").is_some();
    let most = ctx.runtime.asked_output_limit().saturating_sub(400);
    let budget = if asked { most.max(1_000) } else { output_budget(ctx, 60_000) };
    let start = offset - 1;
    let wanted_end = start.saturating_add(limit).min(total);
    let here = start - before..(wanted_end - before).min(lines.len());
    let mut out = String::new();
    let mut end = start;
    let mut cut_lines = 0usize;
    for (i, line) in lines[here].iter().enumerate() {
        let (line, cut) = clip_line(line, MAX_READ_LINE_CHARS);
        let row = format!("{:>6}\t{}\n", start + i + 1, line);
        if end > start && out.len() + row.len() > budget {
            break;
        }
        out.push_str(&row);
        end = start + i + 1;
        cut_lines += cut as usize;
    }
    let mut notes = Vec::new();
    if end < total {
        let why = match end < wanted_end {
            true if !asked && most > budget * 5 / 4 => ", as much as is shown unasked; a `limit` shows more at once",
            true => ", the most one call returns",
            false => "",
        };
        notes.push(format!(
            "[Meccha: showing lines {}–{} of {}{why}; use offset={} to continue]",
            thousands(start + 1),
            thousands(end),
            thousands(total),
            end + 1
        ));
    }
    if cut_lines > 0 {
        notes.push(format!(
            "[{cut_lines} line{} longer than {} characters cut; see one in full with Grep(pattern=..., path=\"{}\", output_mode=\"content\") or Bash `sed -n 'Np' FILE | fold -w 2000`]",
            if cut_lines == 1 { "" } else { "s" },
            thousands(MAX_READ_LINE_CHARS),
            meccha_sys::path::shown(&path)
        ));
    }
    if std::str::from_utf8(bytes).is_err() {
        notes.push("[not valid UTF-8: invalid bytes are shown as \u{FFFD}. Edit keeps them byte for byte; a Write of this text would replace them]".to_string());
    }
    let mut out = out.trim_end().to_string();
    if !notes.is_empty() {
        out.push_str("\n\n");
        out.push_str(&notes.join("\n"));
    }
    ctx.state.read_files.lock().unwrap().insert(path.to_path_buf());
    ToolOutcome::ok(out)
}

/// What commands were given and what they printed, as the model has it, the
/// newest last. A file whose text stands in there it has read, however it was
/// shown: by `cat`, in a loop over a folder, or as what it wrote itself.
#[derive(Default)]
pub struct Shown(std::collections::VecDeque<String>);

/// So many commands are kept.
const SHOWN: usize = 100;
/// A shorter text may stand anywhere by chance: then its file is named too.
const TELLING: usize = 40;

impl Shown {
    pub fn note(&mut self, text: String) {
        self.0.push_back(text);
        if self.0.len() > SHOWN {
            self.0.pop_front();
        }
    }

    /// Whether all of `content`, which is in `path` now, was shown.
    fn holds(&self, path: &Path, content: &str) -> bool {
        let content = content.trim();
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        content.is_empty() || self.0.iter().any(|text| text.contains(content) && (content.len() >= TELLING || text.contains(&name)))
    }
}

/// Nobody writes over what they have not seen. What the model was shown in
/// another way than by Read counts; the rest is shown to it now, so that it
/// need not ask for it before it writes again.
fn not_seen(ctx: &ToolContext, path: &Path, input: &Value) -> Option<ToolOutcome> {
    if !path.exists() || ctx.state.read_files.lock().unwrap().contains(path) {
        return None;
    }
    let text = fs::metadata(path).ok().filter(|m| m.len() <= MAX_READ_BYTES).and_then(|_| fs::read_to_string(path).ok());
    if text.as_deref().is_some_and(|text| ctx.state.shown.lock().unwrap().holds(path, text)) {
        return None;
    }
    let refused = format!("File '{}' already exists and you have not read it since Meccha was started.", rel_display(&ctx.cwd, path));
    if text.is_some() {
        let now = read_file(ctx, input);
        if !now.is_error && now.image.is_none() {
            return Some(ToolOutcome::err(format!("{refused} Nothing was written. This is in it now; if yours is still what it should be, Write it again.\n{}", now.output)));
        }
        ctx.state.read_files.lock().unwrap().remove(path);
    }
    Some(ToolOutcome::err(format!("{refused} Read it first, then Write.")))
}

pub fn write_file(ctx: &ToolContext, input: &Value) -> ToolOutcome {
    let path = match path_arg(ctx, input, "file_path") {
        Ok(p) => p,
        Err(outcome) => return outcome,
    };
    let Some(content) = input.get("content").and_then(|v| v.as_str()) else {
        return ToolOutcome::err("Write requires 'content' as a string.");
    };
    if path.is_dir() {
        return ToolOutcome::err(format!("'{}' is a directory, not a file.", meccha_sys::path::shown(&path)));
    }
    if let Some(outcome) = fs::metadata(&path).ok().and_then(|meta| not_regular(ctx, &path, &meta)) {
        return outcome;
    }
    if let Some(refused) = not_seen(ctx, &path, input) {
        return refused;
    }
    if let Some(parent) = path.parent() {
        if let Err(err) = fs::create_dir_all(parent) {
            return ToolOutcome::err(format!("Cannot create directory {}: {err}", meccha_sys::path::shown(&parent)));
        }
    }
    // Overwrites report a unified diff (like Edit) so the change is visible.
    let previous = if path.exists() { Some(fs::read(&path).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default()) } else { None };
    let (content, memory_notes) = match memory_guard(ctx, &path, previous.as_deref(), content, false) {
        Ok(checked) => checked,
        Err(outcome) => return outcome,
    };
    let content = content.as_str();
    if let Err(err) = checkpoint_file(ctx, &path) {
        return ToolOutcome::err(format!("Cannot create checkpoint for {}: {err}", meccha_sys::path::shown(&path)));
    }
    if let Err(err) = replace_contents(&path, content.as_bytes()) {
        return ToolOutcome::err(format!("Cannot write {}: {err}. The file was left as it was.", meccha_sys::path::shown(&path)));
    }
    ctx.state.read_files.lock().unwrap().insert(path.clone());
    ctx.state.mark_edited(&path);
    let shown = rel_display(&ctx.cwd, &path);
    match previous {
        None => ToolOutcome::ok(with_notes(format!("Created {shown} ({} bytes).", content.len()), &memory_notes)),
        Some(old) => {
            let diff = TextDiff::from_lines(old.as_str(), content);
            let unified = diff.unified_diff().header("before", "after").to_string();
            ToolOutcome::ok(with_notes(
                format!("Overwrote {shown} ({} bytes).\n{}", content.len(), truncate_text(unified.trim_end(), 6000)),
                &memory_notes,
            ))
        }
    }
}

/// Saves a file a tool made (a picture, data): the rules of Write for what
/// may be replaced, its checkpoint, its place in what was edited.
pub(crate) fn save_made(ctx: &ToolContext, path: &Path, bytes: &[u8]) -> Result<(), String> {
    if path.is_dir() {
        return Err(format!("'{}' is a directory, not a file.", meccha_sys::path::shown(&path)));
    }
    if let Some(outcome) = fs::metadata(path).ok().and_then(|meta| not_regular(ctx, path, &meta)) {
        return Err(outcome.output);
    }
    if path.exists() && !ctx.state.read_files.lock().unwrap().contains(path) {
        return Err(format!("'{}' already exists and was not opened in this session. Read it first, or give another name.", rel_display(&ctx.cwd, path)));
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("Cannot create directory {}: {e}", meccha_sys::path::shown(&parent)))?;
    }
    checkpoint_file(ctx, path).map_err(|e| format!("Cannot create checkpoint for {}: {e}", meccha_sys::path::shown(&path)))?;
    replace_contents(path, bytes).map_err(|e| format!("Cannot write {}: {e}. The file was left as it was.", meccha_sys::path::shown(&path)))?;
    ctx.state.read_files.lock().unwrap().insert(path.to_path_buf());
    ctx.state.mark_edited(&path.to_path_buf());
    Ok(())
}

/// Memory files pass through the memory guard: harness-written files are
/// refused, INDEX.md is capped, whole-file rewrites may not drop most of a
/// file, subagents only propose, and notes get stamped frontmatter.
/// Returns the content to write and notes for the result.
fn memory_guard(ctx: &ToolContext, path: &Path, old: Option<&str>, new: &str, itemized: bool) -> Result<(String, Vec<String>), ToolOutcome> {
    let writer = crate::memory::notes::Writer {
        config_dir: &ctx.config_dir,
        depth: ctx.depth,
        trust: ctx.state.memory.trust(),
        limits: ctx.runtime.loaded.settings.memory.limits(),
    };
    match crate::memory::notes::guard_write(&writer, path, old, new, itemized) {
        crate::memory::notes::Verdict::Allow { content, notes } => Ok((content, notes)),
        crate::memory::notes::Verdict::Refuse(message) => Err(ToolOutcome::err(message)),
    }
}

fn with_notes(text: String, notes: &[String]) -> String {
    if notes.is_empty() {
        text
    } else {
        format!("{text}\n{}", notes.join("\n"))
    }
}

fn suspicious_truncation(old: &str, new: &str) -> bool {
    let old_lines = old.lines().count();
    if old_lines < 30 {
        return false;
    }
    let new_lines = new.lines().count();
    if (new_lines as f64) >= (old_lines as f64) * 0.6 {
        return false;
    }
    fn balance(text: &str) -> i64 {
        let mut score = 0i64;
        for ch in text.chars() {
            match ch {
                '{' | '(' | '[' => score += 1,
                '}' | ')' | ']' => score -= 1,
                _ => {}
            }
        }
        score
    }
    balance(old) == 0 && balance(new) != 0
}

pub fn edit_file(ctx: &ToolContext, input: &Value) -> ToolOutcome {
    let path = match path_arg(ctx, input, "file_path") {
        Ok(p) => p,
        Err(outcome) => return outcome,
    };
    let old_string = match required_str(input, "old_string") {
        Ok(s) if !s.is_empty() => s,
        Ok(_) => return ToolOutcome::err("Edit requires a non-empty 'old_string'."),
        Err(outcome) => return outcome,
    };
    let new_string = match input.get("new_string").and_then(|v| v.as_str()) {
        Some(s) => s,
        None => return ToolOutcome::err("Edit requires 'new_string' as a string."),
    };
    if !path.is_file() {
        return not_found(ctx, &path, "File");
    }
    // No "read it first" rule: an exact, unique match of old_string already
    // proves the model knows the current text at that spot, however it saw
    // it (Read, cat, grep, a diff). A stale or guessed old_string fails the
    // match below and says so.
    let old_bytes = match fs::read(&path) {
        Ok(b) => b,
        Err(err) => return ToolOutcome::err(format!("Cannot read {}: {err}", meccha_sys::path::shown(&path))),
    };
    let utf8 = std::str::from_utf8(&old_bytes).is_ok();
    let old_content = String::from_utf8_lossy(&old_bytes).into_owned();
    let replace_all = input.get("replace_all").and_then(|v| v.as_bool()).unwrap_or(false);
    let (new_bytes, count) = match apply_edit(&old_bytes, old_string, new_string, replace_all) {
        Ok(done) => (done.content, done.count),
        Err(0) => {
            let hint = invalid_bytes_hint(&old_bytes, old_string)
                .or_else(|| near_miss(&old_content, old_string))
                .unwrap_or_else(|| "Read the file again and copy the exact text (including whitespace).".to_string());
            return ToolOutcome::err(format!("old_string was not found in {}. {hint}", rel_display(&ctx.cwd, &path)));
        }
        Err(count) => {
            return ToolOutcome::err(format!(
                "old_string matched {count} times in {}. Include more surrounding context to make it unique, or set replace_all=true.",
                rel_display(&ctx.cwd, &path)
            ))
        }
    };
    let new_content = String::from_utf8_lossy(&new_bytes).into_owned();
    if suspicious_truncation(&old_content, &new_content) {
        return ToolOutcome::err(format!(
            "Refused Edit: the result is under 60% of the existing {} lines and has unbalanced brackets, which suggests a truncated write. Provide complete content.",
            old_content.lines().count()
        ));
    }
    let (new_content, memory_notes) = match memory_guard(ctx, &path, Some(&old_content), &new_content, true) {
        Ok(checked) => checked,
        Err(outcome) => return outcome,
    };
    let Some(final_bytes) = edited_bytes(utf8, new_bytes, &new_content) else {
        return ToolOutcome::err(format!("Cannot edit {}: it is not valid UTF-8 and this file must be text.", rel_display(&ctx.cwd, &path)));
    };
    if let Err(err) = checkpoint_file(ctx, &path) {
        return ToolOutcome::err(format!("Cannot create checkpoint for {}: {err}", meccha_sys::path::shown(&path)));
    }
    if let Err(err) = replace_contents(&path, &final_bytes) {
        return ToolOutcome::err(format!("Cannot write {}: {err}. The file was left as it was.", meccha_sys::path::shown(&path)));
    }
    ctx.state.mark_edited(&path);
    let diff = TextDiff::from_lines(&old_content, &new_content);
    let unified = diff.unified_diff().header("before", "after").to_string();
    let summary = if replace_all {
        format!("Replaced all {count} occurrences in {}.", rel_display(&ctx.cwd, &path))
    } else {
        format!("Updated {}.", rel_display(&ctx.cwd, &path))
    };
    ToolOutcome::ok(with_notes(format!("{summary}\n{}", truncate_text(unified.trim_end(), 6000)), &memory_notes))
}

pub fn multi_edit_file(ctx: &ToolContext, input: &Value) -> ToolOutcome {
    let path = match path_arg(ctx, input, "file_path") {
        Ok(p) => p,
        Err(outcome) => return outcome,
    };
    let Some(edits) = input.get("edits").and_then(|v| v.as_array()) else {
        return ToolOutcome::err("MultiEdit requires an 'edits' array.");
    };
    if edits.is_empty() {
        return ToolOutcome::err("MultiEdit requires at least one edit.");
    }
    if !path.is_file() {
        return not_found(ctx, &path, "File");
    }
    // No "read it first" rule: an exact, unique match of old_string already
    // proves the model knows the current text at that spot, however it saw
    // it (Read, cat, grep, a diff). A stale or guessed old_string fails the
    // match below and says so.
    let old_bytes = match fs::read(&path) {
        Ok(b) => b,
        Err(err) => return ToolOutcome::err(format!("Cannot read {}: {err}", meccha_sys::path::shown(&path))),
    };
    let utf8 = std::str::from_utf8(&old_bytes).is_ok();
    let old_content = String::from_utf8_lossy(&old_bytes).into_owned();
    let mut bytes = old_bytes.clone();
    for (index, edit) in edits.iter().enumerate() {
        let number = index + 1;
        let Some(old_string) = edit.get("old_string").and_then(|v| v.as_str()) else {
            return ToolOutcome::err(format!("Edit {number} is missing 'old_string'."));
        };
        if old_string.is_empty() {
            return ToolOutcome::err(format!("Edit {number} has an empty 'old_string'."));
        }
        let Some(new_string) = edit.get("new_string").and_then(|v| v.as_str()) else {
            return ToolOutcome::err(format!("Edit {number} is missing 'new_string'."));
        };
        let replace_all = edit.get("replace_all").and_then(|v| v.as_bool()).unwrap_or(false);
        match apply_edit(&bytes, old_string, new_string, replace_all) {
            Ok(done) => bytes = done.content,
            Err(0) => {
                let current = String::from_utf8_lossy(&bytes).into_owned();
                let hint = invalid_bytes_hint(&bytes, old_string)
                    .or_else(|| near_miss(&current, old_string))
                    .unwrap_or_else(|| "Check the exact text.".to_string());
                return ToolOutcome::err(format!(
                    "Edit {number}: old_string was not found in {} (earlier edits in this call are applied first). {hint} No changes were written.",
                    rel_display(&ctx.cwd, &path)
                ));
            }
            Err(count) => {
                return ToolOutcome::err(format!(
                    "Edit {number}: old_string matched {count} times in {}. Include more context or set replace_all=true. No changes were written.",
                    rel_display(&ctx.cwd, &path)
                ))
            }
        }
    }
    let content = String::from_utf8_lossy(&bytes).into_owned();
    if suspicious_truncation(&old_content, &content) {
        return ToolOutcome::err(format!(
            "Refused MultiEdit: the result is under 60% of the existing {} lines and has unbalanced brackets, which suggests a truncated write. No changes were written.",
            old_content.lines().count()
        ));
    }
    let (content, memory_notes) = match memory_guard(ctx, &path, Some(&old_content), &content, true) {
        Ok(checked) => checked,
        Err(outcome) => return outcome,
    };
    let Some(final_bytes) = edited_bytes(utf8, bytes, &content) else {
        return ToolOutcome::err(format!("Cannot edit {}: it is not valid UTF-8 and this file must be text. No changes were written.", rel_display(&ctx.cwd, &path)));
    };
    if let Err(err) = checkpoint_file(ctx, &path) {
        return ToolOutcome::err(format!("Cannot create checkpoint for {}: {err}", meccha_sys::path::shown(&path)));
    }
    if let Err(err) = replace_contents(&path, &final_bytes) {
        return ToolOutcome::err(format!("Cannot write {}: {err}. The file was left as it was.", meccha_sys::path::shown(&path)));
    }
    ctx.state.mark_edited(&path);
    let diff = TextDiff::from_lines(&old_content, &content);
    let unified = diff.unified_diff().header("before", "after").to_string();
    let summary = format!(
        "Applied {} edits to {}.",
        edits.len(),
        rel_display(&ctx.cwd, &path)
    );
    ToolOutcome::ok(with_notes(format!("{summary}\n{}", truncate_text(unified.trim_end(), 8000)), &memory_notes))
}

fn make_glob(pattern: &str) -> Result<GlobMatcher, ToolOutcome> {
    GlobBuilder::new(pattern)
        .literal_separator(true)
        .backslash_escape(true)
        .build()
        .map(|g| g.compile_matcher())
        .map_err(|err| ToolOutcome::err(format!("Invalid glob pattern '{pattern}': {err}")))
}

/// A Glob/Grep file pattern, compiled once per search. A pattern with a `/`
/// matches the path relative to the search root (`**/x` also matches `x`
/// at the root); one without matches the file name at any depth.
struct PathGlob {
    matcher: GlobMatcher,
    /// `rest` of a `**/rest` pattern.
    inner: Option<GlobMatcher>,
    has_slash: bool,
}

impl PathGlob {
    fn new(pattern: &str) -> Result<Self, ToolOutcome> {
        let matcher = make_glob(pattern)?;
        let has_slash = pattern.contains('/');
        let inner = if has_slash { pattern.strip_prefix("**/").and_then(|rest| make_glob(rest).ok()) } else { None };
        Ok(Self { matcher, inner, has_slash })
    }

    fn matches(&self, rel: &str, file_name: &str) -> bool {
        if self.has_slash {
            self.matcher.is_match(rel) || self.inner.as_ref().is_some_and(|inner| inner.is_match(rel))
        } else {
            self.matcher.is_match(file_name) || self.matcher.is_match(rel)
        }
    }
}

fn should_skip_dir(name: &str) -> bool {
    SKIP_DIRS.contains(&name)
}

/// Threads a search walks and reads with: the machine's cores, up to 8.
fn search_threads() -> usize {
    std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).clamp(1, 8)
}

/// Visit every file the search tools look at under the directory `base`
/// (ignore files honoured, build and VCS directories skipped, 40 levels at
/// most), on several threads at once. `visit` returns false to stop.
fn walk_files(base: &Path, visit: impl Fn(&Path) -> bool + Sync) {
    let walker = WalkBuilder::new(base)
        .hidden(false)
        .git_ignore(true)
        .git_global(false)
        .git_exclude(true)
        .parents(false)
        .max_depth(Some(40))
        .filter_entry(|entry| {
            let name = entry.file_name().to_string_lossy();
            !(entry.file_type().map(|t| t.is_dir()).unwrap_or(false) && should_skip_dir(&name))
        })
        .threads(search_threads())
        .build_parallel();
    let visit = &visit;
    walker.run(|| {
        Box::new(move |entry| {
            let Ok(entry) = entry else { return WalkState::Continue };
            if !entry.file_type().map(|t| t.is_file()).unwrap_or(false) {
                return WalkState::Continue;
            }
            if visit(entry.path()) {
                WalkState::Continue
            } else {
                WalkState::Quit
            }
        })
    });
}

/// The path of `path` under `base` with `/` separators (its file name when
/// it is not under `base`).
fn rel_to(base: &Path, path: &Path, file_name: &str) -> String {
    path.strip_prefix(base)
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or_else(|_| file_name.to_string())
}

/// Said when a search came across files a permission rule keeps closed.
fn left_out_note(any: &AtomicBool) -> &'static str {
    if any.load(Ordering::Relaxed) { "\n[some files are left out: a permission rule does not let you read them]" } else { "" }
}

pub fn glob_files(ctx: &ToolContext, input: &Value) -> ToolOutcome {
    let pattern = match required_str(input, "pattern") {
        Ok(p) if !p.trim().is_empty() => p.trim(),
        Ok(_) => return ToolOutcome::err("Glob requires a non-empty 'pattern'."),
        Err(outcome) => return outcome,
    };
    let base = match input.get("path").and_then(|v| v.as_str()) {
        Some(raw) if !raw.trim().is_empty() => resolve_user_path(raw, &ctx.cwd),
        _ => ctx.cwd.clone(),
    };
    if !base.exists() {
        return not_found(ctx, &base, "Search path");
    }
    let glob = match PathGlob::new(pattern) {
        Ok(g) => g,
        Err(outcome) => return outcome,
    };
    let mut results: Vec<String> = Vec::new();
    let unread = ctx.permissions.unread();
    let left_out = AtomicBool::new(false);
    if base.is_file() {
        let name = base.file_name().and_then(|s| s.to_str()).unwrap_or("");
        let rel = rel_display(&base.parent().unwrap_or(&ctx.cwd), &base);
        if glob.matches(&rel, name) {
            results.push(rel_display(&ctx.cwd, &base));
        }
    } else {
        let found = std::sync::Mutex::new(Vec::new());
        walk_files(&base, |path| {
            let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
            let rel = path
                .strip_prefix(&base)
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .unwrap_or_else(|_| path.to_string_lossy().replace('\\', "/"));
            if !glob.matches(&rel, name) {
                return true;
            }
            if unread.leaves_out(path) {
                left_out.store(true, Ordering::Relaxed);
                return true;
            }
            let shown = rel_display(&ctx.cwd, path);
            let mut found = found.lock().unwrap();
            if found.len() < GLOB_SCAN_CAP {
                found.push(shown);
            }
            found.len() < GLOB_SCAN_CAP
        });
        results = found.into_inner().unwrap();
    }
    let left_out = left_out_note(&left_out);
    if results.is_empty() {
        let hint = if pattern.contains('/') || pattern.starts_with("**") {
            ""
        } else {
            " A pattern without a directory matches file names at any depth; use src/**/*.rs to search one tree."
        };
        return ToolOutcome::ok(format!("No files matched '{pattern}' under {}.{hint}{left_out}", rel_display(&ctx.cwd, &base)));
    }
    results.sort();
    let capped = results.len() >= GLOB_SCAN_CAP;
    let total = results.len();
    let offset = input.get("offset").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
    if offset >= total {
        return ToolOutcome::ok(format!(
            "No paths at offset {offset}: {} files match. Use an offset below {total}.",
            thousands(total)
        ));
    }
    let budget = output_budget(ctx, 40_000);
    let mut out = String::new();
    let mut end = offset;
    for path in results[offset..].iter().take(GLOB_PAGE) {
        if end > offset && out.len() + path.len() + 1 > budget {
            break;
        }
        out.push_str(path);
        out.push('\n');
        end += 1;
    }
    let mut out = out.trim_end().to_string();
    if end < total || capped {
        out.push_str(&format!(
            "\n\n[Meccha: showing paths {}–{} of {}{} (sorted); ",
            thousands(offset + 1),
            thousands(end),
            thousands(total),
            if capped { "+, the search stopped there" } else { "" }
        ));
        if end < total {
            out.push_str(&format!("use offset={end} for the next page, or narrow the pattern or path]"));
        } else {
            out.push_str("narrow the pattern or path to see the rest]");
        }
    }
    out.push_str(left_out);
    ToolOutcome::ok(out)
}

fn extensions_for_type(type_name: &str) -> Option<&'static [&'static str]> {
    match type_name.to_ascii_lowercase().as_str() {
        "rust" | "rs" => Some(&["rs"]),
        "js" | "javascript" => Some(&["js", "jsx", "mjs", "cjs"]),
        "ts" | "typescript" => Some(&["ts", "tsx", "mts", "cts"]),
        "py" | "python" => Some(&["py", "pyi"]),
        "go" => Some(&["go"]),
        "java" => Some(&["java"]),
        "c" => Some(&["c", "h"]),
        "cpp" | "c++" => Some(&["cpp", "cc", "cxx", "hpp", "hh", "hxx", "h"]),
        "json" => Some(&["json", "jsonc"]),
        "md" | "markdown" => Some(&["md", "mdx", "markdown"]),
        "yaml" | "yml" => Some(&["yaml", "yml"]),
        "toml" => Some(&["toml"]),
        "html" => Some(&["html", "htm"]),
        "css" => Some(&["css", "scss", "sass", "less"]),
        "sh" | "bash" => Some(&["sh", "bash", "zsh"]),
        "sql" => Some(&["sql"]),
        "php" => Some(&["php"]),
        "ruby" | "rb" => Some(&["rb"]),
        "swift" => Some(&["swift"]),
        "kotlin" | "kt" => Some(&["kt", "kts"]),
        _ => None,
    }
}

pub fn grep_files(ctx: &ToolContext, input: &Value) -> ToolOutcome {
    let pattern = match required_str(input, "pattern") {
        Ok(p) if !p.is_empty() => p,
        Ok(_) => return ToolOutcome::err("Grep requires a non-empty 'pattern'."),
        Err(outcome) => return outcome,
    };
    let case_insensitive = input.get("-i").and_then(|v| v.as_bool()).unwrap_or(false);
    let multiline = input.get("multiline").and_then(|v| v.as_bool()).unwrap_or(false);
    let show_numbers = input.get("-n").and_then(|v| v.as_bool()).unwrap_or(true);
    let mode = input
        .get("output_mode")
        .and_then(|v| v.as_str())
        .unwrap_or("files_with_matches");
    if !matches!(mode, "files_with_matches" | "content" | "count") {
        return ToolOutcome::err(format!(
            "Invalid output_mode '{mode}' (use files_with_matches, content, or count)."
        ));
    }
    let regex = match RegexBuilder::new(pattern)
        .case_insensitive(case_insensitive)
        .multi_line(true)
        .dot_matches_new_line(multiline)
        .build()
    {
        Ok(re) => re,
        Err(err) => {
            return ToolOutcome::err(format!(
                "Invalid regular expression: {err}. Escape special characters with a backslash (\\( \\[ \\. \\{{) to match them literally."
            ))
        }
    };
    let base = match input.get("path").and_then(|v| v.as_str()) {
        Some(raw) if !raw.trim().is_empty() => resolve_user_path(raw, &ctx.cwd),
        _ => ctx.cwd.clone(),
    };
    if !base.exists() {
        return not_found(ctx, &base, "Search path");
    }
    let glob_pattern = input.get("glob").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty());
    // `!pattern` excludes matching files, as in ripgrep's --glob.
    let (glob_pattern, glob_excludes) = match glob_pattern.map(|p| (p.strip_prefix('!'), p)) {
        Some((Some(inner), _)) => (Some(inner.trim()).filter(|p| !p.is_empty()), true),
        Some((None, p)) => (Some(p), false),
        None => (None, false),
    };
    let glob_matcher = match glob_pattern {
        Some(pattern) => match PathGlob::new(pattern) {
            Ok(m) => Some(m),
            Err(outcome) => return outcome,
        },
        None => None,
    };
    let type_extensions: Option<&[&str]> = match input.get("type").and_then(|v| v.as_str()) {
        Some(t) if !t.trim().is_empty() => match extensions_for_type(t) {
            Some(exts) => Some(exts),
            None => {
                return ToolOutcome::err(format!(
                    "Unknown file type '{t}'. Use one of rust, ts, js, py, go, java, c, cpp, json, md, yaml, toml, html, css, sh, sql, php, ruby, swift, kotlin, or a glob such as \"*.ext\"."
                ))
            }
        },
        _ => None,
    };

    let unread = ctx.permissions.unread();
    let left_out = AtomicBool::new(false);
    // Files to search, in path order, after the glob and type filters.
    let wanted = |path: &Path| {
        let file_name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
        if let Some(matcher) = &glob_matcher {
            if matcher.matches(&rel_to(&base, path, file_name), file_name) == glob_excludes {
                return false;
            }
        }
        if let Some(exts) = type_extensions {
            let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("");
            if !exts.iter().any(|e| e.eq_ignore_ascii_case(ext)) {
                return false;
            }
        }
        if unread.leaves_out(path) {
            left_out.store(true, Ordering::Relaxed);
            return false;
        }
        true
    };
    let mut files: Vec<PathBuf> = Vec::new();
    if base.is_file() {
        if wanted(&base) {
            files.push(base.clone());
        }
    } else {
        let found = std::sync::Mutex::new(Vec::new());
        walk_files(&base, |path| {
            if wanted(path) {
                found.lock().unwrap().push(path.to_path_buf());
            }
            true
        });
        files = found.into_inner().unwrap();
    }
    files.sort();

    let search = GrepSearch { regex: &regex, mode, multiline, show_numbers, cwd: &ctx.cwd };
    let mut entries: Vec<String> = Vec::new();
    let mut total_count: usize = 0;
    let mut matched_files: usize = 0;
    // Files are searched on several threads but taken in path order, and the
    // search stops once the files before the frontier have filled the cap.
    for hits in search_in_order(&files, &search) {
        if entries.len() >= GREP_SCAN_CAP {
            break;
        }
        if hits.entries.is_empty() {
            continue;
        }
        matched_files += 1;
        total_count += hits.count;
        let room = GREP_SCAN_CAP - entries.len();
        entries.extend(hits.entries.into_iter().take(room));
    }

    let offset = input.get("offset").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
    let head_limit = input
        .get("head_limit")
        .and_then(|v| v.as_u64())
        .map(|v| v.max(1) as usize)
        .unwrap_or(200);
    let total_entries = entries.len();
    let capped = total_entries >= GREP_SCAN_CAP;
    if total_entries == 0 {
        return ToolOutcome::ok(format!("No matches found under {}.{}", rel_display(&ctx.cwd, &base), left_out_note(&left_out)));
    }
    if offset >= total_entries {
        return ToolOutcome::ok(format!(
            "No entries at offset {offset}: {} matching entries exist. Use an offset below {total_entries}.",
            thousands(total_entries)
        ));
    }
    let unit = match mode {
        "content" => "matching lines",
        _ => "files",
    };
    let budget = output_budget(ctx, 40_000);
    let wanted_end = (offset + head_limit).min(total_entries);
    let mut out = String::new();
    let mut end = offset;
    for entry in &entries[offset..wanted_end] {
        if end > offset && out.len() + entry.len() + 1 > budget {
            break;
        }
        out.push_str(entry);
        out.push('\n');
        end += 1;
    }
    let mut out = out.trim_end().to_string();
    if mode == "count" {
        out.push_str(&format!(
            "\n\nTotal matches: {total_count}{} across {matched_files} files",
            if capped { "+" } else { "" }
        ));
    }
    if end < total_entries || capped {
        out.push_str(&format!(
            "\n\n[Meccha: showing {unit} {}–{} of {}{}; ",
            thousands(offset + 1),
            thousands(end),
            thousands(total_entries),
            if capped { "+, the search stopped there" } else { "" }
        ));
        if end < total_entries {
            out.push_str(&format!("use offset={end} for the next page, or narrow it with path, glob or type]"));
        } else {
            out.push_str("narrow it with path, glob or type to see the rest]");
        }
    }
    out.push_str(left_out_note(&left_out));
    ToolOutcome::ok(out)
}

/// True when an inline flag group in `pattern` turns a flag off, as in
/// `(?-m)` or `(?i-m:…)`.
fn turns_a_flag_off(pattern: &str) -> bool {
    pattern.match_indices("(?").any(|(at, _)| {
        pattern[at + 2..].chars().take_while(|c| *c != ')' && *c != ':').any(|c| c == '-')
    })
}

/// What Grep looks for in each file.
struct GrepSearch<'a> {
    regex: &'a regex::Regex,
    mode: &'a str,
    multiline: bool,
    show_numbers: bool,
    cwd: &'a Path,
}

/// One file's contribution to a Grep result: its entries (the file, its
/// count, or its matching lines) and how many matches they stand for.
#[derive(Default)]
struct FileHits {
    entries: Vec<String>,
    count: usize,
}

impl GrepSearch<'_> {
    fn search(&self, path: &Path) -> FileHits {
        let mut hits = FileHits::default();
        let Ok(metadata) = fs::metadata(path) else { return hits };
        if metadata.len() > 8 * 1024 * 1024 {
            return hits;
        }
        let Ok(bytes) = fs::read(path) else { return hits };
        if looks_binary(&bytes) {
            return hits;
        }
        let text = String::from_utf8_lossy(&bytes);
        if self.mode == "files_with_matches" {
            if self.regex.is_match(&text) {
                hits.entries.push(rel_display(self.cwd, path));
            }
            return hits;
        }
        // Most files do not match at all: one scan of the whole text says so
        // before any line is matched on its own. That holds whenever a line
        // that matches alone also matches inside the text; it does not for
        // `\A`/`\z` or `^`/`$` with multi-line mode turned off inline (each
        // line's start and end when lines are matched one by one) or for `$`
        // before a CRLF line ending, so those go line by line.
        let pattern = self.regex.as_str();
        let line_local = pattern.contains("\\A")
            || pattern.contains("\\z")
            || turns_a_flag_off(pattern)
            || (pattern.contains('$') && text.contains('\r'));
        if !self.multiline && !line_local && !self.regex.is_match(&text) {
            return hits;
        }
        let display = rel_display(self.cwd, path);
        match self.mode {
            "count" => {
                let count = if self.multiline {
                    self.regex.find_iter(&text).count()
                } else {
                    text.lines().filter(|line| self.regex.is_match(line)).count()
                };
                if count > 0 {
                    hits.count = count;
                    hits.entries.push(format!("{display}:{count}"));
                }
            }
            _ => {
                if self.multiline {
                    for m in self.regex.find_iter(&text) {
                        let line_no = text[..m.start()].bytes().filter(|b| *b == b'\n').count() + 1;
                        let matched = m.as_str().replace('\n', "\\n");
                        let (matched, _) = clip_line(&matched, MAX_GREP_LINE_CHARS);
                        hits.entries.push(if self.show_numbers {
                            format!("{display}:{line_no}: {matched}")
                        } else {
                            format!("{display}: {matched}")
                        });
                        if hits.entries.len() >= GREP_SCAN_CAP {
                            break;
                        }
                    }
                } else {
                    for (i, line) in text.lines().enumerate() {
                        if self.regex.is_match(line) {
                            let (line, _) = clip_line(line, MAX_GREP_LINE_CHARS);
                            hits.entries.push(if self.show_numbers {
                                format!("{display}:{}: {line}", i + 1)
                            } else {
                                format!("{display}: {line}")
                            });
                            if hits.entries.len() >= GREP_SCAN_CAP {
                                break;
                            }
                        }
                    }
                }
                hits.count = hits.entries.len();
            }
        }
        hits
    }
}

/// Search `files` on several threads and return their hits in file order.
/// Files after the point where the hits in order fill [`GREP_SCAN_CAP`]
/// entries are not searched (the result would drop them anyway).
fn search_in_order(files: &[PathBuf], search: &GrepSearch) -> Vec<FileHits> {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    struct Ordered {
        slots: Vec<Option<FileHits>>,
        /// Files `0..frontier` are searched; they hold `entries` entries.
        frontier: usize,
        entries: usize,
    }
    let next = AtomicUsize::new(0);
    let done = AtomicBool::new(false);
    let ordered = std::sync::Mutex::new(Ordered { slots: (0..files.len()).map(|_| None).collect(), frontier: 0, entries: 0 });
    let worker = || loop {
        if done.load(Ordering::Relaxed) {
            return;
        }
        let index = next.fetch_add(1, Ordering::Relaxed);
        let Some(path) = files.get(index) else { return };
        let hits = search.search(path);
        let mut ordered = ordered.lock().unwrap();
        ordered.slots[index] = Some(hits);
        while let Some(Some(hits)) = ordered.slots.get(ordered.frontier) {
            let found = hits.entries.len();
            ordered.entries += found;
            ordered.frontier += 1;
        }
        if ordered.entries >= GREP_SCAN_CAP {
            done.store(true, Ordering::Relaxed);
        }
    };
    let threads = search_threads().min(files.len().max(1));
    std::thread::scope(|scope| {
        for _ in 1..threads {
            scope.spawn(worker);
        }
        worker();
    });
    let ordered = ordered.into_inner().unwrap();
    ordered.slots.into_iter().take(ordered.frontier).map(|slot| slot.unwrap_or_default()).collect()
}

fn source_lines(source: &str) -> Vec<String> {
    if source.is_empty() {
        return Vec::new();
    }
    let mut lines: Vec<String> = source.split_inclusive('\n').map(str::to_string).collect();
    if let Some(last) = lines.last_mut() {
        if last.ends_with('\n') {
            lines.push(String::new());
        }
    }
    lines
}

/// Write a changed notebook, with a checkpoint of what it was before.
fn save_notebook(ctx: &ToolContext, path: &PathBuf, notebook: &Value) -> Result<(), ToolOutcome> {
    checkpoint_file(ctx, path).map_err(|err| ToolOutcome::err(format!("Cannot checkpoint notebook: {err}")))?;
    let text = serde_json::to_string_pretty(notebook).unwrap_or_default() + "\n";
    fs::write(path, text).map_err(|err| ToolOutcome::err(format!("Cannot write notebook: {err}")))?;
    ctx.state.mark_edited(path);
    Ok(())
}

pub fn notebook_edit(ctx: &ToolContext, input: &Value) -> ToolOutcome {
    let path = match path_arg(ctx, input, "notebook_path") {
        Ok(p) => p,
        Err(outcome) => return outcome,
    };
    if !path.is_file() {
        return ToolOutcome::err(format!("Notebook not found: {}", path.display()));
    }
    let raw = match fs::read_to_string(&path) {
        Ok(s) => s,
        Err(err) => return ToolOutcome::err(format!("Cannot read notebook: {err}")),
    };
    let mut notebook: Value = match serde_json::from_str(&raw) {
        Ok(v) => v,
        Err(err) => return ToolOutcome::err(format!("Invalid notebook JSON: {err}")),
    };
    let Some(cells_value) = notebook.get_mut("cells") else {
        return ToolOutcome::err("Notebook has no 'cells' array.");
    };
    let Some(cells) = cells_value.as_array_mut() else {
        return ToolOutcome::err("Notebook 'cells' is not an array.");
    };
    let edit_mode = input
        .get("edit_mode")
        .and_then(|v| v.as_str())
        .unwrap_or("replace");
    let cell_id = input.get("cell_id").and_then(|v| v.as_str());
    let cell_number = input.get("cell_number").and_then(|v| v.as_u64()).map(|v| v as usize);
    let found_index = if let Some(id) = cell_id {
        cells
            .iter()
            .position(|cell| cell.get("id").and_then(|v| v.as_str()) == Some(id))
    } else if let Some(n) = cell_number {
        if n < cells.len() {
            Some(n)
        } else {
            None
        }
    } else {
        None
    };

    let new_source = input.get("new_source").and_then(|v| v.as_str());
    let requested_type = input.get("cell_type").and_then(|v| v.as_str()).unwrap_or("code");
    match edit_mode {
        "delete" => {
            let Some(index) = found_index else {
                return ToolOutcome::err("Cell not found for delete. Provide a valid cell_id or cell_number.");
            };
            cells.remove(index);
            if let Err(outcome) = save_notebook(ctx, &path, &notebook) {
                return outcome;
            }
            ToolOutcome::ok(format!("Deleted cell {index} from {}.", rel_display(&ctx.cwd, &path)))
        }
        "insert" => {
            let Some(source) = new_source else {
                return ToolOutcome::err("NotebookEdit insert requires 'new_source'.");
            };
            let mut cell = json!({
                "cell_type": requested_type,
                "id": format!("meccha-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]),
                "metadata": {},
                "source": source_lines(source),
            });
            if requested_type == "code" {
                cell["execution_count"] = Value::Null;
                cell["outputs"] = json!([]);
            }
            let insert_at = if cell_id.is_some() || cell_number.is_some() {
                match found_index {
                    Some(index) => (index + 1).min(cells.len()),
                    None => cell_number.unwrap_or(cells.len()).min(cells.len()),
                }
            } else {
                cells.len()
            };
            cells.insert(insert_at, cell);
            if let Err(outcome) = save_notebook(ctx, &path, &notebook) {
                return outcome;
            }
            ToolOutcome::ok(format!(
                "Inserted {} cell at index {insert_at} in {}.",
                requested_type,
                rel_display(&ctx.cwd, &path)
            ))
        }
        "replace" => {
            let Some(index) = found_index else {
                return ToolOutcome::err(
                    "Cell not found for replace. Provide a valid cell_id or cell_number.",
                );
            };
            let Some(source) = new_source else {
                return ToolOutcome::err("NotebookEdit replace requires 'new_source'.");
            };
            if let Some(cell) = cells.get_mut(index) {
                if let Some(object) = cell.as_object_mut() {
                    if input.get("cell_type").is_some() {
                        object.insert("cell_type".to_string(), json!(requested_type));
                    }
                    object.insert("source".to_string(), json!(source_lines(source)));
                    if object.get("cell_type").and_then(|v| v.as_str()) == Some("code") {
                        object.entry("outputs".to_string()).or_insert_with(|| json!([]));
                        object
                            .entry("execution_count".to_string())
                            .or_insert(Value::Null);
                    } else {
                        object.remove("outputs");
                        object.remove("execution_count");
                    }
                }
            }
            if let Err(outcome) = save_notebook(ctx, &path, &notebook) {
                return outcome;
            }
            ToolOutcome::ok(format!(
                "Replaced cell {index} in {}.",
                rel_display(&ctx.cwd, &path)
            ))
        }
        other => ToolOutcome::err(format!(
            "Invalid edit_mode '{other}' (use replace, insert, or delete)."
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::tests::test_context;
    use serde_json::json;

    /// A valid PNG header (signature + IHDR) for a `w`x`h` image.
    fn png_header(w: u32, h: u32) -> Vec<u8> {
        let mut bytes = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
        bytes.extend(w.to_be_bytes());
        bytes.extend(h.to_be_bytes());
        bytes.extend([8, 2, 0, 0, 0, 0, 0, 0, 0]);
        bytes
    }

    #[test]
    fn image_headers_give_type_and_size() {
        assert_eq!(image_info(&png_header(3840, 2160)), Some(("image/png", 3840, 2160)));
        assert_eq!(image_info(b"GIF89a\x40\x01\xf0\x00rest"), Some(("image/gif", 320, 240)));
        // JPEG: SOI, an APP0 segment, then SOF0 with height 600, width 800.
        let jpeg = [
            0xff, 0xd8, 0xff, 0xe0, 0x00, 0x04, 0x00, 0x00, 0xff, 0xc0, 0x00, 0x11, 0x08, 0x02, 0x58, 0x03, 0x20, 0x03, 0x01,
        ];
        assert_eq!(image_info(&jpeg), Some(("image/jpeg", 800, 600)));
        let mut webp = b"RIFF\0\0\0\0WEBPVP8X\x0a\0\0\0\0\0\0\0".to_vec();
        webp.extend([0x7f, 0x07, 0x00, 0x37, 0x04, 0x00]); // 1920 x 1080, minus one
        assert_eq!(image_info(&webp), Some(("image/webp", 1920, 1080)));
        assert_eq!(image_info(b"plain text"), None);
        assert_eq!(base64(b"Man"), "TWFu");
        assert_eq!(base64(b"Ma"), "TWE=");
        assert_eq!(base64(b"M"), "TQ==");
    }

    #[tokio::test]
    async fn read_shows_an_image_and_explains_one_too_large_to_show() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("small.png"), png_header(640, 480)).unwrap();
        std::fs::write(dir.path().join("render.png"), png_header(3840, 2160)).unwrap();
        let ctx = test_context(dir.path());
        let small = crate::tools::execute_tool(&ctx, "Read", &json!({"file_path": "small.png"})).await;
        assert!(!small.is_error);
        assert_eq!(image_read_summary(&small.output).as_deref(), Some("Viewed image (640x480)"));
        match small.image {
            Some(crate::provider::Block::Image { media_type, source, width, .. }) => {
                assert_eq!((media_type.as_str(), source.as_str(), width), ("image/png", "small.png", 640));
            }
            other => panic!("expected an image, got {other:?}"),
        }
        let big = crate::tools::execute_tool(&ctx, "Read", &json!({"file_path": "render.png"})).await;
        assert!(big.image.is_none());
        assert!(big.output.contains("downscaled copy"), "{}", big.output);
        assert_eq!(image_read_summary(&big.output).as_deref(), Some("Image too large to view (3840x2160)"));
        assert_eq!(image_read_summary("     1\tImage of a cat"), None);
    }

    #[tokio::test]
    async fn a_large_window_sees_as_much_of_a_file_as_was_asked_for() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("wide.txt"), (1..=3000).map(|i| format!("{i:04} {}\n", "w".repeat(100))).collect::<String>()).unwrap();
        let mut ctx = crate::tools::tests::test_context(dir.path());
        ctx.runtime = crate::tools::tests::test_runtime(dir.path(), "http://127.0.0.1:9", 1_000_000, 5);
        let usual = crate::tools::execute_tool(&ctx, "Read", &json!({"file_path": "wide.txt"})).await;
        assert!(usual.output.len() < 220_000 && usual.output.contains("a `limit` shows more at once"), "{}", usual.output.len());
        let asked = crate::tools::execute_tool(&ctx, "Read", &json!({"file_path": "wide.txt", "limit": 3000})).await;
        assert!(asked.output.contains("  3000\t3000 www") && !asked.output.contains("[showing"), "{}", asked.output.len());
        // And the agent leaves it whole.
        assert!(asked.output.len() < ctx.runtime.asked_output_limit());
    }

    #[tokio::test]
    async fn any_part_of_a_file_of_any_size_can_be_read() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = crate::tools::tests::test_context(dir.path());
        let mut text = String::new();
        let mut n = 0;
        while text.len() as u64 <= MAX_READ_BYTES {
            n += 1;
            text.push_str(&format!("{n} {}\n", "m".repeat(90)));
        }
        text.push_str("the end, without a line break");
        std::fs::write(dir.path().join("big.log"), &text).unwrap();
        let read = |input: Value| {
            let ctx = ctx.clone();
            async move { crate::tools::execute_tool(&ctx, "Read", &input).await }
        };
        let middle = read(json!({"file_path": "big.log", "offset": 200_000, "limit": 2})).await;
        assert!(!middle.is_error && middle.output.starts_with("200000\t200000 mmm"), "{}", middle.output);
        assert!(middle.output.contains("200001\t200001 mmm") && !middle.output.contains("200002\t"), "{}", middle.output);
        assert!(middle.output.contains(&format!("showing lines 200,000–200,001 of {}", thousands(n + 1))), "{}", middle.output);
        let last = read(json!({"file_path": "big.log", "offset": n + 1})).await;
        assert!(last.output.trim().ends_with("the end, without a line break"), "{}", last.output);
        let past = read(json!({"file_path": "big.log", "offset": n + 2})).await;
        assert!(past.is_error && past.output.contains("past the end"), "{}", past.output);
        assert!(read(json!({"file_path": "big.log"})).await.output.trim_start().starts_with("1\t1 mmm"));
    }

    #[tokio::test]
    async fn cut_off_reads_and_searches_say_what_was_shown_and_how_to_get_more() {
        use crate::tools::execute_tool;
        let dir = tempfile::tempdir().unwrap();
        let ctx = test_context(dir.path());
        let file = dir.path().join("big.txt");
        std::fs::write(&file, (1..=2310).map(|i| format!("row {i}\n")).collect::<String>()).unwrap();
        let path = file.display().to_string();
        let read = execute_tool(&ctx, "Read", &json!({"file_path": path, "limit": 400})).await;
        assert!(read.output.ends_with("[Meccha: showing lines 1–400 of 2,310; use offset=401 to continue]"), "{}", read.output);
        let next = execute_tool(&ctx, "Read", &json!({"file_path": path, "offset": 401, "limit": 400})).await;
        assert!(next.output.starts_with("   401\trow 401\n"), "{}", &next.output[..40]);
        let tail = execute_tool(&ctx, "Read", &json!({"file_path": path, "offset": 2300})).await;
        assert!(!tail.output.contains("[Meccha: showing"), "the end needs no footer");
        // Over the output budget: whole lines only, and the exact offset to go on.
        let wide = dir.path().join("wide.txt");
        std::fs::write(&wide, (1..=2000).map(|i| format!("{i:04} {}\n", "w".repeat(100))).collect::<String>()).unwrap();
        let budgeted = execute_tool(&ctx, "Read", &json!({"file_path": wide.display().to_string()})).await;
        let footer = budgeted.output.lines().last().unwrap();
        assert!(footer.starts_with("[Meccha: showing lines 1–") && footer.contains("of 2,000, the most one call returns; use offset="), "{footer}");
        let shown = budgeted.output.lines().filter(|l| l.contains('\t')).count();
        assert!(footer.ends_with(&format!("use offset={} to continue]", shown + 1)), "{footer}");
        assert!(budgeted.output.len() < crate::compaction::inline_output_limit(ctx.runtime.context_window));
        // A very long line is cut and the note says how to see it.
        let long = dir.path().join("long.txt");
        std::fs::write(&long, format!("short\n{}\n", "z".repeat(5_000))).unwrap();
        let cut = execute_tool(&ctx, "Read", &json!({"file_path": long.display().to_string()})).await;
        assert!(cut.output.contains("… [line cut: 2,000 of 5,000 chars shown]"), "{}", cut.output);
        assert!(cut.output.contains("1 line longer than 2,000 characters cut; see one in full with Grep"), "{}", cut.output);
        // Past the end: the valid range.
        let past = execute_tool(&ctx, "Read", &json!({"file_path": path, "offset": 5000})).await;
        assert!(past.is_error && past.output.contains("Use an offset from 1 to 2310; offset=2211 shows the last 100 lines"), "{}", past.output);

        // Grep pages with offset and names the next one.
        let grep = execute_tool(&ctx, "Grep", &json!({"pattern": "row", "output_mode": "content", "head_limit": 50})).await;
        assert!(grep.output.ends_with("[Meccha: showing matching lines 1–50 of 2,310; use offset=50 for the next page, or narrow it with path, glob or type]"), "{}", grep.output);
        let page = execute_tool(&ctx, "Grep", &json!({"pattern": "^row", "output_mode": "content", "head_limit": 50, "offset": 50})).await;
        assert!(page.output.starts_with("big.txt:51: row 51"), "{}", &page.output[..60]);

        // Glob pages the same way.
        for i in 0..620 {
            std::fs::write(dir.path().join(format!("f{i:03}.log")), "").unwrap();
        }
        let glob = execute_tool(&ctx, "Glob", &json!({"pattern": "*.log"})).await;
        assert!(glob.output.ends_with("[Meccha: showing paths 1–500 of 620 (sorted); use offset=500 for the next page, or narrow the pattern or path]"), "{}", &glob.output[glob.output.len() - 200..]);
        let rest = execute_tool(&ctx, "Glob", &json!({"pattern": "*.log", "offset": 500})).await;
        assert!(rest.output.starts_with("f500.log") && rest.output.ends_with("f619.log"), "{}", rest.output);
    }

    #[tokio::test]
    async fn tool_errors_name_the_fix() {
        use crate::tools::execute_tool;
        let dir = tempfile::tempdir().unwrap();
        let ctx = test_context(dir.path());
        std::fs::create_dir(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src/Main.rs"), "fn main() {\n        let x = 1;\n}\n").unwrap();
        let typo = execute_tool(&ctx, "Read", &json!({"file_path": "src/main.rs"})).await;
        // Where capitals do not matter, that name is the file.
        let any_case = dir.path().join("src/main.rs").exists();
        assert!(any_case || typo.is_error && typo.output.contains("Similar names in that directory: src/Main.rs"), "{}", typo.output);
        let gone = execute_tool(&ctx, "Read", &json!({"file_path": "lib/deep/x.rs"})).await;
        assert!(gone.output.contains("(directory lib does not exist)") && gone.output.contains("Glob(pattern=\"**/x.rs\")"), "{}", gone.output);
        let dir_read = execute_tool(&ctx, "Read", &json!({"file_path": "src"})).await;
        assert!(dir_read.output.contains("Glob(pattern=\"*\""), "{}", dir_read.output);
        // An Edit whose text differs only in indentation is applied there
        // (code.whitespaceTolerantEdit); with that off the error says where.
        let edit_input = json!({"file_path": "src/Main.rs", "old_string": "fn main() {\n    let x = 1;", "new_string": "y"});
        let edit = execute_tool(&ctx, "Edit", &edit_input).await;
        assert!(edit.output.contains("applied to the whitespace-equivalent lines 1–2"), "{}", edit.output);
        std::fs::write(dir.path().join("src/Main.rs"), "fn main() {\n        let x = 1;\n}\n").unwrap();
        let mut strict = test_context(dir.path());
        std::sync::Arc::get_mut(&mut strict.runtime).unwrap().loaded.settings.code = serde_json::from_value(json!({"whitespaceTolerantEdit": false})).unwrap();
        let edit = execute_tool(&strict, "Edit", &edit_input).await;
        assert!(edit.output.contains("different whitespace or indentation is at lines 1–2"), "{}", edit.output);
        let regex = execute_tool(&ctx, "Grep", &json!({"pattern": "fn main("})).await;
        assert!(regex.is_error && regex.output.contains("Escape special characters"), "{}", regex.output);
        let kind = execute_tool(&ctx, "Grep", &json!({"pattern": "x", "type": "rustlang"})).await;
        assert!(kind.output.contains("Use one of rust"), "{}", kind.output);
    }

    /// What a command showed needs no Read before it is written anew, and
    /// what was not seen comes with the refusal.
    #[tokio::test]
    async fn a_file_shown_by_a_command_may_be_written_over_and_an_unseen_one_is_shown() {
        use crate::tools::execute_tool;
        let dir = tempfile::tempdir().unwrap();
        let ctx = test_context(dir.path());
        std::fs::create_dir(dir.path().join("src")).unwrap();
        let old = |name: &str| format!("export const {name} = (a, b) => a + b; // the {name} of both\n");
        for name in ["one", "two", "three"] {
            std::fs::write(dir.path().join(format!("src/{name}.js")), old(name)).unwrap();
        }
        let write = |file: &str| json!({"file_path": file, "content": "export const it = 1;\n"});
        execute_tool(&ctx, "Bash", &json!({"command": "for f in src/one.js src/two.js; do echo \"== $f\"; cat $f; done"})).await;
        let seen = execute_tool(&ctx, "Write", &write("src/one.js")).await;
        assert!(!seen.is_error && seen.output.starts_with("Overwrote src/one.js"), "{}", seen.output);
        // Somebody changed it since it was shown.
        std::fs::write(dir.path().join("src/two.js"), old("two") + "// and more\n").unwrap();
        for (file, holds) in [("src/two.js", "// and more"), ("src/three.js", "the three of both")] {
            let refused = execute_tool(&ctx, "Write", &write(file)).await;
            assert!(refused.is_error && refused.output.contains(holds), "{}", refused.output);
            assert!(std::fs::read_to_string(dir.path().join(file)).unwrap().contains(holds), "nothing was written");
            let again = execute_tool(&ctx, "Write", &write(file)).await;
            assert!(!again.is_error, "{}", again.output);
        }
        // A word that stands everywhere is no sign that the file was seen.
        std::fs::write(dir.path().join("count.txt"), "1\n").unwrap();
        assert!(execute_tool(&ctx, "Write", &json!({"file_path": "count.txt", "content": "2\n"})).await.is_error);
    }

    #[tokio::test]
    async fn memory_writes_are_stamped_capped_guarded_and_reads_counted() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("lib.rs"), "pub fn x() {}\n").unwrap();
        let ctx = test_context(dir.path());
        let run = |name: &'static str, input: Value| {
            let ctx = ctx.clone();
            async move { crate::tools::execute_tool(&ctx, name, &input).await }
        };
        let note = ".meccha/memory/notes/lib.md";
        let out = run("Write", json!({"file_path": note, "content": "---\nsources: [lib.rs]\n---\n# Lib\nx() is the entry point\n"})).await;
        assert!(!out.is_error && out.output.contains("stamped the frontmatter"), "{}", out.output);
        let text = std::fs::read_to_string(dir.path().join(note)).unwrap();
        assert!(text.contains("updated: ") && text.contains("sources: [lib.rs@") && text.contains("trust: trusted"), "{text}");
        // An Edit keeps the stamp; web content in context makes it untrusted.
        ctx.state.memory.taint();
        let edit = run("Edit", json!({"file_path": note, "old_string": "entry point", "new_string": "public entry point"})).await;
        assert!(!edit.is_error, "{}", edit.output);
        assert!(std::fs::read_to_string(dir.path().join(note)).unwrap().contains("trust: untrusted"));
        // INDEX.md over the cap is refused.
        let index = ".meccha/memory/INDEX.md";
        let big = "- an index line that is long enough\n".repeat(200);
        let refused = run("Write", json!({"file_path": index, "content": big})).await;
        assert!(refused.is_error && refused.output.contains("cap is 120 lines"), "{}", refused.output);
        assert!(!dir.path().join(index).exists());
        // Episode files are harness-only.
        let ep = run("Write", json!({"file_path": ".meccha/memory/episodes/2026-12/x.jsonl", "content": "{}"})).await;
        assert!(ep.is_error);
        // Reading a note records a use for activation ranking.
        let read = run("Read", json!({"file_path": note})).await;
        assert!(!read.is_error);
        let usage = crate::memory::usage::load(&dir.path().join(".meccha/memory"));
        assert_eq!(usage.get("notes/lib.md").map(|r| r.len()), Some(1));
        // Edits were logged as episodes.
        let events = crate::memory::episodes::read_all(&dir.path().join(".meccha/memory"));
        assert!(events.iter().any(|e| e.kind == "edit" && e.text.contains("notes/lib.md")), "{events:?}");
    }

    /// Files are searched in parallel; what comes back is what a search in
    /// path order finds, with the same counts and the same cut.
    #[tokio::test]
    async fn parallel_search_reads_as_a_search_in_path_order() {
        use crate::tools::execute_tool;
        let dir = tempfile::tempdir().unwrap();
        let mut expected = Vec::new();
        for d in 0..12 {
            let sub = dir.path().join(format!("d{d:02}"));
            std::fs::create_dir_all(&sub).unwrap();
            for f in 0..25 {
                let name = format!("d{d:02}/f{f:02}.txt");
                let hits = (d * 25 + f) % 3;
                let body: String = (0..4).map(|i| if i < hits { format!("needle {i}\r\n") } else { "hay\r\n".to_string() }).collect();
                std::fs::write(dir.path().join(&name), format!("hay\r\n{body}")).unwrap();
                for i in 0..hits {
                    expected.push(format!("{name}:{}: needle {i}", i + 2));
                }
            }
        }
        let ctx = test_context(dir.path());
        let content = execute_tool(&ctx, "Grep", &json!({"pattern": "needle", "output_mode": "content", "head_limit": 5000})).await;
        let lines: Vec<&str> = content.output.lines().filter(|l| l.contains(": needle")).collect();
        assert_eq!(lines, expected.iter().map(String::as_str).collect::<Vec<_>>());
        // `$` before a CRLF line ending still matches (the line is trimmed).
        let anchored = execute_tool(&ctx, "Grep", &json!({"pattern": "needle 1$", "output_mode": "count"})).await;
        let counted: usize = anchored.output.lines().filter_map(|l| l.rsplit(':').next()?.trim().parse::<usize>().ok()).sum();
        assert_eq!(counted, expected.iter().filter(|l| l.ends_with("needle 1")).count(), "{}", anchored.output);
        let first = execute_tool(&ctx, "Grep", &json!({"pattern": "needle", "output_mode": "content", "head_limit": 7})).await;
        assert!(first.output.starts_with(&expected[..7].join("\n")), "{}", first.output);
        let files = execute_tool(&ctx, "Grep", &json!({"pattern": "needle"})).await;
        let listed: Vec<&str> = files.output.lines().filter(|l| l.ends_with(".txt")).collect();
        let mut with_hits: Vec<String> = expected.iter().map(|l| l.split(':').next().unwrap().to_string()).collect();
        with_hits.dedup();
        assert_eq!(listed.len(), with_hits.len(), "{}", files.output);
        // Globs with a directory part match the path below the search root.
        let glob = execute_tool(&ctx, "Glob", &json!({"pattern": "**/d03/*.txt"})).await;
        assert_eq!(glob.output.lines().filter(|l| l.contains("d03/f")).count(), 25, "{}", glob.output);
        let glob = execute_tool(&ctx, "Glob", &json!({"pattern": "d1*/f0[0-1].txt"})).await;
        assert_eq!(glob.output.lines().filter(|l| l.ends_with(".txt")).count(), 4, "{}", glob.output);
        // A file whose first line does not match still has its later lines
        // found when `^` is turned back to the text's start inline.
        assert!(turns_a_flag_off("(?-m)^needle") && turns_a_flag_off("(?i-m:x)") && !turns_a_flag_off("(?i)a-b"));
        let inline = execute_tool(&ctx, "Grep", &json!({"pattern": "(?-m)^needle", "output_mode": "content", "head_limit": 5000})).await;
        assert_eq!(inline.output.lines().filter(|l| l.contains(": needle")).count(), expected.len(), "{}", inline.output);
        let typed = execute_tool(&ctx, "Grep", &json!({"pattern": "needle", "glob": "**/d00/*.txt", "output_mode": "count"})).await;
        assert!(typed.output.lines().all(|l| !l.contains(".txt") || l.starts_with("d00/")), "{}", typed.output);
    }

    #[tokio::test]
    async fn glob_and_grep_find_files() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src/main.rs"), "fn main() {\n    println!(\"hello\");\n}\n").unwrap();
        std::fs::write(dir.path().join("README.md"), "Hello docs\n").unwrap();
        let ctx = test_context(dir.path());
        let glob = crate::tools::execute_tool(&ctx, "Glob", &json!({"pattern": "**/*.rs"})).await;
        assert!(!glob.is_error);
        assert!(glob.output.contains("src/main.rs"), "{}", glob.output);

        let grep = crate::tools::execute_tool(
            &ctx,
            "Grep",
            &json!({"pattern": "hello", "output_mode": "content"}),
        )
        .await;
        assert!(grep.output.contains("src/main.rs:2"), "{}", grep.output);
        // A leading `!` excludes, as with ripgrep's --glob.
        let excluded = crate::tools::execute_tool(&ctx, "Grep", &json!({"pattern": "(?i)hello", "glob": "!*.rs"})).await;
        assert!(excluded.output.contains("README.md") && !excluded.output.contains("main.rs"), "{}", excluded.output);
        let files = crate::tools::execute_tool(&ctx, "Grep", &json!({"pattern": "HELLO", "-i": true})).await;
        assert!(files.output.contains("README.md"), "{}", files.output);
        let count = crate::tools::execute_tool(
            &ctx,
            "Grep",
            &json!({"pattern": "hello", "output_mode": "count", "path": "src"}),
        )
        .await;
        assert!(count.output.contains("src/main.rs:1"), "{}", count.output);
    }

    #[tokio::test]
    async fn edit_requires_a_unique_exact_match() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "x x\n").unwrap();
        let ctx = test_context(dir.path());
        let denied = crate::tools::execute_tool(
            &ctx,
            "Edit",
            &json!({"file_path": "a.txt", "old_string": "x", "new_string": "y"}),
        )
        .await;
        // Not read with Read (it may have been seen through cat or grep):
        // still guarded by the exact-match check.
        assert!(denied.is_error);
        assert!(denied.output.contains("matched 2 times"), "{}", denied.output);
        let ambiguous = crate::tools::execute_tool(
            &ctx,
            "Edit",
            &json!({"file_path": "a.txt", "old_string": "x", "new_string": "y"}),
        )
        .await;
        assert!(ambiguous.is_error);
        assert!(ambiguous.output.contains("matched 2 times"));
        let replaced = crate::tools::execute_tool(
            &ctx,
            "Edit",
            &json!({"file_path": "a.txt", "old_string": "x", "new_string": "y", "replace_all": true}),
        )
        .await;
        assert!(!replaced.is_error, "{}", replaced.output);
        assert_eq!(std::fs::read_to_string(dir.path().join("a.txt")).unwrap(), "y y\n");
    }

    #[tokio::test]
    async fn multi_edit_is_atomic_and_undoes_as_one_checkpoint() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "alpha\nbeta\ngamma\n").unwrap();
        let ctx = test_context(dir.path());
        crate::tools::execute_tool(&ctx, "Read", &json!({"file_path": "a.txt"})).await;
        let failed = crate::tools::execute_tool(
            &ctx,
            "MultiEdit",
            &json!({"file_path": "a.txt", "edits": [
                {"old_string": "alpha", "new_string": "ALPHA"},
                {"old_string": "missing", "new_string": "x"}
            ]}),
        )
        .await;
        assert!(failed.is_error);
        assert!(failed.output.contains("No changes were written"));
        assert_eq!(std::fs::read_to_string(dir.path().join("a.txt")).unwrap(), "alpha\nbeta\ngamma\n");

        let ok = crate::tools::execute_tool(
            &ctx,
            "MultiEdit",
            &json!({"file_path": "a.txt", "edits": [
                {"old_string": "alpha", "new_string": "ALPHA"},
                {"old_string": "beta", "new_string": "BETA"}
            ]}),
        )
        .await;
        assert!(!ok.is_error, "{}", ok.output);
        assert!(ok.output.contains("Applied 2 edits"));
        assert!(ok.output.contains("+ALPHA"), "{}", ok.output);
        assert_eq!(std::fs::read_to_string(dir.path().join("a.txt")).unwrap(), "ALPHA\nBETA\ngamma\n");

        let undo = crate::tools::undo_last_checkpoint(&ctx, false).unwrap().to_string();
        assert!(undo.contains("Restored"));
        assert_eq!(std::fs::read_to_string(dir.path().join("a.txt")).unwrap(), "alpha\nbeta\ngamma\n");
    }

    #[test]
    fn notebook_cell_replace_and_insert() {
        let dir = tempfile::tempdir().unwrap();
        let nb = json!({"cells": [{"cell_type": "code", "id": "c1", "metadata": {}, "source": ["x = 1\n"], "outputs": [], "execution_count": null}], "metadata": {}, "nbformat": 4, "nbformat_minor": 5});
        std::fs::write(dir.path().join("a.ipynb"), serde_json::to_string_pretty(&nb).unwrap()).unwrap();
        let ctx = test_context(dir.path());
        let out = notebook_edit(&ctx, &json!({"notebook_path": "a.ipynb", "cell_id": "c1", "new_source": "x = 2", "edit_mode": "replace"}));
        assert!(!out.is_error, "{}", out.output);
        let out = notebook_edit(&ctx, &json!({"notebook_path": "a.ipynb", "cell_id": "c1", "new_source": "print(x)", "edit_mode": "insert"}));
        assert!(!out.is_error, "{}", out.output);
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(dir.path().join("a.ipynb")).unwrap()).unwrap();
        assert_eq!(saved["cells"].as_array().unwrap().len(), 2);
        assert_eq!(saved["cells"][0]["source"][0], "x = 2");
    }

    #[tokio::test]
    async fn every_notebook_edit_is_written_and_can_be_undone() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = test_context(dir.path());
        let path = dir.path().join("n.ipynb");
        let cell = |id: &str| json!({"cell_type": "markdown", "id": id, "metadata": {}, "source": [id]});
        fs::write(&path, json!({"cells": [cell("a"), cell("b")], "metadata": {}, "nbformat": 4, "nbformat_minor": 5}).to_string()).unwrap();
        let ids = || -> Vec<String> {
            let v: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
            v["cells"].as_array().unwrap().iter().map(|c| c["source"][0].as_str().unwrap().to_string()).collect()
        };
        assert!(!crate::tools::execute_tool(&ctx, "Read", &json!({"file_path": "n.ipynb"})).await.is_error);
        for (edit, after) in [
            (json!({"notebook_path": "n.ipynb", "edit_mode": "delete", "cell_id": "a"}), vec!["b"]),
            (json!({"notebook_path": "n.ipynb", "edit_mode": "insert", "cell_id": "a", "cell_type": "markdown", "new_source": "new"}), vec!["a", "new", "b"]),
            (json!({"notebook_path": "n.ipynb", "edit_mode": "replace", "cell_id": "b", "new_source": "changed"}), vec!["a", "changed"]),
        ] {
            let out = crate::tools::execute_tool(&ctx, "NotebookEdit", &edit).await;
            assert!(!out.is_error, "{}", out.output);
            assert_eq!(ids(), after, "{edit}");
            crate::tools::undo_last_checkpoint(&ctx, false).unwrap();
            assert_eq!(ids(), ["a", "b"], "undo of {edit}");
        }
    }
}
