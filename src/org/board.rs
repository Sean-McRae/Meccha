//! The board: tasks with dependencies that outlive sessions.
//!
//! `board.jsonl` in the organization's directory is an append-only event
//! log folded on read (posts, status changes, claims, re-queues). A claim is
//! a file `claims/<task>.json` made with an atomic create (`O_EXCL`), so two
//! agents (or two processes) can never hold the same task; it carries a
//! lease that its holder renews while it works. A lease that ran out (the
//! holder crashed, hung or was dropped) is reaped and the task goes back to
//! `open`, with its attempt counted. No locks are held across a task.

use anyhow::{anyhow, bail, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub const BOARD: &str = "board.jsonl";
pub const CLAIMS: &str = "claims";

/// One task on the board.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Task {
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
    /// Ids of tasks that must be `done` first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deps: Vec<String>,
    /// The sub-steward task that owns this one ("" for the root steward).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub parent: String,
    /// work, steward (a sub-steward owning a subtree), hypothesis, contract
    /// (commits shared interfaces before the writers that build on them),
    /// control, maintenance.
    #[serde(default = "work")]
    pub kind: String,
    /// The specialist (agent definition) that should take it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub specialist: String,
    /// File scope (globs relative to the repository root); empty: anywhere.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scope: Vec<String>,
    /// The task changes files: it gets its own worktree and a merge gate.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub writes: bool,
    /// Discovery line this task serves.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub line: String,
    /// open, claimed, done, failed, cancelled.
    #[serde(default = "open")]
    pub status: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub posted_by: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub posted_at: String,
    #[serde(default)]
    pub cycle: u64,
    #[serde(default)]
    pub attempts: u32,
    /// Who holds it while claimed (an agent session id).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub holder: String,
    /// The handoff file the worker wrote (absolute path).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub handoff: String,
    /// One-line summary of the result.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub summary: String,
    /// Why it failed, was re-queued or was refused a merge.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub worktree: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub branch: String,
    /// The commit merged into the mission branch.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub merged: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub updated_at: String,
    /// The merge gate's reviewer found these on the last attempt, each with
    /// evidence Meccha confirmed; the next worker gets them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub findings: Vec<String>,
}

fn work() -> String {
    "work".into()
}
fn open() -> String {
    "open".into()
}

impl Task {
    pub fn is_finished(&self) -> bool {
        matches!(self.status.as_str(), "done" | "failed" | "cancelled")
    }
}

/// One line of `board.jsonl`.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "ev", rename_all = "snake_case")]
pub enum Event {
    Post { task: Task },
    Update { id: String, at: String, #[serde(default)] by: String, #[serde(default)] fields: BTreeMap<String, Value> },
    Requeue { id: String, at: String, why: String },
}

/// The claim file's content.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Claim {
    pub task: String,
    pub holder: String,
    pub claimed_at: String,
    pub expires_at: String,
}

impl Claim {
    pub fn expired(&self, now: chrono::DateTime<chrono::Utc>) -> bool {
        chrono::DateTime::parse_from_rfc3339(&self.expires_at).map(|t| t.with_timezone(&chrono::Utc) <= now).unwrap_or(true)
    }
}

fn stamp(t: chrono::DateTime<chrono::Utc>) -> String {
    t.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// Appends within this process are serialized; each event is one `write`
/// of a whole line to a file opened for append, so processes interleave
/// whole lines.
static APPEND: Mutex<()> = Mutex::new(());

pub fn append(dir: &Path, event: &Event) -> Result<()> {
    let _guard = APPEND.lock().unwrap_or_else(|p| p.into_inner());
    std::fs::create_dir_all(dir)?;
    let mut line = serde_json::to_string(event)?;
    line.push('\n');
    let mut file = std::fs::OpenOptions::new().create(true).append(true).open(dir.join(BOARD))?;
    file.write_all(line.as_bytes())?;
    file.sync_data()?;
    Ok(())
}

/// The board as it stands: every task by id, in posting order.
pub fn load(dir: &Path) -> Vec<Task> {
    let text = std::fs::read_to_string(dir.join(BOARD)).unwrap_or_default();
    let mut tasks: Vec<Task> = Vec::new();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let Ok(event) = serde_json::from_str::<Event>(line) else { continue };
        match event {
            Event::Post { task } => {
                if !tasks.iter().any(|t| t.id == task.id) {
                    tasks.push(task);
                }
            }
            Event::Update { id, at, fields, .. } => {
                if let Some(task) = tasks.iter_mut().find(|t| t.id == id) {
                    let mut value = serde_json::to_value(&*task).unwrap_or(Value::Null);
                    if let Some(object) = value.as_object_mut() {
                        for (k, v) in fields {
                            object.insert(k, v);
                        }
                        object.insert("updated_at".into(), Value::String(at));
                    }
                    if let Ok(next) = serde_json::from_value::<Task>(value) {
                        *task = next;
                    }
                }
            }
            Event::Requeue { id, at, why } => {
                if let Some(task) = tasks.iter_mut().find(|t| t.id == id) {
                    if task.status == "claimed" {
                        task.status = "open".into();
                        task.holder.clear();
                        task.attempts += 1;
                        task.note = why;
                        task.updated_at = at;
                    }
                }
            }
        }
    }
    tasks
}

