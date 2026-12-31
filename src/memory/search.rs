//! MemorySearch: in-process BM25 over the episode log, notes, registers,
//! decisions, inbox proposals, the research cache (`.meccha/research/`)
//! and, on request, the session logs themselves (`history` scope).
//!
//! The index is lazy and incremental: each file's documents and postings
//! are cached by path, length and modification time (append-only session
//! logs are extended from where they were last read), so a search only
//! re-reads what changed, and it scores through the cached postings
//! without copying the corpus.
//!
//! Ranking: BM25 (k1 1.2, b 0.75) with a boosted key field (id, path,
//! title, register key: term frequency ×2), raw tokens plus a
//! conservative stem, superseded entries ×0.5 unless the query looks back
//! in time, then reciprocal rank fusion (k 60) with a second ranking by
//! activation (reads of notes, recency of dated entries) among the hits
//! scoring at least half the best one. Dates in the
//! query (`2026-11`, `since 2026-12-01`, `before …`, `as of …`) and the
//! `since`/`until`/`as_of` parameters filter by time; near-duplicate hits
//! collapse into one.

use super::{episodes, kind_of_rel, notes, registers, Kind, Scope, Trust};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

const K1: f64 = 1.2;
const B: f64 = 0.75;
const CHUNK: usize = 1_500;
/// Term frequency multiplier for the key field (BM25F-lite).
const KEY_BOOST: u32 = 2;
const SUPERSEDED_WEIGHT: f64 = 0.5;
const RRF_K: f64 = 60.0;
/// Weight of the activation/recency ranking in the fusion (BM25 is 1).
const SECOND_WEIGHT: f64 = 0.25;
const CANDIDATES: usize = 200;
/// Hits within this fraction of the best BM25 score are re-ranked by
/// fusion with activation; weaker ones keep BM25 order below them.
const BAND: f64 = 0.5;
const DUPLICATE_SIMILARITY: f64 = 0.8;

#[derive(Clone, Debug)]
pub struct Doc {
    /// Citable id: `ep:<event>`, `note:<path>#<n>`, `q3`, `d2`, `adr:0004`,
    /// `claim:<key>`, `c1`, `research:<path>#<n>`, `inbox:<file>`,
    /// `h:<session8>:<n>`.
    pub id: String,
    /// `episode`, `note`, `question`, `dead_end`, `decision`, `claim`,
    /// `conflict`, `research`, `inbox`, `history`, `fieldnote`.
    pub kind: &'static str,
    pub text: String,
    pub ts: String,
    pub trust: Trust,
    pub flags: String,
    /// A value or record that a newer one replaced (kept, ranked lower).
    pub superseded: bool,
    /// When a claim's value held: observed-from, and until (the time the
    /// next value was observed), for `as_of` queries.
    pub valid: Option<(String, Option<String>)>,
    /// The event this is one piece of, where there are more.
    whole: Option<Arc<str>>,
    /// The note this chunk belongs to (for activation ranking).
    note: Option<(PathBuf, String)>,
    len: usize,
}

impl Doc {
    pub fn new(id: String, kind: &'static str, text: String, ts: String, trust: Trust) -> Self {
        Self { id, kind, text, ts, trust, flags: String::new(), superseded: false, valid: None, whole: None, note: None, len: 0 }
    }
}

pub(super) fn is_cjk(c: char) -> bool {
    matches!(c as u32, 0x3040..=0x30ff | 0x3400..=0x4dbf | 0x4e00..=0x9fff | 0xac00..=0xd7af | 0xf900..=0xfaff)
}

/// A conservative stem for ASCII words: strip one common suffix (`ing`,
/// `ed`, `es`, `s`) only when at least four characters remain. Language
/// neutral enough to do no harm elsewhere: non-ASCII words keep their form.
pub fn stem(word: &str) -> Option<String> {
    if !word.chars().all(|c| c.is_ascii_lowercase()) {
        return None;
    }
    for suffix in ["ing", "ed", "es", "s"] {
        if let Some(base) = word.strip_suffix(suffix) {
            if base.len() >= 4 && !(suffix == "s" && base.ends_with('s')) {
                return Some(base.to_string());
            }
        }
    }
    None
}

/// Lower-cased alphanumeric words; camelCase and snake_case also yield
/// their parts; CJK text is indexed per character. Language-agnostic.
pub fn tokenize(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut word = String::new();
    let flush = |word: &mut String, out: &mut Vec<String>| {
        if word.is_empty() {
            return;
        }
        let lower = word.to_lowercase();
        // camelCase parts.
        let mut parts: Vec<String> = Vec::new();
        let mut current = String::new();
        let chars: Vec<char> = word.chars().collect();
        for (i, c) in chars.iter().enumerate() {
            let boundary = i > 0 && c.is_uppercase() && chars[i - 1].is_lowercase();
            if boundary && !current.is_empty() {
                parts.push(current.to_lowercase());
                current.clear();
            }
            current.push(*c);
        }
        if !current.is_empty() {
            parts.push(current.to_lowercase());
        }
        if parts.len() > 1 {
            out.extend(parts.into_iter().filter(|p| p.chars().count() > 1));
        }
        if lower.chars().count() > 1 || lower.chars().all(|c| c.is_ascii_digit()) {
            out.push(lower);
        }
        word.clear();
    };
    for c in text.chars() {
        if is_cjk(c) {
            flush(&mut word, &mut out);
            out.push(c.to_string());
        } else if c.is_alphanumeric() {
            word.push(c);
        } else {
            flush(&mut word, &mut out);
        }
    }
    flush(&mut word, &mut out);
    out
}

/// Tokens plus their stems (indexing and querying use the same).
fn terms_of(text: &str) -> Vec<String> {
    let mut out = tokenize(text);
    let stems: Vec<String> = out.iter().filter_map(|t| stem(t)).collect();
    out.extend(stems);
    out
}

/// The words of a query that are written as one name with a sign in it
/// (`R-13061`, `src/main.rs`): their parts are terms, and a text that has the
/// whole name means it, where one that has a part of it may not.
fn names_in(query: &str) -> Vec<String> {
    let mut out: Vec<String> = query
        .split_whitespace()
        .map(|word| word.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase())
        .filter(|word| word.chars().any(|c| !c.is_alphanumeric()))
        .collect();
    out.sort();
    out.dedup();
    out
}

/// Whether `text` has `name` as a word of its own.
fn has_name(text: &str, name: &str) -> bool {
    let text = text.to_lowercase();
    let found = text.match_indices(name).any(|(at, _)| {
        let before = text[..at].chars().next_back();
        let after = text[at + name.len()..].chars().next();
        !before.is_some_and(char::is_alphanumeric) && !after.is_some_and(char::is_alphanumeric)
    });
    found
}

/// The rarest part of a name, by how many texts have it; `None` when no text
/// has all the parts.
fn rarest(name: &str, count: impl Fn(&str) -> usize) -> Option<(String, usize)> {
    let parts: Vec<(String, usize)> = tokenize(name).into_iter().map(|part| (count(&part), part)).map(|(n, part)| (part, n)).collect();
    if parts.iter().any(|(_, n)| *n == 0) {
        return None;
    }
    parts.into_iter().min_by_key(|(_, n)| *n)
}

