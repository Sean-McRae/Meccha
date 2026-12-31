//! Notes: harness-stamped frontmatter, deterministic staleness, and the
//! write guard (index cap, shrink guard, single writer) every file tool
//! write to a memory store passes through.
//!
//! Frontmatter the harness keeps on every note:
//!
//! ```text
//! ---
//! updated: 2026-12-23T10:00:00Z        (harness time, never the model's)
//! sources: [src/auth.rs@1a2b3c4d5e6f]  (files the note relies on; hashed on write)
//! derived_from: [ep:abc12345-41, note:other-topic]
//! trust: trusted | untrusted
//! status: current | suspect | superseded
//! ---
//! ```

use super::{classify, content_hash, kind_of_rel, store_base, Kind, Limits, Scope, Status, Trust};
use chrono::{DateTime, Utc};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const STAMPED: [&str; 5] = ["updated", "sources", "derived_from", "trust", "status"];

/// Split a document into its frontmatter fields (in order) and body.
pub fn parse_frontmatter(text: &str) -> (Vec<(String, String)>, String) {
    let normalized = text.replace("\r\n", "\n");
    let Some(rest) = normalized.strip_prefix("---\n") else {
        return (Vec::new(), normalized);
    };
    let Some(end) = rest.find("\n---").filter(|end| {
        let after = &rest[end + 4..];
        after.is_empty() || after.starts_with('\n')
    }) else {
        // A lone `---` line with an empty block.
        if let Some(body) = rest.strip_prefix("---\n") {
            return (Vec::new(), body.to_string());
        }
        return (Vec::new(), normalized);
    };
    let yaml = &rest[..end];
    let body = rest[end + 4..].strip_prefix('\n').unwrap_or(&rest[end + 4..]).to_string();
    let mut fields: Vec<(String, String)> = Vec::new();
    for line in yaml.lines() {
        if let Some(item) = line.trim_start().strip_prefix("- ") {
            // Block list item under the previous key.
            if let Some((_, value)) = fields.last_mut() {
                let mut items = parse_list(value);
                items.push(unquote(item));
                *value = format_list(&items);
            }
            continue;
        }
        if let Some((key, value)) = line.split_once(':') {
            let key = key.trim();
            if key.is_empty() || key.contains(' ') {
                continue;
            }
            fields.push((key.to_string(), value.trim().to_string()));
        }
    }
    (fields, body)
}

fn unquote(text: &str) -> String {
    text.trim().trim_matches('"').trim_matches('\'').to_string()
}

/// `[a, b]`, `a, b`, or a single value.
pub fn parse_list(value: &str) -> Vec<String> {
    let inner = value.trim().trim_start_matches('[').trim_end_matches(']');
    inner.split(',').map(unquote).filter(|s| !s.is_empty()).collect()
}

fn format_list(items: &[String]) -> String {
    format!("[{}]", items.join(", "))
}

pub(super) fn field<'a>(fields: &'a [(String, String)], key: &str) -> Option<&'a str> {
    fields.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
}

pub(super) fn is_url(source: &str) -> bool {
    source.starts_with("http://") || source.starts_with("https://") || source.starts_with("url:")
}

/// Resolve a source path against the project the store belongs to.
pub(super) fn resolve_source(base: &Path, path: &str) -> PathBuf {
    let path = path.strip_prefix("file:").unwrap_or(path);
    let expanded = crate::config::resolve_user_path(path, base);
    crate::config::normalize_path(&expanded)
}

/// Re-hash local sources (`path` → `path@hash`); URLs are kept as given.
fn hash_sources(base: &Path, sources: &[String]) -> Vec<String> {
    sources
        .iter()
        .map(|source| {
            if is_url(source) {
                return source.clone();
            }
            let path = source.strip_prefix("file:").unwrap_or(source);
            let path = path.rsplit_once('@').map(|(p, _)| p).unwrap_or(path);
            match crate::code::read(resolve_source(base, path)) {
                Ok(bytes) => format!("{path}@{}", content_hash(&bytes)),
                Err(_) => path.to_string(),
            }
        })
        .collect()
}

