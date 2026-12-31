//! Everything that is remembered, as single entries: one for each lesson,
//! note, claim, decision and so on, whichever file it stands in. The page
//! `/memory`, its commands and the picture of it ([`super::graph`]) all go by
//! these.
//!
//! Files are read once and kept until they change (path, length, time), so
//! looking again costs a walk through the folders. No model is asked.

use super::{content_hash, credit, episodes, kind_of_rel, methods, notes, own, registers, usage, Kind, Scope, Status, Trust};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

/// Where and when something was learned.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Learned {
    pub session: String,
    pub at: String,
    pub event: String,
}

#[derive(Clone, Debug, Default)]
pub struct Entry {
    /// Its name in a command line.
    pub id: String,
    /// `asked`, `told`, `fact`, `note`, `learned`, `decision`, `question`,
    /// `dead_end`, `conflict`, `research`, `method`, `skill`; of a chat
    /// `rule`, `chat_fact`, `to_self`, `failed`, `summary`.
    pub kind: &'static str,
    /// Its name in its store, as entries point at each other:
    /// `note:notes/auth.md`, `lesson:3fa9c1e2`, `claim:db.port`, `adr:0004`.
    pub name: String,
    pub store: PathBuf,
    /// The file it stands in.
    pub file: PathBuf,
    /// In a few words.
    pub text: String,
    /// All of it.
    pub whole: String,
    /// What it is filed under: the key of a claim, the path of a note.
    pub about: String,
    pub everywhere: bool,
    /// The key of the folder it is about; empty when it holds everywhere.
    pub folder: String,
    /// `person`: their own words. `own`: Meccha noted it. `outside`: from a
    /// page, a file that came along, or while such text was in sight.
    pub trust: &'static str,
    pub created: String,
    pub updated: String,
    pub used: usize,
    pub used_at: String,
    /// Why it should be looked at again; empty when nothing speaks against it.
    pub doubtful: String,
    pub learned: Option<Learned>,
    /// What it said before, newest first, with the time.
    pub before: Vec<(String, String)>,
    /// What it points at itself: the kind of link and the name.
    pub refs: Vec<(&'static str, String)>,
    /// Files and pages it rests on.
    pub sources: Vec<String>,
    /// It came with its folder, so it is not this person's to move about.
    pub carried: bool,
    /// What was said in other words, or earlier, and stands in it now.
    pub drawn: Vec<Drawn>,
}

/// Kept in this file of the store (one JSON object a line).
pub const DRAWN: &str = "drawn.jsonl";

/// An entry that went into another: all that is needed to have it back.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Drawn {
    pub at: String,
    /// `same`: said in other words. `earlier`: the person said it otherwise
    /// since. `against`: it still stands, and the two disagree.
    pub how: String,
    /// The name of the one it went into.
    pub into: String,
    pub kind: String,
    pub name: String,
    pub text: String,
    #[serde(default)]
    pub about: String,
    #[serde(default)]
    pub created: String,
    #[serde(default)]
    pub trust: String,
    #[serde(default)]
    pub sources: Vec<String>,
    /// The file it stood in, and how it stood there.
    #[serde(default)]
    pub file: PathBuf,
    #[serde(default)]
    pub raw: String,
}

pub fn drawn(store: &Path) -> Vec<Drawn> {
    let text = std::fs::read_to_string(own::books(store).join(DRAWN)).unwrap_or_default();
    text.lines().filter_map(|line| serde_json::from_str(line).ok()).collect()
}

impl Entry {
    pub fn trusted(&self) -> bool {
        self.trust != "outside"
    }

    /// Whether it can hold everywhere or in one folder, as the person likes.
    pub fn moves(&self) -> bool {
        !self.carried && matches!(self.kind, "asked" | "told" | "fact" | "note" | "learned")
    }

    pub fn changes(&self) -> bool {
        matches!(self.kind, "asked" | "told" | "fact" | "note" | "learned")
    }

    pub fn goes(&self) -> bool {
        self.changes() || matches!(self.kind, "decision" | "question" | "dead_end" | "research" | "method")
    }
}

/// A folder something is remembered about.
#[derive(Clone, Debug)]
pub struct Folder {
    pub key: String,
    /// Known once a chat was held there.
    pub path: Option<PathBuf>,
    pub stores: Vec<(PathBuf, Scope)>,
}

impl Folder {
    pub fn name(&self) -> String {
        let last = self.path.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned());
        last.or_else(|| self.path.as_ref().map(|p| p.display().to_string())).unwrap_or_else(|| "A folder of before".to_string())
    }
}

/// A folder's name in links and answers.
pub fn folder_key(cwd: &Path) -> String {
    content_hash(crate::config::normalize_path(cwd).to_string_lossy().as_bytes())
}

/// The open folder first, then, for `all`, every other one Meccha noted
/// something about. Nothing is moved, and no git is asked, in those.
pub fn folders(config_dir: &Path, cwd: &Path, all: bool) -> Vec<Folder> {
    let here = folder_key(cwd);
    let mut out = vec![Folder { key: here.clone(), path: Some(cwd.to_path_buf()), stores: super::roots(cwd) }];
    if !all {
        return out;
    }
    let dirs = |dir: &Path| -> Vec<PathBuf> { std::fs::read_dir(dir).into_iter().flatten().flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_dir())).map(|e| e.path()).collect() };
    for project in dirs(&config_dir.join("projects")) {
        for place in dirs(&project) {
            let name = place.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let Some(key) = name.strip_prefix("notes-") else { continue };
            if key == here {
                continue;
            }
            let path = path_of(&project, key);
            let mut stores = vec![(place.join("memory"), Scope::Project), (place.join("memory.local"), Scope::Local)];
            if let Some(path) = &path {
                // From here on it is known what the store is about.
                let _ = own::dir(path);
                stores.push((path.join(super::PROJECT_DIR), Scope::Project));
            }
            stores.retain(|(root, _)| root.is_dir());
            if !stores.is_empty() {
                out.push(Folder { key: key.to_string(), path, stores });
            }
        }
    }
    out[1..].sort_by_key(|f| f.name().to_lowercase());
    out
}