/// Split long text into chunks on paragraph or line boundaries.
fn chunks(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    for line in text.lines() {
        let heading = line.starts_with('#') && !current.trim().is_empty();
        if heading || current.len() + line.len() > CHUNK {
            if !current.trim().is_empty() {
                out.push(std::mem::take(&mut current));
            }
            current.clear();
        }
        current.push_str(line);
        current.push('\n');
    }
    if !current.trim().is_empty() {
        out.push(current);
    }
    out
}

/// Documents of one file with their postings: term → (doc, weighted tf).
#[derive(Default)]
struct Indexed {
    docs: Vec<Doc>,
    postings: HashMap<String, Vec<(u32, u32)>>,
}

impl Indexed {
    /// Add a document: `key` is its boosted field, `extra` text that is
    /// searchable but not shown (expansion from cited events).
    fn push(&mut self, mut doc: Doc, key: &str, extra: &str) {
        let index = self.docs.len() as u32;
        let mut tf: HashMap<String, u32> = HashMap::new();
        let mut len = 0;
        for term in terms_of(&doc.text).into_iter().chain(terms_of(extra)) {
            *tf.entry(term).or_insert(0) += 1;
            len += 1;
        }
        for term in terms_of(key) {
            *tf.entry(term).or_insert(0) += KEY_BOOST;
            len += 1;
        }
        doc.len = len;
        for (term, count) in tf {
            self.postings.entry(term).or_default().push((index, count));
        }
        self.docs.push(doc);
    }
}

/// Text of the episode events cited by id, for key expansion.
type EpisodeText = HashMap<String, String>;

fn expansion(ids: &[String], episodes: &EpisodeText) -> String {
    ids.iter()
        .filter_map(|id| id.trim().strip_prefix("ep:"))
        .filter_map(|id| episodes.get(id))
        .map(|t| crate::tools::truncate_text(t, 600))
        .collect::<Vec<_>>()
        .join("\n")
}

fn day(ts: &str) -> &str {
    ts.get(..10).unwrap_or(ts)
}

/// One file's documents, built from its text.
fn docs_for(root: &Path, scope: Scope, rel: &str, path: &Path, episodes: &dyn Fn() -> Arc<EpisodeText>) -> Indexed {
    let prefix = if scope == Scope::Global { "global:" } else if scope == Scope::Local { "local:" } else { "" };
    let mut out = Indexed::default();
    let Ok(text) = std::fs::read_to_string(path) else { return out };
    let kind = kind_of_rel(rel);
    // Field notes (global store): one document per dated section.
    if scope == Scope::Global && rel.starts_with(&format!("{}/", crate::fieldnotes::DIR)) && rel.ends_with(".md") {
        for (id, body, note) in crate::fieldnotes::documents_of(path, &text) {
            let trust = if note.untrusted { Trust::Untrusted } else { Trust::Trusted };
            let key = format!("{id} {}/{} {}", note.domain, note.topic, note.summary);
            out.push(Doc::new(id, "fieldnote", body, note.updated.clone(), trust), &key, "");
        }
        return out;
    }
    match kind {
        Kind::Episode => {
            for line in text.lines() {
                if let Ok(event) = serde_json::from_str::<episodes::Event>(line) {
                    let body = format!("{} {}", event.kind.replace('_', " "), event.text);
                    let id = format!("{prefix}ep:{}", event.id);
                    // An event derived from others (a fail→pass transition
                    // from the failure) is found by their words too.
                    let mut extra = if event.derived_from.iter().any(|d| d.starts_with("ep:")) { expansion(&event.derived_from, &episodes()) } else { String::new() };
                    // Long events (digests, reports) are indexed in chunks
                    // that all cite the event.
                    let pieces = chunks(&body);
                    let whole: Option<Arc<str>> = (pieces.len() > 1).then(|| body.as_str().into());
                    for piece in pieces {
                        let doc = Doc { whole: whole.clone(), ..Doc::new(id.clone(), "episode", piece, event.ts.clone(), event.trust) };
                        out.push(doc, &format!("{id} {}", event.kind), &std::mem::take(&mut extra));
                    }
                }
            }
        }
        Kind::Note | Kind::Decision => {
            let base = super::store_base(root, scope);
            let info = notes::inspect(&base, rel, &text, None);
            let (fields, body) = notes::parse_frontmatter(&text);
            let (id_prefix, doc_kind) = if kind == Kind::Decision {
                let number = rel.trim_start_matches("decisions/").get(..4).unwrap_or("0000").to_string();
                (format!("{prefix}adr:{number}"), "decision")
            } else {
                (format!("{prefix}note:{rel}"), "note")
            };
            let untrusted = info.trust == Trust::Untrusted || body.contains("- Trust: untrusted");
            let trust = if untrusted { Trust::Untrusted } else { Trust::Trusted };
            let ts = info.updated.map(|u| u.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)).unwrap_or_default();
            let status_line = body.lines().find_map(|l| l.trim().strip_prefix("- Status:")).map(|v| v.trim().to_string()).unwrap_or_default();
            let superseded = info.status == super::Status::Superseded || status_line.starts_with("superseded") || status_line.starts_with("retracted");
            let mut flags = info.flags();
            if kind == Kind::Decision && superseded {
                flags = format!("({status_line})");
            }
            let title = fields.iter().find(|(k, _)| k == "description" || k == "summary").map(|(_, v)| v.clone()).unwrap_or_default();
            let pieces = chunks(&body);
            let many = pieces.len() > 1;
            for (i, piece) in pieces.into_iter().enumerate() {
                let id = if many && kind == Kind::Note { format!("{id_prefix}#{}", i + 1) } else { id_prefix.clone() };
                // Learnings cite the outcomes they rest on: those events'
                // words find them too.
                let cited: Vec<String> = piece.split(|c: char| c.is_whitespace() || matches!(c, '(' | ')' | ',' | ';')).filter(|w| w.starts_with("ep:")).map(str::to_string).collect();
                let extra = if cited.is_empty() { String::new() } else { expansion(&cited, &episodes()) };
                let mut doc = Doc::new(id.clone(), doc_kind, piece, ts.clone(), trust);
                doc.flags = flags.clone();
                doc.superseded = superseded;
                doc.note = Some((root.to_path_buf(), rel.to_string()));
                out.push(doc, &format!("{id} {rel} {title}"), &extra);
            }
        }
        Kind::Register => match rel {
            registers::QUESTIONS => {
                for q in registers::questions(root) {
                    let text = format!("question {} [{}] {} evidence: {}", q.id, q.state, q.text, q.evidence.join(", "));
                    let extra = expansion(&q.evidence, &episodes());
                    let mut doc = Doc::new(format!("{prefix}{}", q.id), "question", text, q.updated, q.trust);
                    doc.superseded = q.state == "refuted";
                    out.push(doc, &q.id, &extra);
                }
            }
            registers::DEAD_ENDS => {
                for d in registers::dead_ends(root) {
                    let text = format!("dead end {}: tried {} — failed because {} evidence: {}", d.id, d.tried, d.why, d.evidence.join(", "));
                    let extra = expansion(&d.evidence, &episodes());
                    out.push(Doc::new(format!("{prefix}{}", d.id), "dead_end", text, d.ts, d.trust), &format!("{} {}", d.id, d.tried), &extra);
                }
            }
            registers::CLAIMS => {
                // Every value ever recorded: the current one per key, and
                // the history of what it was, labelled and ranked lower.
                for line in registers::claim_history(root) {
                    let c = &line.claim;
                    if c.retracted {
                        continue;
                    }
                    let text = format!("claim {}: {} (by {}; sources {})", c.key, c.value, c.by, c.sources.join(", "));
                    let observed = c.observed_at.clone().unwrap_or_else(|| c.ts.clone());
                    let mut doc = Doc::new(format!("{prefix}claim:{}", c.key), "claim", text, c.ts.clone(), c.trust);
                    if let Some(next) = &line.superseded_by {
                        doc.superseded = true;
                        doc.flags = if next.retracted {
                            format!("(withdrawn {})", day(&next.ts))
                        } else {
                            format!("(superseded {} → \"{}\")", day(&next.ts), next.value.replace('"', "'"))
                        };
                        doc.valid = Some((observed, Some(next.observed_at.clone().unwrap_or_else(|| next.ts.clone()))));
                    } else {
                        doc.valid = Some((observed, None));
                    }
                    let extra = expansion(&c.sources, &episodes());
                    out.push(doc, &format!("claim:{} {}", c.key, c.key), &extra);
                }
            }
            registers::CONFLICTS => {
                for c in registers::conflicts(root) {
                    let sides: Vec<String> = c.sides.iter().map(|s| format!("\"{}\" ({})", s.value, s.by)).collect();
                    let text = format!("CONFLICT {} [{}] {}: {} {}", c.id, c.state, c.key, sides.join(" vs "), c.resolution.clone().map(|r| format!("resolved: {r}")).unwrap_or_default());
                    out.push(Doc::new(format!("{prefix}{}", c.id), "conflict", text, c.ts, Trust::Trusted), &format!("{} {}", c.id, c.key), "");
                }
            }
            _ => {}
        },
        Kind::Inbox if rel.ends_with(".json") && !rel.starts_with("inbox/merged/") && !rel.starts_with("inbox/left/") => {
            if let Ok(p) = serde_json::from_str::<registers::Proposal>(&text) {
                let body = format!("proposal from {} ({}): {}", p.by, p.action, p.input);
                let id = format!("{prefix}inbox:{}", rel.trim_start_matches("inbox/"));
                out.push(Doc::new(id.clone(), "inbox", body, p.ts, p.trust), &id, "");
            }
        }
        _ => {}
    }
    out
}

