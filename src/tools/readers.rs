//! Read for files that are not plain text: PDFs by page, Jupyter notebooks
//! with their outputs, Office and OpenDocument files as text, and image
//! crops, zooms and automatic downscaling.
//!
//! Everything is in-process and dependency-light: a small ZIP reader over
//! `miniz_oxide`, an XML tag scanner, and the PDF reader in
//! `research::pdf`. Poppler's `pdftotext`/`pdftoppm` are used when they are
//! installed (better layout, and scanned pages as images), never required.

use super::{ToolContext, ToolOutcome};
use serde_json::Value;
use std::path::Path;

const MAX_UNZIPPED: usize = 64 * 1024 * 1024;

/// Read-tool parameters this module adds (merged into Read's schema).
pub fn schema_properties() -> Value {
    serde_json::json!({
        "pages": {"type": "string", "description": "PDF pages or presentation slides to read, e.g. \"3\", \"1-5\", \"2,7-9\" (default: all, as far as the output budget allows)."},
        "cells": {"type": "string", "description": "Notebook cells to read, e.g. \"4\" or \"1-10\"; one cell shows its image output."},
        "sheet": {"type": "string", "description": "Spreadsheet sheet to read, by name or 1-based number (default: all)."},
        "region": {"type": "object", "description": "Image crop in pixels of the original image.", "properties": {"x": {"type": "integer"}, "y": {"type": "integer"}, "width": {"type": "integer"}, "height": {"type": "integer"}}},
        "zoom": {"type": "number", "description": "Image scale factor, 0.05 to 8 (0.5 halves, 2 doubles), applied after region."},
        "part": {"type": "string", "description": "3D file: only the parts with this in their name."},
        "from": {"type": "string", "description": "3D file: one large look from this point, \"x, y, z\", or from one point at another, \"x, y, z, x, y, z\"."}
    })
}

/// Read's description, extended with what this module handles.
pub const DESCRIPTION_NOTE: &str = " PDFs come back as text page by page (pages=\"1-5\"; a page without a text layer is shown as an image when poppler is installed). Jupyter notebooks come back as cells with their outputs (cells=\"3-6\"; offset/limit show the raw JSON). Word, PowerPoint, Excel and OpenDocument files come back as text (sheet= picks a sheet; pages= picks slides). Images larger than the limit are downscaled to fit; region={x,y,width,height} crops and zoom scales, to look closer at part of a screenshot.";

fn budget(ctx: &ToolContext) -> usize {
    super::fs_tools::output_budget(ctx, 100_000)
}

fn rel(ctx: &ToolContext, path: &Path) -> String {
    super::fs_tools::rel_display(&ctx.cwd, path)
}

/// Pages/slides/cells selected by a spec like "2,4-6" (1-based, clamped).
pub fn parse_ranges(spec: &str, count: usize) -> Result<Vec<usize>, String> {
    let mut out = Vec::new();
    for part in spec.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let (a, b) = match part.split_once('-') {
            Some((a, b)) => (a.trim(), b.trim()),
            None => (part, part),
        };
        let a: usize = a.parse().map_err(|_| format!("'{part}' is not a page range like 3 or 2-5"))?;
        let b: usize = if b.is_empty() { count } else { b.parse().map_err(|_| format!("'{part}' is not a page range like 3 or 2-5"))? };
        if a == 0 || b < a {
            return Err(format!("'{part}' is not a valid range (numbers start at 1)"));
        }
        if a > count {
            return Err(format!("{a} is past the end (there are {count})"));
        }
        for n in a..=b.min(count) {
            if !out.contains(&n) {
                out.push(n);
            }
        }
    }
    if out.is_empty() {
        return Err("the range is empty".into());
    }
    Ok(out)
}

/// A file this module reads, by content (and extension for ZIP formats).
pub fn read_document(ctx: &ToolContext, path: &Path, bytes: &[u8], input: &Value) -> Option<ToolOutcome> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    if bytes.starts_with(b"%PDF-") {
        return Some(read_pdf(ctx, path, bytes, input));
    }
    if ext == "ipynb" && input.get("offset").is_none() && input.get("limit").is_none() {
        return read_notebook(ctx, path, bytes, input);
    }
    if bytes.starts_with(b"PK\x03\x04") {
        let kind = match ext.as_str() {
            "docx" | "docm" | "dotx" => "docx",
            "pptx" | "pptm" | "ppsx" => "pptx",
            "xlsx" | "xlsm" | "xltx" => "xlsx",
            "odt" | "ods" | "odp" => "odf",
            _ => return None,
        };
        let zip = match Zip::parse(bytes) {
            Ok(z) => z,
            Err(err) => return Some(ToolOutcome::err(format!("{} looks like a {kind} file but its ZIP container cannot be read: {err}", rel(ctx, path)))),
        };
        let out = match kind {
            "docx" => docx(&zip),
            "pptx" => pptx(&zip, input),
            "xlsx" => xlsx(&zip, input),
            _ => odf(&zip),
        };
        return Some(match out {
            Ok(text) => {
                ctx.state.read_files.lock().unwrap().insert(path.to_path_buf());
                ToolOutcome::ok(format!("{} ({kind}, as text):\n{text}", rel(ctx, path)))
            }
            Err(err) => ToolOutcome::err(format!("Cannot read {}: {err}", rel(ctx, path))),
        });
    }
    None
}

// ───────────────────────────── PDF ─────────────────────────────

fn pdftotext(path: &Path, page: usize) -> Option<String> {
    let exe = super::sandbox::which("pdftotext")?;
    let out = std::process::Command::new(exe).args(["-layout", "-q", "-f", &page.to_string(), "-l", &page.to_string()]).arg(path).arg("-").output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim_end().to_string()).filter(|text| !text.is_empty())
}

fn pdf_page_count(path: &Path) -> Option<usize> {
    let exe = super::sandbox::which("pdfinfo")?;
    let out = std::process::Command::new(exe).arg(path).output().ok()?;
    String::from_utf8_lossy(&out.stdout).lines().find_map(|l| l.strip_prefix("Pages:").and_then(|n| n.trim().parse().ok()))
}

fn render_page(path: &Path, page: usize) -> Option<Vec<u8>> {
    let exe = super::sandbox::which("pdftoppm")?;
    let out = std::process::Command::new(exe).args(["-png", "-r", "110", "-f", &page.to_string(), "-l", &page.to_string(), "-singlefile"]).arg(path).arg("-").output().ok()?;
    (out.status.success() && out.stdout.starts_with(b"\x89PNG")).then_some(out.stdout)
}