/// The folder whose key this is: the chats held there say where they were.
pub(super) fn path_of(project: &Path, key: &str) -> Option<PathBuf> {
    use std::io::BufRead as _;
    let logs = std::fs::read_dir(project).ok()?.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "jsonl"));
    for log in logs {
        let Ok(file) = std::fs::File::open(&log) else { continue };
        let mut first = String::new();
        if std::io::BufReader::new(file).read_line(&mut first).is_err() {
            continue;
        }
        let meta: Value = serde_json::from_str(&first).unwrap_or_default();
        let cwd = meta["meta"]["cwd"].as_str().map(PathBuf::from);
        if let Some(cwd) = cwd.filter(|cwd| folder_key(cwd) == key) {
            return Some(cwd);
        }
    }
    None
}

// ── Files, read once ────────────────────────────────────────────────────

type Stamp = (u64, Option<SystemTime>);

struct Found {
    path: PathBuf,
    rel: String,
    stamp: Stamp,
}

static TEXTS: Mutex<Option<HashMap<PathBuf, (Stamp, Arc<str>)>>> = Mutex::new(None);

fn walk(root: &Path) -> Vec<Found> {
    let files = walkdir::WalkDir::new(root).max_depth(4).into_iter().flatten().filter(|e| e.file_type().is_file());
    files
        .filter_map(|e| {
            let rel = e.path().strip_prefix(root).ok()?.to_string_lossy().replace('\\', "/");
            let meta = e.metadata().ok()?;
            Some(Found { path: e.path().to_path_buf(), rel, stamp: (meta.len(), meta.modified().ok()) })
        })
        .collect()
}

/// The texts of `files`, in their order; those not known yet are read side
/// by side.
fn texts(files: &[&Found]) -> Vec<Option<Arc<str>>> {
    let known = |found: &Found| -> Option<Arc<str>> {
        let cache = TEXTS.lock().unwrap_or_else(|p| p.into_inner());
        cache.as_ref()?.get(&found.path).filter(|(stamp, _)| *stamp == found.stamp).map(|(_, text)| text.clone())
    };
    let mut out: Vec<Option<Arc<str>>> = files.iter().map(|found| known(found)).collect();
    let missing: Vec<usize> = (0..files.len()).filter(|i| out[*i].is_none()).collect();
    if missing.is_empty() {
        return out;
    }
    let read = |i: usize| (i, super::read(&files[i].path).map(|text| Arc::<str>::from(text.as_str())));
    let hands = missing.len().div_ceil(64).min(8);
    let share = missing.len().div_ceil(hands);
    let got: Vec<(usize, Option<Arc<str>>)> = if hands < 2 {
        missing.iter().map(|i| read(*i)).collect()
    } else {
        std::thread::scope(|scope| {
            let running: Vec<_> = missing.chunks(share).map(|part| scope.spawn(move || part.iter().map(|i| read(*i)).collect::<Vec<_>>())).collect();
            running.into_iter().flat_map(|hand| hand.join().unwrap_or_default()).collect()
        })
    };
    let mut cache = TEXTS.lock().unwrap_or_else(|p| p.into_inner());
    let cache = cache.get_or_insert_with(HashMap::new);
    for (i, text) in got {
        if let Some(text) = &text {
            cache.insert(files[i].path.clone(), (files[i].stamp, text.clone()));
        }
        out[i] = text;
    }
    out
}

/// What a source looks like now: its hash and when it changed. A file many
/// notes rest on is hashed once.
#[derive(Default)]
struct Sources(HashMap<PathBuf, Option<(String, Option<DateTime<Utc>>)>>);

static HASHES: Mutex<Option<HashMap<PathBuf, (Stamp, String)>>> = Mutex::new(None);

impl Sources {
    fn now(&mut self, path: &Path) -> Option<(String, Option<DateTime<Utc>>)> {
        if let Some(known) = self.0.get(path) {
            return known.clone();
        }
        let look = || {
            let meta = std::fs::metadata(path).ok().filter(|m| m.is_file())?;
            let stamp: Stamp = (meta.len(), meta.modified().ok());
            let changed = stamp.1.map(DateTime::<Utc>::from);
            let known = HASHES.lock().unwrap_or_else(|p| p.into_inner()).as_ref().and_then(|all| all.get(path)).filter(|(s, _)| *s == stamp).map(|(_, hash)| hash.clone());
            if let Some(hash) = known {
                return Some((hash, changed));
            }
            let hash = content_hash(&std::fs::read(path).ok()?);
            HASHES.lock().unwrap_or_else(|p| p.into_inner()).get_or_insert_with(HashMap::new).insert(path.to_path_buf(), (stamp, hash.clone()));
            Some((hash, changed))
        };
        let found = look();
        self.0.insert(path.to_path_buf(), found.clone());
        found
    }

    /// Whether one of a note's `sources` changed or went since it was
    /// written; the same judgement as `notes::inspect`.
    fn stale(&mut self, base: &Path, sources: &[String], since: Option<DateTime<Utc>>) -> bool {
        sources.iter().filter(|s| !notes::is_url(s)).any(|source| {
            let (path, hash) = split_hash(source);
            match (self.now(&notes::resolve_source(base, path)), hash) {
                (None, _) => true,
                (Some((now, _)), Some(then)) => now != then,
                (Some((_, changed)), None) => matches!((changed, since), (Some(changed), Some(since)) if changed > since),
            }
        })
    }
}