fn research_docs(rel: &str, path: &Path) -> Indexed {
    let mut out = Indexed::default();
    let Ok(bytes) = std::fs::read(path) else { return out };
    if bytes.len() > 4_000_000 || bytes.iter().take(4096).any(|b| *b == 0) {
        return out;
    }
    let text = String::from_utf8_lossy(&bytes);
    for (i, piece) in chunks(&text).into_iter().enumerate() {
        let id = format!("research:{rel}#{}", i + 1);
        out.push(Doc::new(id.clone(), "research", piece, String::new(), Trust::Untrusted), &format!("{id} {rel}"), "");
    }
    out
}

/// Extend a session log's documents with the messages appended since.
fn extend_history(log: &Path, session: &str, indexed: &mut Indexed, from: usize) -> usize {
    let entries = super::history::entries(log);
    for entry in entries.iter().skip(from) {
        let Some((_, message)) = super::history::read_message(log, entry.n) else { continue };
        let id = super::history::id_of(session, entry.n);
        let mut text = String::new();
        let mut untrusted = false;
        for block in &message.content {
            match block {
                crate::provider::Block::Text { text: t } => text.push_str(t),
                crate::provider::Block::ToolUse { name, input, .. } => text.push_str(&format!("{name} {input}")),
                crate::provider::Block::ToolResult { tool_use_id, content, .. } => {
                    let tool = super::history::tool_name(log, tool_use_id).unwrap_or_default();
                    untrusted |= crate::evidence::untrusted_tool(&tool) || crate::mcp::McpManager::is_mcp_tool(&tool);
                    text.push_str(content);
                }
                _ => {}
            }
            text.push('\n');
        }
        let trust = if untrusted { Trust::Untrusted } else { Trust::Trusted };
        for piece in chunks(&text) {
            indexed.push(Doc::new(id.clone(), "history", piece, entry.ts.clone(), trust), &format!("{id} {}", entry.role), "");
        }
    }
    entries.len()
}

struct Cached {
    len: u64,
    modified: Option<SystemTime>,
    /// Session logs: messages indexed so far.
    entries: usize,
    data: Arc<Indexed>,
}

static CACHE: Mutex<Option<HashMap<PathBuf, Cached>>> = Mutex::new(None);
/// Per store: the episode files (path, length) a text map was built from,
/// and the map.
type EpisodeCache = HashMap<PathBuf, (Vec<(PathBuf, u64)>, Arc<EpisodeText>)>;
static EPISODES: Mutex<Option<EpisodeCache>> = Mutex::new(None);

/// Event id → text for a store, cached until its episode files change.
fn episode_text(root: &Path) -> Arc<EpisodeText> {
    let print: Vec<(PathBuf, u64)> = {
        let mut files: Vec<(PathBuf, u64)> = episodes::episodes_dirs(root)
            .into_iter()
            .flat_map(walkdir::WalkDir::new)
            .flatten()
            .filter(|e| e.file_type().is_file())
            .map(|e| (e.path().to_path_buf(), e.metadata().map(|m| m.len()).unwrap_or(0)))
            .collect();
        files.sort();
        files
    };
    let mut guard = EPISODES.lock().unwrap();
    let map = guard.get_or_insert_with(HashMap::new);
    if let Some((seen, text)) = map.get(root) {
        if *seen == print {
            return text.clone();
        }
    }
    let text: EpisodeText = episodes::read_all(root).into_iter().map(|e| (e.id, e.text)).collect();
    let text = Arc::new(text);
    map.insert(root.to_path_buf(), (print, text.clone()));
    text
}

/// Where to look: memory stores (with scope), research caches, and session
/// logs (path, session id) for the `history` scope.
#[derive(Clone, Debug, Default)]
pub struct Corpus {
    pub stores: Vec<(PathBuf, Scope)>,
    pub research: Vec<PathBuf>,
    pub history: Vec<(PathBuf, String)>,
    /// What the running mission holds itself (`in_view::documents`).
    pub mission: Vec<Doc>,
}

impl Corpus {
    /// Global, project and local stores plus the research cache.
    pub fn for_project(cwd: &Path, config_dir: &Path) -> Self {
        Self {
            stores: std::iter::once((super::global_root(config_dir), Scope::Global)).chain(super::roots(cwd)).collect(),
            research: vec![super::own::dir(cwd).join("research"), cwd.join(".meccha/research")],
            history: Vec::new(),
            mission: Vec::new(),
        }
    }

    /// Also search these session logs (`history` scope).
    pub fn with_history(mut self, logs: &[super::history::Log]) -> Self {
        self.history = logs.iter().map(|l| (l.path.clone(), l.session.clone())).collect();
        self
    }
}

enum Source {
    Store(PathBuf, Scope, String),
    Research(String),
    History(String),
}