/// What a cell printed: all of it when the cell is read alone, else the
/// start and the end, and how to see the rest.
fn cell_output(text: &str, cell: usize, alone: bool) -> String {
    if alone || text.chars().count() <= 4_000 {
        return text.to_string();
    }
    format!("{}\n[cells=\"{cell}\" alone shows all of it]", super::truncate_text(text, 4_000))
}

fn read_pdf(ctx: &ToolContext, path: &Path, bytes: &[u8], input: &Value) -> ToolOutcome {
    let shown = rel(ctx, path);
    let poppler = super::sandbox::which("pdftotext").is_some();
    let own = crate::research::pdf::page_texts(bytes);
    let count = pdf_page_count(path).or_else(|| own.as_ref().map(|p| p.len()));
    let Some(count) = count else {
        return match crate::research::pdf::extract_text(bytes) {
            Some(text) => ToolOutcome::ok(format!("PDF {shown} (page boundaries not found; whole text):\n{}", text)),
            None => ToolOutcome::err(format!("No text could be read from PDF {shown}. It may be scanned or use custom font encodings; installing Poppler (pdftotext, pdftoppm) lets Read handle it.")),
        };
    };
    let wanted = match input.get("pages").and_then(|v| v.as_str()).filter(|s| !s.trim().is_empty()) {
        Some(spec) => match parse_ranges(spec, count) {
            Ok(p) => p,
            Err(err) => return ToolOutcome::err(format!("pages: {err}. {shown} has {count} page(s).")),
        },
        None => (1..=count).collect(),
    };
    let limit = budget(ctx);
    let mut out = String::new();
    let mut blank: Vec<usize> = Vec::new();
    for (shown_pages, &page) in wanted.iter().enumerate() {
        let text = if poppler { pdftotext(path, page) } else { None }.or_else(|| own.as_ref().and_then(|p| p.get(page - 1).cloned())).unwrap_or_default();
        if text.trim().is_empty() {
            blank.push(page);
        }
        let chunk = format!("\n--- page {page} of {count} ---\n{}\n", if text.trim().is_empty() { "(no text layer on this page)" } else { text.trim_end() });
        if out.len() + chunk.len() > limit && shown_pages > 0 {
            let next = page;
            out.push_str(&format!("\n[Output budget reached after {shown_pages} page(s). Continue with pages=\"{next}-{}\".]", wanted.last().unwrap()));
            break;
        }
        out.push_str(&chunk);
    }
    ctx.state.read_files.lock().unwrap().insert(path.to_path_buf());
    let mut head = format!("PDF {shown}: {count} page(s)");
    if wanted.len() != count {
        head.push_str(&format!(", showing {}", input["pages"].as_str().unwrap_or("")));
    }
    // A single selected page without text: show it as a picture when we can.
    if wanted.len() == 1 && blank.len() == 1 {
        if let Some(png) = render_page(path, wanted[0]) {
            if let Some(outcome) = image_outcome(ctx, path, &png, &format!("{head}. Page {} has no text layer; its image is attached below.", wanted[0]), None, None) {
                return outcome;
            }
        }
        head.push_str(". This page has no text layer (a scan?); install poppler-utils (pdftoppm) to see it as an image");
    } else if !blank.is_empty() && wanted.len() > 1 {
        head.push_str(&format!(". Pages without text: {} (read one alone with pages=N to see it as an image)", blank.iter().map(|p| p.to_string()).collect::<Vec<_>>().join(", ")));
    }
    ToolOutcome::ok(format!("{head}{out}"))
}

// ───────────────────────────── Notebooks ─────────────────────────────

fn joined(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts.iter().filter_map(|p| p.as_str()).collect::<String>(),
        _ => String::new(),
    }
}

fn read_notebook(ctx: &ToolContext, path: &Path, bytes: &[u8], input: &Value) -> Option<ToolOutcome> {
    let nb: Value = serde_json::from_slice(bytes).ok()?;
    let cells = nb.get("cells")?.as_array()?;
    let shown = rel(ctx, path);
    let language = nb.pointer("/metadata/kernelspec/language").or_else(|| nb.pointer("/metadata/language_info/name")).and_then(|v| v.as_str()).unwrap_or("python");
    if cells.is_empty() {
        return Some(ToolOutcome::ok(format!("Notebook {shown} has no cells.")));
    }
    let wanted = match input.get("cells").and_then(|v| v.as_str()).filter(|s| !s.trim().is_empty()) {
        Some(spec) => match parse_ranges(spec, cells.len()) {
            Ok(c) => c,
            Err(err) => return Some(ToolOutcome::err(format!("cells: {err}. {shown} has {} cell(s).", cells.len()))),
        },
        None => (1..=cells.len()).collect(),
    };
    let single = wanted.len() == 1;
    let limit = budget(ctx);
    let mut out = format!("Notebook {shown}: {} cell(s), {language}. (offset/limit show the raw JSON; NotebookEdit edits cells.)\n", cells.len());
    let mut attach: Option<(Vec<u8>, String)> = None;
    for (shown_count, &n) in wanted.iter().enumerate() {
        let cell = &cells[n - 1];
        let kind = cell.get("cell_type").and_then(|v| v.as_str()).unwrap_or("code");
        let id = cell.get("id").and_then(|v| v.as_str()).map(|i| format!(" id={i}")).unwrap_or_default();
        let count = cell.get("execution_count").and_then(|v| v.as_u64()).map(|c| format!(" · In [{c}]")).unwrap_or_default();
        let mut chunk = format!("\n[cell {n} · {kind}{count}{id}]\n{}\n", joined(cell.get("source").unwrap_or(&Value::Null)).trim_end());
        for output in cell.get("outputs").and_then(|v| v.as_array()).into_iter().flatten() {
            let otype = output.get("output_type").and_then(|v| v.as_str()).unwrap_or("");
            match otype {
                "stream" => {
                    let name = output.get("name").and_then(|v| v.as_str()).unwrap_or("stdout");
                    chunk.push_str(&format!("[{name}]\n{}\n", cell_output(joined(output.get("text").unwrap_or(&Value::Null)).trim_end(), n, single)));
                }
                "error" => {
                    let name = output.get("ename").and_then(|v| v.as_str()).unwrap_or("Error");
                    let value = output.get("evalue").and_then(|v| v.as_str()).unwrap_or("");
                    let trace: Vec<String> = output.get("traceback").and_then(|v| v.as_array()).into_iter().flatten().filter_map(|l| l.as_str()).map(super::terminal::clean_log).collect();
                    let tail: Vec<String> = trace.iter().rev().take(12).rev().cloned().collect();
                    chunk.push_str(&format!("[error] {name}: {value}\n{}\n", tail.join("\n")));
                }
                "execute_result" | "display_data" => {
                    let data = output.get("data").cloned().unwrap_or(Value::Null);
                    let image = ["image/png", "image/jpeg"].iter().find_map(|mt| data.get(*mt).map(|d| (mt.to_string(), joined(d))));
                    if let Some((mt, b64)) = image {
                        let raw = decode_base64(&b64);
                        chunk.push_str(&format!("[{mt} output, {} bytes{}]\n", raw.len(), if single { "; attached below" } else { "; read this cell alone (cells=\"N\") to see it" }));
                        if single && attach.is_none() {
                            attach = Some((raw, mt));
                        }
                    }
                    if let Some(text) = data.get("text/plain") {
                        chunk.push_str(&format!("[result]\n{}\n", cell_output(joined(text).trim_end(), n, single)));
                    } else if let Some(html) = data.get("text/html") {
                        chunk.push_str(&format!("[html output, {} chars]\n", joined(html).len()));
                    }
                }
                _ => {}
            }
        }
        if out.len() + chunk.len() > limit && shown_count > 0 {
            out.push_str(&format!("\n[Output budget reached. Continue with cells=\"{n}-{}\".]", wanted.last().unwrap()));
            break;
        }
        out.push_str(&chunk);
    }
    ctx.state.read_files.lock().unwrap().insert(path.to_path_buf());
    if let Some((raw, _)) = attach {
        if let Some(outcome) = image_outcome(ctx, path, &raw, out.trim_end(), None, None) {
            return Some(outcome);
        }
    }
    Some(ToolOutcome::ok(out.trim_end().to_string()))
}