/// `src/a.rs@1a2b3c` as path and hash.
fn split_hash(source: &str) -> (&str, Option<&str>) {
    let raw = source.strip_prefix("file:").unwrap_or(source);
    match raw.rsplit_once('@') {
        Some((path, hash)) if !hash.is_empty() && hash.chars().all(|c| c.is_ascii_hexdigit()) => (path, Some(hash)),
        _ => (raw, None),
    }
}

// ── The log: where something was learned ────────────────────────────────

/// One chat's log, as far as memory needs it.
#[derive(Default)]
struct Log {
    session: String,
    /// Event → its time.
    events: HashMap<String, String>,
    /// What was written down, by its name in the store, and when.
    wrote: Vec<(String, Learned)>,
}

static LOGS: Mutex<Option<HashMap<PathBuf, (Stamp, Arc<Log>)>>> = Mutex::new(None);

#[derive(serde::Deserialize)]
struct Head {
    #[serde(default)]
    id: String,
    #[serde(default)]
    ts: String,
    #[serde(default)]
    session: String,
    #[serde(default)]
    kind: String,
}

fn read_log(path: &Path) -> Log {
    let mut out = Log::default();
    for line in super::read(path).unwrap_or_default().lines() {
        let Ok(head) = serde_json::from_str::<Head>(line) else { continue };
        if out.session.is_empty() {
            out.session.clone_from(&head.session);
        }
        out.events.insert(head.id.clone(), head.ts.clone());
        if !matches!(head.kind.as_str(), "lesson" | "claim" | "conflict" | "edit" | "question" | "dead_end" | "decision") {
            continue;
        }
        let Ok(event) = serde_json::from_str::<episodes::Event>(line) else { continue };
        if let Some(name) = written(&event) {
            out.wrote.push((name, Learned { session: event.session, at: event.ts, event: event.id }));
        }
    }
    out
}

/// The entry an event wrote down.
fn written(event: &episodes::Event) -> Option<String> {
    let entry = || event.data.get("entry").and_then(Value::as_str).map(str::to_string);
    let first = |text: &str| text.split_whitespace().next().unwrap_or("").trim_end_matches(':').to_string();
    match event.kind.as_str() {
        "lesson" => entry(),
        "claim" => entry().or_else(|| {
            // Logged before events named their entry.
            let rest = event.text.strip_prefix("Recorded claim ").or_else(|| event.text.strip_prefix("Claim "))?;
            let end = [": ", " is now "].iter().filter_map(|mark| rest.find(mark)).min()?;
            Some(format!("claim:{}", &rest[..end]))
        }),
        "conflict" => event.text.strip_prefix("CONFLICT ").map(first),
        "question" | "dead_end" => Some(first(&event.text)).filter(|id| !id.is_empty()),
        "decision" => event.text.strip_prefix("decision ").map(|rest| format!("adr:{}", first(rest))),
        "edit" => {
            let path = event.data.get("path")?.as_str()?.replace('\\', "/");
            let (before, rel) = path.rsplit_once("memory/")?;
            // In a folder's own store, or in the one for every folder.
            let own = before.ends_with(".meccha/") || before.trim_end_matches('/').rsplit('/').next().is_some_and(|n| n.starts_with("notes-"));
            (kind_of_rel(rel) == Kind::Note).then(|| format!("{}note:{rel}", if own { "" } else { "global:" }))
        }
        _ => None,
    }
}

/// What the logs of some stores know.
#[derive(Default)]
pub struct Known {
    logs: Vec<Arc<Log>>,
    /// Entry → the first time it was written down.
    first: HashMap<String, Learned>,
}

impl Known {
    fn of(stores: &[(PathBuf, Scope)]) -> Self {
        let mut out = Known::default();
        let places: HashSet<PathBuf> = stores.iter().flat_map(|(root, _)| episodes::episodes_dirs(root)).collect();
        for found in places.iter().flat_map(|dir| walk(dir)).filter(|f| f.rel.ends_with(".jsonl")) {
            let known = LOGS.lock().unwrap_or_else(|p| p.into_inner()).as_ref().and_then(|all| all.get(&found.path)).filter(|(stamp, _)| *stamp == found.stamp).map(|(_, log)| log.clone());
            let log = known.unwrap_or_else(|| {
                let log = Arc::new(read_log(&found.path));
                LOGS.lock().unwrap_or_else(|p| p.into_inner()).get_or_insert_with(HashMap::new).insert(found.path.clone(), (found.stamp, log.clone()));
                log
            });
            for (name, learned) in &log.wrote {
                match out.first.get_mut(name) {
                    Some(known) if known.at <= learned.at => {}
                    Some(known) => *known = learned.clone(),
                    None => drop(out.first.insert(name.clone(), learned.clone())),
                }
            }
            out.logs.push(log);
        }
        out
    }

    /// The chat and time of an event.
    fn event(&self, id: &str) -> Option<Learned> {
        self.logs.iter().find_map(|log| Some(Learned { session: log.session.clone(), at: log.events.get(id)?.clone(), event: id.to_string() }))
    }

    fn learned(&self, name: &str, cites: &[(&'static str, String)]) -> Option<Learned> {
        let cited = || cites.iter().filter_map(|(_, r)| r.strip_prefix("ep:")).find_map(|id| self.event(id));
        self.first.get(name).cloned().or_else(cited)
    }
}

// ── The entries ─────────────────────────────────────────────────────────

/// One line of at most `most` characters.
pub fn short(text: &str, most: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= most {
        return flat;
    }
    format!("{}…", flat.chars().take(most).collect::<String>().trim_end())
}

const SHORT: usize = 320;

fn id_of(store: &Path, name: &str) -> String {
    content_hash(format!("{}\n{name}", store.display()).as_bytes()).chars().filter(char::is_ascii_hexdigit).take(10).collect()
}

fn field(fields: &[(String, String)], key: &str) -> String {
    notes::field(fields, key).unwrap_or("").trim().trim_matches('"').to_string()
}

fn iso(time: Option<DateTime<Utc>>) -> String {
    time.map(|t| t.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)).unwrap_or_default()
}

fn trust(of: Trust) -> &'static str {
    if of == Trust::Trusted { "own" } else { "outside" }
}

