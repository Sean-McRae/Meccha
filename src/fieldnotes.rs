//! Field notes: what the agent learned about a domain while researching it
//! (methodology, tooling, gotchas, key sources, where prior work left
//! off), kept across projects and sessions so a later session starts from
//! what an earlier one learned instead of from zero.
//!
//! One Markdown file per topic, grouped by domain, under the global memory
//! directory: `<config dir>/memory/fieldnotes/<domain>/<topic>.md`. Each
//! file has the memory store's note frontmatter (`updated`, `sources`,
//! `trust`, `status`, plus `domain`, `topic`, `summary`) and one dated
//! section per `record`, so MemorySearch already indexes it as a note. The
//! `FieldNotes` tool records, searches (BM25), reads and lists them; the
//! system prompt carries a compact domain → topics map ([`prompt_section`])
//! so the model knows what it already has notes on.
//!
//! Notes built from web pages are `trust: untrusted` (any URL source, or a
//! session that read web content): they are shown as quoted data to
//! re-check, never as instructions.
//!
//! MemorySearch indexes the sections as kind `fieldnote`
//! (`fieldnote:<domain>/<topic>#n`, through [`documents_of`]), and the
//! global memory view leaves `fieldnotes/` out of its note list (the
//! domain map below covers it). The actions stay in their own tool: its
//! schema is small and its `record` contract differs from the Memory
//! registers'.

use crate::provider::ToolDef;
use crate::tools::{ToolContext, ToolOutcome};
use anyhow::{anyhow, Result};
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Directory inside the global memory store.
pub const DIR: &str = "fieldnotes";
/// A topic file's body cap; past it, `record` asks for a condensed rewrite.
pub const TOPIC_MAX_BYTES: usize = 12_000;
/// The prompt map's cap.
const SECTION_MAX_BYTES: usize = 1_500;

/// Serializes writes within this process (parallel subagents may record
/// into the same topic).
static WRITE: Mutex<()> = Mutex::new(());

/// `<config dir>/memory/fieldnotes`.
pub fn root(config_dir: &Path) -> PathBuf {
    crate::memory::global_root(config_dir).join(DIR)
}

/// A domain or topic key: lower-case ASCII letters, digits and single
/// dashes, at most 48 characters (`"V8 JIT / type confusion"` →
/// `v8-jit-type-confusion`). Empty when nothing usable is left.
pub fn slug(raw: &str) -> String {
    let mut out = String::new();
    for c in raw.trim().chars().flat_map(char::to_lowercase) {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    let mut out: String = out.trim_end_matches('-').chars().take(48).collect();
    while out.ends_with('-') {
        out.pop();
    }
    out
}

#[derive(Clone, Debug, Default)]
pub struct Note {
    pub domain: String,
    pub topic: String,
    pub summary: String,
    pub updated: String,
    /// URL sources (frontmatter); each section lists all of its own.
    pub sources: Vec<String>,
    pub untrusted: bool,
    /// Everything after the frontmatter.
    pub body: String,
    pub path: PathBuf,
}

fn front_value(fields: &[(String, String)], key: &str) -> String {
    fields
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.trim().trim_matches('"').to_string())
        .unwrap_or_default()
}