pub fn get(dir: &Path, id: &str) -> Option<Task> {
    load(dir).into_iter().find(|t| t.id.eq_ignore_ascii_case(id.trim()))
}

/// Set fields of task `id` (status, note, summary, handoff, …).
pub fn update(dir: &Path, id: &str, by: &str, fields: &[(&str, Value)]) -> Result<()> {
    let fields = fields.iter().map(|(k, v)| (k.to_string(), v.clone())).collect();
    append(dir, &Event::Update { id: id.to_string(), at: stamp(chrono::Utc::now()), by: by.to_string(), fields })
}

/// A task to post, before it has an id.
#[derive(Clone, Debug, Default)]
pub struct NewTask {
    pub title: String,
    pub detail: String,
    /// Existing task ids, titles, or `#n` for the n-th task of this batch.
    pub deps: Vec<String>,
    pub kind: String,
    pub specialist: String,
    pub scope: Vec<String>,
    pub writes: bool,
    pub line: String,
}

impl NewTask {
    pub fn from_value(item: &Value) -> Result<NewTask> {
        let s = |k: &str| item.get(k).and_then(Value::as_str).map(str::trim).unwrap_or("").to_string();
        let list = |k: &str| crate::memory::registers::list_of(item, k).into_iter().map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect::<Vec<_>>();
        let title = s("title");
        if title.is_empty() {
            bail!("each task needs a 'title'");
        }
        let kind = match s("kind").as_str() {
            "" => "work".to_string(),
            k @ ("work" | "steward" | "hypothesis" | "contract") => k.to_string(),
            other => bail!("task \"{title}\" has kind '{other}' (use work, steward, hypothesis or contract)"),
        };
        let writes = kind == "contract" || item.get("writes").and_then(Value::as_bool).unwrap_or(false);
        Ok(NewTask {
            title,
            detail: s("detail"),
            deps: list("deps"),
            kind,
            specialist: s("specialist"),
            scope: list("scope"),
            writes,
            line: s("line"),
        })
    }
}

/// Post tasks. Dependencies must name tasks already on the board or
/// earlier in this batch, so the graph can never have a cycle. Returns the
/// posted tasks.
pub fn post(dir: &Path, batch: Vec<NewTask>, parent: &str, by: &str, cycle: u64) -> Result<Vec<Task>> {
    let existing = load(dir);
    let mut next = existing.iter().filter_map(|t| t.id.trim_start_matches('T').parse::<u64>().ok()).max().unwrap_or(0) + 1;
    let mut posted: Vec<Task> = Vec::new();
    for new in batch {
        let mut deps = Vec::new();
        for raw in &new.deps {
            let found = if let Some(n) = raw.strip_prefix('#').and_then(|n| n.parse::<usize>().ok()) {
                posted.get(n.wrapping_sub(1)).map(|t| t.id.clone())
            } else {
                existing
                    .iter()
                    .chain(posted.iter())
                    .find(|t| t.id.eq_ignore_ascii_case(raw) || t.title.eq_ignore_ascii_case(raw))
                    .map(|t| t.id.clone())
            };
            match found {
                Some(id) => deps.push(id),
                None => bail!("task \"{}\" depends on '{raw}', which is not on the board (name an existing id or title, or #n for the n-th task of this post)", new.title),
            }
        }
        let task = Task {
            id: format!("T{next}"),
            title: new.title,
            detail: new.detail,
            deps,
            parent: parent.to_string(),
            kind: if new.kind.is_empty() { "work".into() } else { new.kind },
            specialist: new.specialist,
            scope: new.scope,
            writes: new.writes,
            line: new.line,
            status: "open".into(),
            posted_by: by.to_string(),
            posted_at: stamp(chrono::Utc::now()),
            cycle,
            ..Default::default()
        };
        next += 1;
        posted.push(task);
    }
    // Contract first: a writer of this post whose scope overlaps a contract
    // task's waits for that contract to merge.
    let contracts: Vec<(String, Vec<String>)> = posted.iter().filter(|t| t.kind == "contract").map(|t| (t.id.clone(), t.scope.clone())).collect();
    for task in posted.iter_mut().filter(|t| t.writes && t.kind != "contract") {
        for (id, scope) in &contracts {
            if scopes_overlap(scope, &task.scope, &[]).is_some() && !task.deps.contains(id) {
                task.deps.push(id.clone());
            }
        }
    }
    for task in &posted {
        append(dir, &Event::Post { task: task.clone() })?;
    }
    Ok(posted)
}