fn decode_base64(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let mut acc = 0u32;
    let mut bits = 0;
    for c in text.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => continue,
        } as u32;
        acc = (acc << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    out
}

// ───────────────────────────── Images ─────────────────────────────

/// An image Read with `region`/`zoom`, or one too large to show as it is:
/// cropped/scaled to fit and attached. `None` leaves it to the plain path.
pub fn view_image(ctx: &ToolContext, path: &Path, bytes: &[u8], (media_type, width, height): (&'static str, u32, u32), input: &Value) -> Option<ToolOutcome> {
    let region = input.get("region").filter(|r| r.is_object());
    let zoom = input.get("zoom").and_then(|z| z.as_f64());
    let too_big = width.max(height) > super::fs_tools::MAX_IMAGE_SIDE || bytes.len() > super::fs_tools::MAX_IMAGE_BYTES;
    if region.is_none() && zoom.is_none() && !too_big {
        return None;
    }
    let kind = media_type.trim_start_matches("image/").to_ascii_uppercase();
    let about = format!("Image {}: {kind}, {width}x{height} pixels, {} bytes", rel(ctx, path), bytes.len());
    match image_outcome(ctx, path, bytes, &about, region, zoom) {
        Some(outcome) => Some(outcome),
        // Too large and undecodable: the plain path explains the size.
        None if region.is_none() && zoom.is_none() => None,
        None => Some(ToolOutcome::err(format!("{about}. It could not be decoded to crop or scale it."))),
    }
}

/// Decode, crop to `region`, scale by `zoom`, fit within the size limits,
/// and attach as PNG (JPEG when PNG is too large).
fn image_outcome(ctx: &ToolContext, path: &Path, bytes: &[u8], about: &str, region: Option<&Value>, zoom: Option<f64>) -> Option<ToolOutcome> {
    let mut img = super::picture::upright(bytes)?;
    let (w0, h0) = (img.width(), img.height());
    let mut notes: Vec<String> = Vec::new();
    if let Some(r) = region {
        let num = |k: &str| r.get(k).and_then(|v| v.as_i64()).unwrap_or(0).max(0) as u32;
        let x = num("x").min(w0.saturating_sub(1));
        let y = num("y").min(h0.saturating_sub(1));
        let w = match num("width") {
            0 => w0 - x,
            w => w.min(w0 - x),
        };
        let h = match num("height") {
            0 => h0 - y,
            h => h.min(h0 - y),
        };
        img = img.crop_imm(x, y, w.max(1), h.max(1));
        notes.push(format!("region x={x} y={y} {}x{}", img.width(), img.height()));
    }
    let max = super::fs_tools::MAX_IMAGE_SIDE as f64;
    let mut scale = zoom.unwrap_or(1.0).clamp(0.05, 8.0);
    let longest = img.width().max(img.height()) as f64;
    if longest * scale > max {
        scale = max / longest;
    }
    // Nothing asked for but the picture: as large as the line carries.
    let whole = region.is_none() && zoom.is_none();
    if (scale - 1.0).abs() > 1e-3 {
        let nw = ((img.width() as f64 * scale).round() as u32).max(1);
        let nh = ((img.height() as f64 * scale).round() as u32).max(1);
        let filter = if scale > 1.0 { image::imageops::FilterType::Nearest } else { image::imageops::FilterType::Triangle };
        img = img.resize_exact(nw, nh, filter);
        notes.push(format!("scaled ×{scale:.3} to {nw}x{nh}"));
    }
    let encode = |img: &image::DynamicImage, format: image::ImageFormat| -> Option<Vec<u8>> {
        let mut buf = std::io::Cursor::new(Vec::new());
        img.write_to(&mut buf, format).ok()?;
        Some(buf.into_inner())
    };
    let (mut data, mut media) = (encode(&img, image::ImageFormat::Png)?, "image/png");
    if data.len() > super::fs_tools::MAX_IMAGE_BYTES {
        let rgb = image::DynamicImage::ImageRgb8(img.to_rgb8());
        data = encode(&rgb, image::ImageFormat::Jpeg)?;
        media = "image/jpeg";
    }
    if data.len() > super::fs_tools::MAX_IMAGE_BYTES {
        return None;
    }
    ctx.state.read_files.lock().unwrap().insert(path.to_path_buf());
    let show = if whole { super::picture::whole } else { super::picture::block };
    let picture = show(&data, media, rel(ctx, path), img.width(), img.height());
    if let crate::provider::Block::Image { width, height, .. } = &picture {
        if *width != img.width() {
            notes = vec![format!("scaled ×{:.3} to {width}x{height}", *width as f64 / w0 as f64)];
        }
    }
    let shown_note = if notes.is_empty() { String::new() } else { format!(" Shown: {} (coordinates above refer to the original; divide shown pixels by the scale to map back).", notes.join(", ")) };
    Some(ToolOutcome {
        output: format!("{about}.{shown_note} {}", super::fs_tools::IMAGE_ATTACHED),
        is_error: false,
        image: Some(picture),
    })
}

// ───────────────────────────── ZIP ─────────────────────────────

/// The entries of a ZIP archive (stored and deflated; no ZIP64).
pub struct Zip<'a> {
    bytes: &'a [u8],
    entries: Vec<(String, u16, usize, usize, usize)>, // name, method, local offset, compressed, uncompressed
}