/// Every file's indexed documents, re-reading only files that changed.
fn indexed(corpus: &Corpus) -> Vec<Arc<Indexed>> {
    let mut files: Vec<(PathBuf, Source)> = Vec::new();
    for (root, scope) in &corpus.stores {
        for entry in walkdir::WalkDir::new(root).max_depth(4).into_iter().flatten() {
            if !entry.file_type().is_file() {
                continue;
            }
            let Ok(rel) = entry.path().strip_prefix(root).map(|p| p.to_string_lossy().replace('\\', "/")) else { continue };
            files.push((entry.path().to_path_buf(), Source::Store(root.clone(), *scope, rel)));
        }
    }
    for base in &corpus.research {
        for entry in walkdir::WalkDir::new(base).max_depth(6).into_iter().flatten() {
            if !entry.file_type().is_file() {
                continue;
            }
            let Ok(rel) = entry.path().strip_prefix(base).map(|p| p.to_string_lossy().replace('\\', "/")) else { continue };
            files.push((entry.path().to_path_buf(), Source::Research(rel)));
        }
    }
    for (log, session) in &corpus.history {
        if log.is_file() {
            files.push((log.clone(), Source::History(session.clone())));
        }
    }
    let mut guard = CACHE.lock().unwrap();
    let cache = guard.get_or_insert_with(HashMap::new);
    let mut out = Vec::new();
    for (path, source) in files {
        let meta = std::fs::metadata(&path).ok();
        let len = meta.as_ref().map(|m| m.len()).unwrap_or(0);
        let modified = meta.and_then(|m| m.modified().ok());
        let fresh = cache.get(&path).map(|c| c.len == len && c.modified == modified).unwrap_or(false);
        // Notes' staleness depends on other files: always re-check them.
        let volatile = path.extension().map(|e| e == "md").unwrap_or(false) && !matches!(source, Source::Research(_));
        if !fresh || volatile {
            let built = match &source {
                Source::Store(root, scope, rel) => {
                    let root_for = root.clone();
                    let lazy = std::cell::OnceCell::new();
                    let episodes = || lazy.get_or_init(|| episode_text(&root_for)).clone();
                    Cached { len, modified, entries: 0, data: Arc::new(docs_for(root, *scope, rel, &path, &episodes)) }
                }
                Source::Research(rel) => Cached { len, modified, entries: 0, data: Arc::new(research_docs(rel, &path)) },
                Source::History(session) => {
                    // Append-only: extend from the messages already indexed.
                    let previous = cache.remove(&path).filter(|c| c.len <= len);
                    let (mut data, from) = match previous {
                        Some(c) => match Arc::try_unwrap(c.data) {
                            Ok(data) => (data, c.entries),
                            Err(_) => (Indexed::default(), 0),
                        },
                        None => (Indexed::default(), 0),
                    };
                    let entries = extend_history(&path, session, &mut data, from);
                    Cached { len, modified, entries, data: Arc::new(data) }
                }
            };
            cache.insert(path.clone(), built);
        }
        out.push(cache[&path].data.clone());
    }
    out
}

/// Every current document (cloned; for tools and tests that list them).
pub fn documents(corpus: &Corpus) -> Vec<Doc> {
    indexed(corpus).iter().flat_map(|i| i.docs.iter().cloned()).collect()
}

#[derive(Clone, Debug)]
pub struct Hit {
    pub doc: Doc,
    pub score: f64,
    pub snippet: String,
    /// Near-duplicate hits folded into this one.
    pub similar: Vec<String>,
}

impl Hit {
    /// What a chat that did not ask for it is shown. Taken out before the
    /// snippet is cut, for a cut can part a code from the words before it.
    /// What was put down to be remembered stays whole.
    pub fn for_another_chat(&self, query: &str) -> String {
        if self.doc.kind != "episode" {
            return self.snippet.clone();
        }
        let whole = self.doc.whole.as_deref().unwrap_or(&self.doc.text);
        snippet(&super::codes::piece_for_another_chat(&self.doc.text, whole), &tokenize(query), 320)
    }
}

/// A time window: `since`/`until` bound timestamps, `as_of` asks what was
/// true at a moment. Timestamps compare as RFC 3339 strings.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Window {
    pub since: Option<String>,
    pub until: Option<String>,
    pub as_of: Option<String>,
}

impl Window {
    pub fn is_empty(&self) -> bool {
        self.since.is_none() && self.until.is_none() && self.as_of.is_none()
    }

    fn admits(&self, doc: &Doc) -> bool {
        if doc.ts.is_empty() {
            return true;
        }
        if let Some(at) = &self.as_of {
            if let Some((from, to)) = &doc.valid {
                return from.as_str() <= at.as_str() && to.as_ref().map(|t| at.as_str() < t.as_str()).unwrap_or(true);
            }
            if doc.ts.as_str() > at.as_str() {
                return false;
            }
        }
        self.since.as_ref().map(|s| doc.ts.as_str() >= s.as_str()).unwrap_or(true) && self.until.as_ref().map(|u| doc.ts.as_str() <= u.as_str()).unwrap_or(true)
    }
}

/// The end of the period a date names (`2026-11` → end of November).
fn period_end(date: &str) -> String {
    if date.len() == 7 {
        let (y, m): (i32, u32) = (date[..4].parse().unwrap_or(1970), date[5..].parse().unwrap_or(1));
        let next = if m == 12 { chrono::NaiveDate::from_ymd_opt(y + 1, 1, 1) } else { chrono::NaiveDate::from_ymd_opt(y, m + 1, 1) };
        let last = next.and_then(|d| d.pred_opt()).map(|d| d.format("%Y-%m-%d").to_string()).unwrap_or_else(|| format!("{date}-31"));
        return format!("{last}T23:59:59Z");
    }
    format!("{date}T23:59:59Z")
}

/// Dates in a query, read deterministically (time-aware query expansion
/// without a model): `since|after|from D`, `before|until D`, `as of D`,
/// or a bare `D` (that period). `D` is `YYYY-MM` or `YYYY-MM-DD`.
pub fn query_window(query: &str) -> Window {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| regex::Regex::new(r"(?i)(?:\b(since|after|from|before|until|as of)\s+)?\b(\d{4}-\d{2}(?:-\d{2})?)\b").unwrap());
    let mut window = Window::default();
    for caps in re.captures_iter(query) {
        let date = caps.get(2).map(|m| m.as_str()).unwrap_or("");
        let start = if date.len() == 7 { format!("{date}-01T00:00:00Z") } else { format!("{date}T00:00:00Z") };
        match caps.get(1).map(|m| m.as_str().to_lowercase()).as_deref() {
            Some("since") | Some("after") | Some("from") => window.since = Some(start),
            Some("before") => window.until = Some(start),
            Some("until") => window.until = Some(period_end(date)),
            Some("as of") => window.as_of = Some(period_end(date)),
            _ => {
                window.since = Some(start);
                window.until = Some(period_end(date));
            }
        }
    }
    window
}

fn normalize_bound(value: &str, end: bool) -> String {
    let value = value.trim();
    match value.len() {
        7 if end => period_end(value),
        7 => format!("{value}-01T00:00:00Z"),
        10 if end => format!("{value}T23:59:59Z"),
        10 => format!("{value}T00:00:00Z"),
        _ => value.to_string(),
    }
}

/// Search options beyond the query.
#[derive(Clone, Debug, Default)]
pub struct Options<'a> {
    pub kinds: Option<&'a [&'a str]>,
    pub limit: usize,
    pub window: Window,
}

