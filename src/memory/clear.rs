//! Clear what is remembered, because the person says so: kind by kind
//! ([`What`]), in every folder Meccha knows or in one.
//!
//! What belongs to a kind goes with it: earlier wordings, tallies, its lines
//! in the index and in the log. The other kinds stay whole; where one of
//! them rests on something that went, it says so without naming it. Of a
//! chat goes what it holds for its work: it stays to be read, and the model
//! begins afresh from there.
//!
//! What is under way must not write the old back. So the time of clearing
//! is kept ([`MARK`]), and whoever writes memory asks [`barred`] first: work
//! that began before it writes nothing of that kind any more. A chat in
//! which a turn runs begins afresh when that turn is over ([`WAITS`]). What
//! could not be reached goes when its folder is opened next ([`opened`]).
//!
//! What the person or their team wrote stays. What cannot be told apart is
//! named and left.

use super::{entries, own, Kind};
use crate::brain::{self, Brain};
use crate::config::normalize_path;
use crate::sessions::{self, held};
use crate::skill_record;
use anyhow::{bail, ensure, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime};

/// In the config folder: when what was cleared last.
pub const MARK: &str = "memory-cleared.json";
/// Beside a chat: it begins afresh once its turn is over.
const WAITS: &str = "cleared";
/// What a chat holds for its work, in its folder.
const WORK: [&str; 7] = [crate::harness::STATE_FILE, "state.json.bak", "state.json.damaged", crate::in_view::FILE, brain::facts::FILE, crate::rules::FILE, "messages.json"];
/// Summaries of days, over all folders.
const DIGESTS: &str = "daemon/digests";

/// A kind of what is remembered. Everything belongs to exactly one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum What {
    /// What the person asked for and told Meccha, facts, decisions,
    /// questions, what did not work and what did, the log of the work, what
    /// helpers propose.
    Entries,
    /// Notes on folders and fields, what was learned from mistakes, notes of
    /// single agents, pages that were read, the map of the code.
    Notes,
    /// The memory of long work.
    Brains,
    /// Those Meccha wrote, their earlier texts, and the ones it proposes.
    Skills,
    /// What a chat holds for its work.
    Short,
}

pub const KINDS: [What; 5] = [What::Entries, What::Notes, What::Brains, What::Skills, What::Short];

impl What {
    pub fn name(self) -> &'static str {
        match self {
            What::Entries => "entries",
            What::Notes => "notes",
            What::Brains => "brains",
            What::Skills => "skills",
            What::Short => "short",
        }
    }
}

/// What the person wants cleared.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Wish {
    pub kinds: BTreeSet<What>,
    /// Single brains, by id or name.
    pub brains: Vec<String>,
    /// Short-term memory of this chat only.
    pub chat: bool,
    /// Only what belongs to the open folder.
    pub here: bool,
}

pub const WORDS: &str = "all, long, entries, notes, brains, brain \"NAME\", skills, short, chat; here for this folder only";

impl Wish {
    /// `notes skills here`, `brain "Harbour site"`, `brain:harbour-1a2b`.
    pub fn of(line: &str) -> Result<Self> {
        let mut wish = Self::default();
        let mut words = split(line).into_iter();
        while let Some(word) = words.next() {
            if let Some(id) = word.strip_prefix("brain:").filter(|id| !id.is_empty()) {
                wish.brains.push(id.to_string());
                continue;
            }
            let kinds: &[What] = match word.to_lowercase().as_str() {
                "all" | "everything" => &KINDS,
                "long" | "long-term" => &KINDS[..4],
                "entries" => &[What::Entries],
                "notes" => &[What::Notes],
                "brains" => &[What::Brains],
                "skills" => &[What::Skills],
                "short" | "short-term" => &[What::Short],
                "chat" => {
                    wish.chat = true;
                    continue;
                }
                "here" => {
                    wish.here = true;
                    continue;
                }
                "brain" => {
                    let Some(name) = words.next() else { bail!("Which brain? /memory brain lists them") };
                    wish.brains.push(name);
                    continue;
                }
                other => bail!("“{other}” is nothing that can be cleared. There is: {WORDS}"),
            };
            wish.kinds.extend(kinds);
        }
        Ok(wish)
    }

    pub fn is_empty(&self) -> bool {
        self.kinds.is_empty() && self.brains.is_empty() && !self.chat
    }

    pub fn names(&self) -> Vec<String> {
        let kinds = self.kinds.iter().map(|kind| kind.name().to_string());
        kinds.chain(self.brains.iter().map(|id| format!("brain:{id}"))).chain(self.chat.then(|| "chat".to_string())).collect()
    }
}

/// Words, where what stands in quotes is one.
fn split(line: &str) -> Vec<String> {
    let quote = |c: char| matches!(c, '"' | '“' | '”');
    let parts = line.split(quote).enumerate();
    parts.flat_map(|(n, part)| if n % 2 == 1 { vec![part.trim().to_string()] } else { part.split_whitespace().map(str::to_string).collect() }).filter(|w| !w.is_empty()).collect()
}

// ── The mark, and who has taken note of it ──────────────────────────────

/// When each kind was cleared last, in milliseconds: everywhere, and by the
/// key of a folder.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Mark {
    #[serde(default)]
    all: BTreeMap<What, i64>,
    #[serde(default)]
    folders: BTreeMap<String, BTreeMap<What, i64>>,
}