/// What a list of evidence says: what it is derived from, and its sources.
fn evidence(list: &[String]) -> (Vec<(&'static str, String)>, Vec<String>) {
    let (mut refs, mut sources) = (Vec::new(), Vec::new());
    for item in list {
        match super::EvidenceRef::parse(item) {
            super::EvidenceRef::File { path, .. } => sources.push(path),
            super::EvidenceRef::Url(url) => sources.push(url),
            super::EvidenceRef::Command { .. } => {}
            _ => refs.push(("derived", item.trim().to_string())),
        }
    }
    (refs, sources)
}

struct Reader<'a> {
    root: &'a Path,
    scope: Scope,
    folder: &'a Folder,
    known: &'a Known,
    usage: usage::Usage,
    tallies: BTreeMap<String, credit::Tally>,
    sources: &'a mut Sources,
    /// What the person linked where neither end is a note.
    pairs: Vec<(String, String)>,
    out: Vec<Entry>,
}

impl Reader<'_> {
    fn put(&mut self, mut entry: Entry) {
        entry.store = self.root.to_path_buf();
        entry.id = id_of(self.root, &entry.name);
        entry.everywhere = self.scope == Scope::Global;
        entry.folder = if entry.everywhere { String::new() } else { self.folder.key.clone() };
        if entry.whole.is_empty() {
            entry.whole.clone_from(&entry.text);
        }
        entry.text = short(&entry.text, SHORT);
        if entry.learned.is_none() {
            // Edits say which store they went to; the rest has its name alone.
            let name = if entry.everywhere && entry.name.starts_with("note:") { format!("global:{}", entry.name) } else { entry.name.clone() };
            entry.learned = self.known.learned(&name, &entry.refs);
        }
        if entry.created.is_empty() {
            entry.created = entry.learned.as_ref().map(|l| l.at.clone()).filter(|at| !at.is_empty()).unwrap_or_else(|| entry.updated.clone());
        }
        if entry.updated.is_empty() {
            entry.updated.clone_from(&entry.created);
        }
        self.out.push(entry);
    }

    /// How often it was at hand when a check settled, and whether it seems
    /// to do harm.
    fn record(&self, id: &str) -> (usize, String) {
        self.tallies.get(id).map(|t| (t.cited(), if t.suggests_removal() { "checks went worse with it than without it".to_string() } else { String::new() })).unwrap_or_default()
    }

    fn links(fields: &[(String, String)]) -> Vec<(&'static str, String)> {
        notes::parse_list(&field(fields, "links")).into_iter().filter(|l| !l.contains(" + ")).map(|l| ("linked", decoded(&l))).collect()
    }

    fn note(&mut self, found: &Found, text: &str) {
        let (fields, body) = notes::parse_frontmatter(text);
        let kind = field(&fields, "type").to_lowercase();
        let changed = found.stamp.1.map(DateTime::<Utc>::from);
        if kind == "feedback" {
            return self.lessons(found, &fields, &body);
        }
        if found.rel == super::consolidate::LEARNINGS {
            return self.learnings(found, &fields, &body);
        }
        if found.rel.starts_with("rollups/") {
            return;
        }
        let written = DateTime::parse_from_rfc3339(&field(&fields, "updated")).ok().map(|t| t.with_timezone(&Utc));
        let own_sources = notes::parse_list(&field(&fields, "sources"));
        let (mut refs, mut sources) = evidence(&notes::parse_list(&field(&fields, "derived_from")));
        refs.extend(Self::links(&fields));
        let base = super::store_base(self.root, self.scope);
        let status = Status::parse(&field(&fields, "status")).unwrap_or_default();
        let stale = self.sources.stale(&base, &own_sources, written.or(changed));
        sources.extend(own_sources.iter().map(|s| split_hash(s).0.to_string()));
        let trusted = trust(Trust::parse(&field(&fields, "trust")).unwrap_or_default());
        let research = self.scope == Scope::Global && found.rel.starts_with(&format!("{}/", crate::fieldnotes::DIR));
        let name = if research {
            format!("fieldnote:{}", found.rel.trim_start_matches(crate::fieldnotes::DIR).trim_matches('/').trim_end_matches(".md"))
        } else {
            format!("note:{}", found.rel)
        };
        let (cited, harm) = self.record(&credit::note_id(&found.rel, text));
        let reads = self.usage.get(&found.rel).cloned().unwrap_or_default();
        let summary = notes::summary_of(&fields, &body);
        let doubtful = match status {
            Status::Superseded => "a newer note took its place".to_string(),
            Status::Suspect => "something speaks against it".to_string(),
            _ if stale => "its source changed since".to_string(),
            _ => harm,
        };
        self.put(Entry {
            kind: if research { "research" } else { "note" },
            text: if summary.trim().is_empty() { found.rel.trim_end_matches(".md").rsplit('/').next().unwrap_or("").replace(['-', '_'], " ") } else { summary },
            whole: body.trim().to_string(),
            about: found.rel.clone(),
            name,
            file: found.path.clone(),
            trust: trusted,
            updated: iso(written.or(changed)),
            used: reads.len().max(cited),
            used_at: reads.last().cloned().unwrap_or_default(),
            doubtful,
            refs,
            sources,
            ..Entry::default()
        });
    }

    fn lessons(&mut self, found: &Found, fields: &[(String, String)], body: &str) {
        let outside = Trust::parse(&field(fields, "trust")) == Some(Trust::Untrusted);
        let carried = body.lines().any(|l| l.trim().starts_with("- ")) && self.scope == Scope::Project && self.root.parent().is_some_and(|p| p.file_name().is_some_and(|n| n == ".meccha")) && crate::security::gitcfg::carried(&found.path);
        self.pairs.extend(notes::parse_list(&field(fields, "links")).iter().filter_map(|l| l.split_once(" + ")).map(|(a, b)| (decoded(a), decoded(b))));
        for lesson in body.lines().filter_map(crate::evolve::parse_row) {
            let name = credit::lesson_id(&lesson.lesson);
            let (used, harm) = self.record(&name);
            self.put(Entry {
                kind: "asked",
                text: lesson.lesson,
                name,
                file: found.path.clone(),
                trust: if outside || carried { "outside" } else { "person" },
                created: lesson.created_at,
                used,
                doubtful: if carried { "it came with this folder; you did not write it here".to_string() } else { harm },
                carried,
                ..Entry::default()
            });
        }
    }

    fn learnings(&mut self, found: &Found, fields: &[(String, String)], body: &str) {
        let trusted = trust(Trust::parse(&field(fields, "trust")).unwrap_or_default());
        for line in body.lines() {
            let Some((name, text, cited)) = credit::learning_row(line) else { continue };
            let (used, harm) = self.record(&name);
            let day = line.trim_end().trim_end_matches(')').rsplit("; ").next().filter(|d| chrono::NaiveDate::parse_from_str(d, "%Y-%m-%d").is_ok());
            let refs = cited.split(',').map(str::trim).filter(|c| !c.is_empty()).map(|c| ("derived", c.to_string())).collect();
            self.put(Entry {
                kind: "learned",
                text,
                name,
                file: found.path.clone(),
                trust: trusted,
                created: day.map(|d| format!("{d}T00:00:00Z")).unwrap_or_default(),
                used,
                doubtful: harm,
                refs,
                ..Entry::default()
            });
        }
    }

    fn decision(&mut self, found: &Found, text: &str) {
        let line = |key: &str| text.lines().find_map(|l| l.trim().strip_prefix(&format!("- {key}:"))).map(|v| v.trim().to_string()).unwrap_or_default();
        let number = found.rel.trim_start_matches("decisions/").get(..4).unwrap_or("").to_string();
        if number.parse::<u32>().is_err() {
            return;
        }
        let title = text.lines().find_map(|l| l.strip_prefix("# ")).map(|t| t.split_once(". ").map_or(t, |(_, t)| t).trim().to_string()).unwrap_or_else(|| found.rel.clone());
        let status = line("Status");
        if status.starts_with("retracted") {
            return;
        }
        let mut refs = Vec::new();
        let old = line("Supersedes");
        if !old.is_empty() {
            refs.push(("replaces", format!("adr:{old}")));
        }
        let day = line("Date");
        self.put(Entry {
            kind: "decision",
            text: title,
            whole: text.trim().to_string(),
            about: status.clone(),
            name: format!("adr:{number}"),
            file: found.path.clone(),
            trust: if line("Trust") == "untrusted" { "outside" } else { "own" },
            created: if day.is_empty() { String::new() } else { format!("{day}T00:00:00Z") },
            doubtful: if status.starts_with("superseded") { "a later decision took its place".into() } else { String::new() },
            refs,
            ..Entry::default()
        });
    }

    fn registers(&mut self, files: &HashSet<&str>) {
        let root = self.root;
        if files.contains(registers::QUESTIONS) {
            for q in registers::questions(root) {
                let (refs, sources) = evidence(&q.evidence);
                self.put(Entry {
                    kind: "question",
                    text: q.text,
                    about: q.state.replace('_', " "),
                    name: q.id,
                    file: root.join(registers::QUESTIONS),
                    trust: trust(q.trust),
                    created: q.history.first().map(|(at, _)| at.clone()).unwrap_or_default(),
                    updated: q.updated,
                    refs,
                    sources,
                    ..Entry::default()
                });
            }
        }
        if files.contains(registers::DEAD_ENDS) {
            for d in registers::dead_ends(root) {
                let (refs, sources) = evidence(&d.evidence);
                self.put(Entry { kind: "dead_end", text: d.tried, about: d.why, name: d.id, file: root.join(registers::DEAD_ENDS), trust: trust(d.trust), created: d.ts, refs, sources, ..Entry::default() });
            }
        }
        let open: Vec<registers::ConflictEvent> = if files.contains(registers::CONFLICTS) { registers::conflicts(root).into_iter().filter(|c| c.state == "open").collect() } else { Vec::new() };
        if files.contains(registers::CLAIMS) {
            self.claims(&open);
        }
        for c in open {
            let sides: Vec<String> = c.sides.iter().map(|s| format!("“{}” ({}, {})", s.value, s.by, s.ts.get(..10).unwrap_or("undated"))).collect();
            self.put(Entry {
                kind: "conflict",
                text: sides.join(" or "),
                refs: vec![("contradicts", format!("claim:{}", c.key))],
                about: c.key,
                name: c.id,
                file: root.join(registers::CONFLICTS),
                trust: "own",
                created: c.ts,
                doubtful: "two sources say different things".into(),
                ..Entry::default()
            });
        }
    }

    fn claims(&mut self, open: &[registers::ConflictEvent]) {
        let mut lines: BTreeMap<String, Vec<registers::Claim>> = BTreeMap::new();
        for line in registers::claim_history(self.root) {
            lines.entry(line.claim.key.clone()).or_default().push(line.claim);
        }
        for (key, mut all) in lines {
            let Some(mut now) = all.pop().filter(|c| !c.retracted) else { continue };
            // What counts is what was said since it was last forgotten.
            let from = all.iter().rposition(|c| c.retracted).map_or(0, |at| at + 1);
            let earlier = &all[from..];
            let mut doubtful = String::new();
            // What the person said stands in front of what was found since.
            if let Some(said) = earlier.iter().rev().find(|c| c.from_user).filter(|c| !now.from_user && c.value != now.value) {
                doubtful = format!("found elsewhere since: “{}”", short(&now.value, 80));
                now = said.clone();
            }
            if open.iter().any(|c| c.key == key) {
                doubtful = "two sources say different things".into();
            }
            let mut before: Vec<(String, String)> = Vec::new();
            for old in earlier.iter().rev().filter(|c| c.value != now.value) {
                if !before.iter().any(|(value, _)| *value == old.value) {
                    before.push((old.value.clone(), old.ts.clone()));
                }
            }
            let (refs, sources) = evidence(&now.sources);
            // Written while a page was in sight, only their own words count.
            let (text, whose) = match (&now.said, now.from_user, now.trust) {
                (Some(said), true, Trust::Untrusted) => (said.clone(), "person"),
                (_, true, _) => (now.value.clone(), "person"),
                _ => (now.value.clone(), trust(now.trust)),
            };
            let updated = now.ts.clone();
            self.put(Entry {
                kind: if now.from_user { "told" } else { "fact" },
                text,
                name: format!("claim:{key}"),
                about: key,
                file: self.root.join(registers::CLAIMS),
                trust: whose,
                created: earlier.first().map(|c| c.ts.clone()).unwrap_or_else(|| now.ts.clone()),
                updated,
                doubtful,
                before,
                refs,
                sources,
                ..Entry::default()
            });
        }
    }
}