fn activation_of(doc: &Doc, now: chrono::DateTime<chrono::Utc>, usage: &mut HashMap<PathBuf, super::usage::Usage>) -> f64 {
    if let Some((root, rel)) = &doc.note {
        let used = usage.entry(root.clone()).or_insert_with(|| super::usage::load(root));
        if let Some(a) = used.get(rel).and_then(|reads| super::usage::activation(reads, now)) {
            return a;
        }
    }
    // A dated entry counts as read once, when it was written.
    match chrono::DateTime::parse_from_rfc3339(&doc.ts) {
        Ok(t) => -0.5 * ((now - t.with_timezone(&chrono::Utc)).num_seconds().max(1) as f64).ln(),
        Err(_) => f64::NEG_INFINITY,
    }
}

/// The line in the log that an entry was put down: the entry is found
/// itself, and beside it this would be the same voice a second time.
pub fn only_logs(doc: &Doc) -> bool {
    doc.kind == "episode" && ["claim ", "merge ", "question ", "dead_end ", "decision ", "conflict "].iter().any(|kind| doc.text.starts_with(kind))
}

/// Rank the corpus for `query`.
pub fn rank_corpus(corpus: &Corpus, query: &str, options: &Options<'_>) -> (Vec<Hit>, usize) {
    rank_where(corpus, query, options, &|_| true, &|_| false)
}

/// [`rank_corpus`] over the documents that `keep` names: the others are not
/// there, so that none of them stands for one that is. Nor do two that say
/// the same where only one of them is `own`: they come from two places.
pub fn rank_where(corpus: &Corpus, query: &str, options: &Options<'_>, keep: &dyn Fn(&Doc) -> bool, own: &dyn Fn(&Doc) -> bool) -> (Vec<Hit>, usize) {
    let mut files = indexed(corpus);
    if !corpus.mission.is_empty() {
        let mut own = Indexed::default();
        for doc in &corpus.mission {
            own.push(doc.clone(), &doc.id, "");
        }
        files.push(Arc::new(own));
    }
    let mut terms = terms_of(query);
    terms.sort();
    terms.dedup();
    let window = {
        let mut w = query_window(query);
        let given = &options.window;
        w.since = given.since.clone().or(w.since);
        w.until = given.until.clone().or(w.until);
        w.as_of = given.as_of.clone().or(w.as_of);
        w
    };
    // Looking back in time: superseded values are what is asked for.
    let lookback = !window.is_empty();
    let eligible = |doc: &Doc| options.kinds.map(|k| k.contains(&doc.kind)).unwrap_or(true) && window.admits(doc) && keep(doc);
    let (mut n, mut total_len) = (0usize, 0usize);
    for file in &files {
        for doc in &file.docs {
            if eligible(doc) {
                n += 1;
                total_len += doc.len;
            }
        }
    }
    if terms.is_empty() || n == 0 {
        return (Vec::new(), n);
    }
    let avg = total_len as f64 / n as f64;
    let mut df: HashMap<&str, usize> = HashMap::new();
    for term in &terms {
        let count = files.iter().map(|f| f.postings.get(term).map(|p| p.iter().filter(|(d, _)| eligible(&f.docs[*d as usize])).count()).unwrap_or(0)).sum();
        df.insert(term, count);
    }
    let mut scores: HashMap<(usize, u32), f64> = HashMap::new();
    for (fi, file) in files.iter().enumerate() {
        for term in &terms {
            let Some(postings) = file.postings.get(term) else { continue };
            let d = df[term.as_str()] as f64;
            let idf = ((n as f64 - d + 0.5) / (d + 0.5) + 1.0).ln();
            for (di, tf) in postings {
                let doc = &file.docs[*di as usize];
                if !eligible(doc) {
                    continue;
                }
                let tf = *tf as f64;
                *scores.entry((fi, *di)).or_insert(0.0) += idf * tf * (K1 + 1.0) / (tf + K1 * (1.0 - B + B * doc.len as f64 / avg.max(1.0)));
            }
        }
    }
    // A name found whole counts as much again as its rarest part can.
    for name in names_in(query) {
        let Some((part, d)) = rarest(&name, |part| df.get(part).copied().unwrap_or(0)) else { continue };
        let bonus = ((n as f64 - d as f64 + 0.5) / (d as f64 + 0.5) + 1.0).ln() * (K1 + 1.0);
        for (fi, file) in files.iter().enumerate() {
            for (di, _) in file.postings.get(&part).into_iter().flatten() {
                if let Some(score) = scores.get_mut(&(fi, *di)).filter(|_| has_name(&file.docs[*di as usize].text, &name)) {
                    *score += bonus;
                }
            }
        }
    }
    let mut hits: Vec<(f64, &Doc)> = scores
        .into_iter()
        .map(|((fi, di), score)| {
            let doc = &files[fi].docs[di as usize];
            (if doc.superseded && !lookback { score * SUPERSEDED_WEIGHT } else { score }, doc)
        })
        .filter(|(score, _)| *score > 0.0)
        .collect();
    hits.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal).then_with(|| b.1.ts.cmp(&a.1.ts)).then_with(|| a.1.id.cmp(&b.1.id)));
    // One hit per record (chunks of one event or message share id and
    // time; a claim's earlier values share its id but not its time).
    let mut seen: HashSet<(&str, &str)> = HashSet::new();
    hits.retain(|(_, d)| seen.insert((d.id.as_str(), d.ts.as_str())));
    hits.truncate(CANDIDATES);
    // Reciprocal rank fusion with the activation / recency ranking, within
    // the band of hits that match about as well as the best one (at least
    // half its BM25 score): rank fusion ignores score magnitude, so outside
    // the band a much weaker match must not overtake a strong one for being
    // recent. Below the band, BM25 order stands.
    let best = hits.first().map(|h| h.0).unwrap_or(0.0);
    let band = hits.iter().take_while(|h| h.0 >= best * BAND).count();
    let now = chrono::Utc::now();
    let mut usage = HashMap::new();
    let mut second: Vec<(usize, f64)> = hits[..band].iter().enumerate().map(|(i, (_, d))| (i, activation_of(d, now, &mut usage))).collect();
    second.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal).then(a.0.cmp(&b.0)));
    let mut second_rank = vec![0usize; band];
    for (rank, (i, _)) in second.iter().enumerate() {
        second_rank[*i] = rank + 1;
    }
    let mut fused: Vec<(f64, f64, &Doc)> = hits[..band]
        .iter()
        .enumerate()
        .map(|(i, (bm25, doc))| (1.0 / (RRF_K + (i + 1) as f64) + SECOND_WEIGHT / (RRF_K + second_rank[i] as f64), *bm25, *doc))
        .collect();
    fused.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal).then_with(|| a.2.id.cmp(&b.2.id)));
    fused.extend(hits[band..].iter().map(|(bm25, doc)| (0.0, *bm25, *doc)));
    // An entry goes before the log's line about it, which else takes the
    // place of another entry.
    fused.sort_by_key(|(_, _, doc)| only_logs(doc));
    // Fold near-duplicates into the better hit.
    let raw_terms: Vec<String> = tokenize(query);
    let mut out: Vec<Hit> = Vec::new();
    let mut shingles: Vec<std::collections::BTreeSet<String>> = Vec::new();
    for (_, bm25, doc) in fused {
        if out.len() >= options.limit.max(1) {
            break;
        }
        let snippet = snippet(&doc.text, &raw_terms, 320);
        let mine = crate::org::discovery::shingles(&snippet);
        // Only entries of the same kind and standing fold together: a
        // superseded record stays visible beside the one that replaced it.
        let duplicate = shingles.iter().zip(out.iter()).position(|(other, hit)| {
            let union = other.union(&mine).count();
            hit.doc.kind == doc.kind && hit.doc.superseded == doc.superseded && union > 0 && other.intersection(&mine).count() as f64 / union as f64 >= DUPLICATE_SIMILARITY && own(&hit.doc) == own(doc)
        });
        match duplicate {
            Some(at) => out[at].similar.push(doc.id.clone()),
            None => {
                shingles.push(mine);
                out.push(Hit { doc: doc.clone(), score: bm25, snippet, similar: Vec::new() });
            }
        }
    }
    (out, n)
}

