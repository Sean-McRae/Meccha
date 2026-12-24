//! The durable store: an append-only event log (`talk.jsonl`) folded on
//! load, with the delivery and concurrency rules enforced here, in Rust.
//!
//! Writes take an exclusive `flock` on `talk.lock` (one writer at a time
//! across processes and threads), re-read what other writers appended,
//! validate against that state, append whole lines and sync. Ids are
//! `max + 1` under the lock. Reads fold incrementally from the last offset
//! this process saw, so a read is a `stat` when nothing changed.

use super::model::*;
use anyhow::{anyhow, bail, Context as _, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::{Read as _, Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub const LOG: &str = "talk.jsonl";
const LOCK: &str = "talk.lock";

/// Options that create a file readable by this user only (`0600`), and
/// tighten one that was created before.
fn private_options() -> std::fs::OpenOptions {
    let mut options = std::fs::OpenOptions::new();
    options.create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    options
}
/// Runs an item is delivered in, unacked, before it is undelivered.
pub const MAX_RUNS: usize = 2;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "ev", rename_all = "snake_case")]
pub enum Event {
    Post { msg: Box<Message> },
    Ack { who: String, thread: ThreadId, upto: MsgId, at: String },
    Close { thread: ThreadId, by: String, at: String },
    Reopen { thread: ThreadId, by: String, at: String },
    Title { thread: ThreadId, by: String, title: String, at: String },
    Waiting { thread: ThreadId, by: String, on: Option<(String, String)>, at: String },
    Press { msg: MsgId, action: String, by: String, at: String },
    Join { identity: Identity },
    Session { who: String, rec: Option<SessionRec> },
    Delivered { who: String, msgs: Vec<MsgId>, run: String, at: String },
    Undelivered { who: String, msgs: Vec<MsgId>, at: String },
    Redeliver { who: String, at: String },
    Subscribe { who: String, channel: String, on: bool },
    Nudged { thread: ThreadId, at: String },
    /// The user vouched for every record in the log's first `upto` bytes
    /// (SHA-256 `sha256`): records written before Talk signed them, or
    /// that stopped verifying when the repository moved.
    Adopt { upto: u64, sha256: String, by: String, at: String },
}

/// A record in the log that does not prove local authorship: it is never
/// folded, so it is never delivered as anyone, never steers, answers,
/// approves or presses, and never starts a run. `/inbox` shows it as
/// unverified text from the repository.
#[derive(Clone, Debug, PartialEq)]
pub struct Unverified {
    /// Byte offset of its line in the log.
    pub offset: u64,
    pub why: Unsigned,
    /// The kind of record (`post`, `press`, ...).
    pub kind: String,
    /// Who it claims to be from, if anyone.
    pub claimed: String,
    /// Its text, for a message.
    pub text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unsigned {
    /// Written before records were signed (or by hand, or by a repository).
    Legacy,
    /// Signed, but not for this store on this machine, or changed since.
    BadSignature,
    /// A verified record seen again (a copy within the store).
    Replayed,
}

#[derive(Clone, Debug, Default)]
pub struct Delivery {
    pub runs: Vec<String>,
    pub undelivered: bool,
}

/// The store as it stands.
#[derive(Clone, Debug, Default)]
pub struct Folded {
    pub messages: BTreeMap<MsgId, Message>,
    pub threads: BTreeMap<ThreadId, ThreadState>,
    /// (who, thread) → acked up to.
    pub reads: HashMap<(String, ThreadId), MsgId>,
    /// (who, thread) → the first message they follow it from.
    pub follow_from: HashMap<(String, ThreadId), MsgId>,
    pub identities: BTreeMap<String, Identity>,
    pub sessions: BTreeMap<String, SessionRec>,
    /// msg → (action, by, at).
    pub pressed: HashMap<MsgId, (String, String, String)>,
    pub deliveries: HashMap<(String, MsgId), Delivery>,
    pub subscriptions: HashMap<String, BTreeSet<String>>,
    /// Records that did not verify, in log order (see [`Unverified`]).
    pub unverified: Vec<Unverified>,
    /// The highest message id among unverified records (capped, so a
    /// planted id cannot exhaust the id space).
    unverified_max: MsgId,
    /// The highest sequence among verified records.
    seq: u64,
    /// Bytes of the log the user vouched for (see [`Event::Adopt`]).
    adopted: u64,
    offset: u64,
}

fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn follow(f: &mut Folded, who: &str, thread: ThreadId, from: MsgId) {
    if who.is_empty() || who == HARNESS {
        return;
    }
    if let Some(t) = f.threads.get_mut(&thread) {
        t.followers.insert(who.to_string());
    }
    f.follow_from.entry((who.to_string(), thread)).or_insert(from);
}

impl Folded {
    pub fn apply(&mut self, event: Event) {
        match event {
            Event::Post { msg } => {
                let msg = *msg;
                if self.messages.contains_key(&msg.id) {
                    return;
                }
                let id = msg.id;
                let thread = msg.thread;
                if msg.is_top() {
                    self.threads.insert(
                        id,
                        ThreadState {
                            id,
                            channel: msg.channel.clone(),
                            started_by: msg.author.clone(),
                            last_activity: msg.at.clone(),
                            ..Default::default()
                        },
                    );
                }
                let Some(t) = self.threads.get_mut(&thread) else { return };
                t.messages.push(id);
                if !msg.by_harness() {
                    t.last_activity = msg.at.clone();
                }
                if !matches!(msg.data, Some(Data::Nudge)) {
                    t.closed = None;
                }
                if t.waiting_on.as_ref().is_some_and(|(who, _)| *who == msg.author) {
                    t.waiting_on = None;
                }
                let author = msg.author.clone();
                let mentions = msg.mentions.clone();
                self.messages.insert(id, msg);
                follow(self, &author, thread, id);
                for m in mentions {
                    follow(self, &m, thread, id);
                }
                // Posting acks what the author has seen of the thread.
                let key = (author, thread);
                let pos = self.reads.entry(key).or_insert(0);
                *pos = (*pos).max(id);
            }
            Event::Ack { who, thread, upto, .. } => {
                let pos = self.reads.entry((who, thread)).or_insert(0);
                *pos = (*pos).max(upto);
            }
            Event::Close { thread, by, at } => {
                if let Some(t) = self.threads.get_mut(&thread) {
                    t.closed = Some((by, at));
                }
            }
            Event::Reopen { thread, .. } => {
                if let Some(t) = self.threads.get_mut(&thread) {
                    t.closed = None;
                }
            }
            Event::Title { thread, title, .. } => {
                if let Some(t) = self.threads.get_mut(&thread) {
                    t.title = Some(title).filter(|s| !s.trim().is_empty());
                }
            }
            Event::Waiting { thread, on, .. } => {
                if let Some(t) = self.threads.get_mut(&thread) {
                    t.waiting_on = on;
                }
            }
            Event::Press { msg, action, by, at } => {
                self.pressed.entry(msg).or_insert((action, by, at));
            }
            Event::Join { identity } => {
                let created = self.identities.get(&identity.name).map(|i| i.created_at.clone()).filter(|c| !c.is_empty());
                let mut identity = identity;
                if let Some(c) = created {
                    identity.created_at = c;
                }
                self.identities.insert(identity.name.clone(), identity);
            }
            Event::Session { who, rec } => match rec {
                Some(rec) => {
                    self.sessions.insert(who, rec);
                }
                None => {
                    self.sessions.remove(&who);
                }
            },
            Event::Delivered { who, msgs, run, .. } => {
                for m in msgs {
                    let d = self.deliveries.entry((who.clone(), m)).or_default();
                    if !d.runs.contains(&run) {
                        d.runs.push(run.clone());
                    }
                }
            }
            Event::Undelivered { who, msgs, .. } => {
                for m in msgs {
                    self.deliveries.entry((who.clone(), m)).or_default().undelivered = true;
                }
            }
            Event::Redeliver { who, .. } => {
                for ((w, _), d) in self.deliveries.iter_mut() {
                    if *w == who {
                        d.runs.clear();
                        d.undelivered = false;
                    }
                }
                if let Some(s) = self.sessions.get_mut(&who) {
                    if s.presence == Presence::Unreachable {
                        s.presence = Presence::Idle;
                    }
                }
            }
            Event::Subscribe { who, channel, on } => {
                let set = self.subscriptions.entry(who).or_default();
                if on {
                    set.insert(channel);
                } else {
                    set.remove(&channel);
                }
            }
            Event::Nudged { thread, at } => {
                if let Some(t) = self.threads.get_mut(&thread) {
                    t.nudged_at = at;
                }
            }
            Event::Adopt { .. } => {}
        }
    }

