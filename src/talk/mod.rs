//! Talk: one durable, acked, threaded message store for agents and the
//! human (`<repo>/.meccha/talk/`, the main worktree's, so worktrees,
//! sessions, missions and the daemon share it).
//!
//! Everything that passes between agents and people goes through it:
//! mission questions, decisions made without the human, held actions,
//! steers, handoffs, ledger proposals, harness failures, findings about
//! files, and addressed asks between agents. The rules live in Rust
//! ([`store`]):
//!
//! - **read only when acked**: an item stays in its reader's inbox until
//!   acked, so a crash before the ack redelivers it;
//! - **follow on participation**: posting, being mentioned or starting a
//!   thread follows it; agents never subscribe to channels;
//! - **stale-reply refusal**: an agent's reply is refused when others
//!   posted after what it saw (the replies come back with the refusal);
//!   a human's never is;
//! - **closure**: anyone closes, a reply reopens, `waiting_on` names the
//!   pending item, and quiet threads remind their starter (no model call);
//! - **one live session per identity**;
//! - **delivery**: before each model call an agent gets its new items in
//!   one `<inbox>` block; items given to a run that ends without acking
//!   them are retried once by the next run, then undelivered (the harness
//!   says so in the thread) until someone redelivers them;
//! - **actions** (approve, deny, promote, dismiss, overrule) render from
//!   structured data only, and only the identities they name can press
//!   them, once.
//!
//! Decisions stay independent: the advisers never read a
//! question's thread. Nothing here adds prompt text, tools or calls without
//! a live mission or organization.

pub mod auth;
pub mod cli;
pub mod deliver;
pub mod inbox;
pub mod model;
pub mod store;
pub mod tool;

pub use model::*;
pub use store::{Post, Posted, Store};

use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

// ───────────────────────────── settings ─────────────────────────────

/// `"talk": {…}` in settings.json.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TalkSettings {
    /// A thread an agent started that is quiet this long reminds it
    /// (default 30; 0 turns reminders off).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nudge_after_minutes: Option<u64>,
}

impl TalkSettings {
    pub fn merge(&mut self, other: TalkSettings) {
        if other.nudge_after_minutes.is_some() {
            self.nudge_after_minutes = other.nudge_after_minutes;
        }
    }
    pub fn nudge_secs(&self) -> i64 {
        (self.nudge_after_minutes.unwrap_or(30) * 60) as i64
    }
}

// ───────────────────────────── where the store lives ─────────────────────────────

static ROOTS: Mutex<Option<HashMap<PathBuf, PathBuf>>> = Mutex::new(None);

/// The store of the project `cwd` belongs to: kept for the main
/// worktree (from a linked worktree too), or of `cwd` outside git.
pub fn store_for(cwd: &Path) -> Store {
    let mut guard = ROOTS.lock().unwrap_or_else(|p| p.into_inner());
    let map = guard.get_or_insert_with(HashMap::new);
    let dir = map
        .entry(cwd.to_path_buf())
        .or_insert_with(|| crate::memory::own::place(&crate::org::worktree::main_root(cwd).unwrap_or_else(|| cwd.to_path_buf()), "talk"))
        .clone();
    Store::open(dir)
}

// ───────────────────────────── change notification ─────────────────────────────

fn writes() -> &'static tokio::sync::watch::Sender<u64> {
    static TX: std::sync::OnceLock<tokio::sync::watch::Sender<u64>> = std::sync::OnceLock::new();
    TX.get_or_init(|| tokio::sync::watch::channel(0).0)
}

/// A write happened in this process.
pub fn changed() {
    writes().send_modify(|n| *n = n.wrapping_add(1));
}

/// Writes to a store from the moment this is made. Make it before reading
/// the store, so a write that lands between the read and the wait still ends
/// the wait.
pub struct Changes {
    rx: tokio::sync::watch::Receiver<u64>,
    log: PathBuf,
    len: u64,
}