/// Everything remembered about `folders`, and what holds everywhere.
pub fn collect(config_dir: &Path, folders: &[Folder]) -> Vec<Entry> {
    let global = super::global_root(config_dir);
    let every = Folder { key: String::new(), path: None, stores: vec![(global.clone(), Scope::Global)] };
    let mut sources = Sources::default();
    let all_stores: Vec<(PathBuf, Scope)> = folders.iter().flat_map(|f| f.stores.clone()).collect();
    let everywhere_known = Known::of(&all_stores);
    let mut out = Vec::new();
    for folder in std::iter::once(&every).chain(folders) {
        let own_known;
        let known = if folder.key.is_empty() {
            &everywhere_known
        } else {
            own_known = Known::of(&folder.stores);
            &own_known
        };
        for (root, scope) in folder.stores.iter().filter(|(root, _)| root.is_dir()) {
            let files = walk(root);
            let wanted: Vec<&Found> = files.iter().filter(|f| matches!(kind_of_rel(&f.rel), Kind::Note | Kind::Decision)).collect();
            let texts = texts(&wanted);
            let mut reader = Reader { root, scope: *scope, folder, known, usage: usage::load(root), tallies: credit::tallies(&credit::turns(root)), sources: &mut sources, pairs: Vec::new(), out: Vec::new() };
            for (found, text) in wanted.iter().zip(&texts) {
                let Some(text) = text else { continue };
                match kind_of_rel(&found.rel) {
                    Kind::Decision => reader.decision(found, text),
                    _ => reader.note(found, text),
                }
            }
            reader.registers(&files.iter().map(|f| f.rel.as_str()).collect());
            if *scope == Scope::Global {
                worked(&mut reader, config_dir);
            }
            let (mut entries, pairs) = (reader.out, reader.pairs);
            for (a, b) in pairs {
                if let Some(entry) = entries.iter_mut().find(|e| e.name == a) {
                    entry.refs.push(("linked", b));
                }
            }
            suspicion(&mut entries);
            for row in drawn(root) {
                if let Some(entry) = entries.iter_mut().find(|e| e.name == row.into) {
                    entry.drawn.push(row);
                }
            }
            out.append(&mut entries);
        }
        let shared = credit::shared_skills(config_dir);
        out.extend(match &folder.path {
            // In the home folder the two are one.
            Some(path) => learned_skills(folder, credit::project_skills(path).into_iter().filter(|s| !shared.iter().any(|o| o.path == s.path)).collect()),
            None if folder.key.is_empty() => learned_skills(folder, shared),
            None => Vec::new(),
        });
    }
    said_twice(&mut out);
    disagree(&mut out);
    out
}