    /// The highest message id in use, unverified records' included, so a
    /// record adopted later never collides with one written since.
    pub fn max_id(&self) -> MsgId {
        self.messages.keys().next_back().copied().unwrap_or(0).max(self.unverified_max)
    }

    pub fn read_pos(&self, who: &str, thread: ThreadId) -> MsgId {
        self.reads.get(&(who.to_string(), thread)).copied().unwrap_or(0)
    }

    /// The human's last reply in question thread `t`: their answer to it.
    pub fn answer_in(&self, t: &ThreadState) -> Option<String> {
        let said = t.messages.iter().rev().filter_map(|id| self.messages.get(id)).find_map(|m| {
            if m.is_top() || self.kind_of(&m.author) != Kind::Human {
                return None;
            }
            match &m.data {
                Some(Data::Answer { answer, .. }) => Some(answer.clone()),
                None => Some(m.text.trim().to_string()),
                _ => None,
            }
        })?;
        // A number or a label in any case is that option.
        match self.messages.get(&t.id).and_then(|m| m.data.as_ref()) {
            Some(Data::Ask { question }) => Some(question.option_named(&said).unwrap_or(said)),
            _ => Some(said),
        }
    }

    pub fn kind_of(&self, who: &str) -> Kind {
        if who == YOU {
            return Kind::Human;
        }
        self.identities.get(who).map(|i| i.kind).unwrap_or(Kind::Agent)
    }

    /// The thread's messages by others newer than `after` (the moved-thread
    /// check). Harness notes do not count.
    pub fn newer_by_others(&self, thread: ThreadId, after: MsgId, who: &str) -> Vec<Message> {
        let Some(t) = self.threads.get(&thread) else { return Vec::new() };
        t.messages
            .iter()
            .filter(|id| **id > after)
            .filter_map(|id| self.messages.get(id))
            .filter(|m| m.author != who && !m.by_harness())
            .cloned()
            .collect()
    }

    /// Unacked items addressed to `who`, oldest first. Undelivered ones
    /// are left out unless `include_undelivered`.
    pub fn inbox(&self, who: &str, include_undelivered: bool) -> Vec<InboxItem> {
        let subscribed = self.subscriptions.get(who);
        let scope = self.identities.get(who).map(|i| i.scope.clone()).unwrap_or_default();
        let mut out = Vec::new();
        for m in self.messages.values() {
            if m.author == who {
                continue;
            }
            let Some(t) = self.threads.get(&m.thread) else { continue };
            if m.id <= self.read_pos(who, m.thread) {
                continue;
            }
            // A harness note about this reader's own failed run is for the
            // others in the thread.
            if matches!(&m.data, Some(Data::Failure { agent, .. }) if agent == who) {
                continue;
            }
            let delivery = self.deliveries.get(&(who.to_string(), m.id));
            if delivery.is_some_and(|d| d.undelivered) && !include_undelivered {
                continue;
            }
            let mut reasons = Vec::new();
            if m.mentions.iter().any(|n| n == who) {
                reasons.push(Reason::Mention);
            }
            if !self.pressed.contains_key(&m.id) && m.actions.iter().any(|a| a.for_.iter().any(|n| n == who)) {
                reasons.push(Reason::Action);
            }
            let following = self.follow_from.get(&(who.to_string(), m.thread)).is_some_and(|from| m.id >= *from);
            if t.started_by == who && !matches!(m.data, Some(Data::Nudge)) {
                reasons.push(Reason::Started);
            } else if following && t.followers.contains(who) && !matches!(m.data, Some(Data::Nudge)) && !reasons.contains(&Reason::Mention) {
                reasons.push(Reason::Followed);
            }
            if subscribed.is_some_and(|s| s.contains(&m.channel)) && !matches!(m.data, Some(Data::Nudge | Data::Finding { .. })) {
                reasons.push(Reason::Channel);
            }
            if let Some(Data::Finding { paths, .. }) = &m.data {
                if !scope.is_empty() && super::overlaps(paths, &scope) {
                    reasons.push(Reason::Finding);
                }
            }
            if reasons.is_empty() {
                continue;
            }
            reasons.sort();
            reasons.dedup();
            out.push(InboxItem {
                msg: m.clone(),
                reasons,
                thread_title: t.title.clone(),
                attempts: delivery.map(|d| d.runs.len() as u32).unwrap_or(0),
            });
        }
        out
    }