impl Changes {
    pub fn since_now(store: &Store) -> Changes {
        let log = store.dir.join(store::LOG);
        Changes { rx: writes().subscribe(), len: log_len(&log), log }
    }

    /// Wait until something may have changed, at most `max`: at once for a
    /// write in this process, within moments for another process's (polled).
    pub async fn wait(mut self, max: std::time::Duration) {
        let polled = async {
            while log_len(&self.log) == self.len {
                tokio::time::sleep(std::time::Duration::from_millis(150)).await;
            }
        };
        tokio::select! {
            _ = self.rx.changed() => {}
            _ = polled => {}
            _ = tokio::time::sleep(max) => {}
        }
    }
}

fn log_len(log: &Path) -> u64 {
    std::fs::metadata(log).map(|m| m.len()).unwrap_or(0)
}

// ───────────────────────────── bindings: session → identity ─────────────────────────────

/// Which identity a running agent session speaks as, on which store.
#[derive(Clone, Debug)]
pub struct Binding {
    pub store: Store,
    pub name: String,
}

static BINDINGS: Mutex<Option<HashMap<String, Binding>>> = Mutex::new(None);

fn with_bindings<T>(f: impl FnOnce(&mut HashMap<String, Binding>) -> T) -> T {
    let mut guard = BINDINGS.lock().unwrap_or_else(|p| p.into_inner());
    f(guard.get_or_insert_with(HashMap::new))
}

pub fn bind(session: &str, store: &Store, name: &str) {
    with_bindings(|b| b.insert(session.to_string(), Binding { store: store.clone(), name: name.to_string() }));
}

pub fn binding(session: &str) -> Option<Binding> {
    with_bindings(|b| b.get(session).cloned())
}

/// Who speaks to the human for `session`: itself when it has an identity,
/// else the nearest agent above it that has one (a subagent without its own
/// asks through the agent that started it). Sessions nest as
/// `<parent>-sub-<n>-<hex>`.
pub fn speaker(session: &str) -> Option<Binding> {
    let mut session = session;
    loop {
        if let Some(b) = binding(session) {
            return Some(b);
        }
        session = &session[..session.rfind("-sub-")?];
    }
}

/// The session stops speaking as its identity (its run is over): it is
/// no longer live on the store, so a mention starts a new run.
pub fn unbind(session: &str) -> Option<Binding> {
    let b = with_bindings(|b| b.remove(session))?;
    let _ = b.store.release(&b.name, session);
    Some(b)
}

/// The session bound to identity `name` in this process.
pub fn session_of(store: &Store, name: &str) -> Option<String> {
    with_bindings(|b| b.iter().find(|(_, v)| v.store == *store && v.name == name).map(|(k, _)| k.clone()))
}

/// Bind `session` (the root agent of a mission) as the steward, joining
/// the identity the first time. One name is one mission's for as long as
/// that mission is open, asleep and paused included: another mission in the
/// project is `steward-2`, so its questions, approvals and steers never
/// reach this one.
pub fn ensure_steward(store: &Store, session: &str) -> String {
    if let Some(b) = binding(session).filter(|b| b.store == *store) {
        return b.name;
    }
    let mut name = STEWARD.to_string();
    ensure_agent(store, STEWARD, "The mission's root agent: plans, decides, answers its workers", "");
    for n in 1..=100 {
        if n > 1 {
            name = format!("{STEWARD}-{n}");
            let mut ident = Identity::agent(&name, "The root agent of another mission in this project", "");
            ident.roles = vec![STEWARD.to_string()];
            let _ = store.join(ident);
        }
        if n < 100 && belongs_to_another(store, &name, session) {
            continue;
        }
        if store.claim(&name, session, n == 100).is_ok() {
            break;
        }
    }
    bind(session, store, &name);
    name
}