// ───────────────────────────── writers whose scopes overlap ─────────────────────────────

fn literal_prefix(glob: &str) -> String {
    let g = glob.trim().trim_start_matches("./");
    let cut = g.find(['*', '?', '[', '{']).unwrap_or(g.len());
    g[..cut].trim_end_matches('/').to_string()
}

/// Whether two file scopes can touch the same file, and an example of
/// what they share. An empty scope is the whole repository. With the
/// repository's tracked files, a file both scopes match; otherwise (or when
/// no tracked file matches both) one literal prefix containing the other.
pub fn scopes_overlap(a: &[String], b: &[String], files: &[String]) -> Option<String> {
    if a.is_empty() || b.is_empty() {
        let other = if a.is_empty() { b } else { a };
        return Some(if other.is_empty() { "the whole repository".to_string() } else { other.join(", ") });
    }
    if let (Some(sa), Some(sb)) = (super::scope_set(a), super::scope_set(b)) {
        if let Some(f) = files.iter().find(|f| sa.is_match(f.as_str()) && sb.is_match(f.as_str())) {
            return Some(f.clone());
        }
    }
    for x in a {
        for y in b {
            let (px, py) = (literal_prefix(x), literal_prefix(y));
            let within = |p: &str, q: &str| p.is_empty() || q == p || q.starts_with(&format!("{p}/"));
            if within(&px, &py) || within(&py, &px) {
                return Some(if px.len() >= py.len() { x.clone() } else { y.clone() });
            }
        }
    }
    None
}

/// Of `ready` tasks (in board order), the ones that may run together now:
/// contract tasks first, then the rest; a writer waits when its scope
/// overlaps a running writer's or one chosen before it. Returns the chosen
/// tasks and, for the deferred writers, why ("after T3 (shared: src/a.rs)").
pub fn runnable(ready: &[Task], running: &[Task], files: &[String], width: usize) -> (Vec<Task>, Vec<(String, String)>) {
    let mut order: Vec<&Task> = ready.iter().filter(|t| t.kind == "contract").collect();
    order.extend(ready.iter().filter(|t| t.kind != "contract"));
    let mut chosen: Vec<Task> = Vec::new();
    let mut waits = Vec::new();
    for task in order {
        if chosen.len() >= width {
            break;
        }
        if task.writes {
            let busy = running.iter().chain(chosen.iter()).filter(|t| t.writes).find_map(|t| scopes_overlap(&t.scope, &task.scope, files).map(|why| (t.id.clone(), why)));
            if let Some((other, why)) = busy {
                waits.push((task.id.clone(), format!("after {other} (shared: {why})")));
                continue;
            }
        }
        chosen.push(task.clone());
    }
    (chosen, waits)
}

/// Tasks that can start now: open, owned by `parent`, every dependency done.
pub fn ready(tasks: &[Task], parent: &str) -> Vec<Task> {
    tasks
        .iter()
        .filter(|t| t.status == "open" && t.parent == parent)
        .filter(|t| t.deps.iter().all(|d| tasks.iter().any(|x| &x.id == d && x.status == "done")))
        .cloned()
        .collect()
}