/// How something was done that a check proved.
fn worked(reader: &mut Reader<'_>, config_dir: &Path) {
    let root = methods::root(config_dir);
    for m in methods::all(&root) {
        let part = |title: &str, rows: &[String]| if rows.is_empty() { String::new() } else { format!("\n\n{title}\n{}", rows.iter().map(|r| format!("- {r}")).collect::<Vec<_>>().join("\n")) };
        let whole = format!("{}{}{}{}", m.request, part("What was done", &m.steps), part("What did not work", &m.dead_ends), part("What proved it", &m.proof));
        reader.put(Entry {
            kind: "method",
            text: m.request,
            whole,
            name: format!("method:{}", m.id),
            file: methods::path(&root, &m.id),
            trust: trust(m.trust),
            created: m.ts,
            used: (m.helped + m.failed) as usize,
            doubtful: if m.failed > m.helped { "it stopped helping, so it is not used any more".into() } else { String::new() },
            ..Entry::default()
        });
    }
}

/// Skills Meccha learned: those that say what they are derived from, and those
/// an agent wrote. Written by hand they are no memory.
fn learned_skills(folder: &Folder, skills: Vec<credit::SkillFile>) -> Vec<Entry> {
    skills
        .into_iter()
        .filter_map(|credit::SkillFile { everywhere, name: skill, path: file }| {
            let text = super::read(&file)?;
            let (fields, body) = notes::parse_frontmatter(&text);
            let (refs, sources) = evidence(&notes::parse_list(&field(&fields, "derived_from")));
            let made = crate::skill_record::made(&file);
            if refs.is_empty() && made.is_none() {
                return None;
            }
            let declared = Trust::parse(&field(&fields, "trust"));
            let trusted = match &made {
                Some(made) if made.web || declared == Some(Trust::Untrusted) => Trust::Untrusted,
                Some(_) => Trust::Trusted,
                None => declared.unwrap_or_default(),
            };
            let (session, at) = made.as_ref().map(|m| m.learned()).unwrap_or_default();
            let aside = folder.path.as_ref().is_some_and(|cwd| crate::skill_record::set_aside(cwd, &file));
            let store = file.ancestors().nth(2).unwrap_or(&file).to_path_buf();
            let name = format!("skill:{skill}");
            Some(Entry {
                id: id_of(&store, &name),
                kind: "skill",
                text: short(&field(&fields, "description"), SHORT),
                whole: body.trim().to_string(),
                about: skill,
                name,
                store,
                file,
                everywhere,
                folder: folder.key.clone(),
                trust: trust(trusted),
                created: made.as_ref().map(|m| m.since.clone()).unwrap_or_default(),
                learned: (!session.is_empty()).then(|| Learned { session: session.to_string(), at: at.to_string(), event: String::new() }),
                doubtful: if aside { "checks went better without it here, so it is not offered here".into() } else { String::new() },
                refs,
                sources,
                ..Entry::default()
            })
        })
        .collect()
}