    /// The live session of `who`, if its process is still the one recorded.
    pub fn live(&self, who: &str) -> Option<&SessionRec> {
        self.sessions.get(who).filter(|s| s.pid > 0 && crate::daemon::same_process(s.pid, s.start_time))
    }

    pub fn presence(&self, who: &str) -> Presence {
        match self.sessions.get(who) {
            Some(s) if s.presence == Presence::Unreachable => Presence::Unreachable,
            Some(s) if self.live(who).is_some() => s.presence,
            Some(s) if s.presence == Presence::Parked => Presence::Parked,
            _ => Presence::Idle,
        }
    }
}

// ───────────────────────────── the store handle ─────────────────────────────

/// Folded state per store directory, shared by every handle in the process.
static CACHE: Mutex<Option<HashMap<PathBuf, Folded>>> = Mutex::new(None);
/// Writers in this process take turns before taking the file lock.
static WRITE: Mutex<()> = Mutex::new(());

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Store {
    pub dir: PathBuf,
}

/// What to post.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Post {
    pub author: String,
    #[serde(default)]
    pub channel: String,
    pub text: String,
    #[serde(default)]
    pub to: Vec<String>,
    #[serde(default)]
    pub reply_to: Option<MsgId>,
    #[serde(default)]
    pub seen: Option<MsgId>,
    #[serde(default)]
    pub data: Option<Data>,
    #[serde(default)]
    pub actions: Vec<Action>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub close: bool,
    /// (who, what) the thread now waits on.
    #[serde(default)]
    pub waiting_on: Option<(String, String)>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Posted {
    pub msg: Message,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unknown_mentions: Vec<String>,
}

/// A post an agent may not make yet: the thread moved since it last read.
#[derive(Debug)]
pub struct Moved {
    pub thread: ThreadId,
    pub replies: Vec<Message>,
}

impl std::fmt::Display for Moved {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let n = self.replies.len();
        write!(
            f,
            "The thread t{} has {n} newer repl{} you haven't seen (below). Read {} before you decide whether to post at all, since someone may have answered already; to post anyway, reply again with seen={}.",
            self.thread,
            if n == 1 { "y" } else { "ies" },
            if n == 1 { "it" } else { "them" },
            self.replies.last().map(|m| m.id).unwrap_or(0)
        )
    }
}

impl std::error::Error for Moved {}

/// Events a write emits, applied to the fold as they are made.
pub struct Tx<'a> {
    pub f: &'a mut Folded,
    events: Vec<Event>,
}

impl Tx<'_> {
    pub fn emit(&mut self, event: Event) {
        self.f.apply(event.clone());
        self.events.push(event);
    }
}

fn refresh(dir: &Path, f: &mut Folded) {
    let path = dir.join(LOG);
    let Ok(mut file) = std::fs::File::open(&path) else {
        if f.offset > 0 {
            *f = Folded::default();
        }
        return;
    };
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    if len < f.offset {
        *f = Folded::default();
    }
    if len == f.offset {
        return;
    }
    if f.offset == 0 {
        // A fold from the start: what the user vouched for comes first.
        f.adopted = adopted_upto(dir);
    }
    if file.seek(SeekFrom::Start(f.offset)).is_err() {
        return;
    }
    let mut buf = Vec::new();
    if file.read_to_end(&mut buf).is_err() {
        return;
    }
    // Only whole lines: a line still being written is read next time.
    let Some(end) = buf.iter().rposition(|b| *b == b'\n') else { return };
    let binding = super::auth::binding(dir);
    let mut at = f.offset;
    let mut adopt_seen = false;
    for raw in buf[..end].split(|b| *b == b'\n') {
        let offset = at;
        at += raw.len() as u64 + 1;
        let line = String::from_utf8_lossy(raw);
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let vouched = at <= f.adopted;
        let (event_text, verdict) = match super::auth::parse(line) {
            super::auth::Line::Signed { seq, mac, event } => {
                if !super::auth::verify(&binding, seq, event, mac) {
                    (event, Err(Unsigned::BadSignature))
                } else if seq <= f.seq {
                    (event, Err(Unsigned::Replayed))
                } else {
                    f.seq = seq;
                    (event, Ok(()))
                }
            }
            super::auth::Line::Bare(event) => (event, Err(Unsigned::Legacy)),
        };
        let Ok(event) = serde_json::from_str::<Event>(event_text) else { continue };
        match verdict {
            Ok(()) => {
                adopt_seen |= matches!(event, Event::Adopt { .. });
                f.apply(event);
            }
            Err(_) if vouched => f.apply(event),
            Err(why) => {
                if let Event::Post { msg } = &event {
                    f.unverified_max = f.unverified_max.max(msg.id.min(1 << 40));
                }
                f.unverified.push(unverified(offset, why, &event));
            }
        }
    }
    f.offset += end as u64 + 1;
    if adopt_seen && f.adopted < adopted_upto(dir) {
        // Newly vouched records: fold again from the start.
        *f = Folded::default();
        refresh(dir, f);
    }
}