impl Mark {
    /// `None` for a kind: any.
    fn at(&self, kind: Option<What>, folder: Option<&str>) -> i64 {
        let here = folder.and_then(|key| self.folders.get(key));
        let times = self.all.iter().chain(here.into_iter().flatten());
        times.filter(|(what, _)| kind.is_none_or(|kind| kind == **what)).map(|(_, at)| *at).max().unwrap_or(0)
    }

    fn last(&self) -> i64 {
        self.all.values().chain(self.folders.values().flat_map(|times| times.values())).copied().max().unwrap_or(0)
    }
}

pub fn now() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn mark(config_dir: &Path) -> Option<Mark> {
    serde_json::from_slice(&std::fs::read(config_dir.join(MARK)).ok()?).ok()
}

/// The kinds a session in `cwd` has before it that were cleared since `at`.
pub fn since(config_dir: &Path, cwd: &Path, at: i64) -> Vec<What> {
    let Some(mark) = mark(config_dir) else { return Vec::new() };
    let key = entries::folder_key(cwd);
    KINDS.into_iter().filter(|kind| at <= mark.at(Some(*kind), Some(&key))).collect()
}

/// Per config folder: how many pieces of work run in this process, and when
/// the first of them began.
static RUNS: Mutex<BTreeMap<PathBuf, (usize, i64)>> = Mutex::new(BTreeMap::new());
static STARTED: OnceLock<i64> = OnceLock::new();

thread_local! {
    static BY_HAND: Cell<bool> = const { Cell::new(false) };
}

/// The process begins: whatever is written without [`begins`] counts from
/// here.
pub fn process_starts() {
    let _ = STARTED.set(now());
}

/// Work that may write memory, until this is dropped.
pub struct Work(PathBuf);

/// Work begins and knows of every clearing before it. While older work still
/// runs beside it, neither writes: nobody can tell whose words those are.
pub fn begins(config_dir: &Path) -> Work {
    let config = normalize_path(config_dir);
    let after = mark(&config).map_or(0, |mark| mark.last() + 1);
    let mut runs = RUNS.lock().unwrap_or_else(|p| p.into_inner());
    let run = runs.entry(config.clone()).or_default();
    if run.0 == 0 {
        run.1 = now().max(after);
    }
    run.0 += 1;
    Work(config)
}

impl Drop for Work {
    fn drop(&mut self) {
        if let Some(run) = RUNS.lock().unwrap_or_else(|p| p.into_inner()).get_mut(&self.0) {
            run.0 = run.0.saturating_sub(1);
        }
    }
}

/// What this thread writes until it is dropped, the person typed or clicked
/// just now.
pub struct ByHand(bool);

pub fn by_hand() -> ByHand {
    ByHand(BY_HAND.replace(true))
}

impl Drop for ByHand {
    fn drop(&mut self) {
        BY_HAND.set(self.0);
    }
}

/// The mark that counts for memory in `path`, with the folder it is of, the
/// key of the project's folder, and the path inside that place.
struct Over {
    config: PathBuf,
    mark: Mark,
    kind: Option<What>,
    folder: Option<String>,
}

fn over(path: &Path) -> Option<Over> {
    let text = |path: &Path| path.to_string_lossy().replace('\\', "/");
    if let Some(config) = path.ancestors().skip(1).find(|dir| dir.join(MARK).is_file()) {
        let rel = text(path.strip_prefix(config).ok()?);
        let parts: Vec<&str> = rel.splitn(4, '/').collect();
        let (kind, folder) = match parts.as_slice() {
            ["brains", ..] => (Some(What::Brains), None),
            ["memory", ..] => (of_store(rel.strip_prefix("memory").unwrap_or("").trim_start_matches('/')), None),
            ["projects", _, place, rest] if place.starts_with("notes-") => (of_place(rest), place.strip_prefix("notes-").map(str::to_string)),
            _ => return None,
        };
        return Some(Over { mark: mark(config)?, config: config.to_path_buf(), kind, folder });
    }
    let there = path.ancestors().find(|dir| dir.file_name().is_some_and(|name| name == ".meccha"))?;
    let project = there.parent()?;
    let config = own::dir(project).ancestors().nth(3)?.to_path_buf();
    Some(Over { mark: mark(&config)?, config, kind: of_place(&text(path.strip_prefix(there).ok()?)), folder: Some(entries::folder_key(project)) })
}

/// Refuse to write memory to `path` for work that began before the person
/// cleared its kind.
pub fn barred(path: &Path) -> io::Result<()> {
    if BY_HAND.get() {
        return Ok(());
    }
    let Some(over) = over(path) else { return Ok(()) };
    let began = RUNS.lock().unwrap_or_else(|p| p.into_inner()).get(&normalize_path(&over.config)).map(|run| run.1).or(STARTED.get().copied());
    if began.is_some_and(|began| began <= over.mark.at(over.kind, over.folder.as_deref())) {
        return Err(io::Error::other("The person cleared this part of the memory while this work was running, so the work writes nothing there any more. From their next message on it can be written again"));
    }
    Ok(())
}

// ── What belongs to which kind ──────────────────────────────────────────

/// Of a file in Meccha's place for a folder, or in its `.meccha`. None: it
/// holds something of several.
fn of_place(rel: &str) -> Option<What> {
    let (first, rest) = rel.split_once('/').unwrap_or((rel, ""));
    match first {
        "memory" | "memory.local" => of_store(rest),
        "research" | "cache" | "agent-memory" => Some(What::Notes),
        "skills" | "skills.json" | "removed" => Some(What::Skills),
        _ => Some(What::Entries),
    }
}