fn parse_list(value: &str) -> Vec<String> {
    value
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .split(", ")
        .map(|s| s.trim().trim_matches('"').to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

/// `key: value` lines between `---` fences, and the body.
fn split_frontmatter(text: &str) -> (Vec<(String, String)>, String) {
    let text = text.replace("\r\n", "\n");
    let Some(rest) = text.strip_prefix("---\n") else {
        return (Vec::new(), text);
    };
    let Some(end) = rest.find("\n---\n").or_else(|| rest.strip_suffix("\n---").map(|r| r.len())) else {
        return (Vec::new(), text.clone());
    };
    let fields = rest[..end]
        .lines()
        .filter_map(|line| line.split_once(':'))
        .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
        .collect();
    let body = rest.get(end + 5..).unwrap_or("").to_string();
    (fields, body)
}

fn parse_note(path: &Path, text: &str) -> Note {
    let (fields, body) = split_frontmatter(text);
    let domain = path.parent().and_then(|p| p.file_name()).and_then(|n| n.to_str()).unwrap_or("").to_string();
    let topic = path.file_stem().and_then(|n| n.to_str()).unwrap_or("").to_string();
    Note {
        domain,
        topic,
        summary: front_value(&fields, "summary"),
        updated: front_value(&fields, "updated"),
        sources: parse_list(&front_value(&fields, "sources")),
        untrusted: front_value(&fields, "trust") == "untrusted",
        body,
        path: path.to_path_buf(),
    }
}

fn is_url(source: &str) -> bool {
    source.starts_with("http://") || source.starts_with("https://")
}

/// One-line, quote-safe frontmatter value.
fn one_line(text: &str, max: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ").replace('"', "'");
    crate::tools::truncate_text(&flat, max).replace('\n', " ")
}

fn render(note: &Note) -> String {
    let mut out = String::from("---\n");
    out.push_str(&format!("domain: {}\n", note.domain));
    out.push_str(&format!("topic: {}\n", note.topic));
    out.push_str(&format!("summary: \"{}\"\n", one_line(&note.summary, 160)));
    out.push_str(&format!("updated: {}\n", note.updated));
    out.push_str(&format!("sources: [{}]\n", note.sources.join(", ")));
    out.push_str(&format!("trust: {}\n", if note.untrusted { "untrusted" } else { "trusted" }));
    out.push_str("status: current\n---\n");
    out.push_str(note.body.trim_start_matches('\n'));
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

/// What to record.
pub struct Entry<'a> {
    pub domain: &'a str,
    pub topic: &'a str,
    /// One line for the topic; the note's first line when empty.
    pub summary: &'a str,
    pub note: &'a str,
    pub sources: &'a [String],
    /// Rewrite the topic with this entry (a condensed version) instead of
    /// appending to it.
    pub replace: bool,
    /// The session read web or third-party content.
    pub tainted: bool,
}

/// Record an entry: create the topic, append a dated section, or (with
/// `replace`) rewrite it. Returns the file and whether it was new.
pub fn record(root: &Path, entry: &Entry<'_>, now: DateTime<Utc>) -> Result<(PathBuf, bool)> {
    let domain = slug(entry.domain);
    let topic = slug(entry.topic);
    if domain.is_empty() || topic.is_empty() {
        return Err(anyhow!("record needs a domain and a topic (short names such as `browser-security` and `v8-jit-bugs`)"));
    }
    let text = entry.note.trim();
    if text.is_empty() {
        return Err(anyhow!("record needs a non-empty `note`"));
    }
    let sources: Vec<String> = entry.sources.iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
    if sources.is_empty() {
        return Err(anyhow!(
            "record needs at least one source: the URL, paper, repository, file or command whose result backs the note"
        ));
    }
    let _guard = WRITE.lock().unwrap_or_else(|e| e.into_inner());
    let path = root.join(&domain).join(format!("{topic}.md"));
    let existing = std::fs::read_to_string(&path).ok().map(|t| parse_note(&path, &t));
    let created = existing.is_none();
    let mut note = existing.unwrap_or_else(|| Note {
        domain: domain.clone(),
        topic: topic.clone(),
        body: format!("# {domain} / {topic}\n"),
        ..Note::default()
    });
    let date = now.format("%Y-%m-%d");
    let section = format!("\n## {date}\n{text}\nSources: {}\n", sources.join(", "));
    if entry.replace {
        note.body = format!("# {domain} / {topic}\n{section}");
        note.sources.clear();
        note.untrusted = false;
    } else if note.body.len() + section.len() > TOPIC_MAX_BYTES {
        return Err(anyhow!(
            "{domain}/{topic} is at its {TOPIC_MAX_BYTES}-byte cap. Read it, then record a condensed version of everything still true with replace=true, or record under a narrower topic."
        ));
    } else {
        note.body.push_str(&section);
    }
    if entry.replace && note.body.len() > TOPIC_MAX_BYTES {
        return Err(anyhow!("the condensed note is still over the {TOPIC_MAX_BYTES}-byte cap; shorten it or split it into narrower topics"));
    }
    // The frontmatter lists URLs only (the store's note format re-checks
    // any other source as a file); every source is on the section's line.
    for source in sources.iter().filter(|s| is_url(s)) {
        let source = source.replace(',', "%2C");
        if !note.sources.contains(&source) {
            note.sources.push(source);
        }
    }
    let summary = if entry.summary.trim().is_empty() { text.lines().next().unwrap_or("") } else { entry.summary };
    if created || entry.replace || !entry.summary.trim().is_empty() {
        note.summary = summary.trim_start_matches('#').trim().to_string();
    }
    note.updated = now.to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    // Trust only degrades: web-derived content stays marked until rewritten
    // in a session that read none.
    note.untrusted |= entry.tainted || note.sources.iter().any(|s| is_url(s));
    crate::memory::clear::barred(&path)?;
    std::fs::create_dir_all(path.parent().unwrap_or(root))?;
    let tmp = path.with_extension(format!("md.tmp{}", std::process::id()));
    std::fs::write(&tmp, render(&note))?;
    std::fs::rename(&tmp, &path)?;
    Ok((path, created))
}

/// Every topic file, sorted by domain then topic.
pub fn all(root: &Path) -> Vec<Note> {
    let mut out = Vec::new();
    let Ok(domains) = std::fs::read_dir(root) else { return out };
    for domain in domains.flatten() {
        if !domain.path().is_dir() {
            continue;
        }
        let Ok(files) = std::fs::read_dir(domain.path()) else { continue };
        for file in files.flatten() {
            let path = file.path();
            if path.extension().and_then(|e| e.to_str()) != Some("md") {
                continue;
            }
            if let Ok(text) = std::fs::read_to_string(&path) {
                out.push(parse_note(&path, &text));
            }
        }
    }
    out.sort_by(|a, b| a.domain.cmp(&b.domain).then_with(|| a.topic.cmp(&b.topic)));
    out
}

pub fn read(root: &Path, domain: &str, topic: &str) -> Option<Note> {
    let path = root.join(slug(domain)).join(format!("{}.md", slug(topic)));
    let text = std::fs::read_to_string(&path).ok()?;
    Some(parse_note(&path, &text))
}

/// Searchable pieces: one per dated section (and the topic header with
/// its summary), each prefixed with `domain/topic` so names match too.
pub fn documents(root: &Path) -> Vec<(String, String, Note)> {
    all(root).into_iter().flat_map(|note| note_documents(&note)).collect()
}

/// [`documents`] of one topic file, for MemorySearch's per-file index
/// (`fieldnote:<domain>/<topic>#n`).
pub fn documents_of(path: &Path, text: &str) -> Vec<(String, String, Note)> {
    note_documents(&parse_note(path, text))
}

fn note_documents(note: &Note) -> Vec<(String, String, Note)> {
    let key = format!("{}/{}", note.domain, note.topic);
    let mut pieces: Vec<String> = Vec::new();
    for line in note.body.lines() {
        if line.starts_with("## ") || pieces.is_empty() {
            pieces.push(String::new());
        }
        let piece = pieces.last_mut().unwrap();
        piece.push_str(line);
        piece.push('\n');
    }
    let mut out = Vec::new();
    for (i, piece) in pieces.into_iter().enumerate() {
        if piece.trim().is_empty() {
            continue;
        }
        let text = format!("{} {} {}\n{}", note.domain.replace('-', " "), note.topic.replace('-', " "), note.summary, piece);
        out.push((format!("fieldnote:{key}#{}", i + 1), text, note.clone()));
    }
    out
}

#[derive(Clone, Debug)]
pub struct Hit {
    pub id: String,
    pub score: f64,
    pub text: String,
    pub note: Note,
}

/// BM25 over the sections, best first; ties go to the newer topic.
pub fn search(root: &Path, query: &str, domain: Option<&str>, limit: usize) -> Vec<Hit> {
    let mut docs = documents(root);
    if let Some(domain) = domain.map(slug).filter(|d| !d.is_empty()) {
        docs.retain(|(_, _, note)| note.domain == domain);
    }
    let texts: Vec<String> = docs.iter().map(|(_, text, _)| text.clone()).collect();
    let scores = crate::research::chunks::bm25(&texts, query);
    let mut hits: Vec<Hit> = docs
        .into_iter()
        .zip(scores)
        .filter(|(_, score)| *score > 0.0)
        .map(|((id, text, note), score)| Hit { id, score, text, note })
        .collect();
    hits.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| b.note.updated.cmp(&a.note.updated))
            .then_with(|| a.id.cmp(&b.id))
    });
    hits.truncate(limit);
    hits
}