fn unverified(offset: u64, why: Unsigned, event: &Event) -> Unverified {
    let kind = serde_json::to_value(event).ok().and_then(|v| v.get("ev").and_then(|k| k.as_str()).map(str::to_string)).unwrap_or_default();
    let (claimed, text) = match event {
        Event::Post { msg } => (msg.author.clone(), msg.text.clone()),
        Event::Press { by, action, msg, .. } => (by.clone(), format!("{action} on m{msg}")),
        Event::Ack { who, .. } | Event::Delivered { who, .. } | Event::Undelivered { who, .. } | Event::Redeliver { who, .. } | Event::Session { who, .. } | Event::Subscribe { who, .. } => (who.clone(), String::new()),
        Event::Close { by, .. } | Event::Reopen { by, .. } | Event::Title { by, .. } | Event::Waiting { by, .. } | Event::Adopt { by, .. } => (by.clone(), String::new()),
        Event::Join { identity } => (identity.name.clone(), String::new()),
        Event::Nudged { .. } => (String::new(), String::new()),
    };
    Unverified { offset, why, kind, claimed, text }
}

/// The bytes of the log covered by the last verified adoption whose hash
/// still matches (0 when none).
fn adopted_upto(dir: &Path) -> u64 {
    let Ok(bytes) = std::fs::read(dir.join(LOG)) else { return 0 };
    let binding = super::auth::binding(dir);
    let mut best = 0;
    for raw in bytes.split(|b| *b == b'\n') {
        let line = String::from_utf8_lossy(raw);
        let super::auth::Line::Signed { seq, mac, event } = super::auth::parse(line.trim()) else { continue };
        if !event.contains("\"adopt\"") || !super::auth::verify(&binding, seq, event, mac) {
            continue;
        }
        if let Ok(Event::Adopt { upto, sha256, .. }) = serde_json::from_str::<Event>(event) {
            if upto as usize <= bytes.len() && upto > best && prefix_hash(&bytes[..upto as usize]) == sha256 {
                best = upto;
            }
        }
    }
    best
}