/// Of a file in a store.
fn of_store(rel: &str) -> Option<What> {
    if matches!(rel, USAGE | CREDIT | entries::DRAWN | INDEX) {
        return None;
    }
    let under = |dir: &str| rel == dir || rel.strip_prefix(dir).is_some_and(|rest| rest.starts_with('/'));
    if under("inbox/skills") {
        return Some(What::Skills);
    }
    if under(crate::fieldnotes::DIR) {
        return Some(What::Notes);
    }
    if rel == "notes/feedback.md" || under("methods") || under("decisions") {
        return Some(What::Entries);
    }
    Some(if matches!(super::kind_of_rel(rel), Kind::Note) { What::Notes } else { What::Entries })
}

const USAGE: &str = ".usage.json";
const CREDIT: &str = ".credit.jsonl";
const INDEX: &str = "INDEX.md";

/// By what an entry is called in lists.
fn of_entry(kind: &str) -> What {
    match kind {
        "note" | "learned" | "research" => What::Notes,
        "skill" => What::Skills,
        _ => What::Entries,
    }
}

/// By how entries point at each other. Ids of the log say nothing.
fn of_name(name: &str) -> Option<What> {
    match name.split_once(':')?.0 {
        "note" | "learning" => Some(What::Notes),
        "skill" => Some(What::Skills),
        "lesson" | "claim" => Some(What::Entries),
        _ => None,
    }
}

// ── What there is ───────────────────────────────────────────────────────

/// Something that stays though it was meant, and why.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Left {
    /// None: whatever kind it is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub what: Option<What>,
    pub name: String,
    pub why: String,
    /// It goes by itself, soon.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub later: bool,
}

impl Left {
    fn of(what: Option<What>, path: &Path, why: &str) -> Self {
        Self { what, name: meccha_sys::path::shown(path), why: why.to_string(), later: false }
    }
}

/// How much, by kind.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
pub struct Count {
    pub entries: usize,
    pub notes: usize,
    pub brains: usize,
    pub skills: usize,
    /// Noted by chats for their work.
    pub short: usize,
    pub chats: usize,
}

#[derive(Default)]
struct Found {
    go: Vec<(What, PathBuf)>,
    /// The `SKILL.md` of each skill Meccha wrote.
    skills: Vec<PathBuf>,
    /// Stores with files that hold something of several kinds.
    mixed: Vec<PathBuf>,
    /// Meccha's own places for folders.
    places: Vec<PathBuf>,
    left: Vec<Left>,
    folders: usize,
}

fn dirs(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect()
}

/// Everything in `dir` that is no folder, links included.
fn files(dir: &Path) -> Vec<PathBuf> {
    walkdir::WalkDir::new(dir).into_iter().flatten().filter(|e| !e.file_type().is_dir()).map(|e| e.into_path()).collect()
}

/// Whether the disk or share a folder lay on is away, and not only the
/// folder: then something of Meccha's may still be in it.
fn away(folder: &Path) -> bool {
    !folder.is_dir() && !folder.starts_with(std::env::temp_dir()) && folder.parent().is_some_and(|up| !up.is_dir())
}

impl Found {
    fn store(&mut self, root: &Path) {
        for path in files(root) {
            let rel = path.strip_prefix(root).map(|p| p.to_string_lossy().replace('\\', "/")).unwrap_or_default();
            if let Some(kind) = of_store(&rel) {
                self.go.push((kind, path));
            }
        }
        if root.is_dir() {
            self.mixed.push(root.to_path_buf());
        }
    }

    /// What Meccha keeps for one folder: in its own `place`, and in it.
    fn folder(&mut self, place: &Path, folder: Option<&Path>) {
        let before = self.go.len() + self.skills.len();
        for name in own::NOTED.iter().copied().chain(["removed"]) {
            if name.starts_with("memory") {
                self.store(&place.join(name));
            } else if let Some(kind) = of_place(name) {
                self.go.extend(files(&place.join(name)).into_iter().map(|path| (kind, path)));
            }
        }
        self.places.push(place.to_path_buf());
        if let Some(folder) = folder {
            if away(folder) {
                self.left.push(Left::of(None, folder, "it is not connected now; what Meccha noted in it goes when it is opened next"));
            }
            let there = folder.join(".meccha");
            let rel = |path: &Path| path.strip_prefix(&there).map(|p| p.to_string_lossy().replace('\\', "/")).unwrap_or_default();
            let (ours, theirs) = own::noted_there(folder, place);
            for path in ours {
                if let Some(kind) = of_place(&rel(&path)) {
                    self.go.push((kind, path));
                }
            }
            // Many files of one kind are one line.
            let mut same: BTreeMap<(Option<What>, &str), Vec<PathBuf>> = BTreeMap::new();
            for (path, why) in theirs {
                same.entry((of_place(&rel(&path)), why)).or_default().push(path);
            }
            self.left.extend(same.into_iter().map(|((what, why), files)| match files.as_slice() {
                [one] => Left::of(what, one, why),
                many => Left { what, name: format!("{} ({} files)", meccha_sys::path::shown(&there), many.len()), why: why.to_string(), later: false },
            }));
            self.skills_in(&there.join("skills"), Some(folder));
        }
        self.folders += usize::from(self.go.len() + self.skills.len() > before);
    }