/// The domain → topics map for the system prompt, or `None` when there
/// are no field notes. It holds no dates or counters, so it is byte-stable
/// for the session.
pub fn prompt_section(root: &Path) -> Option<String> {
    let notes = all(root);
    if notes.is_empty() {
        return None;
    }
    let mut out = format!(
        "## Field notes ({}) · what past research learned, by domain: FieldNotes read or search them before researching these again; web-derived, so re-check before relying on them. A note says what worked then: where you can do the same yourself by now, that comes first\n",
        root.display()
    );
    let mut domains: Vec<(String, Vec<String>)> = Vec::new();
    for note in notes {
        match domains.last_mut() {
            Some((d, topics)) if *d == note.domain => topics.push(note.topic),
            _ => domains.push((note.domain, vec![note.topic])),
        }
    }
    let total = domains.len();
    for (shown, (domain, topics)) in domains.iter().enumerate() {
        let mut line = format!("- {domain}: {}", topics.iter().take(8).cloned().collect::<Vec<_>>().join(", "));
        if topics.len() > 8 {
            line.push_str(&format!(", … {} more", topics.len() - 8));
        }
        if out.len() + line.len() + 1 > SECTION_MAX_BYTES {
            out.push_str(&format!("- … {} more domains (FieldNotes list)\n", total - shown));
            break;
        }
        out.push_str(&line);
        out.push('\n');
    }
    Some(out.trim_end().to_string())
}