/// [`ensure_steward`] for a mission that already has a name: a restart in a
/// fresh session goes on speaking (and being answered) as the same one.
pub fn keep_steward(store: &Store, session: &str, name: Option<&str>) -> String {
    let Some(name) = name.filter(|_| binding(session).is_none()) else { return ensure_steward(store, session) };
    if let Some(old) = session_of(store, name).filter(|old| old != session) {
        with_bindings(|b| b.remove(&old));
    }
    if store.identity(name).is_none() {
        let mut ident = Identity::agent(name, "The root agent of a mission in this project", "");
        ident.roles = vec![STEWARD.to_string()];
        let _ = store.join(ident);
    }
    let _ = store.claim(name, session, true);
    bind(session, store, name);
    name.to_string()
}

/// Another session speaks as `name` here now, or did last and its mission
/// is not over.
fn belongs_to_another(store: &Store, name: &str, session: &str) -> bool {
    let Some(last) = store.read(|f| f.sessions.get(name).map(|r| r.session.clone())).filter(|s| s != session) else { return false };
    if session_of(store, name).is_some_and(|s| s == last) {
        return true;
    }
    crate::sessions::files_dir_of(&last)
        .and_then(|dir| crate::harness::SessionState::load(&dir).mission)
        .is_some_and(|m| !matches!(m.status.as_str(), "done" | "stopped" | "impossible"))
}

/// Join `name` as an agent identity unless it exists.
pub fn ensure_agent(store: &Store, name: &str, description: &str, brought_in_by: &str) {
    if name == YOU || name == HARNESS || store.identity(name).is_some() {
        return;
    }
    let _ = store.join(Identity::agent(name, description, brought_in_by));
}

// ───────────────────────────── names and groups ─────────────────────────────

/// A board task's thread: the oldest in `#task:<id>` its worker did not
/// start (its worker's own asks live in the same channel).
pub fn task_thread(store: &Store, task: &str) -> Option<ThreadId> {
    let channel = format!("task:{task}");
    let worker = worker_name(task);
    store.read(|f| f.threads.values().find(|t| t.channel == channel && t.started_by != worker).map(|t| t.id))
}

/// The per-task worker identity of a board task.
pub fn worker_name(task: &str) -> String {
    format!("w-{task}")
}

/// Never a group: there is no `@everyone`.
pub fn is_group_word(name: &str) -> bool {
    matches!(name, "everyone" | "all" | "here" | "channel") || name == HARNESS
}

/// `@name` words in text (not inside an email address or a path).
pub fn mention_words(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '@' && (i == 0 || !(chars[i - 1].is_alphanumeric() || matches!(chars[i - 1], '.' | '/' | '_' | '-' | '@'))) {
            let mut j = i + 1;
            while j < chars.len() && (chars[j].is_ascii_alphanumeric() || matches!(chars[j], '-' | '_' | '.')) {
                j += 1;
            }
            let word: String = chars[i + 1..j].iter().collect();
            let word = word.trim_end_matches(['.', '-', '_']).to_string();
            if !word.is_empty() && !out.contains(&word) {
                out.push(word);
            }
            i = j;
        } else {
            i += 1;
        }
    }
    out
}

fn literal_prefix(glob: &str) -> &str {
    let g = glob.trim_start_matches("./");
    let cut = g.find(['*', '?', '[', '{']).unwrap_or(g.len());
    &g[..cut]
}

/// Do any of `paths` (files or globs) fall inside `scope` (globs)?
pub fn overlaps(paths: &[String], scope: &[String]) -> bool {
    let set = crate::org::scope_set(scope);
    paths.iter().any(|p| {
        let p = p.trim().trim_start_matches("./");
        if p.is_empty() {
            return false;
        }
        if set.as_ref().is_some_and(|s| s.is_match(p)) {
            return true;
        }
        let pp = literal_prefix(p);
        scope.iter().any(|g| {
            let gp = literal_prefix(g);
            let one = crate::org::scope_set(&[p.to_string()]);
            one.is_some_and(|s| s.is_match(g.trim_start_matches("./"))) || (!gp.is_empty() && !pp.is_empty() && (pp.starts_with(gp) || gp.starts_with(pp)))
        })
    })
}