/// Open tasks that can never start: a dependency failed or was cancelled.
pub fn stuck(tasks: &[Task]) -> Vec<(String, String)> {
    tasks
        .iter()
        .filter(|t| t.status == "open")
        .filter_map(|t| {
            let dead = t.deps.iter().find(|d| tasks.iter().any(|x| &x.id == *d && matches!(x.status.as_str(), "failed" | "cancelled")))?;
            Some((t.id.clone(), dead.clone()))
        })
        .collect()
}

fn claim_path(dir: &Path, id: &str) -> PathBuf {
    dir.join(CLAIMS).join(format!("{id}.json"))
}

fn read_claim(path: &Path) -> Option<Claim> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

/// Claim task `id` for `holder` with a lease of `lease_secs`. The claim is
/// an atomic file create: if another holder's claim exists and has not
/// expired, this fails with who holds it.
pub fn claim(dir: &Path, id: &str, holder: &str, lease_secs: u64) -> Result<Claim> {
    claim_at(dir, id, holder, lease_secs, chrono::Utc::now())
}

pub fn claim_at(dir: &Path, id: &str, holder: &str, lease_secs: u64, now: chrono::DateTime<chrono::Utc>) -> Result<Claim> {
    reap_expired_at(dir, now);
    let task = get(dir, id).ok_or_else(|| anyhow!("no task {id} on the board"))?;
    if task.status != "open" {
        bail!("{id} is {} (only open tasks can be claimed)", task.status);
    }
    let tasks = load(dir);
    if let Some(dep) = task.deps.iter().find(|d| !tasks.iter().any(|x| &x.id == *d && x.status == "done")) {
        bail!("{id} waits on {dep}, which is not done");
    }
    std::fs::create_dir_all(dir.join(CLAIMS))?;
    let path = claim_path(dir, &task.id);
    let claim = Claim {
        task: task.id.clone(),
        holder: holder.to_string(),
        claimed_at: stamp(now),
        expires_at: stamp(now + chrono::Duration::seconds(lease_secs.max(1) as i64)),
    };
    let mut file = match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
            let other = read_claim(&path);
            bail!(
                "{} is already claimed{}",
                task.id,
                other.map(|c| format!(" by {} until {}", c.holder, c.expires_at)).unwrap_or_default()
            );
        }
        Err(err) => return Err(err.into()),
    };
    file.write_all(serde_json::to_string(&claim)?.as_bytes())?;
    file.sync_data()?;
    update(dir, &task.id, holder, &[("status", "claimed".into()), ("holder", holder.into())])?;
    Ok(claim)
}

/// Extend `holder`'s lease on `id`. Fails when the claim is gone (it
/// expired and was re-queued) or belongs to someone else.
pub fn renew(dir: &Path, id: &str, holder: &str, lease_secs: u64) -> Result<Claim> {
    renew_at(dir, id, holder, lease_secs, chrono::Utc::now())
}

pub fn renew_at(dir: &Path, id: &str, holder: &str, lease_secs: u64, now: chrono::DateTime<chrono::Utc>) -> Result<Claim> {
    let path = claim_path(dir, id);
    let mut claim = read_claim(&path).ok_or_else(|| anyhow!("{id} is not claimed (its lease ran out and it was re-queued)"))?;
    if claim.holder != holder {
        bail!("{id} is claimed by {}, not {holder}", claim.holder);
    }
    claim.expires_at = stamp(now + chrono::Duration::seconds(lease_secs.max(1) as i64));
    let tmp = path.with_extension(format!("tmp-{}", &uuid::Uuid::new_v4().simple().to_string()[..6]));
    std::fs::write(&tmp, serde_json::to_string(&claim)?)?;
    std::fs::rename(&tmp, &path)?;
    Ok(claim)
}

/// Give up a claim (the task's status is set by the caller).
pub fn release(dir: &Path, id: &str, holder: &str) {
    let path = claim_path(dir, id);
    if read_claim(&path).is_some_and(|c| c.holder == holder) {
        let _ = std::fs::remove_file(path);
    }
}

/// Re-queue every task whose lease ran out. Returns their ids.
pub fn reap_expired(dir: &Path) -> Vec<String> {
    reap_expired_at(dir, chrono::Utc::now())
}