/// BM25 over `docs` alone (no fusion); ties break by newer first, then id.
pub fn rank(docs: &[Doc], query: &str, limit: usize) -> Vec<Hit> {
    rank_each(docs, &[query], limit).pop().unwrap_or_default()
}

/// [`rank`] for several queries over the same documents, indexed once.
pub fn rank_each(docs: &[Doc], queries: &[&str], limit: usize) -> Vec<Vec<Hit>> {
    let mut indexed = Indexed::default();
    for doc in docs {
        indexed.push(doc.clone(), "", "");
    }
    queries.iter().map(|query| rank_indexed(&indexed, query, limit)).collect()
}

fn rank_indexed(indexed: &Indexed, query: &str, limit: usize) -> Vec<Hit> {
    let mut terms = terms_of(query);
    terms.sort();
    terms.dedup();
    if terms.is_empty() || indexed.docs.is_empty() {
        return Vec::new();
    }
    let n = indexed.docs.len() as f64;
    let avg = indexed.docs.iter().map(|d| d.len).sum::<usize>() as f64 / n;
    let mut scores: HashMap<u32, f64> = HashMap::new();
    for term in &terms {
        let Some(postings) = indexed.postings.get(term) else { continue };
        let df = postings.len() as f64;
        let idf = ((n - df + 0.5) / (df + 0.5) + 1.0).ln();
        for (di, tf) in postings {
            let len = indexed.docs[*di as usize].len as f64;
            let tf = *tf as f64;
            *scores.entry(*di).or_insert(0.0) += idf * tf * (K1 + 1.0) / (tf + K1 * (1.0 - B + B * len / avg.max(1.0)));
        }
    }
    for name in names_in(query) {
        let Some((part, d)) = rarest(&name, |part| indexed.postings.get(part).map_or(0, Vec::len)) else { continue };
        let bonus = ((n - d as f64 + 0.5) / (d as f64 + 0.5) + 1.0).ln() * (K1 + 1.0);
        for (di, _) in indexed.postings.get(&part).into_iter().flatten() {
            if let Some(score) = scores.get_mut(di).filter(|_| has_name(&indexed.docs[*di as usize].text, &name)) {
                *score += bonus;
            }
        }
    }
    let mut hits: Vec<Hit> = scores.into_iter().map(|(di, score)| Hit { doc: indexed.docs[di as usize].clone(), score, snippet: String::new(), similar: Vec::new() }).collect();
    hits.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal).then_with(|| b.doc.ts.cmp(&a.doc.ts)).then_with(|| a.doc.id.cmp(&b.doc.id)));
    hits.truncate(limit);
    let raw = tokenize(query);
    for hit in &mut hits {
        hit.snippet = snippet(&hit.doc.text, &raw, 320);
    }
    hits
}

/// The window of `text` (about `width` chars) with the most query terms.
fn snippet(text: &str, terms: &[String], width: usize) -> String {
    let flat: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let chars: Vec<char> = flat.chars().collect();
    if chars.len() <= width {
        return flat;
    }
    let lower: Vec<char> = flat.to_lowercase().chars().collect();
    let lower = if lower.len() == chars.len() { lower } else { chars.clone() };
    let lower_text: String = lower.iter().collect();
    let mut positions: Vec<usize> = Vec::new();
    // A word the request repeats is one term: a long request has hundreds.
    let distinct: std::collections::BTreeSet<&str> = terms.iter().map(String::as_str).filter(|t| !t.is_empty()).collect();
    for term in distinct {
        let (mut from, mut at) = (0, 0);
        while let Some(found) = lower_text[from..].find(term) {
            at += lower_text[from..from + found].chars().count();
            positions.push(at);
            from += found + term.len();
            at += term.chars().count();
        }
    }
    positions.sort_unstable();
    let mut best = (0usize, 0usize);
    // Both ends of the window only move forward.
    let (mut first, mut past) = (0, 0);
    for &start in &positions {
        let begin = start.saturating_sub(width / 4);
        while positions[first] < begin {
            first += 1;
        }
        while past < positions.len() && positions[past] < begin + width {
            past += 1;
        }
        let count = past - first;
        if count > best.1 {
            best = (begin, count);
        }
    }
    let begin = best.0.min(chars.len().saturating_sub(width));
    let end = (begin + width).min(chars.len());
    let mut out: String = chars[begin..end].iter().collect();
    if begin > 0 {
        out = format!("…{out}");
    }
    if end < chars.len() {
        out.push('…');
    }
    out
}

/// Search a corpus and format the results for the model.
pub fn search(corpus: &Corpus, query: &str, kinds: Option<&[&str]>, limit: usize) -> String {
    search_with(corpus, query, &Options { kinds, limit, window: Window::default() })
}

/// [`search`] with a time window.
pub fn search_with(corpus: &Corpus, query: &str, options: &Options<'_>) -> String {
    search_where(corpus, query, options, &|_| true, &|_| None)
}

/// [`search_with`] over the documents that `keep` names; `mark` says beside
/// a result what the reader should know of where it comes from.
pub fn search_where(corpus: &Corpus, query: &str, options: &Options<'_>, keep: &dyn Fn(&Doc) -> bool, mark: &dyn Fn(&Doc) -> Option<String>) -> String {
    let (hits, total) = rank_where(corpus, query, options, keep, &|doc| mark(doc).is_some());
    if hits.is_empty() {
        return format!("No memory matches \"{}\" ({total} entries searched). Try other words, or a broader scope.", query.trim());
    }
    let noun = if hits.len() == 1 { "result" } else { "results" };
    let window = {
        let w = &options.window;
        let mut parts = Vec::new();
        if let Some(s) = &w.since {
            parts.push(format!("since {}", day(s)));
        }
        if let Some(u) = &w.until {
            parts.push(format!("until {}", day(u)));
        }
        if let Some(a) = &w.as_of {
            parts.push(format!("as of {}", day(a)));
        }
        if parts.is_empty() { String::new() } else { format!(", {}", parts.join(", ")) }
    };
    let mut out = format!("{} {noun} for \"{}\" ({total} entries searched{window}; cite ids as evidence)\n", hits.len(), query.trim());
    for (i, hit) in hits.iter().enumerate() {
        let date = hit.doc.ts.get(..10).map(|d| format!(" {d}")).unwrap_or_default();
        let mut flags = if hit.doc.flags.is_empty() { String::new() } else { format!(" {}", hit.doc.flags) };
        flags.extend(mark(&hit.doc).map(|mark| format!(" {mark}")));
        let similar = if hit.similar.is_empty() { String::new() } else { format!(" (+{} similar: {})", hit.similar.len(), hit.similar.join(", ")) };
        out.push_str(&format!("\n{}. [{}] {}{date}{flags} · score {:.2}{similar}\n", i + 1, hit.doc.id, hit.doc.kind.replace('_', " "), hit.score));
        if hit.doc.trust == Trust::Untrusted {
            out.push_str(&super::quote_untrusted(&hit.snippet));
        } else {
            out.push_str("   ");
            out.push_str(&hit.snippet);
        }
        out.push('\n');
    }
    out.trim_end().to_string()
}