fn prefix_hash(bytes: &[u8]) -> String {
    ring::digest::digest(&ring::digest::SHA256, bytes).as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

impl Store {
    pub fn open(dir: impl Into<PathBuf>) -> Store {
        Store { dir: dir.into() }
    }

    pub fn exists(&self) -> bool {
        self.dir.join(LOG).exists()
    }

    /// Records in the log that do not prove local authorship (see
    /// [`Unverified`]).
    pub fn unverified(&self) -> Vec<Unverified> {
        self.read(|f| f.unverified.clone())
    }

    /// The user vouches for every record now in the log, so the unverified
    /// ones (written before Talk signed its records, or signed for the
    /// repository's old location) are folded as written. Only the human,
    /// from their own terminal, does this (`meccha talk adopt`). Returns
    /// how many records it vouched for.
    pub fn adopt(&self, by: &str) -> Result<usize> {
        let log = self.dir.join(LOG);
        let count = self.write(|tx| {
            let count = tx.f.unverified.len();
            if count == 0 {
                return Ok(0);
            }
            let bytes = std::fs::read(&log)?;
            let upto = bytes.iter().rposition(|b| *b == b'\n').map(|i| i + 1).unwrap_or(0);
            tx.emit(Event::Adopt { upto: upto as u64, sha256: prefix_hash(&bytes[..upto]), by: by.to_string(), at: now() });
            Ok(count)
        })?;
        if count > 0 {
            // Fold again from the start, so this process sees them too.
            self.forget();
        }
        Ok(count)
    }

    /// Drop this process's folded copy (the next read folds from disk, as
    /// a fresh process would).
    pub fn forget(&self) {
        let mut guard = CACHE.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(map) = guard.as_mut() {
            map.remove(&self.dir);
        }
    }

    /// Read the current state.
    pub fn read<T>(&self, f: impl FnOnce(&Folded) -> T) -> T {
        let mut guard = CACHE.lock().unwrap_or_else(|p| p.into_inner());
        let map = guard.get_or_insert_with(HashMap::new);
        let folded = map.entry(self.dir.clone()).or_default();
        refresh(&self.dir, folded);
        f(folded)
    }

    /// One atomic write: lock, catch up, validate and emit, append, sync.
    pub fn write<T>(&self, f: impl FnOnce(&mut Tx) -> Result<T>) -> Result<T> {
        let _process = WRITE.lock().unwrap_or_else(|p| p.into_inner());
        std::fs::create_dir_all(&self.dir).with_context(|| format!("creating {}", self.dir.display()))?;
        // Private to this user like transcripts (security, V7): the folder
        // 0700, the log and lock 0600.
        crate::security::paths::make_private(&self.dir);
        let lock = private_options().truncate(false).write(true).open(self.dir.join(LOCK))?;
        let fd = std::os::unix::io::AsRawFd::as_raw_fd(&lock);
        // SAFETY: flock on a file descriptor we own; released when `lock`
        // is closed at the end of this scope.
        if unsafe { libc::flock(fd, libc::LOCK_EX) } != 0 {
            bail!("could not lock {}", self.dir.join(LOCK).display());
        }
        let mut guard = CACHE.lock().unwrap_or_else(|p| p.into_inner());
        let map = guard.get_or_insert_with(HashMap::new);
        let folded = map.entry(self.dir.clone()).or_default();
        refresh(&self.dir, folded);
        let mut tx = Tx { f: folded, events: Vec::new() };
        let result = f(&mut tx);
        let events = std::mem::take(&mut tx.events);
        let value = match result {
            Ok(v) => v,
            Err(e) => {
                if !events.is_empty() {
                    // Applied in memory but not written: fold again from disk.
                    *folded = Folded::default();
                }
                return Err(e);
            }
        };
        if events.is_empty() {
            return Ok(value);
        }
        // Secrets are kept as their stand-ins, never as values (security,
        // U5), the same as transcripts. When one was replaced, what was
        // folded here held the value: fold again from disk so this process
        // shows the stand-in too.
        // Each line is signed (proof of local authorship, see `auth`): the
        // event as it is written, so the redacted text is what is signed.
        let binding = super::auth::binding(&self.dir);
        let mut bytes = Vec::new();
        let mut redacted = false;
        let mut seq = folded.seq;
        let signed: Result<()> = events.iter().try_for_each(|event| {
            let line = serde_json::to_string(event)?;
            let kept = crate::security::secrets::redact_persisted(&line);
            redacted |= matches!(kept, std::borrow::Cow::Owned(_));
            seq += 1;
            let signed = super::auth::sign_line(&binding, seq, &kept).ok_or_else(|| anyhow!("Talk could not create or read its key ({}); nothing was written", super::auth::key_path().display()))?;
            bytes.extend_from_slice(signed.as_bytes());
            bytes.push(b'\n');
            Ok(())
        });
        if let Err(e) = signed {
            *folded = Folded::default();
            return Err(e);
        }
        let path = self.dir.join(LOG);
        let mut file = private_options().append(true).read(true).open(&path)?;
        crate::security::paths::make_private(&path);
        crate::security::paths::make_private(&self.dir.join(LOCK));
        let len = file.metadata().map(|m| m.len()).unwrap_or(0);
        // A torn last line (a writer that died mid-line) must not swallow ours.
        let mut prefix = 0u64;
        if len > 0 {
            let mut last = [0u8; 1];
            let mut probe = std::fs::File::open(&path)?;
            probe.seek(SeekFrom::Start(len - 1))?;
            probe.read_exact(&mut last)?;
            if last[0] != b'\n' {
                file.write_all(b"\n")?;
                prefix = 1;
            }
        }
        if let Err(e) = file.write_all(&bytes).and_then(|_| file.sync_data()) {
            *folded = Folded::default();
            return Err(e.into());
        }
        if folded.offset == len && !redacted {
            folded.offset = len + prefix + bytes.len() as u64;
            folded.seq = seq;
        } else {
            *folded = Folded::default();
        }
        drop(guard);
        if len == 0 {
            if let Some(root) = self.dir.parent().and_then(Path::parent) {
                crate::context::exclude_private_dir_from_git(root);
            }
        }
        super::changed();
        Ok(value)
    }

    // ── identities and sessions ──

    /// Add or update an identity.
    pub fn join(&self, identity: Identity) -> Result<()> {
        if identity.name.trim().is_empty() || identity.name.contains(char::is_whitespace) || identity.name.starts_with('@') {
            bail!("an identity name is one word without @ (got \"{}\")", identity.name);
        }
        if super::is_group_word(&identity.name) {
            bail!("\"{}\" is reserved", identity.name);
        }
        self.write(|tx| {
            if tx.f.identities.get(&identity.name).is_some_and(|i| same_identity(i, &identity)) {
                return Ok(());
            }
            tx.emit(Event::Join { identity });
            Ok(())
        })
    }

    /// Make `session` the one live session of `who`. Refused while another
    /// live process holds it, unless `force`.
    pub fn claim(&self, who: &str, session: &str, force: bool) -> Result<()> {
        let pid = std::process::id() as i32;
        self.write(|tx| {
            if let Some(live) = tx.f.live(who) {
                // In this process too, while that session still speaks as it:
                // a daemon runs every mission of a project.
                let speaking = live.pid != pid || super::session_of(self, who).is_some_and(|s| s == live.session);
                if live.session != session && speaking && !force {
                    bail!("{who} already has a live session ({} in process {}); one identity speaks with one voice", live.session, live.pid);
                }
            }
            let presence = match tx.f.sessions.get(who) {
                Some(s) if s.presence == Presence::Unreachable => Presence::Unreachable,
                _ => Presence::Working,
            };
            if tx.f.sessions.get(who).is_some_and(|s| s.session == session && s.pid == pid && s.presence == presence) {
                return Ok(());
            }
            tx.emit(Event::Session {
                who: who.to_string(),
                rec: Some(SessionRec { session: session.to_string(), pid, start_time: crate::daemon::process_start_time(pid), presence, at: now() }),
            });
            Ok(())
        })
    }

    /// `session` is done speaking as `who`: no live session any more (a
    /// mention starts a new run). Ignored when another session holds it.
    pub fn release(&self, who: &str, session: &str) -> Result<()> {
        self.write(|tx| {
            let Some(rec) = tx.f.sessions.get(who).cloned() else { return Ok(()) };
            if rec.session != session || rec.pid == 0 {
                return Ok(());
            }
            let presence = match rec.presence {
                Presence::Unreachable | Presence::Parked => rec.presence,
                _ => Presence::Idle,
            };
            tx.emit(Event::Session { who: who.to_string(), rec: Some(SessionRec { pid: 0, start_time: None, presence, at: now(), ..rec }) });
            Ok(())
        })
    }

    /// Record presence for the session holding `who` (ignored for others).
    pub fn set_presence(&self, who: &str, session: &str, presence: Presence) -> Result<()> {
        self.write(|tx| {
            let Some(rec) = tx.f.sessions.get(who).cloned() else { return Ok(()) };
            if rec.session != session || rec.presence == presence || (rec.presence == Presence::Unreachable && presence != Presence::Working) {
                return Ok(());
            }
            tx.emit(Event::Session { who: who.to_string(), rec: Some(SessionRec { presence, at: now(), ..rec }) });
            Ok(())
        })
    }

    // ── posting ──

    /// Post a new thread or a reply. An agent's reply is refused (with the
    /// replies it missed, as [`Moved`]) when others posted in the thread
    /// after `max(reply_to, seen)`; a human's never is.
    pub fn post(&self, req: Post) -> Result<Posted> {
        self.write(|tx| post_in(tx, req))
    }

    pub fn ack(&self, who: &str, msg: MsgId) -> Result<ThreadId> {
        self.write(|tx| {
            let m = tx.f.messages.get(&msg).ok_or_else(|| anyhow!("no message m{msg}"))?;
            let thread = m.thread;
            if tx.f.read_pos(who, thread) < msg {
                tx.emit(Event::Ack { who: who.to_string(), thread, upto: msg, at: now() });
            }
            Ok(thread)
        })
    }

    /// Ack every message of a thread so far.
    pub fn ack_thread(&self, who: &str, thread: ThreadId) -> Result<()> {
        self.write(|tx| {
            let t = tx.f.threads.get(&thread).ok_or_else(|| anyhow!("no thread t{thread}"))?;
            let upto = t.messages.last().copied().unwrap_or(thread);
            if tx.f.read_pos(who, thread) < upto {
                tx.emit(Event::Ack { who: who.to_string(), thread, upto, at: now() });
            }
            Ok(())
        })
    }

    pub fn close(&self, thread: ThreadId, by: &str) -> Result<()> {
        self.write(|tx| {
            let t = tx.f.threads.get(&thread).ok_or_else(|| anyhow!("no thread t{thread}"))?;
            if t.closed.is_none() {
                tx.emit(Event::Close { thread, by: by.to_string(), at: now() });
            }
            Ok(())
        })
    }

    pub fn reopen(&self, thread: ThreadId, by: &str) -> Result<()> {
        self.write(|tx| {
            let t = tx.f.threads.get(&thread).ok_or_else(|| anyhow!("no thread t{thread}"))?;
            if t.closed.is_some() {
                tx.emit(Event::Reopen { thread, by: by.to_string(), at: now() });
            }
            Ok(())
        })
    }

    pub fn set_title(&self, thread: ThreadId, by: &str, title: &str) -> Result<()> {
        self.write(|tx| {
            tx.f.threads.get(&thread).ok_or_else(|| anyhow!("no thread t{thread}"))?;
            tx.emit(Event::Title { thread, by: by.to_string(), title: clip(title, 100), at: now() });
            Ok(())
        })
    }

    pub fn set_waiting(&self, thread: ThreadId, by: &str, on: Option<(String, String)>) -> Result<()> {
        self.write(|tx| {
            tx.f.threads.get(&thread).ok_or_else(|| anyhow!("no thread t{thread}"))?;
            tx.emit(Event::Waiting { thread, by: by.to_string(), on, at: now() });
            Ok(())
        })
    }

    /// Press action `action` of message `msg` as `by`: only the identities
    /// it names, and only once per message.
    pub fn press(&self, msg: MsgId, action: &str, by: &str) -> Result<Message> {
        self.write(|tx| {
            let m = tx.f.messages.get(&msg).cloned().ok_or_else(|| anyhow!("no message m{msg}"))?;
            let a = m.actions.iter().find(|a| a.id.eq_ignore_ascii_case(action)).ok_or_else(|| {
                anyhow!("m{msg} has no action '{action}' (it has: {})", m.actions.iter().map(|a| a.id.as_str()).collect::<Vec<_>>().join(", "))
            })?;
            if !a.for_.iter().any(|n| n == by) {
                bail!("only {} may press '{}' on m{msg}", a.for_.join(", "), a.id);
            }
            if let Some((done, who, _)) = tx.f.pressed.get(&msg) {
                bail!("m{msg} was already resolved: {who} pressed '{done}'");
            }
            let id = a.id.clone();
            tx.emit(Event::Press { msg, action: id, by: by.to_string(), at: now() });
            tx.emit(Event::Ack { who: by.to_string(), thread: m.thread, upto: msg, at: now() });
            // Pressing is the presser's answer to what the thread waited on.
            if tx.f.threads.get(&m.thread).and_then(|t| t.waiting_on.as_ref()).is_some_and(|(w, _)| w == by) {
                tx.emit(Event::Waiting { thread: m.thread, by: by.to_string(), on: None, at: now() });
            }
            Ok(m)
        })
    }

    pub fn subscribe(&self, who: &str, channel: &str, on: bool) -> Result<()> {
        self.write(|tx| {
            let has = tx.f.subscriptions.get(who).is_some_and(|s| s.contains(channel));
            if has != on {
                tx.emit(Event::Subscribe { who: who.to_string(), channel: channel.to_string(), on });
            }
            Ok(())
        })
    }

    // ── delivery ──

    pub fn inbox(&self, who: &str) -> Vec<InboxItem> {
        self.read(|f| f.inbox(who, false))
    }

    /// Items to deliver to `who` in run `run`: unacked, not yet delivered in
    /// this run, delivered in fewer than [`MAX_RUNS`] runs, not undelivered.
    pub fn deliverable(&self, who: &str, run: &str) -> Vec<InboxItem> {
        self.read(|f| {
            f.inbox(who, false)
                .into_iter()
                .filter(|i| {
                    let d = f.deliveries.get(&(who.to_string(), i.msg.id));
                    !d.is_some_and(|d| d.runs.iter().any(|r| r == run) || d.runs.len() >= MAX_RUNS)
                })
                .collect()
        })
    }

    /// Anything for `who` a new run would get (the wake and spawn check).
    pub fn wants_run(&self, who: &str) -> bool {
        self.read(|f| {
            f.inbox(who, false).iter().any(|i| {
                // A finding alone is a one-way fact: it waits for the
                // reader's next run instead of starting one.
                let only_finding = i.reasons.iter().all(|r| *r == Reason::Finding) && matches!(i.msg.data, Some(Data::Finding { .. }));
                (i.for_you() && !only_finding) || matches!(i.msg.data, Some(Data::Steer | Data::Answer { .. })) || i.reasons.contains(&Reason::Started)
            } && f.deliveries.get(&(who.to_string(), i.msg.id)).map(|d| d.runs.len()).unwrap_or(0) < MAX_RUNS)
        })
    }

    pub fn mark_delivered(&self, who: &str, msgs: &[MsgId], run: &str) -> Result<()> {
        if msgs.is_empty() {
            return Ok(());
        }
        self.write(|tx| {
            tx.emit(Event::Delivered { who: who.to_string(), msgs: msgs.to_vec(), run: run.to_string(), at: now() });
            Ok(())
        })
    }

    /// A run of `who` ended (`failure`: how, when it did not end cleanly).
    /// Items it was given and did not ack are retried once by its next run;
    /// after [`MAX_RUNS`] they are undelivered, and the harness says so in
    /// each thread. Returns the undelivered messages.
    pub fn end_run(&self, who: &str, run: &str, failure: Option<&str>) -> Result<Vec<Message>> {
        self.write(|tx| {
            // A run that ended cleanly saw what it was given in a persisted
            // conversation: what asked nothing of it (replies to its own
            // asks, activity in threads it follows) is done. What was
            // addressed to it stays until it acks or answers.
            if failure.is_none() {
                let items = tx.f.inbox(who, false);
                let in_run = |m: MsgId| tx.f.deliveries.get(&(who.to_string(), m)).is_some_and(|d| d.runs.iter().any(|r| r == run));
                let mut acks: BTreeMap<ThreadId, MsgId> = BTreeMap::new();
                for i in items.iter().filter(|i| !i.for_you() && in_run(i.msg.id)) {
                    let first_open = items.iter().filter(|j| j.msg.thread == i.msg.thread && j.for_you()).map(|j| j.msg.id).min().unwrap_or(MsgId::MAX);
                    if i.msg.id < first_open {
                        let e = acks.entry(i.msg.thread).or_insert(i.msg.id);
                        *e = (*e).max(i.msg.id);
                    }
                }
                for (thread, upto) in acks {
                    tx.emit(Event::Ack { who: who.to_string(), thread, upto, at: now() });
                }
            }
            let given: Vec<(Message, usize)> = tx
                .f
                .inbox(who, false)
                .into_iter()
                .filter_map(|i| {
                    let d = tx.f.deliveries.get(&(who.to_string(), i.msg.id))?;
                    d.runs.iter().any(|r| r == run).then_some((i.msg, d.runs.len()))
                })
                .collect();
            let undelivered: Vec<Message> = given.iter().filter(|(_, n)| *n >= MAX_RUNS).map(|(m, _)| m.clone()).collect();
            let mut threads: BTreeSet<ThreadId> = BTreeSet::new();
            if let Some(code) = failure {
                for (m, _) in &given {
                    if threads.insert(m.thread) {
                        let notify: Vec<String> = vec![m.author.clone()].into_iter().filter(|a| a != who && a != HARNESS).collect();
                        post_in(
                            tx,
                            Post {
                                author: HARNESS.into(),
                                text: format!("@{who}'s run ended ({code}) before it handled this; its next run gets it again."),
                                to: notify,
                                reply_to: Some(m.thread),
                                data: Some(Data::Failure { agent: who.to_string(), code: code.to_string() }),
                                ..Default::default()
                            },
                        )?;
                    }
                }
            }
            if !undelivered.is_empty() {
                tx.emit(Event::Undelivered { who: who.to_string(), msgs: undelivered.iter().map(|m| m.id).collect(), at: now() });
                let mut done: BTreeSet<ThreadId> = BTreeSet::new();
                for m in &undelivered {
                    if done.insert(m.thread) {
                        let notify: Vec<String> = vec![m.author.clone()].into_iter().filter(|a| a != who && a != HARNESS).collect();
                        post_in(
                            tx,
                            Post {
                                author: HARNESS.into(),
                                text: format!("Undelivered: @{who} was given this in {MAX_RUNS} runs and never acked it. `/inbox redeliver {who}` (or `meccha talk redeliver {who}`) gives it a new run."),
                                to: notify,
                                reply_to: Some(m.thread),
                                data: Some(Data::Failure { agent: who.to_string(), code: "undelivered".into() }),
                                ..Default::default()
                            },
                        )?;
                    }
                }
                if let Some(rec) = tx.f.sessions.get(who).cloned() {
                    tx.emit(Event::Session { who: who.to_string(), rec: Some(SessionRec { presence: Presence::Unreachable, at: now(), ..rec }) });
                } else {
                    tx.emit(Event::Session {
                        who: who.to_string(),
                        rec: Some(SessionRec { session: run.to_string(), pid: 0, start_time: None, presence: Presence::Unreachable, at: now() }),
                    });
                }
            } else if let Some(rec) = tx.f.sessions.get(who).cloned() {
                if rec.session == run && rec.presence == Presence::Working {
                    tx.emit(Event::Session { who: who.to_string(), rec: Some(SessionRec { presence: Presence::Idle, at: now(), ..rec }) });
                }
            }
            Ok(undelivered)
        })
    }

    /// Give `who`'s undelivered items a new run.
    pub fn redeliver(&self, who: &str) -> Result<usize> {
        self.write(|tx| {
            let n = tx.f.inbox(who, true).iter().filter(|i| tx.f.deliveries.get(&(who.to_string(), i.msg.id)).is_some_and(|d| d.undelivered || !d.runs.is_empty())).count();
            tx.emit(Event::Redeliver { who: who.to_string(), at: now() });
            Ok(n)
        })
    }

    // ── reading ──

    pub fn thread(&self, id: ThreadId) -> Option<(ThreadState, Vec<Message>)> {
        self.read(|f| {
            let t = f.threads.get(&id)?.clone();
            let msgs = t.messages.iter().filter_map(|m| f.messages.get(m).cloned()).collect();
            Some((t, msgs))
        })
    }

    pub fn message(&self, id: MsgId) -> Option<Message> {
        self.read(|f| f.messages.get(&id).cloned())
    }

    pub fn identity(&self, name: &str) -> Option<Identity> {
        self.read(|f| f.identities.get(name).cloned())
    }

    /// BM25 over every message ("search before you ask").
    pub fn search(&self, query: &str, limit: usize) -> Vec<(Message, String)> {
        use crate::memory::search::{rank, Doc};
        self.read(|f| {
            let docs: Vec<Doc> = f
                .messages
                .values()
                .filter(|m| !m.by_harness())
                .map(|m| {
                    let title = f.threads.get(&m.thread).and_then(|t| t.title.clone()).unwrap_or_default();
                    Doc::new(format!("m{}", m.id), "talk", format!("{title} {}", m.text), m.at.clone(), crate::evidence::Trust::Trusted)
                })
                .collect();
            rank(&docs, query, limit)
                .into_iter()
                .filter_map(|hit| {
                    let id: MsgId = hit.doc.id.trim_start_matches('m').parse().ok()?;
                    Some((f.messages.get(&id)?.clone(), hit.snippet))
                })
                .collect()
        })
    }

    // ── lifecycle ──

    /// Quiet open threads: the starter gets a harness reminder, one per
    /// quiet spell. Returns the reminders posted. No model call.
    pub fn due_nudges(&self, after_secs: i64) -> Result<Vec<Message>> {
        if after_secs <= 0 || !self.exists() {
            return Ok(Vec::new());
        }
        let cutoff = chrono::Utc::now() - chrono::Duration::seconds(after_secs);
        let due: Vec<ThreadId> = self.read(|f| {
            f.threads
                .values()
                .filter(|t| t.is_open() && t.started_by != HARNESS && t.started_by != YOU)
                .filter(|t| parse(&t.last_activity).is_some_and(|a| a <= cutoff))
                .filter(|t| t.nudged_at.is_empty() || t.nudged_at < t.last_activity)
                .map(|t| t.id)
                .collect()
        });
        if due.is_empty() {
            return Ok(Vec::new());
        }
        self.write(|tx| {
            let mut out = Vec::new();
            for id in due {
                let Some(t) = tx.f.threads.get(&id).cloned() else { continue };
                if !t.is_open() || !(t.nudged_at.is_empty() || t.nudged_at < t.last_activity) {
                    continue;
                }
                let waits = t.waiting_on.as_ref().map(|(w, what)| format!(" It waits on @{w} for {what}.")).unwrap_or_default();
                let posted = post_in(
                    tx,
                    Post {
                        author: HARNESS.into(),
                        text: format!("Quiet since {}: close it, or follow up on what it waits for.{waits}", crate::mission::clock(&t.last_activity)),
                        to: vec![t.started_by.clone()],
                        reply_to: Some(id),
                        data: Some(Data::Nudge),
                        ..Default::default()
                    },
                )?;
                tx.emit(Event::Nudged { thread: id, at: now() });
                out.push(posted.msg);
            }
            Ok(out)
        })
    }
}

fn same_identity(a: &Identity, b: &Identity) -> bool {
    a.kind == b.kind && a.description == b.description && a.brought_in_by == b.brought_in_by && a.specialist == b.specialist && a.roles == b.roles && a.scope == b.scope && a.task == b.task
}

fn parse(stamp: &str) -> Option<chrono::DateTime<chrono::Utc>> {
    chrono::DateTime::parse_from_rfc3339(stamp).ok().map(|t| t.with_timezone(&chrono::Utc))
}

pub fn clip(text: &str, max: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max {
        return flat;
    }
    format!("{}…", flat.chars().take(max.saturating_sub(1)).collect::<String>())
}

/// Mentions: the `to` names and `@name` words in the text, groups expanded
/// (author-relative ones from the author). Unknown names come back apart.
pub fn resolve_mentions(f: &Folded, author: &str, to: &[String], text: &str) -> (Vec<String>, Vec<String>) {
    let mut wanted: Vec<(String, bool)> = to.iter().map(|n| (n.trim().trim_start_matches('@').to_string(), true)).filter(|(n, _)| !n.is_empty()).collect();
    for word in super::mention_words(text) {
        if !wanted.iter().any(|(n, _)| *n == word) {
            wanted.push((word, false));
        }
    }
    let mut out: Vec<String> = Vec::new();
    let mut unknown = Vec::new();
    for (name, explicit) in wanted {
        let members = expand(f, author, &name);
        if members.is_empty() {
            if explicit {
                // A name not on the store yet stays addressed: it gets the
                // message when it joins (a worker whose run has not started,
                // an outside agent joining later). Broadcast words never.
                let can_join = !name.contains(char::is_whitespace) && !super::is_group_word(&name) && name != "my-workers";
                if can_join && name != author && !out.contains(&name) {
                    out.push(name.clone());
                }
                unknown.push(name);
            }
            continue;
        }
        for m in members {
            if m != author && !out.contains(&m) {
                out.push(m);
            }
        }
    }
    (out, unknown)
}

fn expand(f: &Folded, author: &str, name: &str) -> Vec<String> {
    if name == YOU || f.identities.contains_key(name) {
        return vec![name.to_string()];
    }
    if super::is_group_word(name) {
        return Vec::new();
    }
    if name == "my-workers" {
        return f.identities.values().filter(|i| i.brought_in_by == author && i.kind == Kind::Agent).map(|i| i.name.clone()).collect();
    }
    let singular = name.strip_suffix('s').unwrap_or(name);
    f.identities
        .values()
        .filter(|i| i.roles.iter().any(|r| r == name || r == singular) || (!i.specialist.is_empty() && (i.specialist == name || i.specialist == singular)))
        .map(|i| i.name.clone())
        .collect()
}

/// Post inside a write.
pub fn post_in(tx: &mut Tx, req: Post) -> Result<Posted> {
    let text = req.text.trim().to_string();
    if text.is_empty() && req.data.is_none() {
        bail!("a post needs text");
    }
    let author = req.author.trim().to_string();
    if author.is_empty() {
        bail!("a post needs an author");
    }
    if author != YOU && author != HARNESS && !tx.f.identities.contains_key(&author) {
        bail!("@{author} is not on this store yet: join first (meccha talk join --as {author})");
    }
    let human = tx.f.kind_of(&author) == Kind::Human || author == HARNESS;
    let (thread, channel) = match req.reply_to {
        Some(reply) => {
            let m = tx.f.messages.get(&reply).ok_or_else(|| anyhow!("no message m{reply} to reply to"))?;
            let thread = m.thread;
            if !human {
                let seen = req.seen.unwrap_or(reply).max(reply).max(tx.f.read_pos(&author, thread));
                let newer = tx.f.newer_by_others(thread, seen, &author);
                if !newer.is_empty() {
                    return Err(Moved { thread, replies: newer }.into());
                }
            }
            (Some(thread), tx.f.threads.get(&thread).map(|t| t.channel.clone()).unwrap_or_default())
        }
        None => (None, if req.channel.trim().is_empty() { "general".to_string() } else { req.channel.trim().to_string() }),
    };
    let (mentions, unknown) = resolve_mentions(tx.f, &author, &req.to, &text);
    let id = tx.f.max_id() + 1;
    let msg = Message {
        id,
        thread: thread.unwrap_or(id),
        channel,
        author: author.clone(),
        at: now(),
        text,
        mentions,
        data: req.data,
        actions: req.actions,
        reply_to: req.reply_to,
    };
    tx.emit(Event::Post { msg: Box::new(msg.clone()) });
    let thread = msg.thread;
    if let Some(title) = req.title.filter(|t| !t.trim().is_empty()) {
        tx.emit(Event::Title { thread, by: author.clone(), title: clip(&title, 100), at: now() });
    }
    if let Some(on) = req.waiting_on {
        tx.emit(Event::Waiting { thread, by: author.clone(), on: Some(on), at: now() });
    }
    if req.close {
        tx.emit(Event::Close { thread, by: author, at: now() });
    }
    Ok(Posted { msg, unknown_mentions: unknown })
}