/// Stamp a note's frontmatter. The model's own keys (and `sources`,
/// `derived_from`, `status` when it gives them) are kept; `updated` is
/// always the harness clock; trust only ever moves to untrusted here.
pub fn stamp(new_text: &str, old_text: Option<&str>, base: &Path, trust: Trust, now: DateTime<Utc>) -> String {
    let (new_fields, body) = parse_frontmatter(new_text);
    let old_fields = old_text.map(|t| parse_frontmatter(t).0).unwrap_or_default();
    let pick = |key: &str| field(&new_fields, key).or_else(|| field(&old_fields, key)).map(str::to_string);
    let sources = hash_sources(base, &pick("sources").map(|v| parse_list(&v)).unwrap_or_default());
    let derived = pick("derived_from").map(|v| parse_list(&v)).unwrap_or_default();
    let declared_untrusted = [field(&new_fields, "trust"), field(&old_fields, "trust")]
        .iter()
        .flatten()
        .any(|t| Trust::parse(t) == Some(Trust::Untrusted));
    let untrusted = trust == Trust::Untrusted || declared_untrusted || sources.iter().any(|s| is_url(s));
    let status = field(&new_fields, "status")
        .and_then(Status::parse)
        .or_else(|| field(&old_fields, "status").and_then(Status::parse))
        .unwrap_or_default();
    let mut out = String::from("---\n");
    for (key, value) in &new_fields {
        if !STAMPED.contains(&key.as_str()) {
            out.push_str(&format!("{key}: {value}\n"));
        }
    }
    // What the person linked it with goes on, whoever writes it anew.
    if field(&new_fields, "links").is_none() {
        if let Some(links) = field(&old_fields, "links") {
            out.push_str(&format!("links: {links}\n"));
        }
    }
    out.push_str(&format!("updated: {}\n", now.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)));
    out.push_str(&format!("sources: {}\n", format_list(&sources)));
    out.push_str(&format!("derived_from: {}\n", format_list(&derived)));
    out.push_str(&format!("trust: {}\n", if untrusted { "untrusted" } else { "trusted" }));
    out.push_str(&format!("status: {}\n", status.as_str()));
    out.push_str("---\n");
    out.push_str(body.trim_start_matches('\n'));
    out
}

/// What the harness knows about one note, for the view and search.
#[derive(Clone, Debug, Default)]
pub struct NoteInfo {
    pub rel: String,
    pub summary: String,
    pub updated: Option<DateTime<Utc>>,
    pub trust: Trust,
    pub status: Status,
    /// A listed source changed or vanished since `updated`.
    pub stale: bool,
    /// Rests on a note that is stale, suspect or superseded.
    pub suspect: bool,
    pub derived_from: Vec<String>,
    /// The frontmatter `type:` (`feedback` for the user's lessons).
    pub kind: String,
    /// Marked `dormant:` by idle maintenance (unread for a long time): it
    /// stays on disk and searchable but leaves the loaded view.
    pub dormant: bool,
}

impl NoteInfo {
    /// The user's lessons (`type: feedback`), shown in their own section.
    pub fn is_feedback(&self) -> bool {
        self.kind == "feedback"
    }

    /// Monthly rollups written by idle maintenance: searchable, not listed.
    pub fn is_rollup(&self) -> bool {
        self.rel.starts_with("rollups/")
    }

    /// Field notes (global store): the prompt's domain map lists them.
    pub fn is_fieldnote(&self) -> bool {
        self.rel.starts_with(&format!("{}/", crate::fieldnotes::DIR))
    }

    pub fn stem(&self) -> &str {
        let name = self.rel.rsplit('/').next().unwrap_or(&self.rel);
        name.strip_suffix(".md").unwrap_or(name)
    }

    /// `(stale?)`, `(suspect)`, `(superseded)`, `(untrusted)` markers.
    pub fn flags(&self) -> String {
        let mut flags = Vec::new();
        if self.stale {
            flags.push("(stale?)");
        }
        if self.suspect || self.status == Status::Suspect {
            flags.push("(suspect)");
        }
        if self.status == Status::Superseded {
            flags.push("(superseded)");
        }
        if self.trust == Trust::Untrusted {
            flags.push("(untrusted)");
        }
        flags.join(" ")
    }