impl<'a> Zip<'a> {
    pub fn parse(bytes: &'a [u8]) -> Result<Self, String> {
        let le16 = |at: usize| -> Option<usize> { bytes.get(at..at + 2).map(|b| u16::from_le_bytes([b[0], b[1]]) as usize) };
        let le32 = |at: usize| -> Option<usize> { bytes.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize) };
        let search_from = bytes.len().saturating_sub(22 + 65_535);
        let eocd = (search_from..bytes.len().saturating_sub(21)).rev().find(|&i| bytes[i..].starts_with(b"PK\x05\x06")).ok_or("no end-of-archive record")?;
        let count = le16(eocd + 10).ok_or("truncated")?;
        let mut at = le32(eocd + 16).ok_or("truncated")?;
        let mut entries = Vec::new();
        for _ in 0..count {
            if !bytes.get(at..).is_some_and(|b| b.starts_with(b"PK\x01\x02")) {
                return Err("damaged central directory".into());
            }
            let method = le16(at + 10).ok_or("truncated")? as u16;
            let compressed = le32(at + 20).ok_or("truncated")?;
            let size = le32(at + 24).ok_or("truncated")?;
            let name_len = le16(at + 28).ok_or("truncated")?;
            let extra = le16(at + 30).ok_or("truncated")?;
            let comment = le16(at + 32).ok_or("truncated")?;
            let local = le32(at + 42).ok_or("truncated")?;
            let name = String::from_utf8_lossy(bytes.get(at + 46..at + 46 + name_len).ok_or("truncated")?).to_string();
            if compressed == 0xffff_ffff || local == 0xffff_ffff {
                return Err("ZIP64 archives are not supported".into());
            }
            entries.push((name, method, local, compressed, size));
            at += 46 + name_len + extra + comment;
        }
        Ok(Zip { bytes, entries })
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().map(|e| e.0.as_str())
    }

    pub fn read(&self, name: &str) -> Option<Vec<u8>> {
        let (_, method, local, compressed, size) = self.entries.iter().find(|e| e.0 == name)?;
        let b = self.bytes;
        if !b.get(*local..)?.starts_with(b"PK\x03\x04") || *size > MAX_UNZIPPED {
            return None;
        }
        let name_len = u16::from_le_bytes([b[local + 26], b[local + 27]]) as usize;
        let extra = u16::from_le_bytes([b[local + 28], b[local + 29]]) as usize;
        let start = local + 30 + name_len + extra;
        let data = b.get(start..start + compressed)?;
        match method {
            0 => Some(data.to_vec()),
            8 => miniz_oxide::inflate::decompress_to_vec_with_limit(data, MAX_UNZIPPED).ok(),
            _ => None,
        }
    }

    pub fn text(&self, name: &str) -> Option<String> {
        self.read(name).map(|b| String::from_utf8_lossy(&b).to_string())
    }
}

// ───────────────────────────── XML ─────────────────────────────

pub enum Xml<'a> {
    Open(&'a str, &'a str),
    /// A self-closing tag.
    Empty(&'a str, &'a str),
    Close(&'a str),
    Text(String),
}

/// Walk XML: tags (name, raw attributes) and entity-decoded text.
pub fn scan_xml(xml: &str, mut on: impl FnMut(Xml)) {
    let mut rest = xml;
    while !rest.is_empty() {
        match rest.find('<') {
            Some(0) => {
                if rest.starts_with("<!--") {
                    rest = rest.find("-->").map(|i| &rest[i + 3..]).unwrap_or("");
                    continue;
                }
                if rest.starts_with("<![CDATA[") {
                    let end = rest.find("]]>").unwrap_or(rest.len());
                    on(Xml::Text(rest[9..end].to_string()));
                    rest = rest.get(end + 3..).unwrap_or("");
                    continue;
                }
                let Some(end) = rest.find('>') else { break };
                let tag = &rest[1..end];
                rest = &rest[end + 1..];
                if tag.starts_with('?') || tag.starts_with('!') {
                    continue;
                }
                if let Some(name) = tag.strip_prefix('/') {
                    on(Xml::Close(name.trim()));
                    continue;
                }
                let (body, empty) = match tag.strip_suffix('/') {
                    Some(b) => (b, true),
                    None => (tag, false),
                };
                let (name, attrs) = body.split_once(char::is_whitespace).unwrap_or((body, ""));
                on(if empty { Xml::Empty(name, attrs) } else { Xml::Open(name, attrs) });
            }
            Some(i) => {
                on(Xml::Text(unescape(&rest[..i])));
                rest = &rest[i..];
            }
            None => {
                on(Xml::Text(unescape(rest)));
                break;
            }
        }
    }
}

pub fn unescape(text: &str) -> String {
    if !text.contains('&') {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let Some(end) = rest.find(';').filter(|&e| e <= 10) else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let entity = &rest[1..end];
        let ch = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            e if e.starts_with("#x") || e.starts_with("#X") => u32::from_str_radix(&e[2..], 16).ok().and_then(char::from_u32),
            e if e.starts_with('#') => e[1..].parse().ok().and_then(char::from_u32),
            _ => None,
        };
        match ch {
            Some(c) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

pub fn attr<'a>(attrs: &'a str, key: &str) -> Option<&'a str> {
    let mut rest = attrs;
    while let Some(i) = rest.find(key) {
        let before_ok = i == 0 || rest[..i].ends_with(char::is_whitespace);
        let after = rest[i + key.len()..].trim_start();
        if before_ok {
            if let Some(value) = after.strip_prefix('=') {
                let value = value.trim_start();
                let quote = value.chars().next()?;
                if quote == '"' || quote == '\'' {
                    let body = &value[1..];
                    return body.find(quote).map(|e| &body[..e]);
                }
            }
        }
        rest = &rest[i + key.len()..];
    }
    None
}