    fn skills_in(&mut self, root: &Path, folder: Option<&Path>) {
        let shared = folder.filter(|_| root.is_dir()).map(own::tracked);
        for dir in dirs(root) {
            let path = dir.join("SKILL.md");
            let Ok(text) = std::fs::read_to_string(&path) else { continue };
            let why = match skill_record::whose(&path, &text) {
                skill_record::Whose::Person => continue,
                skill_record::Whose::Changed => "Meccha wrote this skill, and it was changed since, perhaps by you",
                skill_record::Whose::Meccha => match &shared {
                    Some(None) => "git does not say whether others share it",
                    Some(Some(tracked)) if tracked.contains(&path) => "it is shared with others through git",
                    _ => {
                        self.skills.push(path);
                        continue;
                    }
                },
            };
            self.left.push(Left::of(Some(What::Skills), &path, why));
        }
    }

    fn of(config_dir: &Path, cwd: &Path, here: bool) -> Self {
        let mut out = Self::default();
        let place = own::dir(cwd);
        out.folder(&place, Some(cwd));
        if here {
            return out;
        }
        out.store(&super::global_root(config_dir));
        out.skills_in(&config_dir.join("skills"), None);
        for project in dirs(&config_dir.join("projects")) {
            for other in dirs(&project) {
                let name = other.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let Some(key) = name.strip_prefix("notes-") else { continue };
                if other != place {
                    out.folder(&other, entries::path_of(&project, key).as_deref());
                }
            }
        }
        out
    }
}

/// The brains, those begun in this folder first where only they are meant.
fn brains(config_dir: &Path, cwd: &Path, here: bool) -> Vec<Arc<Brain>> {
    let home = cwd.display().to_string();
    brain::all(&brain::root(config_dir)).into_iter().filter(|b| !here || b.about.home() == home).collect()
}

/// Kind and file of all that is listed as remembered, and whether it is of
/// the open folder.
fn listed(config_dir: &Path, cwd: &Path) -> Vec<(What, PathBuf, bool)> {
    let here = entries::folder_key(cwd);
    let all = entries::collect(config_dir, &entries::folders(config_dir, cwd, true));
    all.into_iter().filter(|e| e.kind != "skill").map(|e| (of_entry(e.kind), e.file, !e.everywhere && e.folder == here)).collect()
}

fn count(listed: &[(What, PathBuf, bool)], go: &[(What, PathBuf)], here: bool) -> Count {
    let go: HashSet<&PathBuf> = go.iter().map(|(_, path)| path).collect();
    let of = |kind: What| listed.iter().filter(|(k, file, at)| *k == kind && (*at || !here) && go.contains(file)).count();
    Count { entries: of(What::Entries), notes: of(What::Notes), ..Count::default() }
}

/// The logs of all chats, or of those held in one folder.
fn chats(config_dir: &Path, folder: Option<&Path>) -> Vec<PathBuf> {
    let logs = |dir: PathBuf| std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "jsonl"));
    let projects = config_dir.join("projects");
    let Some(folder) = folder else { return dirs(&projects).into_iter().flat_map(logs).collect() };
    // Two folders can share the readable name.
    let key = entries::folder_key(folder);
    let of = |log: &PathBuf| sessions::folder_of(log).is_some_and(|at| entries::folder_key(&at) == key);
    logs(projects.join(crate::context::encode_project_dir(&normalize_path(folder)))).filter(of).collect()
}

/// How much a chat has noted for its work.
fn noted(log: &Path) -> usize {
    let files = log.with_extension("files");
    let read = |name: &str| std::fs::read(files.join(name)).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()).unwrap_or_default();
    let facts = read(crate::harness::STATE_FILE)["mission"]["facts"].as_array().map_or(0, |facts| facts.iter().filter(|f| f["status"] != "superseded").count());
    let kept = crate::in_view::Kept::load(&files);
    facts + kept.notes.len() + kept.failed.len() + read(crate::rules::FILE)["rules"].as_array().map_or(0, Vec::len)
}

/// Whether a chat has anything for the model to begin with.
fn holds(log: &Path) -> bool {
    let files = log.with_extension("files");
    !sessions::begins_empty(log) || WORK.iter().any(|name| files.join(name).is_file())
}

/// The chats of missions in the background that are not over.
fn missions(config_dir: &Path) -> Vec<String> {
    crate::daemon::mission::load_all(&config_dir.join("daemon")).into_iter().filter(|m| !m.status.is_finished()).filter_map(|m| m.session_id).collect()
}