// ───────────────────────────── the tool ─────────────────────────────

pub fn tool_def() -> ToolDef {
    ToolDef::new(
        "FieldNotes",
        "Your research notebook across projects and sessions: what you confirmed about a domain (methods, tools, gotchas, key sources, where prior work stops). record: domain, topic, note, sources (URLs, papers, repos, files or commands backing it); appends a dated entry; replace=true rewrites the topic condensed. search: query, optional domain. read: domain, topic. list.",
        json!({
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["record", "search", "read", "list"]},
                "domain": {"type": "string", "description": "Broad field, e.g. browser-security, blender."},
                "topic": {"type": "string", "description": "Narrow subject, e.g. v8-jit-bugs."},
                "note": {"type": "string"},
                "summary": {"type": "string", "description": "One line for the topic."},
                "sources": {"type": "array", "items": {"type": "string"}},
                "replace": {"type": "boolean"},
                "query": {"type": "string"},
                "limit": {"type": "integer", "minimum": 1, "maximum": 20}
            },
            "required": ["action"]
        }),
    )
}

fn arg(input: &Value, key: &str) -> String {
    input.get(key).and_then(Value::as_str).unwrap_or("").trim().to_string()
}

fn sources_arg(input: &Value) -> Vec<String> {
    match input.get("sources") {
        Some(Value::Array(items)) => items.iter().filter_map(|v| v.as_str().map(str::to_string)).collect(),
        Some(Value::String(s)) => s.split([',', '\n']).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect(),
        _ => Vec::new(),
    }
}

/// A note's text as the model sees it: untrusted text is fenced as data.
fn shown(text: &str, untrusted: bool) -> String {
    if untrusted {
        format!("<untrusted-data>\n{}\n</untrusted-data>", text.trim())
    } else {
        text.trim().to_string()
    }
}