fn local(name: &str) -> &str {
    name.rsplit(':').next().unwrap_or(name)
}

// ───────────────────────────── Office ─────────────────────────────

/// WordprocessingML (and the paragraphs of DrawingML slides): paragraphs as
/// lines, headings as `#`, table rows as `a | b | c`.
fn word_text(xml: &str) -> String {
    let mut out = String::new();
    let mut para = String::new();
    let mut in_text = false;
    let mut heading: Option<usize> = None;
    let mut row: Vec<String> = Vec::new();
    let mut cell = String::new();
    let mut table_depth = 0usize;
    scan_xml(xml, |ev| match ev {
        Xml::Open(name, _) => match name {
            "w:t" | "a:t" => in_text = true,
            "w:tbl" => table_depth += 1,
            "w:tr" => row.clear(),
            "w:tc" => cell.clear(),
            _ => {}
        },
        Xml::Empty(name, attrs) => match name {
            "w:tab" => para.push('\t'),
            "w:br" | "a:br" | "w:cr" => para.push('\n'),
            "w:pStyle" => {
                if let Some(level) = attr(attrs, "w:val").and_then(|v| v.strip_prefix("Heading").or_else(|| v.strip_prefix("heading"))).and_then(|n| n.trim().parse::<usize>().ok()) {
                    heading = Some(level.clamp(1, 6));
                } else if attr(attrs, "w:val") == Some("Title") {
                    heading = Some(1);
                }
            }
            _ => {}
        },
        Xml::Text(t) if in_text => para.push_str(&t),
        Xml::Text(_) => {}
        Xml::Close(name) => match name {
            "w:t" | "a:t" => in_text = false,
            "w:p" | "a:p" => {
                let line = std::mem::take(&mut para);
                let line = match heading.take() {
                    Some(level) if !line.trim().is_empty() => format!("{} {}", "#".repeat(level), line.trim()),
                    _ => line,
                };
                if table_depth > 0 {
                    if !cell.is_empty() {
                        cell.push(' ');
                    }
                    cell.push_str(line.trim());
                } else {
                    out.push_str(line.trim_end());
                    out.push('\n');
                }
            }
            "w:tc" => row.push(std::mem::take(&mut cell)),
            "w:tr" => {
                out.push_str(&format!("| {} |\n", row.join(" | ")));
                row.clear();
            }
            "w:tbl" => {
                table_depth = table_depth.saturating_sub(1);
                out.push('\n');
            }
            _ => {}
        },
    });
    collapse_blank_lines(&out)
}

fn collapse_blank_lines(text: &str) -> String {
    let mut out = String::new();
    let mut blank = 0;
    for line in text.lines() {
        if line.trim().is_empty() {
            blank += 1;
            if blank > 1 {
                continue;
            }
        } else {
            blank = 0;
        }
        out.push_str(line);
        out.push('\n');
    }
    out.trim().to_string()
}

fn docx(zip: &Zip) -> Result<String, String> {
    let body = zip.text("word/document.xml").ok_or("word/document.xml is missing")?;
    let mut text = word_text(&body);
    let mut notes: Vec<&str> = zip.names().filter(|n| n.starts_with("word/footnotes") && n.ends_with(".xml")).collect();
    notes.sort();
    for name in notes {
        let t = word_text(&zip.text(name).unwrap_or_default());
        if !t.trim().is_empty() {
            text.push_str("\n\n## Footnotes\n");
            text.push_str(&t);
        }
    }
    Ok(text)
}

fn numbered(zip: &Zip, prefix: &str) -> Vec<String> {
    let mut names: Vec<(usize, String)> = zip
        .names()
        .filter(|n| n.starts_with(prefix) && n.ends_with(".xml"))
        .filter_map(|n| n[prefix.len()..n.len() - 4].parse::<usize>().ok().map(|i| (i, n.to_string())))
        .collect();
    names.sort();
    names.into_iter().map(|(_, n)| n).collect()
}

fn pptx(zip: &Zip, input: &Value) -> Result<String, String> {
    let slides = numbered(zip, "ppt/slides/slide");
    if slides.is_empty() {
        return Err("no slides found".into());
    }
    let wanted = match input.get("pages").and_then(|v| v.as_str()).filter(|s| !s.trim().is_empty()) {
        Some(spec) => parse_ranges(spec, slides.len()).map_err(|e| format!("pages: {e}"))?,
        None => (1..=slides.len()).collect(),
    };
    let mut out = format!("{} slide(s)\n", slides.len());
    for n in wanted {
        let text = word_text(&zip.text(&slides[n - 1]).unwrap_or_default());
        out.push_str(&format!("\n--- slide {n} ---\n{}\n", if text.is_empty() { "(no text)" } else { &text }));
        let notes = format!("ppt/notesSlides/notesSlide{n}.xml");
        if let Some(xml) = zip.text(&notes) {
            let t = word_text(&xml);
            let t: Vec<&str> = t.lines().filter(|l| l.trim().parse::<usize>().is_err()).collect();
            let t = t.join("\n");
            if !t.trim().is_empty() {
                out.push_str(&format!("[notes] {}\n", t.trim()));
            }
        }
    }
    Ok(out)
}

/// "C12" → zero-based column 2.
fn column_of(cell_ref: &str) -> usize {
    let mut col = 0usize;
    for c in cell_ref.chars().take_while(|c| c.is_ascii_alphabetic()) {
        col = col * 26 + (c.to_ascii_uppercase() as usize - 'A' as usize + 1);
    }
    col.saturating_sub(1)
}