/// A note that rests on a doubtful one is doubtful too, however far up.
fn suspicion(entries: &mut [Entry]) {
    let names = Names::of(entries);
    let mut rests: HashMap<usize, Vec<usize>> = HashMap::new();
    for (i, entry) in entries.iter().enumerate() {
        for (_, name) in entry.refs.iter().filter(|(kind, name)| *kind == "derived" && name.starts_with("note:")) {
            if let Some(on) = names.find(entry, name) {
                rests.entry(on).or_default().push(i);
            }
        }
    }
    let mut next: VecDeque<usize> = (0..entries.len()).filter(|i| !entries[*i].doubtful.is_empty()).collect();
    while let Some(on) = next.pop_front() {
        for i in rests.remove(&on).unwrap_or_default() {
            if entries[i].doubtful.is_empty() {
                entries[i].doubtful = "it rests on something doubtful".into();
                next.push_back(i);
            }
        }
    }
}

/// The same thing said here and everywhere, but differently: the newer one
/// counts, and the older one says so.
fn said_twice(entries: &mut [Entry]) {
    let mut every: HashMap<String, usize> = HashMap::new();
    for (i, entry) in entries.iter().enumerate().filter(|(_, e)| e.everywhere && e.name.starts_with("claim:")) {
        every.insert(entry.name.clone(), i);
    }
    for i in 0..entries.len() {
        if entries[i].everywhere {
            continue;
        }
        let Some(&other) = every.get(&entries[i].name) else { continue };
        if entries[i].text == entries[other].text {
            continue;
        }
        let (new, old) = if entries[i].updated >= entries[other].updated { (i, other) } else { (other, i) };
        let name = entries[old].id.clone();
        entries[new].refs.push(("replaces", format!("#{name}")));
        if entries[old].doubtful.is_empty() {
            entries[old].doubtful = format!("said differently since: “{}”", short(&entries[new].text, 80));
        }
    }
}

/// Two that stand and cannot both be true say so of each other.
fn disagree(entries: &mut [Entry]) {
    let mut pairs = Vec::new();
    for i in 0..entries.len() {
        let (rows, kept): (Vec<Drawn>, Vec<Drawn>) = std::mem::take(&mut entries[i].drawn).into_iter().partition(|row| row.how == "against");
        entries[i].drawn = kept;
        // Forgotten or said anew since: then nothing is left to settle.
        pairs.extend(rows.iter().filter_map(|row| entries.iter().position(|e| e.name == row.name && e.whole == row.text)).map(|j| (i, j)));
    }
    for (a, b) in pairs {
        for (one, other) in [(a, b), (b, a)] {
            if entries[one].doubtful.is_empty() {
                entries[one].doubtful = format!("it disagrees with “{}”", short(&entries[other].text, 80));
            }
        }
        let id = format!("#{}", entries[b].id);
        entries[a].refs.push(("contradicts", id));
    }
}

// ── Finding what a name points at ───────────────────────────────────────

/// Entries by the names others use for them.
#[derive(Default)]
pub struct Names {
    /// (store, name) → its place in the list.
    by: HashMap<(PathBuf, String), usize>,
    ids: HashMap<String, usize>,
    /// Folder key, empty for everywhere → its stores.
    stores: HashMap<String, Vec<PathBuf>>,
}

impl Names {
    pub fn of(entries: &[Entry]) -> Self {
        let mut out = Names::default();
        for (i, entry) in entries.iter().enumerate() {
            out.ids.insert(entry.id.clone(), i);
            out.by.insert((entry.store.clone(), entry.name.clone()), i);
            // `note:auth` for `note:notes/auth.md`, as notes are often cited.
            if let Some(rel) = entry.name.strip_prefix("note:") {
                let stem = rel.trim_end_matches(".md");
                for short in [stem, stem.rsplit('/').next().unwrap_or(stem)] {
                    out.by.entry((entry.store.clone(), format!("note:{short}"))).or_insert(i);
                }
            }
            let stores = out.stores.entry(entry.folder.clone()).or_default();
            if !stores.contains(&entry.store) {
                stores.push(entry.store.clone());
            }
        }
        out
    }

    /// What `name` stands for where `from` says it: `#id`, `global:…`,
    /// `<folder key>:…`, or a name in its own store, its folder or everywhere.
    pub fn find(&self, from: &Entry, name: &str) -> Option<usize> {
        if let Some(id) = name.strip_prefix('#') {
            return self.ids.get(id).copied();
        }
        let within = |folder: &str, name: &str| self.stores.get(folder)?.iter().find_map(|store| self.by.get(&(store.clone(), name.to_string()))).copied();
        if let Some((place, rest)) = name.split_once(':') {
            if place == "global" {
                return within("", rest);
            }
            if self.stores.contains_key(place) && rest.contains(|c: char| c == ':' || c.is_ascii_digit()) {
                return within(place, rest);
            }
        }
        let own = || self.by.get(&(from.store.clone(), name.to_string())).copied();
        own().or_else(|| within(&from.folder, name)).or_else(|| within("", name))
    }