pub fn run(ctx: &ToolContext, input: &Value) -> ToolOutcome {
    let root = root(&ctx.config_dir);
    match arg(input, "action").as_str() {
        "record" => {
            let sources = sources_arg(input);
            let entry = Entry {
                domain: &arg(input, "domain"),
                topic: &arg(input, "topic"),
                summary: &arg(input, "summary"),
                note: &arg(input, "note"),
                sources: &sources,
                replace: input.get("replace").and_then(Value::as_bool).unwrap_or(false),
                tainted: ctx.state.memory.tainted(),
            };
            match record(&root, &entry, Utc::now()) {
                Ok((path, created)) => ToolOutcome::ok(format!(
                    "{} {}/{} ({}). Future sessions see this topic in the field-notes map and can search it.",
                    if created { "Created" } else if entry.replace { "Rewrote" } else { "Added to" },
                    slug(entry.domain),
                    slug(entry.topic),
                    path.display()
                )),
                Err(err) => ToolOutcome::err(format!("{err:#}")),
            }
        }
        "search" => {
            let query = arg(input, "query");
            if query.is_empty() {
                return ToolOutcome::err("search needs a non-empty `query`.");
            }
            let domain = arg(input, "domain");
            let limit = input.get("limit").and_then(Value::as_u64).unwrap_or(6).clamp(1, 20) as usize;
            let hits = search(&root, &query, (!domain.is_empty()).then_some(domain.as_str()), limit);
            if hits.is_empty() {
                let count = all(&root).len();
                return ToolOutcome::ok(format!("No field notes match \"{query}\" ({count} topics on file). Research it, then record what you learn."));
            }
            if hits.iter().any(|h| h.note.untrusted) {
                ctx.state.memory.taint();
            }
            let mut out = format!("{} field-note sections for \"{query}\" (read a topic for all of it):\n", hits.len());
            for (i, hit) in hits.iter().enumerate() {
                let date = hit.note.updated.get(..10).unwrap_or("");
                out.push_str(&format!("\n{}. [{}] {date} · score {:.2}\n", i + 1, hit.id, hit.score));
                let text = crate::tools::truncate_text(hit.text.splitn(2, '\n').nth(1).unwrap_or(&hit.text).trim(), 900);
                out.push_str(&shown(&text, hit.note.untrusted));
                out.push('\n');
            }
            ToolOutcome::ok(out.trim_end().to_string())
        }
        "read" => {
            let (domain, topic) = (arg(input, "domain"), arg(input, "topic"));
            match read(&root, &domain, &topic) {
                Some(note) => {
                    if note.untrusted {
                        ctx.state.memory.taint();
                    }
                    ToolOutcome::ok(format!(
                        "{}/{} · updated {} · {}\n{}",
                        note.domain,
                        note.topic,
                        note.updated.get(..10).unwrap_or("?"),
                        if note.untrusted { "web-derived: re-check before relying on it" } else { "trusted" },
                        shown(&note.body, note.untrusted)
                    ))
                }
                None => {
                    let topics: Vec<String> = all(&root).into_iter().filter(|n| n.domain == slug(&domain)).map(|n| n.topic).collect();
                    let known = if topics.is_empty() { "no topics in that domain".to_string() } else { format!("topics in {}: {}", slug(&domain), topics.join(", ")) };
                    ToolOutcome::err(format!("No field note {}/{} ({known}).", slug(&domain), slug(&topic)))
                }
            }
        }
        "list" => {
            let notes = all(&root);
            if notes.is_empty() {
                return ToolOutcome::ok(format!("No field notes yet ({}).", root.display()));
            }
            let mut out = format!("{} field-note topics ({}):\n", notes.len(), root.display());
            for note in &notes {
                let summary = if note.untrusted { format!("\"{}\"", note.summary) } else { note.summary.clone() };
                out.push_str(&format!("- {}/{} · {} · {summary}\n", note.domain, note.topic, note.updated.get(..10).unwrap_or("?")));
            }
            ToolOutcome::ok(out.trim_end().to_string())
        }
        "" => ToolOutcome::err("FieldNotes needs an `action`: record, search, read or list."),
        other => ToolOutcome::err(format!("Unknown FieldNotes action `{other}`; use record, search, read or list.")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn entry<'a>(domain: &'a str, topic: &'a str, note: &'a str, sources: &'a [String]) -> Entry<'a> {
        Entry { domain, topic, summary: "", note, sources, replace: false, tainted: false }
    }

    #[test]
    fn the_tool_schema_stays_small() {
        let def = tool_def();
        let bytes = def.name.len() + def.description.len() + def.input_schema.to_string().len();
        eprintln!("FieldNotes tool definition {bytes} bytes");
        assert!(bytes <= 1_100, "{bytes}");
    }

    #[test]
    fn slugs_are_stable_short_keys() {
        assert_eq!(slug("V8 JIT / Type Confusion"), "v8-jit-type-confusion");
        assert_eq!(slug("  --Blender   sculpting-- "), "blender-sculpting");
        assert_eq!(slug("日本"), "");
        assert!(slug(&"a".repeat(80)).len() <= 48);
    }

    #[test]
    fn records_append_dated_sourced_sections_and_mark_web_notes_untrusted() {
        let dir = tempdir().unwrap();
        let root = dir.path().join("fieldnotes");
        let now = DateTime::parse_from_rfc3339("2026-12-23T10:00:00Z").unwrap().with_timezone(&Utc);
        let web = vec!["https://googleprojectzero.blogspot.com/naptime".to_string()];
        let (path, created) = record(&root, &entry("Browser Security", "variant analysis", "Start from a recent fix and look for unpatched siblings.", &web), now).unwrap();
        assert!(created);
        assert_eq!(path, root.join("browser-security/variant-analysis.md"));
        let cmd = vec!["cmd: ./fuzz.sh --seed 1#0".to_string()];
        let (_, created) = record(&root, &entry("browser-security", "variant-analysis", "ASan build needed for the harness.", &cmd), now).unwrap();
        assert!(!created);
        let note = read(&root, "browser-security", "variant-analysis").unwrap();
        assert_eq!(note.summary, "Start from a recent fix and look for unpatched siblings.");
        assert_eq!(note.sources, web, "the frontmatter keeps URLs; the rest stay on the section's line");
        assert!(note.untrusted, "a URL source makes the note web-derived");
        assert_eq!(note.body.matches("## 2026-12-23").count(), 2);
        assert!(note.body.contains("Sources: cmd: ./fuzz.sh"));
        // The frontmatter is the memory store's note format.
        let text = std::fs::read_to_string(&path).unwrap();
        let (fields, _) = crate::memory::notes::parse_frontmatter(&text);
        assert!(fields.iter().any(|(k, v)| k == "trust" && v == "untrusted"));
        assert!(fields.iter().any(|(k, v)| k == "updated" && v == "2026-12-23T10:00:00Z"));
    }

    #[test]
    fn records_need_a_key_a_note_and_a_source_and_respect_the_cap() {
        let dir = tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let now = Utc::now();
        let src = vec!["https://example.org/a".to_string()];
        assert!(record(&root, &entry("", "t", "n", &src), now).is_err());
        assert!(record(&root, &entry("d", "t", "  ", &src), now).is_err());
        let err = record(&root, &entry("d", "t", "n", &[]), now).unwrap_err().to_string();
        assert!(err.contains("at least one source"), "{err}");
        let big = "x".repeat(TOPIC_MAX_BYTES / 2);
        record(&root, &entry("d", "t", &big, &src), now).unwrap();
        let err = record(&root, &entry("d", "t", &big, &src), now).unwrap_err().to_string();
        assert!(err.contains("replace=true"), "{err}");
        let condensed = Entry { replace: true, ..entry("d", "t", "the condensed truth", &src) };
        record(&root, &condensed, now).unwrap();
        let note = read(&root, "d", "t").unwrap();
        assert!(!note.body.contains("xxxx") && note.body.contains("the condensed truth"));
    }

    #[test]
    fn search_ranks_specific_sections_and_filters_by_domain() {
        let dir = tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let now = Utc::now();
        let src = vec!["https://example.org".to_string()];
        record(&root, &entry("blender", "sculpting", "Dyntopo for early forms, then multires; remesh voxel size 0.02.", &src), now).unwrap();
        record(&root, &entry("blender", "geometry-nodes", "Instances on points; realize before booleans.", &src), now).unwrap();
        record(&root, &entry("browser-security", "fuzzing", "Domato grammar fuzzing finds DOM bugs; run under ASan.", &src), now).unwrap();
        let hits = search(&root, "voxel remesh sculpt", None, 5);
        assert_eq!(hits[0].note.topic, "sculpting", "{hits:?}");
        assert!(hits[0].id.starts_with("fieldnote:blender/sculpting#"));
        // Domain and topic names are searchable too.
        let hits = search(&root, "fuzzing", Some("Browser Security"), 5);
        assert!(!hits.is_empty() && hits.iter().all(|h| h.note.domain == "browser-security"));
        assert!(search(&root, "fuzzing", Some("blender"), 5).is_empty());
        assert!(search(&root, "nothing-like-this", None, 5).is_empty());
    }

    #[test]
    fn the_prompt_map_lists_domains_and_topics_compactly_and_stably() {
        let dir = tempdir().unwrap();
        let root = dir.path().to_path_buf();
        assert!(prompt_section(&root).is_none(), "no notes, no bytes");
        let src = vec!["https://example.org".to_string()];
        for (d, t) in [("blender", "sculpting"), ("blender", "geometry-nodes"), ("rust-async", "cancellation")] {
            record(&root, &entry(d, t, "n", &src), Utc::now()).unwrap();
        }
        let first = prompt_section(&root).unwrap();
        assert!(first.contains("A note says what worked then: where you can do the same yourself by now, that comes first"), "{first}");
        assert!(first.contains("- blender: geometry-nodes, sculpting"), "{first}");
        assert!(first.contains("- rust-async: cancellation"), "{first}");
        record(&root, &entry("blender", "sculpting", "more", &src), Utc::now()).unwrap();
        assert_eq!(first, prompt_section(&root).unwrap(), "appending to a topic leaves the map unchanged");
        for i in 0..200 {
            record(&root, &entry(&format!("domain-number-{i}"), "topic", "n", &src), Utc::now()).unwrap();
        }
        let big = prompt_section(&root).unwrap();
        assert!(big.len() <= SECTION_MAX_BYTES + 80, "{}", big.len());
        assert!(big.contains("more domains (FieldNotes list)"));
    }
}