    pub fn doubtful(&self) -> bool {
        self.stale || self.suspect || self.status != Status::Current
    }
}

pub(super) fn summary_of(fields: &[(String, String)], body: &str) -> String {
    let from_front = field(fields, "description").or_else(|| field(fields, "summary")).map(unquote);
    let line = from_front.unwrap_or_else(|| {
        body.lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .map(|l| l.trim_start_matches('#').trim().to_string())
            .unwrap_or_default()
    });
    crate::tools::truncate_text(&line, 120).replace('\n', " ")
}

/// Inspect a note: parse frontmatter and check its sources.
pub fn inspect(base: &Path, rel: &str, text: &str, mtime_fallback: Option<DateTime<Utc>>) -> NoteInfo {
    let (fields, body) = parse_frontmatter(text);
    let updated = field(&fields, "updated")
        .and_then(|v| DateTime::parse_from_rfc3339(&unquote(v)).ok())
        .map(|d| d.with_timezone(&Utc));
    let mut stale = false;
    for source in field(&fields, "sources").map(parse_list).unwrap_or_default() {
        if is_url(&source) {
            continue;
        }
        let raw = source.strip_prefix("file:").unwrap_or(&source);
        let (path, hash) = match raw.rsplit_once('@') {
            Some((p, h)) if !h.is_empty() && h.chars().all(|c| c.is_ascii_hexdigit()) => (p, Some(h)),
            _ => (raw, None),
        };
        let resolved = resolve_source(base, path);
        if let Some(hash) = hash {
            // A hashed source is evidence: re-check it the ground-truth way.
            let evidence = crate::evidence::Evidence::File { path: resolved.display().to_string(), sha256: hash.to_string() };
            let mut belief = crate::evidence::Belief::with_evidence("", rel, vec![evidence], false);
            stale |= matches!(crate::evidence::recheck(&mut belief, &mut super::NoteProbe), crate::evidence::Recheck::Failed(_));
            continue;
        }
        match crate::code::read(&resolved) {
            Err(_) => stale = true,
            Ok(_) => {
                let modified = std::fs::metadata(&resolved).and_then(|m| m.modified()).ok().map(DateTime::<Utc>::from);
                if let (Some(modified), Some(since)) = (modified, updated.or(mtime_fallback)) {
                    stale |= modified > since;
                }
            }
        }
    }
    NoteInfo {
        rel: rel.to_string(),
        summary: summary_of(&fields, &body),
        updated,
        trust: field(&fields, "trust").and_then(Trust::parse).unwrap_or_default(),
        status: field(&fields, "status").and_then(Status::parse).unwrap_or_default(),
        stale,
        suspect: false,
        derived_from: field(&fields, "derived_from").map(parse_list).unwrap_or_default(),
        kind: field(&fields, "type").map(|t| t.trim().to_lowercase()).unwrap_or_default(),
        dormant: field(&fields, "dormant").is_some_and(|d| !d.trim().is_empty()),
    }
}