/// Untrusted text inside a delivery block cannot close or open its tag.
pub fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

// ───────────────────────────── findings ─────────────────────────────

/// Post a finding: a one-way fact about files (`paths`, globs too) with
/// evidence ids, for the agents whose scope overlaps. Not chat. The same
/// finding (author, text, paths) is posted once; its id is returned again.
pub fn post_finding(store: &Store, by: &str, text: &str, kind: &str, paths: &[String], evidence: &[String], untrusted: bool) -> Result<Message> {
    let text = store::clip(text, 300);
    if text.is_empty() {
        anyhow::bail!("a finding needs text (at most 300 characters)");
    }
    let paths: Vec<String> = paths.iter().map(|p| p.trim().trim_start_matches("./").to_string()).filter(|p| !p.is_empty()).collect();
    if paths.is_empty() {
        anyhow::bail!("a finding needs 'paths': the files or globs it concerns (that is who receives it)");
    }
    let kind = match kind.trim().to_ascii_lowercase().as_str() {
        "" | "discovery" => "discovery".to_string(),
        k @ ("interface" | "hazard" | "dead_end") => k.to_string(),
        "dead-end" | "deadend" => "dead_end".to_string(),
        other => anyhow::bail!("finding kind '{other}' (use discovery, interface, hazard or dead_end)"),
    };
    let existing = store.read(|f| {
        f.messages
            .values()
            .rev()
            .find(|m| m.author == by && m.text == text && matches!(&m.data, Some(Data::Finding { paths: p, .. }) if *p == paths))
            .cloned()
    });
    if let Some(m) = existing {
        return Ok(m);
    }
    let posted = store.post(Post {
        author: by.to_string(),
        channel: "findings".into(),
        text,
        data: Some(Data::Finding { kind, paths, evidence: evidence.to_vec(), untrusted }),
        close: true,
        ..Default::default()
    })?;
    Ok(posted.msg)
}

/// Findings whose paths overlap `scope`, newer than `after`, deduplicated
/// by text and paths (oldest first).
pub fn findings_for(store: &Store, scope: &[String], after: MsgId) -> Vec<Message> {
    store.read(|f| {
        let mut seen: Vec<(String, Vec<String>)> = Vec::new();
        f.messages
            .range(after + 1..)
            .map(|(_, m)| m)
            .filter(|m| matches!(&m.data, Some(Data::Finding { paths, .. }) if overlaps(paths, scope)))
            .filter(|m| {
                let Some(Data::Finding { paths, .. }) = &m.data else { return false };
                let key = (m.text.clone(), paths.clone());
                if seen.contains(&key) {
                    false
                } else {
                    seen.push(key);
                    true
                }
            })
            .cloned()
            .collect()
    })
}

// ───────────────────────────── missions on threads ─────────────────────────────

/// The question's thread: `Data::Ask` for question `id` asked at `asked_at`.
pub fn question_thread(store: &Store, id: &str, asked_at: &str) -> Option<ThreadId> {
    question_thread_of(store, None, id, asked_at)
}

/// [`question_thread`], asked by `asker` (every mission numbers its own
/// questions from Q1).
pub fn question_thread_of(store: &Store, asker: Option<&str>, id: &str, asked_at: &str) -> Option<ThreadId> {
    store.read(|f| {
        f.messages
            .values()
            .rev()
            .find(|m| matches!(&m.data, Some(Data::Ask { question }) if asker.is_none_or(|a| m.author == a) && question.id.eq_ignore_ascii_case(id) && (asked_at.is_empty() || question.asked_at == asked_at)))
            .map(|m| m.thread)
    })
}