fn xlsx(zip: &Zip, input: &Value) -> Result<String, String> {
    let shared: Vec<String> = {
        let mut out = Vec::new();
        if let Some(xml) = zip.text("xl/sharedStrings.xml") {
            let mut current = String::new();
            let mut in_t = false;
            let mut in_rph = false;
            scan_xml(&xml, |ev| match ev {
                Xml::Open("si", _) => current.clear(),
                Xml::Open("t", _) => in_t = true,
                Xml::Open("rPh", _) => in_rph = true,
                Xml::Close("rPh") => in_rph = false,
                Xml::Close("t") => in_t = false,
                Xml::Text(t) if in_t && !in_rph => current.push_str(&t),
                Xml::Close("si") => out.push(std::mem::take(&mut current)),
                Xml::Empty("si", _) => out.push(String::new()),
                _ => {}
            });
        }
        out
    };
    // Sheets in workbook order, with their part names.
    let rels = zip.text("xl/_rels/workbook.xml.rels").unwrap_or_default();
    let mut targets = std::collections::HashMap::new();
    scan_xml(&rels, |ev| {
        if let Xml::Empty(name, attrs) | Xml::Open(name, attrs) = ev {
            if local(name) == "Relationship" {
                if let (Some(id), Some(target)) = (attr(attrs, "Id"), attr(attrs, "Target")) {
                    let target = target.trim_start_matches('/');
                    let path = if target.starts_with("xl/") { target.to_string() } else { format!("xl/{target}") };
                    targets.insert(id.to_string(), path);
                }
            }
        }
    });
    let workbook = zip.text("xl/workbook.xml").ok_or("xl/workbook.xml is missing")?;
    let mut sheets: Vec<(String, String)> = Vec::new();
    scan_xml(&workbook, |ev| {
        if let Xml::Empty(name, attrs) | Xml::Open(name, attrs) = ev {
            if local(name) == "sheet" {
                let title = unescape(attr(attrs, "name").unwrap_or("Sheet"));
                if let Some(path) = attr(attrs, "r:id").and_then(|id| targets.get(id)) {
                    sheets.push((title, path.clone()));
                }
            }
        }
    });
    if sheets.is_empty() {
        for (i, name) in numbered(zip, "xl/worksheets/sheet").into_iter().enumerate() {
            sheets.push((format!("Sheet{}", i + 1), name));
        }
    }
    let pick = input.get("sheet").and_then(|v| v.as_str().map(str::to_string).or_else(|| v.as_u64().map(|n| n.to_string()))).filter(|s| !s.trim().is_empty());
    let chosen: Vec<usize> = match &pick {
        Some(want) => {
            let by_name = sheets.iter().position(|(n, _)| n.eq_ignore_ascii_case(want.trim()));
            let by_num = want.trim().parse::<usize>().ok().filter(|n| *n >= 1 && *n <= sheets.len()).map(|n| n - 1);
            match by_name.or(by_num) {
                Some(i) => vec![i],
                None => return Err(format!("no sheet '{want}'. Sheets: {}", sheets.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>().join(", "))),
            }
        }
        None => (0..sheets.len()).collect(),
    };
    let mut out = format!("{} sheet(s): {}\n", sheets.len(), sheets.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>().join(", "));
    for i in chosen {
        let (title, part) = &sheets[i];
        let xml = zip.text(part).unwrap_or_default();
        let mut rows: Vec<(usize, Vec<(usize, String)>)> = Vec::new();
        let mut row_num = 0usize;
        let mut cells: Vec<(usize, String)> = Vec::new();
        let (mut col, mut kind, mut value, mut in_v, mut in_t) = (0usize, String::new(), String::new(), false, false);
        let mut formula = String::new();
        let mut in_f = false;
        scan_xml(&xml, |ev| match ev {
            Xml::Open("row", attrs) => {
                row_num = attr(attrs, "r").and_then(|r| r.parse().ok()).unwrap_or(row_num + 1);
                cells.clear();
            }
            Xml::Open("c", attrs) | Xml::Empty("c", attrs) => {
                col = attr(attrs, "r").map(column_of).unwrap_or(cells.last().map(|c| c.0 + 1).unwrap_or(0));
                kind = attr(attrs, "t").unwrap_or("n").to_string();
                value.clear();
                formula.clear();
            }
            Xml::Open("v", _) => in_v = true,
            Xml::Close("v") => in_v = false,
            Xml::Open("t", _) => in_t = true,
            Xml::Close("t") => in_t = false,
            Xml::Open("f", _) => in_f = true,
            Xml::Close("f") => in_f = false,
            Xml::Text(t) if in_v || in_t => value.push_str(&t),
            Xml::Text(t) if in_f => formula.push_str(&t),
            Xml::Close("c") => {
                let shown = match kind.as_str() {
                    "s" => value.trim().parse::<usize>().ok().and_then(|i| shared.get(i).cloned()).unwrap_or_default(),
                    "b" => if value.trim() == "1" { "TRUE".into() } else { "FALSE".into() },
                    _ => value.clone(),
                };
                let shown = if formula.is_empty() { shown } else { format!("{shown} (={formula})") };
                if !shown.is_empty() {
                    cells.push((col, shown.replace('\n', " ").replace('|', "\\|")));
                }
            }
            Xml::Close("row") if !cells.is_empty() => {
                rows.push((row_num, std::mem::take(&mut cells)));
            }
            _ => {}
        });
        let width = rows.iter().flat_map(|(_, c)| c.iter().map(|(i, _)| i + 1)).max().unwrap_or(0).min(200);
        out.push_str(&format!("\n## Sheet {}: {title} ({} non-empty rows, {width} columns)\n", i + 1, rows.len()));
        for (n, cells) in rows {
            let mut line = vec![String::new(); width];
            for (c, v) in cells {
                if c < width {
                    line[c] = v;
                }
            }
            out.push_str(&format!("{n:>4} | {}\n", line.join(" | ")));
        }
    }
    Ok(out)
}