/// Every note in a store (topic notes at the top level and anything under
/// `notes/`), keyed by path inside the store, with suspicion propagated
/// along `derived_from: [note:…]` links.
pub fn note_states(root: &Path, scope: Scope) -> BTreeMap<String, NoteInfo> {
    let base = store_base(root, scope);
    let mut notes: BTreeMap<String, NoteInfo> = BTreeMap::new();
    for entry in walkdir::WalkDir::new(root).max_depth(4).into_iter().flatten() {
        if !entry.file_type().is_file() {
            continue;
        }
        let Ok(rel) = entry.path().strip_prefix(root).map(|p| p.to_string_lossy().replace('\\', "/")) else { continue };
        if kind_of_rel(&rel) != Kind::Note {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(entry.path()) else { continue };
        let mtime = entry.metadata().ok().and_then(|m| m.modified().ok()).map(DateTime::<Utc>::from);
        notes.insert(rel.clone(), inspect(&base, &rel, &text, mtime));
    }
    // Propagate suspicion to a fixpoint (each pass can only add marks).
    loop {
        let doubtful: Vec<String> = notes.values().filter(|n| n.doubtful()).map(|n| n.rel.clone()).collect();
        let mut changed = false;
        for note in notes.values_mut() {
            if note.suspect {
                continue;
            }
            let rests_on_doubt = note.derived_from.iter().filter_map(|d| d.strip_prefix("note:")).any(|name| {
                doubtful.iter().any(|rel| {
                    rel == name
                        || rel.strip_suffix(".md") == Some(name)
                        || rel.rsplit('/').next().and_then(|f| f.strip_suffix(".md")) == Some(name)
                })
            });
            if rests_on_doubt {
                note.suspect = true;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    notes
}

/// The outcome of checking a tool write to a memory file.
#[derive(Debug, PartialEq)]
pub enum Verdict {
    /// Write `content` (possibly stamped); add `notes` to the tool result.
    Allow { content: String, notes: Vec<String> },
    Refuse(String),
}

/// Who is writing, for the guard.
pub struct Writer<'a> {
    pub config_dir: &'a Path,
    /// 0 for the root agent; subagents only propose.
    pub depth: usize,
    pub trust: Trust,
    pub limits: Limits,
}

fn size(text: &str) -> (usize, usize) {
    (text.lines().count(), text.len())
}

/// Check (and stamp) a tool write to `path`. `itemized` is true for Edit
/// and MultiEdit: removing text with them is an explicit deletion, so the
/// shrink guard only applies to whole-file rewrites.
pub fn guard_write(writer: &Writer<'_>, path: &Path, old: Option<&str>, new: &str, itemized: bool) -> Verdict {
    let allow = |content: String, notes: Vec<String>| Verdict::Allow { content, notes };
    let Some(mp) = classify(path, writer.config_dir) else {
        return allow(new.to_string(), Vec::new());
    };
    if let Err(why) = super::clear::barred(path) {
        return Verdict::Refuse(why.to_string());
    }
    match mp.kind {
        Kind::Episode | Kind::Register | Kind::Internal | Kind::Inbox => {
            return Verdict::Refuse(format!(
                "{} is written by Meccha itself. Use the Memory tool to add or update questions, dead ends, decisions and claims (subagents' entries go to the inbox automatically), and MemorySearch to read the episode log.",
                mp.rel
            ));
        }
        Kind::Other => return allow(new.to_string(), Vec::new()),
        _ => {}
    }
    if writer.depth > 0 {
        return Verdict::Refuse(
            "Subagents do not write shared memory. Propose it instead: Memory with action=propose (or question, dead_end, decide, claim); the main agent decides what of the inbox is kept. Or put the finding in your report."
                .to_string(),
        );
    }
    let mut notes = Vec::new();
    if let Some(old) = old {
        let (_, old_bytes) = size(old);
        let (_, new_bytes) = size(new);
        let floor = (old_bytes as f64) * (1.0 - writer.limits.shrink_guard);
        if !itemized && old_bytes >= 400 && (new_bytes as f64) < floor {
            return Verdict::Refuse(format!(
                "Refused: this rewrite would shrink {} from {old_bytes} to {new_bytes} bytes (more than {:.0}% smaller). Memory changes by small edits: use Edit to remove or change specific entries, or mark entries that are no longer true `status: superseded` instead of dropping them.",
                mp.rel,
                writer.limits.shrink_guard * 100.0
            ));
        }
    }
    let content = match mp.kind {
        Kind::Index => {
            let (lines, bytes) = size(new);
            let (max_lines, max_bytes) = (writer.limits.index_max_lines, writer.limits.index_max_bytes);
            let grew = old.map(|o| {
                let (ol, ob) = size(o);
                lines > ol || bytes > ob
            });
            if (lines > max_lines || bytes > max_bytes) && grew.unwrap_or(true) {
                return Verdict::Refuse(format!(
                    "Refused: INDEX.md would be {lines} lines / {bytes} bytes; the cap is {max_lines} lines / {max_bytes} bytes. Merge related lines or drop ones that no longer earn a place (their notes stay on disk and searchable with MemorySearch), then write again."
                ));
            }
            if lines * 100 >= max_lines * 85 || bytes * 100 >= max_bytes * 85 {
                notes.push(format!(
                    "INDEX.md is near its cap ({lines}/{max_lines} lines, {bytes}/{max_bytes} bytes): merge or drop entries before adding more."
                ));
            }
            new.to_string()
        }
        Kind::Note => {
            let base = store_base(&mp.root, mp.scope);
            let stamped = stamp(new, old, &base, writer.trust, Utc::now());
            let trust = if stamped.contains("\ntrust: untrusted\n") { "untrusted" } else { "trusted" };
            notes.push(format!("Meccha stamped the frontmatter (updated, sources hashed, trust: {trust})."));
            stamped
        }
        _ => new.to_string(),
    };
    if mp.scope == Scope::Global {
        notes.push("Global memory is for user preferences and machine facts only; project facts belong in the project's memory directory.".to_string());
    }
    allow(content, notes)
}

#[cfg(test)]
mod tests {
    use super::*;

    // A note may name anything; a device never ends, a pipe never begins.
    #[cfg(unix)]
    #[test]
    fn a_source_that_is_no_file_is_not_read() {
        assert_eq!(hash_sources(Path::new("/"), &["/dev/zero".to_string()]), ["/dev/zero"]);
    }

    fn writer(dir: &Path) -> Writer<'_> {
        Writer { config_dir: dir, depth: 0, trust: Trust::Trusted, limits: Limits::default() }
    }

    #[test]
    fn frontmatter_round_trips_block_and_inline_lists() {
        let (fields, body) = parse_frontmatter("---\nname: x\nsources:\n  - a.rs\n  - b.rs\n---\nBody\n");
        assert_eq!(field(&fields, "sources"), Some("[a.rs, b.rs]"));
        assert_eq!(body, "Body\n");
        let (none, body) = parse_frontmatter("# Just text\n");
        assert!(none.is_empty());
        assert_eq!(body, "# Just text\n");
    }

    #[test]
    fn stamping_sets_harness_fields_and_trust_only_degrades() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.rs"), "fn a() {}").unwrap();
        let now = Utc::now();
        let out = stamp("---\nname: auth\nsources: [a.rs]\ntrust: trusted\nupdated: 1999-01-01\n---\n# Auth\nfacts", None, dir.path(), Trust::Trusted, now);
        assert!(out.starts_with("---\nname: auth\nupdated: "));
        assert!(!out.contains("1999"), "{out}");
        assert!(out.contains(&format!("sources: [a.rs@{}]", content_hash(b"fn a() {}"))), "{out}");
        assert!(out.contains("trust: trusted\nstatus: current\n---\n# Auth\nfacts"), "{out}");
        // Written while web content was in context: untrusted, and the model
        // cannot stamp it back to trusted later.
        let tainted = stamp("# Notes", None, dir.path(), Trust::Untrusted, now);
        assert!(tainted.contains("trust: untrusted"));
        let edited = stamp("---\ntrust: trusted\n---\n# Notes v2", Some(&tainted), dir.path(), Trust::Trusted, now);
        assert!(edited.contains("trust: untrusted"), "{edited}");
        // A URL source makes it untrusted too.
        assert!(stamp("---\nsources: [https://x.dev]\n---\nx", None, dir.path(), Trust::Trusted, now).contains("trust: untrusted"));
        // Sources and derived_from carry over from the old version.
        let kept = stamp("# body only", Some(&out), dir.path(), Trust::Trusted, now);
        assert!(kept.contains("sources: [a.rs@"), "{kept}");
    }

    #[test]
    fn notes_go_stale_when_sources_change_and_suspicion_propagates() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join(".meccha/memory");
        std::fs::create_dir_all(root.join("notes")).unwrap();
        std::fs::write(dir.path().join("lib.rs"), "v1").unwrap();
        let a = stamp("---\nsources: [lib.rs]\n---\n# Lib facts", None, dir.path(), Trust::Trusted, Utc::now());
        std::fs::write(root.join("notes/lib.md"), &a).unwrap();
        let b = stamp("---\nderived_from: [note:lib]\n---\n# Built on lib", None, dir.path(), Trust::Trusted, Utc::now());
        std::fs::write(root.join("plan.md"), &b).unwrap();
        let states = note_states(&root, Scope::Project);
        assert!(!states["notes/lib.md"].stale);
        assert!(!states["plan.md"].suspect);
        std::fs::write(dir.path().join("lib.rs"), "v2").unwrap();
        let states = note_states(&root, Scope::Project);
        assert!(states["notes/lib.md"].stale);
        assert_eq!(states["notes/lib.md"].flags(), "(stale?)");
        assert!(states["plan.md"].suspect, "derived note becomes suspect");
        // A deleted source is stale too.
        std::fs::remove_file(dir.path().join("lib.rs")).unwrap();
        assert!(note_states(&root, Scope::Project)["notes/lib.md"].stale);
    }

    #[test]
    fn index_cap_refuses_growth_over_the_limit_but_allows_shrinking() {
        let dir = tempfile::tempdir().unwrap();
        let mut w = writer(dir.path());
        w.limits.index_max_lines = 5;
        let index = dir.path().join("p/.meccha/memory/INDEX.md");
        let big = "- line\n".repeat(6);
        match guard_write(&w, &index, None, &big, false) {
            Verdict::Refuse(msg) => assert!(msg.contains("cap is 5 lines") && msg.contains("Merge"), "{msg}"),
            other => panic!("{other:?}"),
        }
        // Already over the cap (written by hand): an edit that shrinks it is fine.
        let bigger = "- line\n".repeat(8);
        assert!(matches!(guard_write(&w, &index, Some(&bigger), &big, true), Verdict::Allow { .. }));
        let near = "- line\n".repeat(5);
        match guard_write(&w, &index, None, &near, false) {
            Verdict::Allow { notes, .. } => assert!(notes[0].contains("near its cap")),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn shrink_guard_refuses_whole_rewrites_but_not_itemized_edits() {
        let dir = tempfile::tempdir().unwrap();
        let w = writer(dir.path());
        let note = dir.path().join("p/.meccha/memory/notes/x.md");
        let old = "- a fact worth keeping around for later\n".repeat(20);
        let new = "- a fact worth keeping around for later\n".repeat(5);
        match guard_write(&w, &note, Some(&old), &new, false) {
            Verdict::Refuse(msg) => assert!(msg.contains("shrink") && msg.contains("Edit"), "{msg}"),
            other => panic!("{other:?}"),
        }
        assert!(matches!(guard_write(&w, &note, Some(&old), &new, true), Verdict::Allow { .. }));
        // A small file may be rewritten freely; so may a non-memory file.
        assert!(matches!(guard_write(&w, &note, Some("short"), "x", false), Verdict::Allow { .. }));
        let src = dir.path().join("p/src/x.md");
        assert_eq!(guard_write(&w, &src, Some(&old), "x", false), Verdict::Allow { content: "x".into(), notes: vec![] });
    }

    #[test]
    fn harness_files_and_subagent_writes_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let mut w = writer(dir.path());
        let reg = dir.path().join("p/.meccha/memory/questions.jsonl");
        assert!(matches!(guard_write(&w, &reg, None, "{}", false), Verdict::Refuse(m) if m.contains("Memory tool")));
        let ep = dir.path().join("p/.meccha/memory/episodes/2026-12/s.jsonl");
        assert!(matches!(guard_write(&w, &ep, None, "{}", false), Verdict::Refuse(_)));
        w.depth = 1;
        let note = dir.path().join("p/.meccha/memory/x.md");
        assert!(matches!(guard_write(&w, &note, None, "x", false), Verdict::Refuse(m) if m.contains("propose")));
    }
}