/// What the human replied in a question's thread, if they did: their last
/// answer there, from any surface, whether or not the mission has read it.
pub fn human_answer(store: &Store, id: &str, asked_at: &str) -> Option<String> {
    let thread = question_thread(store, id, asked_at)?;
    store.read(|f| f.threads.get(&thread).and_then(|t| f.answer_in(t)))
}

/// What the human pressed on held action `id`, if they did.
pub fn held_pressed(store: &Store, id: &str) -> Option<String> {
    let m = held_message(store, id)?;
    store.read(|f| f.pressed.get(&m.id).map(|(action, _, _)| action.clone()))
}

/// A mission question to the human as a `#mission` thread waiting on them.
pub fn post_question(store: &Store, author: &str, q: &crate::mission::PendingQuestion) -> Result<MsgId> {
    let when = if q.status == "awaiting_human" {
        "It needs you: no one decides it in your absence.".to_string()
    } else {
        let lean = if q.default.is_empty() { String::new() } else { format!(" It leans to \"{}\".", q.default) };
        format!("If you have not answered by {}, Meccha decides it, hearing independent advisers.{lean}", crate::mission::clock(&q.deadline_at))
    };
    let options: Vec<String> = q.options.iter().enumerate().map(|(i, o)| format!("{}. {}", i + 1, o.label)).collect();
    let posted = store.post(Post {
        author: author.to_string(),
        channel: "mission".into(),
        text: format!("{} {}\n{}\n{when} Reply with a number, a label or your own answer.", q.id, q.question, options.join(" · ")),
        to: vec![YOU.into()],
        data: Some(Data::Ask { question: q.clone() }),
        title: Some(format!("{} {}", q.id, q.header)),
        waiting_on: Some((YOU.into(), q.id.clone())),
        ..Default::default()
    })?;
    Ok(posted.msg.thread)
}

/// The human answered question `q` (recorded in its thread).
pub fn post_answer(store: &Store, q: &crate::mission::PendingQuestion, answer: &str) -> Result<Option<Message>> {
    let Some(thread) = question_thread(store, &q.id, &q.asked_at) else { return Ok(None) };
    let posted = store.post(Post {
        author: YOU.into(),
        text: answer.to_string(),
        reply_to: Some(thread),
        data: Some(Data::Answer { question: q.id.clone(), answer: answer.to_string() }),
        ..Default::default()
    })?;
    Ok(Some(posted.msg))
}

/// A decision made without the human, in its question's thread, with an
/// action per other option (overrule) and one to keep it.
pub fn post_decision(store: &Store, record: &crate::mission::DecisionRecord, asked_at: &str) -> Result<Option<MsgId>> {
    let Some(thread) = question_thread(store, &record.question_id, asked_at) else { return Ok(None) };
    let mut actions = vec![Action { id: "keep".into(), label: format!("Keep {}", record.decision), for_: vec![YOU.into()] }];
    for o in record.options.iter().filter(|o| **o != record.decision) {
        actions.push(Action { id: o.clone(), label: format!("Overrule → {o}"), for_: vec![YOU.into()] });
    }
    let door = if record.door.is_empty() { String::new() } else { format!(" · {} door", record.door) };
    let undo = if record.undo.is_empty() { String::new() } else { format!(" To undo it: {}.", record.undo.trim_end_matches('.')) };
    let posted = store.post(Post {
        author: HARNESS.into(),
        text: format!("Decided without you ({}): {} — {}{door}.{undo} Overrule rolls back to its checkpoint and redoes the work.", record.method, record.decision, record.judge.trim_end_matches('.')),
        to: vec![YOU.into()],
        reply_to: Some(thread),
        data: Some(Data::Decision { record: record.clone() }),
        actions,
        ..Default::default()
    })?;
    let _ = store.set_waiting(thread, HARNESS, None);
    Ok(Some(posted.msg.id))
}