fn id_of(log: &Path) -> String {
    log.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

const MISSION: &str = "a mission in the background works in it; stop it first";
const TURN: &str = "Meccha is at work in it; it begins afresh when this turn is over";

fn chat_left(log: &Path, why: &str) -> Left {
    let title = sessions::title_of(log).unwrap_or_else(|| id_of(log));
    Left { what: Some(What::Short), name: format!("Chat “{}”", entries::short(&title, 80)), why: why.to_string(), later: why == TURN }
}

/// How many summaries of days name the folder.
fn digests_naming(config_dir: &Path, cwd: &Path) -> usize {
    let name = cwd.display().to_string();
    files(&config_dir.join(DIGESTS)).iter().filter(|path| std::fs::read_to_string(path).is_ok_and(|text| text.contains(&name))).count()
}

/// What would go, and what is known to stay. Nothing is changed.
pub fn look(config_dir: &Path, cwd: &Path, chat: Option<&Path>) -> Value {
    let listed = listed(config_dir, cwd);
    let missions = missions(config_dir);
    let mut left = Vec::new();
    let mut place = |here: bool| {
        let found = Found::of(config_dir, cwd, here);
        let mut of = count(&listed, &found.go, here);
        (of.skills, of.brains) = (found.skills.len(), brains(config_dir, cwd, here).len());
        for log in chats(config_dir, here.then_some(cwd)) {
            if missions.contains(&id_of(&log)) {
                if !here {
                    left.push(chat_left(&log, MISSION));
                }
            } else if holds(&log) {
                of.chats += 1;
                of.short += noted(&log);
            }
        }
        if !here {
            left.extend(found.left);
        }
        let mut facts = json!(of);
        facts["folders"] = json!(found.folders);
        facts
    };
    let (all, here) = (place(false), place(true));
    let home = cwd.display().to_string();
    let brains: Vec<Value> = brains(config_dir, cwd, false).iter().map(|b| json!({"id": b.about.id, "name": b.about.name, "entries": b.entries.len(), "here": b.about.home() == home})).collect();
    let running = chats(config_dir, None).iter().filter(|log| missions.contains(&id_of(log)) || held::works(log)).count();
    json!({
        "all": all,
        "here": here,
        "chat": chat.map(|log| json!({"short": noted(log)})),
        "brains": brains,
        "stays": [
            {"text": "The chats themselves stay, and Meccha can still look things up in them."},
            {"text": "Where short-term memory goes, you can still read the chat, but Meccha begins afresh and no longer has in mind what was said.", "what": "short"},
            {"text": "Files you wrote, settings, sign-ins, skills you installed and kept pictures stay too."},
        ],
        "left": left,
        "running": running,
    })
}

// ── Clearing ────────────────────────────────────────────────────────────

fn why(err: &io::Error) -> String {
    const SHARING_VIOLATION: i32 = 32;
    const LOCK_VIOLATION: i32 = 33;
    match (err.kind(), err.raw_os_error()) {
        (_, Some(SHARING_VIOLATION | LOCK_VIOLATION)) if cfg!(windows) => "another program has it open".into(),
        (io::ErrorKind::PermissionDenied, _) => "the system does not allow it to be deleted".into(),
        _ => format!("it could not be deleted: {err}"),
    }
}

/// Delete one file, or a link, never what it leads to.
fn delete(what: What, path: &Path, left: &mut Vec<Left>) -> bool {
    let link = path.symlink_metadata().is_ok_and(|m| m.file_type().is_symlink());
    match std::fs::remove_file(path).or_else(|err| if link { std::fs::remove_dir(path) } else { Err(err) }) {
        Err(err) if err.kind() != io::ErrorKind::NotFound => {
            left.push(Left::of(Some(what), path, &why(&err)));
            false
        }
        _ => true,
    }
}

/// Folders in which nothing is left go, `dir` itself too.
fn delete_empty(dir: &Path) {
    for folder in walkdir::WalkDir::new(dir).contents_first(true).into_iter().flatten().filter(|e| e.file_type().is_dir()) {
        let _ = std::fs::remove_dir(folder.path());
    }
}

fn delete_skill(path: &Path, left: &mut Vec<Left>) -> bool {
    let folder = path.parent().unwrap_or(path);
    let gone = files(folder).iter().fold(true, |gone, file| delete(What::Skills, file, left) && gone);
    delete_empty(folder);
    if gone {
        if let Err(err) = skill_record::forget(path) {
            left.push(Left::of(Some(What::Skills), path, &format!("its record could not be changed: {err:#}")));
        }
    }
    gone
}

/// Keep of a file what `keep` gives; the file goes when that is nothing.
fn sift(path: &Path, what: What, left: &mut Vec<Left>, keep: impl FnOnce(&str) -> String) {
    let Ok(text) = std::fs::read_to_string(path) else { return };
    let kept = keep(&text);
    if kept == text {
        return;
    }
    if kept.trim().is_empty() {
        delete(what, path, left);
    } else if let Err(err) = crate::durable::write_atomic(path, kept.as_bytes(), None) {
        left.push(Left::of(Some(what), path, &format!("it could not be changed: {err}")));
    }
}

/// The lines of a log, each changed or left out. One that cannot be read
/// says nothing to Meccha either.
fn rows(text: &str, each: impl Fn(Value) -> Option<Value>) -> String {
    text.lines().filter_map(|line| each(serde_json::from_str(line).ok()?)).map(|row| format!("{row}\n")).collect()
}

/// Names of what went become `note:(cleared)`: it shows that something was
/// there, not what.
fn unname(value: &mut Value, kinds: &BTreeSet<What>) {
    match value {
        // A name has no blanks; what somebody wrote does.
        Value::String(text) if !text.contains(char::is_whitespace) && of_name(text).is_some_and(|kind| kinds.contains(&kind)) => {
            let kind = text.split(':').next().unwrap_or_default();
            *text = format!("{kind}:(cleared)");
        }
        Value::Array(all) => all.iter_mut().for_each(|one| unname(one, kinds)),
        Value::Object(all) => all.values_mut().for_each(|one| unname(one, kinds)),
        _ => {}
    }
}

/// Take what belongs to these kinds out of the files of a store that hold
/// something of several, and out of what stays there.
fn sift_store(root: &Path, kinds: &BTreeSet<What>, left: &mut Vec<Left>) {
    let Some(&first) = kinds.iter().next() else { return };
    let goes = |kind: Option<What>| kind.is_some_and(|kind| kinds.contains(&kind));
    let work = kinds.contains(&What::Entries);
    sift(&root.join(USAGE), first, left, |text| {
        let Ok(mut used) = serde_json::from_str::<BTreeMap<String, Value>>(text) else { return String::new() };
        used.retain(|rel, _| !goes(of_store(rel)));
        if used.is_empty() { String::new() } else { serde_json::to_string_pretty(&used).unwrap_or_default() }
    });
    sift(&root.join(CREDIT), first, left, |text| rows(text, |mut turn| {
        let ids = turn.get_mut("entries")?.as_array_mut()?;
        ids.retain(|id| !goes(id.as_str().and_then(of_name)));
        let none = ids.is_empty();
        if work {
            // The commands of the work are its log.
            turn["checks"] = json!([]);
            turn["failed"] = json!([]);
        }
        (!work || !none).then_some(turn)
    }));
    sift(&root.join(entries::DRAWN), first, left, |text| rows(text, |row| {
        let of = |key: &str| row[key].as_str().unwrap_or("");
        let gone = goes(Some(of_entry(of("kind")))) || goes(of_name(of("into")));
        (!gone).then_some(row)
    }));
    // Lines on decisions are of the entries, the others of the notes.
    let decision = |line: &str| line.contains("decisions/");
    sift(&root.join(INDEX), if work { What::Entries } else { What::Notes }, left, |text| {
        let stays = |line: &&str| !kinds.contains(if decision(line) { &What::Entries } else { &What::Notes });
        text.lines().filter(stays).map(|line| format!("{line}\n")).collect()
    });
    if work {
        return;
    }
    let of_log = |row: &Value| {
        let (kind, text) = (row["kind"].as_str().unwrap_or(""), format!("{} {}", row["text"].as_str().unwrap_or(""), row["data"]).replace("\\\\", "/").replace('\\', "/"));
        match kind {
            "brain" => Some(What::Brains),
            "skill" | "skill_adopted" => Some(What::Skills),
            "memory_check" | "maintenance" | "learning" | "consolidation" => Some(What::Notes),
            "edit" if text.contains("/SKILL.md") => Some(What::Skills),
            "edit" if ["memory/notes/", ".meccha/memory", "memory/fieldnotes/"].iter().any(|place| text.contains(place)) => Some(What::Notes),
            _ => None,
        }
    };
    let logs = files(&root.join("episodes")).into_iter().chain(files(root).into_iter().filter(|p| p.parent() == Some(root)));
    for log in logs.filter(|p| p.extension().is_some_and(|x| x == "jsonl") && !p.ends_with(CREDIT) && !p.ends_with(entries::DRAWN)) {
        sift(&log, first, left, |text| rows(text, |mut row| {
            unname(&mut row, kinds);
            (!goes(of_log(&row))).then_some(row)
        }));
    }
}

/// What [`look`] found, to be read: a line for each kind, or for those of a
/// wish.
pub fn told(look: &Value, wish: &Wish) -> Vec<String> {
    let of = &look[if wish.here { "here" } else { "all" }];
    let wanted = |kind: What| wish.is_empty() || wish.kinds.contains(&kind);
    let count = |key: &str| of[key].as_u64().unwrap_or(0);
    let about = |kind: What| match kind {
        What::Entries => "what you asked for and told Meccha, facts, decisions, what worked and what did not, the log of its work",
        What::Notes => "notes on folders and fields, pages it read, its map of the code",
        What::Brains => "the memory of long work",
        What::Skills => "skills Meccha wrote itself, and those it proposes",
        What::Short => "chats begin afresh: what they hold for their work goes, and you can still read them",
    };
    let mut lines: Vec<String> = KINDS.into_iter().filter(|kind| wanted(*kind)).map(|kind| format!("{} {} · {}", count(if kind == What::Short { "chats" } else { kind.name() }), kind.name(), about(kind))).collect();
    lines.extend(wish.brains.iter().map(|name| format!("the brain {name}")));
    if wish.chat && !wish.kinds.contains(&What::Short) {
        lines.push("this chat begins afresh, and you can still read it".into());
    }
    lines
}

/// Take from a chat what it holds for its work. The caller sees to it that
/// nobody works in it.
pub fn afresh(log: &Path) -> Vec<Left> {
    let files = log.with_extension("files");
    let mut left = Vec::new();
    if !sessions::begins_empty(log) {
        if let Err(err) = sessions::append_cleared(log) {
            left.push(Left::of(Some(What::Short), log, &format!("it could not be written to: {err:#}")));
            return left;
        }
    }
    for name in WORK {
        delete(What::Short, &files.join(name), &mut left);
    }
    if left.is_empty() {
        let _ = std::fs::remove_file(files.join(WAITS));
    }
    left
}

/// Whether the chat with these files was cleared while a turn ran in it.
pub fn waits(files: &Path) -> bool {
    files.join(WAITS).is_file()
}

/// Whether the log was cleared by somebody else since this process read it:
/// what it still has of the chat is not to be kept.
pub fn overtaken(log: &Path) -> bool {
    held::went_on(log) && sessions::just_cleared(log)
}

fn clear_chat(log: &Path, left: &mut Vec<Left>) -> bool {
    let files = log.with_extension("files");
    let working = if held::works(log) { None } else { held::Working::begin(log) };
    if working.is_none() {
        let kept = std::fs::create_dir_all(&files).and_then(|()| std::fs::write(files.join(WAITS), now().to_string()));
        left.push(match kept {
            Ok(()) => chat_left(log, TURN),
            Err(err) => chat_left(log, &format!("Meccha is at work in it, and it could not be told: {err}")),
        });
        return false;
    }
    let more = afresh(log);
    let done = more.is_empty();
    left.extend(more);
    done
}

#[derive(Debug, Default)]
pub struct Done {
    pub gone: Count,
    /// Files went, also where nothing in them counts by itself.
    pub files: usize,
    pub left: Vec<Left>,
    pub running: usize,
}

fn some(n: usize, one: &str, many: &str) -> Option<String> {
    (n > 0).then(|| format!("{n} {}", if n == 1 { one } else { many }))
}

impl Done {
    /// In a sentence that can be spoken.
    pub fn said(&self) -> String {
        let Count { entries, notes, brains, skills, chats, .. } = self.gone;
        let mut parts: Vec<String> = [some(entries, "entry", "entries"), some(notes, "note", "notes"), some(brains, "brain", "brains"), some(skills, "skill", "skills"), some(chats, "chat begins afresh", "chats begin afresh")].into_iter().flatten().collect();
        let last = parts.pop();
        let what = last.map(|last| if parts.is_empty() { last } else { format!("{} and {last}", parts.join(", ")) });
        let later = self.left.iter().filter(|left| left.later).count();
        let soon = some(later, "chat begins afresh when its turn is over", "chats begin afresh when their turn is over");
        let what = what.into_iter().chain(soon).reduce(|a, b| format!("{a}, and {b}"));
        match (what, self.left.len() - later) {
            (Some(what), 0) => format!("Cleared: {what}."),
            (None, 0) if self.files > 0 => "Cleared.".into(),
            (None, 0) => "There was nothing to clear.".into(),
            (what, n) => format!("Not everything could be cleared: {n} {}.{}", if n == 1 { "thing stays" } else { "things stay" }, what.map(|what| format!(" Gone: {what}.")).unwrap_or_default()),
        }
    }

    /// What stays though it was meant, and why.
    pub fn lines(&self) -> Vec<String> {
        self.left.iter().map(|left| format!("{}: {}", left.name, left.why)).collect()
    }

    pub fn facts(&self, wish: &Wish) -> Value {
        json!({"what": wish.names(), "here": wish.here, "said": self.said(), "gone": self.gone, "left": self.left, "running": self.running})
    }
}

/// Do it. `chat`: the log of the one it is said in. Nothing is deleted when
/// a brain is named that there is not.
pub fn run(config_dir: &Path, cwd: &Path, wish: &Wish, chat: Option<&Path>) -> Result<Done> {
    ensure!(!wish.is_empty(), "Say what to clear: {WORDS}");
    ensure!(chat.is_some() || !wish.chat || wish.kinds.contains(&What::Short), "No chat is open here");
    let mut done = Done::default();
    let missions = missions(config_dir);
    done.running = chats(config_dir, None).iter().filter(|log| missions.contains(&id_of(log)) || held::works(log)).count();
    let known = brains(config_dir, cwd, false);
    let mut named: Vec<Arc<Brain>> = Vec::new();
    for name in &wish.brains {
        let mut same = known.iter().filter(|b| b.about.id == *name || b.about.name.to_lowercase() == name.to_lowercase());
        match (same.next(), same.next()) {
            (Some(one), None) => named.push(one.clone()),
            (Some(_), Some(_)) => bail!("More than one brain is called “{name}” · take its id, /memory brain lists them"),
            _ => bail!("There is no brain “{name}” · /memory brain lists them"),
        }
    }
    if wish.kinds.contains(&What::Brains) {
        named.extend(brains(config_dir, cwd, wish.here));
    }
    let kinds: BTreeSet<What> = wish.kinds.iter().copied().filter(|kind| *kind != What::Short).collect();
    if !kinds.is_empty() {
        clear_long(config_dir, cwd, &kinds, wish.here, &mut done)?;
    }
    clear_brains(config_dir, named, &mut done);
    let chosen = match (wish.kinds.contains(&What::Short), wish.chat) {
        (true, _) => chats(config_dir, wish.here.then_some(cwd)),
        (false, true) => chat.map(Path::to_path_buf).into_iter().collect(),
        _ => Vec::new(),
    };
    for log in chosen {
        if missions.contains(&id_of(&log)) {
            done.left.push(chat_left(&log, MISSION));
        } else if holds(&log) {
            let noted = noted(&log);
            if clear_chat(&log, &mut done.left) {
                done.gone.chats += 1;
                done.gone.short += noted;
            }
        }
    }
    Ok(done)
}

fn clear_long(config_dir: &Path, cwd: &Path, kinds: &BTreeSet<What>, here: bool, done: &mut Done) -> Result<()> {
    let listed = listed(config_dir, cwd);
    // From here on nobody writes the old back.
    std::fs::create_dir_all(config_dir)?;
    {
        let path = config_dir.join(MARK);
        let _lock = crate::config::lock_beside(&path)?;
        let mut mark = mark(config_dir).unwrap_or_default();
        let at = now().max(mark.last() + 1);
        let times = if here { mark.folders.entry(entries::folder_key(cwd)).or_default() } else { &mut mark.all };
        times.extend(kinds.iter().map(|kind| (*kind, at)));
        crate::durable::write_atomic(&path, &serde_json::to_vec(&mark)?, None)?;
    }
    let mut found = Found::of(config_dir, cwd, here);
    found.go.retain(|(kind, _)| kinds.contains(kind));
    done.left.extend(found.left.into_iter().filter(|left| left.what.is_none_or(|kind| kinds.contains(&kind))));
    let mut goes: Vec<(What, PathBuf)> = Vec::new();
    for (kind, path) in &found.go {
        if delete(*kind, path, &mut done.left) {
            goes.push((*kind, path.clone()));
        }
    }
    done.files = goes.len();
    let counted = count(&listed, &goes, here);
    (done.gone.entries, done.gone.notes) = (counted.entries, counted.notes);
    for store in &found.mixed {
        sift_store(store, kinds, &mut done.left);
    }
    if kinds.contains(&What::Skills) {
        done.gone.skills = found.skills.iter().filter(|path| delete_skill(path, &mut done.left)).count();
        found.places.iter().for_each(|place| skill_record::sweep(place));
    }
    // What the brains that stay rest on.
    for brain in brains(config_dir, cwd, here) {
        if let Ok(_lock) = crate::config::lock_beside(&brain.path) {
            sift(&brain.path, What::Brains, &mut done.left, |text| rows(text, |mut row| {
                unname(&mut row, kinds);
                Some(row)
            }));
        }
    }
    // How long work went, of all folders, is of its memory.
    let went = crate::autonomy::calibration::path(config_dir);
    if kinds.contains(&What::Brains) && went.is_file() {
        if here {
            done.left.push(Left { what: Some(What::Brains), name: "How long missions took and how they ended".into(), why: "it is kept for all folders together, as numbers, and goes when you clear everywhere".into(), later: false });
        } else {
            delete(What::Brains, &went, &mut done.left);
        }
    }
    // The summaries of days tell of all of it.
    if !here {
        let what = kinds.iter().next().copied().unwrap_or(What::Entries);
        files(&config_dir.join(DIGESTS)).iter().for_each(|path| {
            delete(what, path, &mut done.left);
        });
    } else {
        let n = digests_naming(config_dir, cwd);
        if n > 0 {
            let name = some(n, "summary of a day", "summaries of days").unwrap_or_default();
            done.left.push(Left { what: None, name, why: "they tell of all folders and may name something of this one; they go when you clear everywhere".into(), later: false });
        }
    }
    let roots = found.mixed.iter().cloned().chain(found.places.iter().flat_map(|place| own::NOTED.iter().chain(&["removed"]).map(|name| place.join(name)).collect::<Vec<_>>()));
    roots.for_each(|root| delete_empty(&root));
    Ok(())
}

fn clear_brains(config_dir: &Path, brains: Vec<Arc<Brain>>, done: &mut Done) {
    let mut ids: HashSet<String> = HashSet::new();
    for brain in brains {
        if !ids.contains(&brain.about.id) && delete(What::Brains, &brain.path, &mut done.left) {
            done.gone.brains += 1;
            // Its lock has its name.
            if let (Some(dir), Some(name)) = (brain.path.parent(), brain.path.file_name()) {
                let _ = std::fs::remove_file(dir.join(format!(".{}.lock", name.to_string_lossy())));
            }
            ids.insert(brain.about.id.clone());
        }
    }
    if ids.is_empty() {
        return;
    }
    // What the logs say of them, wherever they were worked on.
    let stores = dirs(&config_dir.join("projects")).into_iter().flat_map(|project| dirs(&project)).map(|place| place.join("memory"));
    for log in stores.flat_map(|store| files(&store.join("episodes"))).filter(|p| p.extension().is_some_and(|x| x == "jsonl")) {
        let text = std::fs::read_to_string(&log).unwrap_or_default();
        if ids.iter().any(|id| text.contains(id.as_str())) {
            sift(&log, What::Brains, &mut done.left, |text| rows(text, |row| (row["kind"] != "brain" || !row["data"]["brain"].as_str().is_some_and(|id| ids.contains(id))).then_some(row)));
        }
    }
}

/// A folder is opened: what was cleared while it was away, or could not be
/// deleted, goes now. What was written since stays.
pub(super) fn opened(cwd: &Path) {
    let place = own::dir(cwd);
    let Some(mark) = place.ancestors().nth(3).and_then(mark) else { return };
    let key = entries::folder_key(cwd);
    let older = |kind: What, path: &Path| {
        let time = SystemTime::UNIX_EPOCH + Duration::from_millis(mark.at(Some(kind), Some(&key)).max(0) as u64);
        path.symlink_metadata().and_then(|m| m.modified()).is_ok_and(|at| at <= time)
    };
    let mut found = Found::default();
    found.folder(&place, Some(cwd));
    let mut left = Vec::new();
    for (kind, path) in found.go.iter().filter(|(kind, path)| older(*kind, path)) {
        delete(*kind, path, &mut left);
    }
    for path in found.skills.iter().filter(|path| older(What::Skills, path)) {
        delete_skill(path, &mut left);
    }
    for left in left {
        log::warn!("cleared memory is still there: {}: {}", left.name, left.why);
    }
}

#[cfg(test)]
#[path = "clear_tests.rs"]
mod tests;