/// OpenDocument (odt, ods, odp): paragraphs, headings and table rows.
fn odf(zip: &Zip) -> Result<String, String> {
    let xml = zip.text("content.xml").ok_or("content.xml is missing")?;
    let mut out = String::new();
    let mut para = String::new();
    let mut depth = 0usize; // inside text:p / text:h
    let mut row: Vec<String> = Vec::new();
    let mut cell = String::new();
    let mut in_cell = false;
    let mut page = 0usize;
    scan_xml(&xml, |ev| match ev {
        Xml::Open(name, attrs) => match name {
            "text:p" | "text:h" => {
                depth += 1;
                if name == "text:h" {
                    let level = attr(attrs, "text:outline-level").and_then(|l| l.parse::<usize>().ok()).unwrap_or(1).clamp(1, 6);
                    para.push_str(&format!("{} ", "#".repeat(level)));
                }
            }
            "table:table-row" => row.clear(),
            "table:table-cell" => {
                in_cell = true;
                cell.clear();
            }
            "draw:page" => {
                page += 1;
                out.push_str(&format!("\n--- slide {page} ---\n"));
            }
            "table:table" => out.push_str(&format!("\n## {}\n", unescape(attr(attrs, "table:name").unwrap_or("Table")))),
            _ => {}
        },
        Xml::Empty(name, attrs) => match name {
            "text:tab" => para.push('\t'),
            "text:line-break" => para.push('\n'),
            "text:s" => para.push_str(&" ".repeat(attr(attrs, "text:c").and_then(|c| c.parse().ok()).unwrap_or(1).min(40))),
            "table:table-cell" if in_cell || !row.is_empty() => row.push(String::new()),
            _ => {}
        },
        Xml::Text(t) if depth > 0 => para.push_str(&t),
        Xml::Text(_) => {}
        Xml::Close(name) => match name {
            "text:p" | "text:h" => {
                depth = depth.saturating_sub(1);
                let line = std::mem::take(&mut para);
                if in_cell {
                    if !cell.is_empty() {
                        cell.push(' ');
                    }
                    cell.push_str(line.trim());
                } else {
                    out.push_str(line.trim_end());
                    out.push('\n');
                }
            }
            "table:table-cell" => {
                in_cell = false;
                row.push(std::mem::take(&mut cell));
            }
            "table:table-row" => {
                while row.last().is_some_and(|c| c.is_empty()) {
                    row.pop();
                }
                if !row.is_empty() {
                    out.push_str(&format!("| {} |\n", row.join(" | ")));
                }
                row.clear();
            }
            _ => {}
        },
    });
    Ok(collapse_blank_lines(&out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A ZIP of (name, content), deflated.
    pub(crate) fn zip_of(files: &[(&str, &str)]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for (name, content) in files {
            let data = miniz_oxide::deflate::compress_to_vec(content.as_bytes(), 6);
            let offset = out.len() as u32;
            out.extend_from_slice(b"PK\x03\x04");
            out.extend_from_slice(&[20, 0, 0, 0, 8, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(content.len() as u32).to_le_bytes());
            out.extend_from_slice(&(name.len() as u16).to_le_bytes());
            out.extend_from_slice(&[0, 0]);
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(&data);
            central.extend_from_slice(b"PK\x01\x02");
            central.extend_from_slice(&[20, 0, 20, 0, 0, 0, 8, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            central.extend_from_slice(&(data.len() as u32).to_le_bytes());
            central.extend_from_slice(&(content.len() as u32).to_le_bytes());
            central.extend_from_slice(&(name.len() as u16).to_le_bytes());
            central.extend_from_slice(&[0; 12]);
            central.extend_from_slice(&offset.to_le_bytes());
            central.extend_from_slice(name.as_bytes());
        }
        let start = out.len() as u32;
        out.extend_from_slice(&central);
        out.extend_from_slice(b"PK\x05\x06\0\0\0\0");
        out.extend_from_slice(&(files.len() as u16).to_le_bytes());
        out.extend_from_slice(&(files.len() as u16).to_le_bytes());
        out.extend_from_slice(&(central.len() as u32).to_le_bytes());
        out.extend_from_slice(&start.to_le_bytes());
        out.extend_from_slice(&[0, 0]);
        out
    }

    fn read(dir: &Path, name: &str, bytes: &[u8], input: Value) -> ToolOutcome {
        std::fs::write(dir.join(name), bytes).unwrap();
        let ctx = crate::tools::tests::test_context(dir);
        let mut input = input;
        input["file_path"] = json!(name);
        super::super::fs_tools::read_file(&ctx, &input)
    }

    #[test]
    fn ranges_parse_and_clamp() {
        assert_eq!(parse_ranges("2,4-6", 10).unwrap(), vec![2, 4, 5, 6]);
        assert_eq!(parse_ranges("8-", 10).unwrap(), vec![8, 9, 10]);
        assert_eq!(parse_ranges("9-20", 10).unwrap(), vec![9, 10]);
        assert!(parse_ranges("0", 10).is_err() && parse_ranges("11", 10).is_err() && parse_ranges("x", 3).is_err());
    }

    #[test]
    fn pdfs_read_by_page() {
        let dir = tempfile::tempdir().unwrap();
        let pdf = crate::research::pdf::tests::two_page_pdf();
        let all = read(dir.path(), "paper.pdf", &pdf, json!({}));
        assert!(!all.is_error, "{}", all.output);
        assert!(all.output.contains("2 page(s)") && all.output.contains("--- page 1 of 2 ---\nFirst page text here") && all.output.contains("Second page words"), "{}", all.output);
        let two = read(dir.path(), "paper.pdf", &pdf, json!({"pages": "2"}));
        assert!(two.output.contains("Second page words") && !two.output.contains("First page"), "{}", two.output);
        let bad = read(dir.path(), "paper.pdf", &pdf, json!({"pages": "5"}));
        assert!(bad.is_error && bad.output.contains("has 2 page(s)"), "{}", bad.output);
    }

    #[test]
    fn notebooks_show_cells_with_outputs() {
        let dir = tempfile::tempdir().unwrap();
        let png = {
            let img = image::RgbImage::from_pixel(4, 3, image::Rgb([200, 10, 10]));
            let mut buf = std::io::Cursor::new(Vec::new());
            image::DynamicImage::ImageRgb8(img).write_to(&mut buf, image::ImageFormat::Png).unwrap();
            super::super::fs_tools::base64(&buf.into_inner())
        };
        let nb = json!({
            "metadata": {"kernelspec": {"language": "python"}},
            "cells": [
                {"cell_type": "markdown", "source": ["# Title\n", "Some notes"]},
                {"cell_type": "code", "execution_count": 3, "source": "print(1+1)\n1/0", "outputs": [
                    {"output_type": "stream", "name": "stdout", "text": ["2\n"]},
                    {"output_type": "error", "ename": "ZeroDivisionError", "evalue": "division by zero", "traceback": ["\u{1b}[31mTraceback\u{1b}[0m", "ZeroDivisionError: division by zero"]}
                ]},
                {"cell_type": "code", "execution_count": 4, "source": "plot()", "outputs": [
                    {"output_type": "display_data", "data": {"image/png": png, "text/plain": "<Figure>"}}
                ]}
            ],
            "nbformat": 4
        });
        let bytes = serde_json::to_vec(&nb).unwrap();
        let all = read(dir.path(), "a.ipynb", &bytes, json!({}));
        assert!(all.output.contains("[cell 2 · code · In [3]]\nprint(1+1)") && all.output.contains("[stdout]\n2"), "{}", all.output);
        assert!(all.output.contains("[error] ZeroDivisionError: division by zero") && !all.output.contains('\u{1b}'), "{}", all.output);
        assert!(all.output.contains("read this cell alone") && all.image.is_none());
        let one = read(dir.path(), "a.ipynb", &bytes, json!({"cells": "3"}));
        assert!(one.image.is_some() && one.output.contains("[cell 3"), "{}", one.output);
        let raw = read(dir.path(), "a.ipynb", &bytes, json!({"offset": 1, "limit": 5}));
        assert!(raw.output.contains("\"cells\""), "offset/limit read the JSON: {}", raw.output);
    }

    #[test]
    fn office_files_come_back_as_text() {
        let dir = tempfile::tempdir().unwrap();
        let docx = zip_of(&[(
            "word/document.xml",
            r#"<?xml version="1.0"?><w:document><w:body><w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr><w:r><w:t>Plan &amp; Scope</w:t></w:r></w:p><w:p><w:r><w:t xml:space="preserve">Ship it </w:t></w:r><w:r><w:t>soon.</w:t></w:r></w:p><w:tbl><w:tr><w:tc><w:p><w:r><w:t>a</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>b</w:t></w:r></w:p></w:tc></w:tr></w:tbl></w:body></w:document>"#,
        )]);
        let out = read(dir.path(), "plan.docx", &docx, json!({}));
        assert!(out.output.contains("# Plan & Scope\nShip it soon.\n| a | b |"), "{}", out.output);
        let pptx = zip_of(&[
            ("ppt/slides/slide2.xml", "<p:sld><a:p><a:r><a:t>Second</a:t></a:r></a:p></p:sld>"),
            ("ppt/slides/slide10.xml", "<p:sld><a:p><a:r><a:t>Tenth</a:t></a:r></a:p></p:sld>"),
            ("ppt/slides/slide1.xml", "<p:sld><a:p><a:r><a:t>Intro</a:t></a:r></a:p></p:sld>"),
            ("ppt/notesSlides/notesSlide1.xml", "<p:notes><a:p><a:r><a:t>Say hello</a:t></a:r></a:p></p:notes>"),
        ]);
        let out = read(dir.path(), "deck.pptx", &pptx, json!({}));
        let (a, b, c) = (out.output.find("Intro").unwrap(), out.output.find("Second").unwrap(), out.output.find("Tenth").unwrap());
        assert!(a < b && b < c && out.output.contains("[notes] Say hello"), "{}", out.output);
        let out = read(dir.path(), "deck.pptx", &pptx, json!({"pages": "3"}));
        assert!(out.output.contains("Tenth") && !out.output.contains("Intro"), "{}", out.output);
        let xlsx = zip_of(&[
            ("xl/workbook.xml", r#"<workbook><sheets><sheet name="Costs" sheetId="1" r:id="rId1"/><sheet name="Notes" sheetId="2" r:id="rId2"/></sheets></workbook>"#),
            ("xl/_rels/workbook.xml.rels", r#"<Relationships><Relationship Id="rId1" Target="worksheets/sheet1.xml"/><Relationship Id="rId2" Target="worksheets/sheet2.xml"/></Relationships>"#),
            ("xl/sharedStrings.xml", "<sst><si><t>Item</t></si><si><t>Cost</t></si><si><r><t>Rent</t></r></si></sst>"),
            ("xl/worksheets/sheet1.xml", r#"<worksheet><sheetData><row r="1"><c r="A1" t="s"><v>0</v></c><c r="B1" t="s"><v>1</v></c></row><row r="2"><c r="A2" t="s"><v>2</v></c><c r="C2"><f>SUM(1,2)</f><v>3</v></c></row></sheetData></worksheet>"#),
            ("xl/worksheets/sheet2.xml", r#"<worksheet><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>hello</t></is></c></row></sheetData></worksheet>"#),
        ]);
        let out = read(dir.path(), "budget.xlsx", &xlsx, json!({}));
        assert!(out.output.contains("2 sheet(s): Costs, Notes") && out.output.contains("   1 | Item | Cost | ") && out.output.contains("   2 | Rent |  | 3 (=SUM(1,2))"), "{}", out.output);
        let out = read(dir.path(), "budget.xlsx", &xlsx, json!({"sheet": "notes"}));
        assert!(out.output.contains("hello") && !out.output.contains("Rent"), "{}", out.output);
        let odt = zip_of(&[("content.xml", r#"<office:document-content><office:body><office:text><text:h text:outline-level="2">Intro</text:h><text:p>Hello<text:s text:c="2"/>world</text:p></office:text></office:body></office:document-content>"#)]);
        let out = read(dir.path(), "a.odt", &odt, json!({}));
        assert!(out.output.contains("## Intro\nHello  world"), "{}", out.output);
    }

    #[test]
    fn images_crop_zoom_and_downscale() {
        let dir = tempfile::tempdir().unwrap();
        let mut img = image::RgbImage::from_pixel(3000, 1000, image::Rgb([255, 255, 255]));
        for x in 100..200 {
            for y in 100..150 {
                img.put_pixel(x, y, image::Rgb([0, 0, 255]));
            }
        }
        let mut buf = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(img).write_to(&mut buf, image::ImageFormat::Png).unwrap();
        let bytes = buf.into_inner();
        let big = read(dir.path(), "shot.png", &bytes, json!({}));
        match &big.image {
            Some(crate::provider::Block::Image { width, height, .. }) => assert_eq!((*width, *height), (2048, 683)),
            _ => panic!("downscaled image attached: {}", big.output),
        }
        let crop = read(dir.path(), "shot.png", &bytes, json!({"region": {"x": 100, "y": 100, "width": 100, "height": 50}, "zoom": 2}));
        match &crop.image {
            Some(crate::provider::Block::Image { width, height, data, .. }) => {
                assert_eq!((*width, *height), (200, 100));
                let png = decode_base64(data);
                let shown = image::load_from_memory(&png).unwrap().to_rgb8();
                assert_eq!(shown.get_pixel(10, 10), &image::Rgb([0, 0, 255]), "the crop is the blue box");
            }
            _ => panic!("{}", crop.output),
        }
        assert!(crop.output.contains("region x=100 y=100 100x50"), "{}", crop.output);
    }

    #[test]
    fn xml_attributes_and_entities() {
        assert_eq!(attr(r#"a="1" w:val='Heading2' r:id="x""#, "w:val"), Some("Heading2"));
        assert_eq!(attr(r#"xr:id="1" r:id="2""#, "r:id"), Some("2"));
        assert_eq!(unescape("a &lt;b&gt; &amp;amp; &#65;&#x42; &bogus; &"), "a <b> &amp; AB &bogus; &");
    }
}