/// The decision message of question `qid`, if posted.
pub fn decision_message(store: &Store, decision_id: &str) -> Option<Message> {
    store.read(|f| f.messages.values().rev().find(|m| matches!(&m.data, Some(Data::Decision { record }) if record.id.eq_ignore_ascii_case(decision_id))).cloned())
}

/// A held action as a `#mission` thread for the human, with approve and
/// deny actions only they can press.
pub fn post_held(store: &Store, author: &str, held: &crate::mission::HeldAction) -> Result<MsgId> {
    let existing = held_message(store, &held.id);
    if let Some(m) = existing {
        return Ok(m.id);
    }
    let mut actions = vec![Action { id: "approve".into(), label: "Approve and run it".into(), for_: vec![YOU.into()] }];
    if !held.reach.is_once() {
        actions.push(Action { id: crate::mission::ALWAYS.into(), label: "Allow for this mission".into(), for_: vec![YOU.into()] });
    }
    actions.push(Action { id: "deny".into(), label: "Deny".into(), for_: vec![YOU.into()] });
    let posted = store.post(Post {
        author: author.to_string(),
        channel: "mission".into(),
        text: format!("{} held for you: {} — {}. It did not run.", held.id, held.summary, held.reason),
        to: vec![YOU.into()],
        data: Some(Data::Held { action: held.clone() }),
        actions,
        title: Some(format!("{} {}", held.id, store::clip(&held.summary, 60))),
        waiting_on: Some((YOU.into(), format!("approve or deny {}", held.id))),
        ..Default::default()
    })?;
    Ok(posted.msg.id)
}

pub fn held_message(store: &Store, id: &str) -> Option<Message> {
    store.read(|f| f.messages.values().rev().find(|m| matches!(&m.data, Some(Data::Held { action }) if action.id == id)).cloned())
}

/// The held action's message named by id, or by the start of it.
pub fn held_named(store: &Store, raw: &str) -> Option<Message> {
    let ids: Vec<String> = store.read(|f| f.messages.values().filter_map(|m| match &m.data {
        Some(Data::Held { action }) => Some(action.id.clone()),
        _ => None,
    }).collect());
    held_message(store, &crate::daemon::held::named(ids.iter().map(String::as_str), raw)?)
}

/// Record how a pressed action came out, in its thread (harness text).
pub fn post_resolved(store: &Store, msg: &Message, action: &str, result: &str, close: bool) -> Result<MsgId> {
    let posted = store.post(Post {
        author: HARNESS.into(),
        text: store::clip(result, 600),
        reply_to: Some(msg.thread),
        data: Some(Data::Resolved { action: action.to_string(), result: store::clip(result, 600) }),
        close,
        ..Default::default()
    })?;
    Ok(posted.msg.id)
}

/// Held actions and decisions someone pressed that no one has acted on yet
/// (no `resolved` after the press): the mission's root applies them.
pub fn unresolved_presses(store: &Store) -> Vec<(Message, String)> {
    if !store.exists() {
        return Vec::new();
    }
    store.read(|f| {
        let mut out: Vec<(Message, String)> = f
            .pressed
            .iter()
            .filter_map(|(id, (action, _, _))| {
                let m = f.messages.get(id)?;
                let actionable = matches!(m.data, Some(Data::Held { .. } | Data::Decision { .. }));
                let resolved = f.threads.get(&m.thread).is_some_and(|t| t.messages.iter().filter(|x| **x > *id).filter_map(|x| f.messages.get(x)).any(|x| matches!(x.data, Some(Data::Resolved { .. }))));
                (actionable && !resolved).then(|| (m.clone(), action.clone()))
            })
            .collect();
        out.sort_by_key(|(m, _)| m.id);
        out
    })
}