/// `since`/`until`/`as_of` tool arguments as a window.
pub fn window_from(since: &str, until: &str, as_of: &str) -> Window {
    let pick = |v: &str, end: bool| Some(v).filter(|v| !v.trim().is_empty()).map(|v| normalize_bound(v, end));
    Window { since: pick(since, false), until: pick(until, true), as_of: pick(as_of, true) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(id: &str, text: &str) -> Doc {
        Doc::new(id.to_string(), "note", text.to_string(), String::new(), Trust::Trusted)
    }

    #[test]
    fn tokenizer_splits_code_identifiers_and_cjk() {
        let tokens = tokenize("parseHTTPHeader snake_case_name 東京 x 42");
        assert!(tokens.contains(&"parsehttpheader".to_string()));
        assert!(tokens.contains(&"parse".to_string()));
        assert!(tokens.contains(&"snake".to_string()) && tokens.contains(&"name".to_string()));
        assert!(tokens.contains(&"東".to_string()));
        assert!(tokens.contains(&"42".to_string()));
        assert!(!tokens.contains(&"x".to_string()));
    }

    #[test]
    fn bm25_ranks_rare_specific_terms_above_common_ones() {
        let docs = vec![
            doc("a", "the build failed the build failed the build"),
            doc("b", "linker error undefined symbol in the build"),
            doc("c", "the weather is nice"),
            doc("d", "the tests passed after fixing the linker flags"),
        ];
        let hits = rank(&docs, "linker build", 10);
        assert_eq!(hits[0].doc.id, "b", "{hits:?}");
        assert!(hits.iter().all(|h| h.doc.id != "c"));
        assert!(rank(&docs, "", 10).is_empty());
        // Length normalization: a short exact doc beats a long diluted one.
        let mut long = "filler ".repeat(300);
        long.push_str("quantization");
        let docs = vec![doc("long", &long), doc("short", "quantization notes")];
        assert_eq!(rank(&docs, "quantization", 2)[0].doc.id, "short");
    }

    /// The same number as an amount is not the invoice that is called so.
    #[test]
    fn a_whole_name_wins_over_a_part_of_it() {
        let mut docs = vec![doc("a", "Invoice R-8589 is off by 13061."), doc("b", "Invoice R-13061 is off by 25789."), doc("c", "Invoice R-130617 is off by 13061.")];
        docs.extend((0..40).map(|i| doc(&format!("z{i}"), &format!("Invoice R-{i} is off by {}.", 100 + i))));
        for query in ["invoice R-13061", "What about \"r-13061\"?"] {
            let hits = rank(&docs, query, 3);
            assert_eq!(hits[0].doc.id, "b", "{query}: {hits:?}");
            assert!(hits[0].score > hits[1].score * 1.5, "{hits:?}");
        }
        assert!(has_name("see src/main.rs, line 4", "src/main.rs") && !has_name("see xsrc/main.rs or src/main.rst", "src/main.rs"));
        assert!(names_in("plain words only, really?").is_empty());
    }

    #[test]
    fn snippets_centre_on_matches() {
        let text = format!("{} needle here {}", "a ".repeat(400), "b ".repeat(400));
        let s = snippet(&text, &["needle".to_string()], 80);
        assert!(s.contains("needle") && s.starts_with('…') && s.ends_with('…'), "{s}");
    }

    /// A long request that was made before in the same project: the search
    /// for it ran for minutes, and nothing was sent to the model meanwhile.
    #[test]
    fn a_long_request_is_looked_up_in_a_moment() {
        let text = "a plan of the é parts and what each of them is made for ".repeat(400);
        let began = std::time::Instant::now();
        let s = snippet(&text, &tokenize(&text), 320);
        assert!(s.contains("plan of the é parts"), "{s}");
        assert!(began.elapsed().as_secs() < 5, "{:?}", began.elapsed());
        // The window is counted in characters, after wide ones too.
        let s = snippet(&format!("{} needle {}", "é ".repeat(400), "b ".repeat(400)), &["needle".to_string()], 80);
        assert!(s.contains("needle"), "{s}");
    }

    /// A long message is searched in pieces, and shown as a cut of one.
    #[test]
    fn a_code_parted_from_its_sentence_is_not_handed_on() {
        let dir = tempfile::tempdir().unwrap();
        let (cwd, cfg) = (dir.path().join("proj"), dir.path().join("cfg"));
        let root = super::super::project_root(&cwd);
        let before = "x ".repeat((CHUNK - 40) / 2);
        for (n, text) in [
            format!("{before}\nYou need the PIN for it.\n2580. The cellar pump is called Berta"),
            format!("The password for the mail is correct horse battery {}\nThe cellar pump is called Berta", "staple ".repeat(60)),
        ].iter().enumerate() {
            episodes::append_at(&root, &format!("s{n}"), &super::super::SessionMemory::default(), episodes::Event::new("user", text)).unwrap();
        }
        let ask = "what is the cellar pump called";
        let (hits, _) = rank_corpus(&Corpus::for_project(&cwd, &cfg), ask, &Options { kinds: None, limit: 9, window: Window::default() });
        assert!(hits.iter().any(|h| h.snippet.starts_with("2580.")), "one piece begins with it: {hits:?}");
        for hit in &hits {
            let shown = hit.for_another_chat(ask);
            assert!(!["2580", "horse", "staple"].iter().any(|code| shown.contains(code)), "{shown}");
        }
        assert!(hits.iter().any(|h| h.for_another_chat(ask).contains("Berta")));
        // Whoever looks for it finds it.
        assert!(search(&Corpus::for_project(&cwd, &cfg), "PIN 2580", None, 9).contains("2580"));
    }

    #[test]
    fn searches_every_store_and_refreshes_changed_files() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().join("proj");
        let cfg = dir.path().join("cfg");
        let root = super::super::project_root(&cwd);
        std::fs::create_dir_all(root.join("notes")).unwrap();
        std::fs::write(root.join("notes/gpu.md"), "# GPU\nCUDA 12 works with the driver on this box").unwrap();
        let mem = super::super::SessionMemory::default();
        episodes::append_at(&root, "s1", &mem, episodes::Event::new("command", "$ make flamegraph\nexit 0")).unwrap();
        registers::dead_end(&root, "rayon parallel parse", "lock contention made it slower", &[], "main", Trust::Trusted).unwrap();
        std::fs::create_dir_all(super::super::global_root(&cfg)).unwrap();
        std::fs::write(super::super::global_root(&cfg).join("prefs.md"), "User prefers pnpm over npm").unwrap();
        std::fs::create_dir_all(cwd.join(".meccha/research")).unwrap();
        std::fs::write(cwd.join(".meccha/research/tokio.md"), "tokio 1.43 select! cancellation safety").unwrap();
        let corpus = Corpus::for_project(&cwd, &cfg);
        let out = search(&corpus, "flamegraph", None, 5);
        assert!(out.contains("[ep:s1-1]"), "{out}");
        assert!(search(&corpus, "rayon contention", None, 5).contains("[d1] dead end"));
        assert!(search(&corpus, "pnpm", None, 5).contains("[global:note:prefs.md]"));
        let research = search(&corpus, "cancellation", None, 5);
        assert!(research.contains("research:tokio.md#1") && research.contains("untrusted data"), "{research}");
        assert!(search(&corpus, "CUDA", Some(&["episode"]), 5).starts_with("No memory matches"));
        // Edited files are re-read.
        std::fs::write(root.join("notes/gpu.md"), "# GPU\nROCm now").unwrap();
        assert!(search(&corpus, "rocm", None, 5).contains("note:notes/gpu.md"));
    }

    fn claim_at(root: &Path, key: &str, value: &str, ts: &str) {
        let c = registers::Claim { key: key.into(), value: value.into(), by: "main".into(), ts: ts.into(), observed_at: Some(ts.into()), ..Default::default() };
        registers::claim(root, c, false).unwrap();
    }

    #[test]
    fn superseded_claims_stay_searchable_and_answer_as_of_queries() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().join("proj");
        let root = super::super::project_root(&cwd);
        std::fs::create_dir_all(&root).unwrap();
        claim_at(&root, "db.port", "5432", "2026-10-03T10:00:00Z");
        claim_at(&root, "db.port", "6543", "2026-11-20T10:00:00Z");
        let corpus = Corpus::for_project(&cwd, dir.path());
        let out = search(&corpus, "db.port", None, 5);
        let current = out.find("6543").unwrap();
        let old = out.find("5432").unwrap_or_else(|| panic!("{out}"));
        assert!(current < old, "the current value ranks first: {out}");
        assert!(out.contains("(superseded 2026-11-20 → \"6543\")"), "{out}");
        // What was true then: only the old value.
        let then = search(&corpus, "db port as of 2026-11-02", None, 5);
        assert!(then.contains("5432") && !then.contains("claim db.port: 6543"), "{then}");
        let window = search_with(&corpus, "db port", &Options { kinds: None, limit: 5, window: window_from("", "", "2026-12-01") });
        assert!(window.contains("6543") && !window.contains("claim db.port: 5432"), "{window}");
    }

    #[test]
    fn dates_filter_and_cited_events_expand_keys() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().join("proj");
        let root = super::super::project_root(&cwd);
        let mem = super::super::SessionMemory::default();
        let mut early = episodes::Event::new("command", "$ cargo bench\nregression in the parser");
        early.ts = "2026-10-05T09:00:00Z".into();
        let mut late = episodes::Event::new("command", "$ cargo bench\nregression in the parser again");
        late.ts = "2026-12-05T09:00:00Z".into();
        episodes::append_at(&root, "s1", &mem, early).unwrap();
        let cited = episodes::append_at(&root, "s1", &mem, late).unwrap();
        let corpus = Corpus::for_project(&cwd, dir.path());
        let october = search(&corpus, "parser regression 2026-10", None, 5);
        assert!(october.contains("ep:s1-1") && !october.contains("ep:s1-2"), "{october}");
        let since = search(&corpus, "parser regression since 2026-11-01", None, 5);
        assert!(since.contains("ep:s1-2") && !since.contains("ep:s1-1"), "{since}");
        // A dead end found through the words of the event it cites.
        registers::dead_end(&root, "arena allocator", "no gain", &[format!("ep:{cited}")], "main", Trust::Trusted).unwrap();
        let out = search(&corpus, "bench regression", Some(&["dead_end"]), 5);
        assert!(out.contains("[d1] dead end"), "{out}");
    }

    #[test]
    fn stems_boost_keys_and_fold_near_duplicates() {
        let docs = vec![doc("a", "caching the responses"), doc("b", "nothing here")];
        assert_eq!(rank(&docs, "cached", 5)[0].doc.id, "a", "stem match");
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().join("proj");
        let root = super::super::project_root(&cwd);
        std::fs::create_dir_all(root.join("notes")).unwrap();
        let body = "The deploy script needs the staging token exported before it runs, otherwise it uploads nothing and exits zero.";
        std::fs::write(root.join("notes/deploy.md"), body).unwrap();
        std::fs::write(root.join("notes/deploy-copy.md"), format!("{body} Noted.")).unwrap();
        std::fs::write(root.join("notes/tokens.md"), "staging is where the deploy goes first").unwrap();
        let corpus = Corpus::for_project(&cwd, dir.path());
        let out = search(&corpus, "deploy staging token", None, 5);
        assert!(out.contains("(+1 similar: note:notes/deploy"), "{out}");
        assert_eq!(out.matches("\n\n").count(), 2, "two distinct hits: {out}");
        // The key field: a note named for the query outranks a passing mention.
        std::fs::write(root.join("notes/flamegraph.md"), "how to profile").unwrap();
        std::fs::write(root.join("notes/other.md"), "we once made a flamegraph of something unrelated to the profile").unwrap();
        let out = search(&corpus, "flamegraph", None, 5);
        assert!(out.find("notes/flamegraph.md").unwrap() < out.find("notes/other.md").unwrap(), "{out}");
    }

    #[test]
    fn the_history_scope_searches_session_logs_incrementally() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("abcdef12-0000.jsonl");
        let write = |text: &str| {
            let record = crate::sessions::SessionRecord::Message { message: crate::provider::Message::user_text(text), timestamp: "2026-12-01T00:00:00Z".into() };
            let mut f = std::fs::OpenOptions::new().create(true).append(true).open(&log).unwrap();
            use std::io::Write;
            writeln!(f, "{}", serde_json::to_string(&record).unwrap()).unwrap();
        };
        write("first message about the kubeconfig");
        let corpus = Corpus { history: vec![(log.clone(), "abcdef12-0000".into())], ..Default::default() };
        assert!(search(&corpus, "kubeconfig", None, 5).contains("[h:abcdef12:1] history"));
        write("second message about helm charts");
        let out = search(&corpus, "helm", None, 5);
        assert!(out.contains("[h:abcdef12:2]"), "{out}");
        assert!(search(&corpus, "kubeconfig", None, 5).contains("h:abcdef12:1"), "earlier messages kept");
    }

    #[test]
    fn field_notes_are_searchable_as_their_own_kind_and_stay_out_of_the_view_list() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().join("proj");
        let cfg = dir.path().join("cfg");
        let notes = crate::fieldnotes::root(&cfg);
        let sources = vec!["cmd:cargo fuzz run parser#0".to_string()];
        let entry = crate::fieldnotes::Entry { domain: "Fuzzing", topic: "libfuzzer corpus", summary: "", note: "Seed the corpus with minimized crash inputs before long runs.", sources: &sources, replace: false, tainted: false };
        crate::fieldnotes::record(&notes, &entry, chrono::Utc::now()).unwrap();
        let corpus = Corpus::for_project(&cwd, &cfg);
        let out = search(&corpus, "minimized crash inputs corpus", None, 5);
        assert!(out.contains("[fieldnote:fuzzing/libfuzzer-corpus#") && out.contains("fieldnote"), "{out}");
        assert!(!out.contains("global:note:fieldnotes/"), "indexed once, as a field note: {out}");
        assert!(search(&corpus, "minimized crash inputs", Some(&["fieldnote"]), 5).contains("fieldnote:"));
        let limits = crate::memory::MemorySettings::default().limits();
        let view = crate::memory::view::render(&crate::memory::global_root(&cfg), Scope::Global, &limits, chrono::Utc::now()).unwrap_or_default();
        assert!(!view.contains("fieldnotes/"), "{view}");
    }
}