pub fn reap_expired_at(dir: &Path, now: chrono::DateTime<chrono::Utc>) -> Vec<String> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir.join(CLAIMS)) else { return out };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().map(|e| e != "json").unwrap_or(true) {
            continue;
        }
        let Some(claim) = read_claim(&path) else { continue };
        if !claim.expired(now) {
            continue;
        }
        // Rename first: only one reaper wins the file.
        let reaped = path.with_extension(format!("expired-{}", &uuid::Uuid::new_v4().simple().to_string()[..6]));
        if std::fs::rename(&path, &reaped).is_err() {
            continue;
        }
        let _ = std::fs::remove_file(&reaped);
        let why = format!("the lease of {} ran out at {} (holder gone or stuck); re-queued", claim.holder, claim.expires_at);
        if append(dir, &Event::Requeue { id: claim.task.clone(), at: stamp(now), why }).is_ok() {
            out.push(claim.task);
        }
    }
    out
}

/// Counts for status lines: (open, ready, claimed, done, failed).
pub fn counts(tasks: &[Task]) -> (usize, usize, usize, usize, usize) {
    let n = |s: &str| tasks.iter().filter(|t| t.status == s).count();
    let ready = tasks
        .iter()
        .filter(|t| t.status == "open" && t.deps.iter().all(|d| tasks.iter().any(|x| &x.id == d && x.status == "done")))
        .count();
    (n("open"), ready, n("claimed"), n("done"), n("failed"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn new(title: &str, deps: &[&str]) -> NewTask {
        NewTask { title: title.into(), deps: deps.iter().map(|d| d.to_string()).collect(), ..Default::default() }
    }

    #[test]
    fn dependencies_gate_readiness_and_unknown_ones_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let posted = post(dir.path(), vec![new("parse", &[]), new("lex", &[]), new("join", &["#1", "lex"])], "", "steward", 1).unwrap();
        assert_eq!(posted.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(), ["T1", "T2", "T3"]);
        assert_eq!(posted[2].deps, ["T1", "T2"]);
        let tasks = load(dir.path());
        assert_eq!(ready(&tasks, "").iter().map(|t| t.id.clone()).collect::<Vec<_>>(), ["T1", "T2"]);
        assert!(claim(dir.path(), "T3", "a", 60).unwrap_err().to_string().contains("waits on T1"));
        update(dir.path(), "T1", "x", &[("status", "done".into())]).unwrap();
        update(dir.path(), "T2", "x", &[("status", "failed".into())]).unwrap();
        let tasks = load(dir.path());
        assert!(ready(&tasks, "").is_empty());
        assert_eq!(stuck(&tasks), vec![("T3".to_string(), "T2".to_string())]);
        let err = post(dir.path(), vec![new("orphan", &["T99"])], "", "s", 1).unwrap_err();
        assert!(err.to_string().contains("not on the board"), "{err}");
        // A later post continues the numbering.
        assert_eq!(post(dir.path(), vec![new("next", &["parse"])], "", "s", 1).unwrap()[0].id, "T4");
    }

    #[test]
    fn a_claim_is_exclusive_renewable_and_requeued_when_its_lease_expires() {
        let dir = tempfile::tempdir().unwrap();
        post(dir.path(), vec![new("one", &[])], "", "s", 1).unwrap();
        let t0 = chrono::Utc::now();
        let c = claim_at(dir.path(), "T1", "worker-a", 60, t0).unwrap();
        assert_eq!(c.holder, "worker-a");
        assert_eq!(get(dir.path(), "T1").unwrap().status, "claimed");
        // A second claimer is refused while the lease runs.
        let err = claim_at(dir.path(), "T1", "worker-b", 60, t0).unwrap_err().to_string();
        assert!(err.contains("claimed") || err.contains("is claimed"), "{err}");
        // Renewal by someone else is refused; by the holder it extends.
        assert!(renew_at(dir.path(), "T1", "worker-b", 60, t0).is_err());
        let renewed = renew_at(dir.path(), "T1", "worker-a", 120, t0 + chrono::Duration::seconds(50)).unwrap();
        assert!(!renewed.expired(t0 + chrono::Duration::seconds(100)));
        // Past the renewed lease the task is re-queued, counted, and free.
        assert!(reap_expired_at(dir.path(), t0 + chrono::Duration::seconds(100)).is_empty());
        let reaped = reap_expired_at(dir.path(), t0 + chrono::Duration::seconds(200));
        assert_eq!(reaped, ["T1"]);
        let task = get(dir.path(), "T1").unwrap();
        assert_eq!((task.status.as_str(), task.attempts), ("open", 1));
        assert!(task.note.contains("lease"), "{}", task.note);
        assert!(renew_at(dir.path(), "T1", "worker-a", 60, t0).unwrap_err().to_string().contains("re-queued"));
        let c = claim_at(dir.path(), "T1", "worker-b", 60, t0 + chrono::Duration::seconds(201)).unwrap();
        assert_eq!(c.holder, "worker-b");
        // Releasing frees it for the next claim once its status is open again.
        release(dir.path(), "T1", "worker-b");
        update(dir.path(), "T1", "s", &[("status", "open".into())]).unwrap();
        assert!(claim(dir.path(), "T1", "worker-c", 60).is_ok());
    }

    #[test]
    fn concurrent_claims_have_exactly_one_winner() {
        let dir = tempfile::tempdir().unwrap();
        post(dir.path(), vec![new("one", &[])], "", "s", 1).unwrap();
        let path = dir.path().to_path_buf();
        let winners: Vec<bool> = (0..8)
            .map(|i| {
                let p = path.clone();
                std::thread::spawn(move || claim(&p, "T1", &format!("w{i}"), 60).is_ok())
            })
            .collect::<Vec<_>>()
            .into_iter()
            .map(|h| h.join().unwrap())
            .collect();
        assert_eq!(winners.iter().filter(|w| **w).count(), 1);
    }

    #[test]
    fn writers_whose_scopes_overlap_take_turns_and_contracts_go_first() {
        let t = |id: &str, scope: &[&str], writes: bool, kind: &str| Task { id: id.into(), title: id.into(), scope: scope.iter().map(|s| s.to_string()).collect(), writes, kind: kind.into(), status: "open".into(), ..Default::default() };
        let files: Vec<String> = ["src/parser/lex.rs", "src/parser/mod.rs", "src/render.rs", "docs/a.md"].iter().map(|s| s.to_string()).collect();
        let ready = vec![t("T1", &["src/parser/**"], true, "work"), t("T2", &["src/parser/mod.rs"], true, "work"), t("T3", &["src/render.rs"], true, "work"), t("T4", &[], false, "work"), t("T5", &["src/api.rs"], true, "contract")];
        let (chosen, waits) = runnable(&ready, &[], &files, 8);
        let ids: Vec<&str> = chosen.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids, ["T5", "T1", "T3", "T4"], "contract first, T2 waits for T1, readers never wait");
        assert_eq!(waits, vec![("T2".to_string(), "after T1 (shared: src/parser/mod.rs)".to_string())]);
        // A writer with no scope may touch anything: it waits for every writer.
        let ready = vec![t("T6", &[], true, "work")];
        let (chosen, waits) = runnable(&ready, &[t("T3", &["src/render.rs"], true, "work")], &files, 8);
        assert!(chosen.is_empty() && waits[0].1.starts_with("after T3"), "{waits:?}");
        // Width caps the batch (one slot: one at a time).
        let (chosen, _) = runnable(&[t("A", &["a/"], true, "work"), t("B", &["b/"], true, "work")], &[], &[], 1);
        assert_eq!(chosen.len(), 1);
        // Literal prefixes without tracked files.
        assert!(scopes_overlap(&["src/".into()], &["src/x/y.rs".into()], &[]).is_some());
        assert!(scopes_overlap(&["src/a/".into()], &["src/b/".into()], &[]).is_none());
    }

    #[test]
    fn writers_posted_with_a_contract_on_their_scope_wait_for_it() {
        let dir = tempfile::tempdir().unwrap();
        let mk = |v: serde_json::Value| NewTask::from_value(&v).unwrap();
        let posted = post(
            dir.path(),
            vec![
                mk(serde_json::json!({"title": "Define the Store trait", "kind": "contract", "scope": ["src/store/mod.rs"]})),
                mk(serde_json::json!({"title": "SQLite store", "writes": true, "scope": ["src/store/**"]})),
                mk(serde_json::json!({"title": "Docs", "writes": true, "scope": ["docs/"]})),
            ],
            "",
            "steward",
            1,
        )
        .unwrap();
        assert!(posted[0].writes, "a contract task writes");
        assert_eq!(posted[1].deps, vec![posted[0].id.clone()]);
        assert!(posted[2].deps.is_empty());
    }
}