/// A human steer for identity `to`, recorded verbatim.
pub fn post_steer(store: &Store, to: &str, text: &str) -> Result<Message> {
    ensure_agent(store, to, if to == STEWARD { "The mission's root agent: plans, decides, answers its workers" } else { "" }, YOU);
    // One thread per addressee: everyone in a thread hears its replies, and
    // a project can have several missions.
    let thread = store.read(|f| {
        f.threads
            .values()
            .rev()
            .find(|t| {
                t.channel == "mission"
                    && t.started_by == YOU
                    && t.title.as_deref() == Some("Steers")
                    && t.is_open()
                    && f.messages.get(&t.id).is_some_and(|first| first.mentions == [to])
            })
            .map(|t| t.id)
    });
    let posted = store.post(Post {
        author: YOU.into(),
        channel: "mission".into(),
        text: text.to_string(),
        to: vec![to.to_string()],
        reply_to: thread,
        data: Some(Data::Steer),
        title: thread.is_none().then(|| "Steers".to_string()),
        ..Default::default()
    })?;
    Ok(posted.msg)
}

/// Items waiting on the human: one line for the live region.
pub fn for_you_count(store: &Store) -> usize {
    if !store.exists() {
        return 0;
    }
    store.read(|f| f.inbox(YOU, false).iter().filter(|i| i.for_you()).count())
}

/// The digest's Talk line for the project at `cwd`: threads opened and
/// closed since `since`, what waits for the human, what went undelivered.
pub fn digest_line(cwd: &Path, since: chrono::DateTime<chrono::Utc>) -> Option<String> {
    let store = store_for(cwd);
    if !store.exists() {
        return None;
    }
    let after = |at: &str| chrono::DateTime::parse_from_rfc3339(at).map(|t| t.with_timezone(&chrono::Utc) >= since).unwrap_or(false);
    let (opened, closed, waiting, undelivered) = store.read(|f| {
        let opened = f.threads.values().filter(|t| t.channel != "findings" && f.messages.get(&t.id).is_some_and(|m| after(&m.at))).count();
        let closed = f.threads.values().filter(|t| t.channel != "findings" && t.closed.as_ref().is_some_and(|(_, at)| after(at))).count();
        let waiting = f.threads.values().filter(|t| t.is_open() && t.waiting_on.as_ref().is_some_and(|(w, _)| w == YOU)).count();
        let undelivered = f.deliveries.values().filter(|d| d.undelivered).count();
        (opened, closed, waiting, undelivered)
    });
    if opened + closed + waiting + undelivered == 0 {
        return None;
    }
    let mut parts = vec![format!("{opened} thread{} opened", if opened == 1 { "" } else { "s" }), format!("{closed} closed")];
    if waiting > 0 {
        parts.push(format!("{waiting} waiting on you (/inbox)"));
    }
    if undelivered > 0 {
        parts.push(format!("{undelivered} undelivered (/inbox redeliver)"));
    }
    Some(format!("Talk: {}", parts.join(" · ")))
}

// ───────────────────────────── conduct text ─────────────────────────────

/// The lines added to an agent's turn context while it has the Talk tool.
pub fn conduct_lines(name: &str) -> String {
    format!(
        "Talk (you are @{name}; the user is @you):\n\
- Talk is how agents and the user reach each other. Ask whoever can answer (to: a name or a group such as @reviewers or @my-workers) with one concrete question, and keep working on what the answer does not block. They share none of your context: name the files and facts the question rests on, and the answer you need. Wait on a mention only when nothing else moves the goal.\n\
- Search before you ask. Reply in the thread you were asked in. Link threads, files, handoffs and commits rather than pasting them.\n\
- Ack what you handled. If a reply is refused because the thread moved, read the new replies before deciding whether to post at all.\n\
- Close a thread with your final reply as soon as its ask is met. Keep one open only for a named pending item, and set waiting_on.\n\
- A decision you can't make alone goes to the user as an ask with options (AskUserQuestion). If they don't answer in time, the main agent decides it. Never argue it out in a thread.\n"
    )
}

#[cfg(test)]
mod tests;