    pub fn id(&self, id: &str) -> Option<usize> {
        self.ids.get(id).copied()
    }
}

/// The name `to` has in a file of `from`'s store.
pub fn name_for(from: &Entry, to: &Entry) -> String {
    if from.folder == to.folder {
        to.name.clone()
    } else if to.everywhere {
        format!("global:{}", to.name)
    } else {
        format!("{}:{}", to.folder, to.name)
    }
}

/// A name as it stands in a list of the frontmatter, whatever it holds.
pub fn coded(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for c in name.chars() {
        match c {
            '%' | ',' | '+' | '[' | ']' | '"' | '\'' | '\n' | '\r' => out.push_str(&format!("%{:02X}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

pub fn decoded(name: &str) -> String {
    ["%0D\r", "%0A\n", "%27'", "%22\"", "%5D]", "%5B[", "%2B+", "%2C,", "%25%"].iter().fold(name.to_string(), |name, pair| name.replace(&pair[..3], &pair[3..]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_survives_the_frontmatter() {
        for name in ["claim:tea, black + strong", "note:notes/a%2Cb.md", "claim:[\"x\"]", "lesson:3fa9c1e2"] {
            let list = notes::parse_list(&format!("[{}, other]", coded(name)));
            assert_eq!((decoded(&list[0]), list.len()), (name.to_string(), 2));
        }
    }

    #[test]
    fn entries_of_every_kind_are_read_with_where_they_come_from() {
        let dir = tempfile::tempdir().unwrap();
        let (config, cwd) = (dir.path().join("config"), dir.path().join("work"));
        std::fs::create_dir_all(&cwd).unwrap();
        let mem = super::super::SessionMemory::default();
        crate::evolve::record_lesson_in(&cwd, "Run the tests first", "chat-one", &mem).unwrap();
        let root = super::super::project_root(&cwd);
        let global = super::super::global_root(&config);
        std::fs::create_dir_all(root.join("notes")).unwrap();
        std::fs::create_dir_all(&global).unwrap();
        std::fs::write(cwd.join("lib.rs"), "one").unwrap();
        let now = Utc::now();
        std::fs::write(root.join("notes/lib.md"), notes::stamp("---\nsources: [lib.rs]\n---\n# How lib works", None, &cwd, Trust::Trusted, now)).unwrap();
        std::fs::write(root.join("notes/top.md"), notes::stamp("---\nderived_from: [note:lib]\n---\n# Built on lib", None, &cwd, Trust::Untrusted, now)).unwrap();
        let claim = |root: &Path, value: &str, ts: &str, from_user: bool| {
            registers::claim(root, registers::Claim { key: "units".into(), value: value.into(), ts: ts.into(), by: "main".into(), from_user, ..Default::default() }, false).unwrap();
        };
        claim(&root, "imperial", "2026-01-01T00:00:00Z", true);
        claim(&global, "metric", "2026-02-01T00:00:00Z", true);
        registers::dead_end(&root, "caching the page", "it was stale", &[], "main", Trust::Trusted).unwrap();
        let read = || collect(&config, &folders(&config, &cwd, false));
        let all = read();
        let of = |all: &[Entry], name: &str| all.iter().find(|e| e.name == name).cloned().unwrap_or_else(|| panic!("no {name}"));
        let lesson = all.iter().find(|e| e.kind == "asked").unwrap();
        assert_eq!((lesson.trust, lesson.everywhere, lesson.learned.as_ref().map(|l| l.session.as_str())), ("person", false, Some("chat-one")));
        assert_eq!(of(&all, "note:notes/lib.md").doubtful, "");
        assert_eq!(of(&all, "note:notes/top.md").trust, "outside");
        assert_eq!(of(&all, "d1").about, "it was stale");
        // The newer of two that disagree counts, and the older one says so.
        let (old, new) = (all.iter().find(|e| e.text == "imperial").unwrap(), all.iter().find(|e| e.text == "metric").unwrap());
        assert!(old.doubtful.contains("metric") && new.doubtful.is_empty() && new.everywhere);
        // A source that changes makes the note doubtful, and what rests on it.
        std::fs::write(cwd.join("lib.rs"), "another length").unwrap();
        let all = read();
        assert!(of(&all, "note:notes/lib.md").doubtful.contains("source"));
        assert!(of(&all, "note:notes/top.md").doubtful.contains("rests on"));
        assert_eq!(all.iter().map(|e| &e.id).collect::<HashSet<_>>().len(), all.len(), "every id is its own");
    }

    #[test]
    fn what_was_said_before_stays_with_its_date() {
        let dir = tempfile::tempdir().unwrap();
        let (config, cwd) = (dir.path().join("config"), dir.path().join("work"));
        std::fs::create_dir_all(&cwd).unwrap();
        let global = super::super::global_root(&config);
        for (value, ts) in [("Lisbon", "2026-01-01T00:00:00Z"), ("Porto", "2026-03-01T00:00:00Z")] {
            registers::claim(&global, registers::Claim { key: "home".into(), value: value.into(), ts: ts.into(), from_user: true, ..Default::default() }, false).unwrap();
        }
        let all = collect(&config, &folders(&config, &cwd, false));
        assert_eq!((all[0].text.as_str(), all[0].kind, all[0].updated.as_str()), ("Porto", "told", "2026-03-01T00:00:00Z"));
        assert_eq!(all[0].before, [("Lisbon".to_string(), "2026-01-01T00:00:00Z".to_string())]);
        assert!(registers::forget(&global, "home", "you").unwrap());
        assert!(collect(&config, &folders(&config, &cwd, false)).is_empty());
    }
}
