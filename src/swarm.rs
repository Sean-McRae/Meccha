//! Swarm scheduler: how many agents may talk to the model at once.
//!
//! Local inference servers have a sweet spot: a few concurrent streams raise
//! total throughput, more just split the same GPU. Meccha keeps a process-wide
//! pool of N *slots*. Every agent (the main agent and each subagent) holds one
//! slot while it works; the rest wait in a FIFO queue, so 1000 spawned
//! subagents run N at a time, first come first served.
//!
//! An agent that waits on its own children (a synchronous Agent call, an
//! AgentWait, or the end of a turn with background agents still running)
//! *lends* its slot: it releases it, the children use it, and the parent
//! re-acquires with priority over fresh queued agents once they report back.
//! A subagent whose tools take a while lends it the same way, after a moment
//! ([`Pool::patience`]): on a server that keeps one cached prompt, handing the
//! model to another agent costs a full re-read of its prompt on return.
//! An agent that works on without a pause hands its slot on between two
//! requests when others wait for one ([`AgentSlot::take_turn`]): else a
//! finished command would stay unread until somebody else had to wait.
//! Since every slot holder either makes progress or lends its slot, nested
//! trees never deadlock, even with N = 1.
//!
//! N is `max_parallel_agents`: a number, or `auto` (default). In auto mode the
//! first fan-out on a local model runs a short probe (k = 1, 2, 3… concurrent
//! short streams) and keeps the k with the best aggregate tokens/s; results
//! are cached per endpoint and model in `<config dir>/swarm.json`.

use crate::agent::{AgentEvent, SubagentState};
use crate::config::ProviderConfig;
use crate::provider::{ChatRequest, Delta, Message, ProviderClient};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::future::Future;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::{oneshot, watch};

/// The most agents at once a local server is measured with.
pub const MAX_SLOTS: usize = 64;
/// Slots a hosted API begins with. It is never probed (that costs money): its
/// own answers say how many it takes (see [`answered`]).
pub const REMOTE_DEFAULT: usize = 8;
/// How long after a hosted API said "too many" nothing is added.
const EASED_FOR: Duration = Duration::from_secs(60);
/// Agents at once on a local model whose speed could not be measured.
const NOT_MEASURABLE: usize = 3;
/// Queue positions beyond this are announced once (when enqueued) and then
/// refreshed only when they move into the window, so a queue of thousands
/// costs O(window) events per dispatch instead of O(queue).
const POSITION_WINDOW: usize = 32;
/// The shortest and the longest an agent keeps its slot while its tools run
/// (see [`Pool::patience`]).
const LEND_AFTER: Duration = Duration::from_millis(500);
const LEND_AFTER_MOST: Duration = Duration::from_secs(300);
/// The longest it does before the first switch on a server was seen.
const LEND_FIRST: Duration = Duration::from_secs(2);
/// While others wait, an agent keeps its slot so many times as long as the
/// server takes to read its prompt again: a fifth of the time at most goes
/// into reading.
const WORTH_A_SWITCH: u32 = 4;

// ─────────────────────────────── Setting ───────────────────────────────

/// `max_parallel_agents`: `auto` (measure) or a fixed number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Limit {
    Auto,
    Fixed(usize),
}

impl Limit {
    pub fn parse(raw: &str) -> Option<Limit> {
        let raw = raw.trim().to_ascii_lowercase();
        if raw == "auto" || raw.is_empty() {
            return Some(Limit::Auto);
        }
        raw.parse::<usize>()
            .ok()
            .filter(|n| *n >= 1)
            .map(Limit::Fixed)
    }

    pub fn from_value(value: &Value) -> Option<Limit> {
        match value {
            Value::String(s) => Limit::parse(s),
            Value::Number(n) => n.as_u64().and_then(|n| Limit::parse(&n.to_string())),
            _ => None,
        }
    }

    pub fn to_value(self) -> Value {
        match self {
            Limit::Auto => Value::String("auto".to_string()),
            Limit::Fixed(n) => Value::from(n as u64),
        }
    }

    pub fn label(self) -> String {
        match self {
            Limit::Auto => "auto".to_string(),
            Limit::Fixed(n) => n.to_string(),
        }
    }
}

// ─────────────────────────────── Slot pool ───────────────────────────────

/// Who to tell about scheduling changes: the subagent id and the channel its
/// `SubagentStart` went to. The main agent has no id and gets no events.
#[derive(Clone, Default)]
pub struct Notifier {
    pub id: Option<String>,
    pub tx: Option<UnboundedSender<AgentEvent>>,
}

impl Notifier {
    pub fn new(id: Option<String>, tx: Option<UnboundedSender<AgentEvent>>) -> Self {
        Self { id, tx }
    }

    fn state(&self, state: SubagentState) {
        if let Some(id) = &self.id {
            crate::render::screen::set_phase(id, &state);
        }
        if let (Some(id), Some(tx)) = (&self.id, &self.tx) {
            let _ = tx.send(AgentEvent::SubagentState { id: id.clone(), state });
        }
    }
}

struct Waiter {
    ticket: u64,
    tx: oneshot::Sender<()>,
    notifier: Notifier,
    shown_position: usize,
}

struct PoolInner {
    capacity: usize,
    in_use: usize,
    /// Agents returning from lending their slot: served before `fresh`.
    priority: VecDeque<Waiter>,
    fresh: VecDeque<Waiter>,
    next_ticket: u64,
    /// Slots handed out so far.
    grants: u64,
    after_switch: AfterSwitch,
}

/// What the server still had cached of an agent's prompt after another agent
/// had used the model in between, as last seen.
#[derive(Clone, Copy, Debug, PartialEq)]
enum AfterSwitch {
    Unknown,
    /// All but so many tokens at its end, often none: it keeps several prompts.
    Lost(u64),
    /// Only the start the agents share, so many tokens.
    KeptUpTo(u64),
}

impl AfterSwitch {
    /// What it reads again of a prompt of so many tokens.
    fn reread(self, prompt: u64) -> u64 {
        match self {
            AfterSwitch::Unknown => 0,
            AfterSwitch::Lost(tokens) => tokens.min(prompt),
            AfterSwitch::KeptUpTo(tokens) => prompt.saturating_sub(tokens),
        }
    }

    /// Known now, after `cached` tokens of a prompt of `before` were there.
    fn seen(self, cached: u64, before: u64) -> Self {
        match self {
            _ if cached < before / 2 => AfterSwitch::KeptUpTo(cached),
            // A small prompt that is mostly the shared start shows no more.
            AfterSwitch::KeptUpTo(tokens) if cached <= tokens => self,
            _ => AfterSwitch::Lost(before.saturating_sub(cached)),
        }
    }
}

impl PoolInner {
    fn queued(&self) -> usize {
        self.priority.len() + self.fresh.len()
    }

    /// Hand free slots to waiters (priority first), then refresh the queue
    /// positions near the front.
    fn dispatch(&mut self) {
        let mut moved = false;
        while self.in_use < self.capacity {
            let Some(waiter) = self.priority.pop_front().or_else(|| self.fresh.pop_front()) else {
                break;
            };
            // The receiver is alive: a dropped acquire removes itself from the
            // queue (under this lock) before its receiver goes away.
            if waiter.tx.send(()).is_ok() {
                self.in_use += 1;
                self.grants += 1;
            }
            moved = true;
        }
        if moved {
            self.refresh_positions();
        }
    }

    fn refresh_positions(&mut self) {
        for (index, waiter) in self
            .priority
            .iter_mut()
            .chain(self.fresh.iter_mut())
            .take(POSITION_WINDOW)
            .enumerate()
        {
            let position = index + 1;
            if waiter.shown_position != position {
                waiter.shown_position = position;
                waiter.notifier.state(SubagentState::Queued { position });
            }
        }
    }

    fn remove(&mut self, ticket: u64) -> bool {
        for queue in [&mut self.priority, &mut self.fresh] {
            if let Some(index) = queue.iter().position(|w| w.ticket == ticket) {
                queue.remove(index);
                return true;
            }
        }
        false
    }
}

/// A fair counting semaphore with two FIFO lanes (returning agents first).
/// Queued agents are plain futures parked on a oneshot: no polling, no lock
/// contention, so thousands of them cost a few hundred bytes each.
pub struct Pool {
    inner: Mutex<PoolInner>,
}

/// One held slot. Dropping it frees the slot for the next waiter.
pub struct Permit {
    pool: Arc<Pool>,
    since: Instant,
}

impl Drop for Permit {
    fn drop(&mut self) {
        self.pool.release_one();
    }
}

/// Removes a waiter that gave up (its future was dropped); if the slot was
/// already granted, it is passed on.
struct WaitGuard {
    pool: Arc<Pool>,
    ticket: u64,
    armed: bool,
}

impl Drop for WaitGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let mut inner = self.pool.inner.lock().unwrap();
        if !inner.remove(self.ticket) {
            // Granted between the send and our wake-up: give it back.
            inner.in_use = inner.in_use.saturating_sub(1);
            inner.dispatch();
        } else {
            inner.refresh_positions();
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PoolStats {
    pub capacity: usize,
    pub in_use: usize,
    pub queued: usize,
    /// Of `queued`, agents returning from lending their slot.
    pub returning: usize,
}

impl Pool {
    pub fn new(capacity: usize) -> Arc<Pool> {
        Arc::new(Pool {
            inner: Mutex::new(PoolInner {
                capacity: capacity.max(1),
                in_use: 0,
                priority: VecDeque::new(),
                fresh: VecDeque::new(),
                next_ticket: 1,
                grants: 0,
                after_switch: AfterSwitch::Unknown,
            }),
        })
    }

    /// Wait for a slot. `priority` puts the caller ahead of fresh agents (used
    /// when re-acquiring a lent slot, and by the user-facing main agent).
    pub async fn acquire(self: &Arc<Self>, priority: bool, notifier: &Notifier) -> Permit {
        let (rx, ticket) = {
            let mut inner = self.inner.lock().unwrap();
            if inner.in_use < inner.capacity && (inner.priority.is_empty() && (priority || inner.fresh.is_empty())) {
                inner.in_use += 1;
                inner.grants += 1;
                drop(inner);
                notifier.state(SubagentState::Running);
                return Permit { pool: self.clone(), since: Instant::now() };
            }
            let (tx, rx) = oneshot::channel();
            let ticket = inner.next_ticket;
            inner.next_ticket += 1;
            let position = if priority { inner.priority.len() + 1 } else { inner.queued() + 1 };
            let waiter = Waiter {
                ticket,
                tx,
                notifier: notifier.clone(),
                shown_position: position,
            };
            if priority {
                inner.priority.push_back(waiter);
                // Everyone behind moved back one place.
                inner.refresh_positions();
            } else {
                inner.fresh.push_back(waiter);
            }
            notifier.state(SubagentState::Queued { position });
            (rx, ticket)
        };
        let mut guard = WaitGuard {
            pool: self.clone(),
            ticket,
            armed: true,
        };
        // The sender lives in the queue until it fires; it is only dropped
        // without firing when the guard removed it, which cannot happen while
        // we are still awaiting.
        let _ = rx.await;
        guard.armed = false;
        notifier.state(SubagentState::Running);
        Permit { pool: self.clone(), since: Instant::now() }
    }

    fn release_one(&self) {
        let mut inner = self.inner.lock().unwrap();
        inner.in_use = inner.in_use.saturating_sub(1);
        inner.dispatch();
    }

    /// How long an agent with a prompt of `prompt` tokens keeps its slot while
    /// its tools run, before others may use the model meanwhile. Handing it
    /// over is only worth it when the wait is longer than reading again what
    /// the server forgets (at `tokens_per_second`), its own prompt and later
    /// that of whoever took the slot, and a wait that has lasted that long is
    /// likely to go on. What it forgets is not known before the
    /// first switch, so that one is tried soon.
    pub fn patience(&self, prompt: u64, tokens_per_second: Option<f64>) -> Duration {
        let (reread, most) = match self.inner.lock().unwrap().after_switch {
            AfterSwitch::Unknown => (prompt, LEND_FIRST),
            known => (known.reread(prompt), LEND_AFTER_MOST),
        };
        reading(reread.saturating_mul(2), tokens_per_second).unwrap_or(most).clamp(LEND_AFTER, most)
    }

    /// Whether an agent that has held its slot for `held` hands it on now.
    /// `keeps`: only if nobody else has one to hand on. Where the server
    /// forgets a prompt, one that has not begun waits until a slot is free:
    /// more talks than slots push each other out, and none is done sooner.
    fn others_turn(&self, held: Duration, keeps: bool, prompt: u64, tokens_per_second: Option<f64>) -> bool {
        let inner = self.inner.lock().unwrap();
        let worth = reading(inner.after_switch.reread(prompt), tokens_per_second).map_or(Duration::MAX, |once| once.saturating_mul(WORTH_A_SWITCH));
        let waiting = if worth <= LEND_AFTER { inner.queued() } else { inner.priority.len() };
        waiting > 0 && !(keeps && inner.in_use > 1) && held >= worth
    }

    pub fn set_capacity(&self, capacity: usize) {
        let mut inner = self.inner.lock().unwrap();
        inner.capacity = capacity.max(1);
        inner.dispatch();
    }

    pub fn stats(&self) -> PoolStats {
        let inner = self.inner.lock().unwrap();
        PoolStats {
            capacity: inner.capacity,
            in_use: inner.in_use,
            queued: inner.queued(),
            returning: inner.priority.len(),
        }
    }
}

/// How long a server that reads so many tokens a second takes for these.
fn reading(tokens: u64, tokens_per_second: Option<f64>) -> Option<Duration> {
    let seconds = tokens_per_second.filter(|speed| *speed > 0.0).map_or(0.0, |speed| tokens as f64 / speed);
    Duration::try_from_secs_f64(seconds).ok()
}

/// The process-wide pool every agent shares.
pub fn pool() -> &'static Arc<Pool> {
    static POOL: OnceLock<Arc<Pool>> = OnceLock::new();
    POOL.get_or_init(|| Pool::new(1))
}

/// Requests on their way to a local server. It takes them first come first
/// served, so a side call sent a moment earlier holds up the work itself;
/// here the work goes first, and side calls take what it leaves.
fn line() -> &'static Arc<Pool> {
    static LINE: OnceLock<Arc<Pool>> = OnceLock::new();
    LINE.get_or_init(|| Pool::new(UNMEASURED))
}

/// While the server is being measured, everything goes out at once.
static PROBING: AtomicBool = AtomicBool::new(false);

/// Before a request to `base_url`: its place in the line, held while the
/// answer comes. A hosted service has no line.
pub async fn in_line(base_url: &str, work: bool) -> Option<Permit> {
    let ours = {
        let control = control().lock().unwrap();
        !control.remote && control.key.as_deref().is_some_and(|k| k.starts_with(&cache_key(base_url, "")))
    };
    if !ours || PROBING.load(Ordering::SeqCst) {
        return None;
    }
    line().set_capacity(pool().stats().capacity.max(UNMEASURED));
    Some(next_in_line(line(), work).await)
}

/// The work never waits here, it is only counted; a side call goes out when
/// a place is left.
async fn next_in_line(line: &Arc<Pool>, work: bool) -> Permit {
    if work {
        line.inner.lock().unwrap().in_use += 1;
        return Permit { pool: line.clone(), since: Instant::now() };
    }
    line.acquire(false, &Notifier::default()).await
}

// ─────────────────────────────── Per-agent slot ───────────────────────────────

/// An agent's handle on the pool: holds at most one permit, and lends it
/// while the agent waits on its children.
pub struct AgentSlot {
    pool: Arc<Pool>,
    notifier: Notifier,
    permit: Mutex<Option<Permit>>,
    /// It has asked the model since it got the slot.
    asked: AtomicBool,
    /// Its prompt was rewritten since the last reply: nothing can reuse it.
    pub rewritten: AtomicBool,
    /// Another agent used the model since this one's last reply.
    displaced: AtomicBool,
    /// Tokens of the prompt that reply answered.
    prompt: AtomicU64,
}

impl AgentSlot {
    pub fn new(pool: Arc<Pool>, notifier: Notifier) -> Arc<AgentSlot> {
        Arc::new(AgentSlot {
            pool,
            notifier,
            permit: Mutex::new(None),
            asked: AtomicBool::new(false),
            rewritten: AtomicBool::new(false),
            displaced: AtomicBool::new(false),
            prompt: AtomicU64::new(0),
        })
    }

    pub fn held(&self) -> bool {
        self.permit.lock().unwrap().is_some()
    }

    /// Wait for a slot unless one is already held.
    pub async fn acquire(&self, priority: bool) {
        if self.held() {
            return;
        }
        let permit = self.pool.acquire(priority, &self.notifier).await;
        self.asked.store(false, Ordering::SeqCst);
        *self.permit.lock().unwrap() = Some(permit);
    }

    /// Before each request to the model: have a slot, and if others wait for
    /// one while this agent went on, let them go first. An agent `keeps` its
    /// slot when a person waits for it and another has one to hand on.
    pub async fn take_turn(&self, keeps: bool, tokens_per_second: Option<f64>) {
        let held = self.permit.lock().unwrap().as_ref().map(|p| p.since.elapsed());
        let prompt = self.prompt.load(Ordering::SeqCst);
        if held.is_some_and(|held| self.asked.load(Ordering::SeqCst) && self.pool.others_turn(held, keeps, prompt, tokens_per_second)) {
            self.release();
            self.displaced.store(true, Ordering::SeqCst);
        }
        self.acquire(true).await;
        self.asked.store(true, Ordering::SeqCst);
    }

    pub fn release(&self) {
        let permit = self.permit.lock().unwrap().take();
        drop(permit);
    }

    /// Run `fut` (which waits on this agent's children) without holding the
    /// slot, then take it back ahead of fresh queued agents.
    pub async fn lend<F: Future>(&self, fut: F) -> F::Output {
        let permit = self.permit.lock().unwrap().take();
        let Some(permit) = permit else {
            return fut.await;
        };
        drop(permit);
        self.notifier.state(SubagentState::Waiting);
        let out = fut.await;
        self.acquire(true).await;
        out
    }

    /// See [`Pool::patience`].
    pub fn patience(&self, tokens_per_second: Option<f64>) -> Duration {
        self.pool.patience(self.prompt.load(Ordering::SeqCst), tokens_per_second)
    }

    /// Run `fut` (tools that need no model). Once it has taken `patience`,
    /// others may have the slot until it is done.
    pub async fn lend_after<F: Future>(&self, patience: Duration, fut: F) -> F::Output {
        tokio::pin!(fut);
        tokio::select! {
            biased;
            out = &mut fut => return out,
            _ = tokio::time::sleep(patience) => {}
        }
        let Some(permit) = self.permit.lock().unwrap().take() else {
            return fut.await;
        };
        let before = self.pool.inner.lock().unwrap().grants;
        drop(permit);
        // The agent still shows the tool it runs: it is not waiting on others.
        let out = fut.await;
        if self.pool.inner.lock().unwrap().grants != before {
            self.displaced.store(true, Ordering::SeqCst);
        }
        self.acquire(true).await;
        out
    }

    /// After a reply: how much of the agent's prompt was still cached, which
    /// says what handing over the slot costs on this server. After the agent
    /// rewrote its prompt itself, it says nothing about that; a prompt that
    /// got shorter was rewritten, whatever did it.
    pub fn note_reuse(&self, cached: u64, prompt: u64) {
        let before = self.prompt.swap(prompt, Ordering::SeqCst);
        let rewritten = self.rewritten.swap(false, Ordering::SeqCst) || prompt < before;
        if self.displaced.swap(false, Ordering::SeqCst) && !rewritten {
            let mut inner = self.pool.inner.lock().unwrap();
            inner.after_switch = inner.after_switch.seen(cached, before);
        }
    }
}

/// Releases the agent's slot when a turn ends, normally or by being dropped.
pub struct TurnSlot(pub Option<Arc<AgentSlot>>);

impl Drop for TurnSlot {
    fn drop(&mut self) {
        if let Some(slot) = &self.0 {
            slot.release();
        }
    }
}

// ─────────────────────────────── Background agents ───────────────────────────────

/// A finished background agent's report, waiting to be read by its parent.
#[derive(Clone, Debug)]
pub struct AgentReport {
    pub id: String,
    pub parent: String,
    pub description: String,
    pub status: String,
    pub text: String,
}

/// How every report in a message begins.
pub const REPORT_OPEN: &str = "<agent-report id=";

impl AgentReport {
    /// The user-side message the parent sees.
    pub fn to_message_text(&self) -> String {
        format!(
            "{REPORT_OPEN}\"{}\" description=\"{}\" status=\"{}\">\n{}\n</agent-report>",
            self.id,
            self.description.replace('"', "'"),
            self.status,
            self.text.trim()
        )
    }
}

struct BgEntry {
    parent: String,
    description: String,
    abort: Option<tokio::task::AbortHandle>,
}

/// Background subagents of every agent in the session, keyed by id.
pub struct BackgroundAgents {
    inner: Mutex<BgInner>,
    changed: watch::Sender<u64>,
    generation: AtomicU64,
}

#[derive(Default)]
struct BgInner {
    running: HashMap<String, BgEntry>,
    reports: Vec<AgentReport>,
}

impl Default for BackgroundAgents {
    fn default() -> Self {
        Self {
            inner: Mutex::new(BgInner::default()),
            changed: watch::channel(0).0,
            generation: AtomicU64::new(0),
        }
    }
}

impl BackgroundAgents {
    fn bump(&self) {
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        self.changed.send_replace(generation);
    }

    /// Record a starting agent before its task is spawned (so a fast finish
    /// cannot race the registration).
    pub fn register(&self, id: &str, parent: &str, description: &str) {
        self.inner.lock().unwrap().running.insert(
            id.to_string(),
            BgEntry {
                parent: parent.to_string(),
                description: description.to_string(),
                abort: None,
            },
        );
        self.bump();
    }

    pub fn set_abort(&self, id: &str, abort: tokio::task::AbortHandle) {
        let mut inner = self.inner.lock().unwrap();
        match inner.running.get_mut(id) {
            Some(entry) => entry.abort = Some(abort),
            None => {} // already finished
        }
    }

    pub fn complete(&self, report: AgentReport) {
        {
            let mut inner = self.inner.lock().unwrap();
            if inner.running.remove(&report.id).is_none() {
                return; // stopped: nobody waits for it any more
            }
            inner.reports.push(report);
        }
        self.bump();
    }

    /// Something `report.id` has to say while it goes on.
    pub fn tell(&self, report: AgentReport) {
        {
            let mut inner = self.inner.lock().unwrap();
            if !inner.running.contains_key(&report.id) {
                return;
            }
            inner.reports.push(report);
        }
        self.bump();
    }

    /// Stop one agent. Returns its description when it was running.
    pub fn stop(&self, id: &str) -> Option<String> {
        let entry = self.inner.lock().unwrap().running.remove(id)?;
        if let Some(abort) = entry.abort {
            abort.abort();
        }
        self.bump();
        Some(entry.description)
    }

    /// Stop every background agent started by `parent` (its turn ended or was
    /// interrupted) and drop their unread reports.
    pub fn stop_children(&self, parent: &str) -> usize {
        let stopped: Vec<BgEntry> = {
            let mut inner = self.inner.lock().unwrap();
            inner.reports.retain(|r| r.parent != parent);
            let ids: Vec<String> = inner
                .running
                .iter()
                .filter(|(_, e)| e.parent == parent)
                .map(|(id, _)| id.clone())
                .collect();
            ids.into_iter().filter_map(|id| inner.running.remove(&id)).collect()
        };
        let count = stopped.len();
        for entry in stopped {
            if let Some(abort) = entry.abort {
                abort.abort();
            }
        }
        if count > 0 {
            self.bump();
        }
        count
    }

    /// Running background agents of `parent`: (id, description).
    pub fn running(&self, parent: &str) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = self
            .inner
            .lock()
            .unwrap()
            .running
            .iter()
            .filter(|(_, e)| e.parent == parent)
            .map(|(id, e)| (id.clone(), e.description.clone()))
            .collect();
        out.sort();
        out
    }

    pub fn is_running(&self, id: &str) -> bool {
        self.inner.lock().unwrap().running.contains_key(id)
    }

    pub fn has_reports(&self, parent: &str) -> bool {
        self.inner.lock().unwrap().reports.iter().any(|r| r.parent == parent)
    }

    /// Take `parent`'s unread reports (only those in `ids`, when given).
    pub fn take_reports(&self, parent: &str, ids: Option<&[String]>) -> Vec<AgentReport> {
        let mut inner = self.inner.lock().unwrap();
        let (taken, kept): (Vec<AgentReport>, Vec<AgentReport>) =
            std::mem::take(&mut inner.reports).into_iter().partition(|r| {
                r.parent == parent && ids.map(|ids| ids.iter().any(|id| id == &r.id)).unwrap_or(true)
            });
        inner.reports = kept;
        taken
    }

    /// Wait until `done()` holds, re-checking after every change.
    pub async fn wait_until<F: Fn(&Self) -> bool>(&self, done: F) {
        let mut rx = self.changed.subscribe();
        loop {
            if done(self) {
                return;
            }
            if rx.changed().await.is_err() {
                return;
            }
        }
    }

    /// Wait for the next report for `parent` (or until none run any more).
    pub async fn wait_any(&self, parent: &str) {
        self.wait_until(|bg| bg.has_reports(parent) || bg.running(parent).is_empty())
            .await
    }
}

// ─────────────────────────────── Throughput probe ───────────────────────────────

/// One probe result, cached per endpoint and model.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ProbeResult {
    /// Chosen number of parallel agents.
    pub k: usize,
    /// Aggregate output tokens/s at `k`.
    pub tok_s: f64,
    /// (k, aggregate tok/s) for every level measured.
    pub samples: Vec<(usize, f64)>,
    pub measured_at: String,
}

impl ProbeResult {
    /// `3 (41 tok/s total; 1→18, 2→31, 3→41, 4→40)`
    pub fn summary(&self) -> String {
        let table = self
            .samples
            .iter()
            .map(|(k, t)| format!("{k}→{}", t.round() as u64))
            .collect::<Vec<_>>()
            .join(", ");
        format!("{} ({} tok/s total; {table})", self.k, self.tok_s.round() as u64)
    }
}

/// Minimum gain for one more parallel agent to be worth it.
pub const PROBE_MIN_GAIN: f64 = 1.10;

/// Walk k = 1, 2, 3, 4, 6, 8, 12… while each step improves aggregate throughput
/// by at least 10% over the best so far; stop at the first step that does not
/// (or fails). The steps widen, or one more agent beside ten could never show
/// such a gain.
/// Returns None when even k = 1 failed.
pub async fn run_probe<M, Fut, S>(max_k: usize, mut measure: M, mut on_step: S) -> Option<ProbeResult>
where
    M: FnMut(usize) -> Fut,
    Fut: Future<Output = Option<f64>>,
    S: FnMut(usize),
{
    let mut samples: Vec<(usize, f64)> = Vec::new();
    let mut best: Option<(usize, f64)> = None;
    let steps = [1, 2, 3].into_iter().chain((2..).flat_map(|n| [1 << n, 3 << (n - 1)]));
    for k in steps.take_while(|k| *k <= max_k.max(1)) {
        on_step(k);
        let Some(tok_s) = measure(k).await else {
            break;
        };
        samples.push((k, tok_s));
        match best {
            Some((_, best_t)) if tok_s < best_t * PROBE_MIN_GAIN => break,
            _ => best = Some((k, tok_s)),
        }
    }
    let (k, tok_s) = best?;
    Some(ProbeResult {
        k,
        tok_s,
        samples,
        measured_at: chrono::Utc::now().to_rfc3339(),
    })
}

const PROBE_MAX_TOKENS: u32 = 192;
/// Decoding is measured for at most this long after the first token, so a
/// slow model still gets a bounded probe.
const PROBE_WINDOW: Duration = Duration::from_secs(10);
/// How long to wait for the first token (servers queue requests under load).
const PROBE_FIRST_TOKEN_TIMEOUT: Duration = Duration::from_secs(180);

/// Tokens in a streamed delta: local servers send about one per delta;
/// chunkier streams are estimated at four characters per token.
fn delta_tokens(delta: &Delta) -> u64 {
    let chars = match delta {
        Delta::Text(t) | Delta::Thinking(t) => t.chars().count(),
        Delta::ToolInput(chars) => *chars,
    };
    ((chars as u64) / 4).max(1)
}

/// Fire `k` concurrent short streams and return aggregate output tokens/s.
/// Time runs from the first token of any stream to the last token seen, so
/// queueing before the first token (a busy shared server) does not count,
/// but a server that serves requests one after another shows no gain.
async fn measure_streams(client: &ProviderClient, model: &str, k: usize) -> Option<f64> {
    struct Tally {
        tokens: u64,
        first: Option<Instant>,
        last: Option<Instant>,
        /// Output tokens as the server counted them.
        counted: u64,
    }
    let tally = Mutex::new(Tally { tokens: 0, first: None, last: None, counted: 0 });
    let failed = AtomicU64::new(0);
    let started = Instant::now();
    let futures = (0..k).map(|i| {
        let request = ChatRequest::new(
            model,
            "You are a benchmark. Reply with plain text only.",
            vec![Message::user_text(format!(
                "Stream #{i}: count upward from {} in words, one number per line, and keep going without stopping.",
                i * 50 + 1
            ))],
            Vec::new(),
            PROBE_MAX_TOKENS,
        );
        let tally = &tally;
        let failed = &failed;
        async move {
            let count = |d: Delta| {
                let now = Instant::now();
                let mut t = tally.lock().unwrap();
                t.tokens += delta_tokens(&d);
                t.first.get_or_insert(now);
                t.last = Some(now);
            };
            match client.stream(&request, &count).await {
                Ok(response) => {
                    let mut t = tally.lock().unwrap();
                    t.counted += response.usage.output_tokens;
                    t.last = Some(Instant::now());
                }
                Err(_) => {
                    failed.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
    });
    let all = futures_util::future::join_all(futures);
    tokio::pin!(all);
    let mut tick = tokio::time::interval(Duration::from_millis(100));
    loop {
        tokio::select! {
            _ = &mut all => break,
            _ = tick.tick() => {
                let first = tally.lock().unwrap().first;
                match first {
                    Some(first) if first.elapsed() >= PROBE_WINDOW => break,
                    None if started.elapsed() >= PROBE_FIRST_TOKEN_TIMEOUT => return None,
                    _ => {}
                }
            }
        }
    }
    if failed.load(Ordering::Relaxed) > 0 {
        return None;
    }
    let t = tally.lock().unwrap();
    let (Some(first), Some(last)) = (t.first, t.last) else {
        return None;
    };
    let secs = last.duration_since(first).as_secs_f64();
    if t.tokens > 1 && secs > 0.05 {
        return Some(t.tokens as f64 / secs);
    }
    // All of it came in one burst (a model that thinks unseen first): then
    // the whole time counts, and what the server says it wrote.
    let whole = last.duration_since(started).as_secs_f64();
    let tokens = t.counted.max(t.tokens);
    (tokens > 1 && whole > 0.05).then(|| tokens as f64 / whole)
}

/// Measure this endpoint now. `on_step(k)` reports progress.
pub async fn probe_provider<S: FnMut(usize)>(config: &ProviderConfig, model: &str, on_step: S) -> Option<ProbeResult> {
    let client = ProviderClient::new(config.clone()).ok()?;
    PROBING.store(true, Ordering::SeqCst);
    let result = run_probe(MAX_SLOTS, |k| measure_streams(&client, model, k), on_step).await;
    PROBING.store(false, Ordering::SeqCst);
    result
}

// ─────────────────────────────── Controller ───────────────────────────────

/// Hosted APIs are never probed. Anything on a private network, localhost,
/// or a bare/`.local` hostname counts as local.
pub fn is_local_endpoint(base_url: &str) -> bool {
    let without_scheme = base_url.split_once("://").map(|(_, rest)| rest).unwrap_or(base_url);
    let authority = without_scheme.split('/').next().unwrap_or("");
    let authority = authority.rsplit('@').next().unwrap_or(authority);
    let host = if let Some(rest) = authority.strip_prefix('[') {
        rest.split(']').next().unwrap_or("").to_ascii_lowercase()
    } else {
        authority.split(':').next().unwrap_or("").to_ascii_lowercase()
    };
    if host.is_empty() {
        return false;
    }
    if host == "localhost" || host == "::1" || host.ends_with(".localhost") {
        return true;
    }
    if let Ok(ip) = host.parse::<std::net::Ipv4Addr>() {
        let [a, b, ..] = ip.octets();
        return ip.is_loopback()
            || ip.is_private()
            || ip.is_link_local()
            || ip.is_unspecified()
            || (a == 100 && (64..128).contains(&b)); // CGNAT / Tailscale
    }
    if let Ok(ip) = host.parse::<std::net::Ipv6Addr>() {
        let first = ip.segments()[0];
        return ip.is_loopback() || (first & 0xfe00) == 0xfc00 || (first & 0xffc0) == 0xfe80;
    }
    !host.contains('.')
        || [".local", ".lan", ".internal", ".home", ".home.arpa", ".ts.net"]
            .iter()
            .any(|suffix| host.ends_with(suffix))
}

fn cache_key(base_url: &str, model: &str) -> String {
    format!("{}|{}", base_url.trim_end_matches('/'), model)
}

fn cache_path() -> PathBuf {
    crate::config::config_dir().join("swarm.json")
}

#[derive(Default, Serialize, Deserialize)]
struct CacheFile {
    #[serde(default)]
    entries: BTreeMap<String, ProbeResult>,
}

fn load_cache() -> CacheFile {
    std::fs::read_to_string(cache_path())
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn save_cache_entry(key: &str, result: &ProbeResult) {
    let mut cache = load_cache();
    cache.entries.insert(key.to_string(), result.clone());
    let path = cache_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(text) = serde_json::to_string_pretty(&cache) {
        let _ = std::fs::write(path, text);
    }
}

struct Control {
    limit: Limit,
    /// Endpoint + model the capacity currently reflects.
    key: Option<String>,
    measured: Option<ProbeResult>,
    remote: bool,
    /// Agents at once the hosted API takes, by its answers so far, and when
    /// it last said they were too many.
    room: usize,
    eased: Option<Instant>,
    /// A probe that got no answer this session: do not retry it on every
    /// fan-out (`/swarm bench` still can).
    failed_key: Option<String>,
}

fn control() -> &'static Mutex<Control> {
    static CONTROL: OnceLock<Mutex<Control>> = OnceLock::new();
    CONTROL.get_or_init(|| {
        Mutex::new(Control {
            limit: Limit::Auto,
            key: None,
            measured: None,
            remote: false,
            room: REMOTE_DEFAULT,
            eased: None,
            failed_key: None,
        })
    })
}

fn probe_lock() -> &'static tokio::sync::Mutex<()> {
    static LOCK: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| tokio::sync::Mutex::new(()))
}

/// Set the configured limit (from config, CLI, or `/swarm N|auto`).
pub fn set_limit(limit: Limit) {
    let mut control = control().lock().unwrap();
    control.limit = limit;
    if let Limit::Fixed(n) = limit {
        pool().set_capacity(n);
    } else {
        apply_auto(&control);
    }
}

pub fn limit() -> Limit {
    control().lock().unwrap().limit
}

/// Agents at once on a local server nobody has measured. Every server takes
/// two calls, at worst one after the other, and with no more than that there
/// is nothing a measurement could tell.
pub const UNMEASURED: usize = 2;

/// The row shown while the server is being measured.
pub const MEASURING: &str = "Finding out how many agents can work at once";

fn apply_auto(control: &Control) {
    if control.limit != Limit::Auto {
        return;
    }
    if control.remote {
        pool().set_capacity(control.room);
    } else if let Some(measured) = &control.measured {
        pool().set_capacity(measured.k);
    } else if control.failed_key.is_some() && control.failed_key == control.key {
        // It could not be measured, which says nothing against several.
        pool().set_capacity(NOT_MEASURABLE);
    } else {
        pool().set_capacity(UNMEASURED);
    }
}

/// Point the scheduler at an endpoint + model without probing: picks up the
/// cached measurement (or the hosted default). Cheap; call before each turn.
pub fn prepare(config: &ProviderConfig, model: &str) {
    let key = cache_key(&config.base_url, model);
    let mut control = control().lock().unwrap();
    if control.key.as_deref() == Some(key.as_str()) {
        apply_auto(&control);
        return;
    }
    control.remote = !is_local_endpoint(&config.base_url);
    control.measured = load_cache().entries.get(&key).cloned();
    control.key = Some(key);
    (control.room, control.eased) = (REMOTE_DEFAULT, None);
    if let Limit::Fixed(n) = control.limit {
        pool().set_capacity(n);
    } else {
        apply_auto(&control);
    }
}

/// Slots after an answer of a hosted API: half of those at work when it was
/// too much for it, one more when it answered while others stood waiting.
fn next_room(room: usize, at: PoolStats, too_many: bool, eased: Option<Duration>, memory: bool) -> usize {
    let lately = eased.is_some_and(|since| since < EASED_FOR);
    match too_many {
        // Those sent before it said so say it as well.
        true if lately => room,
        true => (at.in_use.min(room) / 2).max(UNMEASURED),
        false if at.queued > 0 && at.in_use >= room && !lately && memory => room + 1,
        false => room,
    }
}

/// Whether this machine has memory for one more agent and what it runs.
fn memory_to_spare() -> bool {
    match crate::tools::free_memory() {
        Some(free) => free > 2 << 30,
        None => pool().stats().capacity < MAX_SLOTS,
    }
}

/// The server at `base_url` answered a request, or said it gets too many.
pub fn answered(base_url: &str, too_many: bool) {
    let mut control = control().lock().unwrap();
    if !control.remote || control.limit != Limit::Auto || !control.key.as_deref().is_some_and(|k| k.starts_with(&cache_key(base_url, ""))) {
        return;
    }
    let at = pool().stats();
    let room = next_room(control.room, at, too_many, control.eased.map(|t| t.elapsed()), at.queued == 0 || memory_to_spare());
    if too_many && room != control.room {
        control.eased = Some(Instant::now());
    }
    if room != control.room {
        control.room = room;
        apply_auto(&control);
    }
}

/// What `/swarm` shows.
pub struct Snapshot {
    pub limit: Limit,
    pub stats: PoolStats,
    pub measured: Option<ProbeResult>,
    pub remote: bool,
}

pub fn snapshot() -> Snapshot {
    let control = control().lock().unwrap();
    Snapshot {
        limit: control.limit,
        stats: pool().stats(),
        measured: control.measured.clone(),
        remote: control.remote,
    }
}

/// Before a fan-out (more than `UNMEASURED` agents at once): in auto mode on a local
/// model that was never measured, run the probe first. Returns the result
/// line to show when a probe ran.
pub async fn ensure_measured(config: &ProviderConfig, model: &str) -> Option<String> {
    prepare(config, model);
    {
        let control = control().lock().unwrap();
        if control.limit != Limit::Auto
            || control.remote
            || control.measured.is_some()
            || (control.failed_key.is_some() && control.failed_key == control.key)
        {
            return None;
        }
    }
    let _probe = probe_lock().lock().await;
    // Another agent may have measured while we waited for the lock.
    if control().lock().unwrap().measured.is_some() {
        return None;
    }
    Some(bench(config, model, |_| {}).await)
}

/// Measure now (also `/swarm bench`). Returns the result line.
pub async fn bench<S: FnMut(usize)>(config: &ProviderConfig, model: &str, on_step: S) -> String {
    let key = cache_key(&config.base_url, model);
    match probe_provider(config, model, on_step).await {
        Some(result) => {
            save_cache_entry(&key, &result);
            let line = match result.k {
                1 => "One agent works at a time: more would not get done sooner on this server".to_string(),
                k => format!("{k} agents work at once on this server"),
            };
            let mut control = control().lock().unwrap();
            control.key = Some(key);
            control.remote = !is_local_endpoint(&config.base_url);
            control.measured = Some(result);
            apply_auto(&control);
            line
        }
        None => {
            let mut control = control().lock().unwrap();
            control.failed_key = Some(key);
            apply_auto(&control);
            format!("{NOT_MEASURABLE} agents work at once: the server did not answer when it was measured")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    fn quiet() -> Notifier {
        Notifier::default()
    }

    #[tokio::test]
    async fn capacity_is_respected() {
        let pool = Pool::new(2);
        let running = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let order = Arc::new(Mutex::new(Vec::new()));
        let mut handles = Vec::new();
        for i in 0..10usize {
            let pool = pool.clone();
            let running = running.clone();
            let peak = peak.clone();
            let order = order.clone();
            handles.push(tokio::spawn(async move {
                let _permit = pool.acquire(false, &quiet()).await;
                order.lock().unwrap().push(i);
                let now = running.fetch_add(1, Ordering::SeqCst) + 1;
                peak.fetch_max(now, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(5)).await;
                running.fetch_sub(1, Ordering::SeqCst);
            }));
            // Enqueue in a known order.
            tokio::task::yield_now().await;
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        for handle in handles {
            handle.await.unwrap();
        }
        assert!(peak.load(Ordering::SeqCst) <= 2);
        assert_eq!(order.lock().unwrap().len(), 10);
        assert_eq!(pool.stats().in_use, 0);
    }

    // With one slot each grant waits for the previous holder to finish, so the
    // recorded order is the grant order. (With more slots, two holders can
    // release in the same timer tick and the woken waiters may run in either
    // order, which says nothing about the queue.)
    #[tokio::test]
    async fn the_queue_is_fifo() {
        let pool = Pool::new(1);
        let order = Arc::new(Mutex::new(Vec::new()));
        let mut handles = Vec::new();
        for i in 0..10usize {
            let pool = pool.clone();
            let order = order.clone();
            handles.push(tokio::spawn(async move {
                let _permit = pool.acquire(false, &quiet()).await;
                order.lock().unwrap().push(i);
                tokio::time::sleep(Duration::from_millis(2)).await;
            }));
            // Enqueue in a known order.
            tokio::task::yield_now().await;
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        for handle in handles {
            handle.await.unwrap();
        }
        assert_eq!(*order.lock().unwrap(), (0..10).collect::<Vec<_>>());
        assert_eq!(pool.stats().in_use, 0);
    }

    #[tokio::test]
    async fn returning_agents_go_before_fresh_ones() {
        let pool = Pool::new(1);
        let held = pool.acquire(false, &quiet()).await;
        let order = Arc::new(Mutex::new(Vec::new()));
        let fresh = {
            let (pool, order) = (pool.clone(), order.clone());
            tokio::spawn(async move {
                let _p = pool.acquire(false, &quiet()).await;
                order.lock().unwrap().push("fresh");
            })
        };
        tokio::time::sleep(Duration::from_millis(5)).await;
        let back = {
            let (pool, order) = (pool.clone(), order.clone());
            tokio::spawn(async move {
                let _p = pool.acquire(true, &quiet()).await;
                order.lock().unwrap().push("returning");
            })
        };
        tokio::time::sleep(Duration::from_millis(5)).await;
        assert_eq!(pool.stats().queued, 2);
        assert_eq!(pool.stats().returning, 1);
        drop(held);
        fresh.await.unwrap();
        back.await.unwrap();
        assert_eq!(*order.lock().unwrap(), vec!["returning", "fresh"]);
    }

    #[tokio::test]
    async fn cancelled_waiters_and_holders_release_their_slots() {
        let pool = Pool::new(1);
        let held = pool.acquire(false, &quiet()).await;
        // A waiter that gives up leaves the queue.
        let waiting = {
            let pool = pool.clone();
            tokio::spawn(async move {
                let _p = pool.acquire(false, &quiet()).await;
                tokio::time::sleep(Duration::from_secs(3600)).await;
            })
        };
        tokio::time::sleep(Duration::from_millis(5)).await;
        assert_eq!(pool.stats().queued, 1);
        waiting.abort();
        let _ = waiting.await;
        assert_eq!(pool.stats().queued, 0);
        // A holder that is aborted frees its slot.
        drop(held);
        let holder = {
            let pool = pool.clone();
            tokio::spawn(async move {
                let _p = pool.acquire(false, &quiet()).await;
                tokio::time::sleep(Duration::from_secs(3600)).await;
            })
        };
        tokio::time::sleep(Duration::from_millis(5)).await;
        assert_eq!(pool.stats().in_use, 1);
        holder.abort();
        let _ = holder.await;
        assert_eq!(pool.stats().in_use, 0);
        let _again = tokio::time::timeout(Duration::from_secs(30), pool.acquire(false, &quiet()))
            .await
            .expect("slot was freed");
    }

    #[tokio::test]
    async fn granted_but_unobserved_slot_is_passed_on_when_dropped() {
        let pool = Pool::new(1);
        let held = pool.acquire(false, &quiet()).await;
        let notifier = quiet();
        let mut fut = Box::pin(pool.acquire(false, &notifier));
        // Poll once so it enqueues.
        assert!(futures_util::poll!(&mut fut).is_pending());
        drop(held); // grants the queued future, which never wakes up to see it
        drop(fut);
        assert_eq!(pool.stats().in_use, 0);
    }

    /// A tree of agents where each parent waits on its children, like the
    /// agent loop does: work, lend the slot while children run, finish.
    fn run_tree(
        pool: Arc<Pool>,
        depth: usize,
        fanout: usize,
        running: Arc<AtomicUsize>,
        peak: Arc<AtomicUsize>,
        done: Arc<AtomicUsize>,
    ) -> std::pin::Pin<Box<dyn Future<Output = ()> + Send>> {
        Box::pin(async move {
            let slot = AgentSlot::new(pool.clone(), quiet());
            let _turn = TurnSlot(Some(slot.clone()));
            slot.acquire(false).await;
            let now = running.fetch_add(1, Ordering::SeqCst) + 1;
            peak.fetch_max(now, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(1)).await;
            running.fetch_sub(1, Ordering::SeqCst);
            if depth > 0 {
                let children = (0..fanout).map(|_| {
                    run_tree(pool.clone(), depth - 1, fanout, running.clone(), peak.clone(), done.clone())
                });
                slot.lend(futures_util::future::join_all(children)).await;
                assert!(slot.held());
                let now = running.fetch_add(1, Ordering::SeqCst) + 1;
                peak.fetch_max(now, Ordering::SeqCst);
                running.fetch_sub(1, Ordering::SeqCst);
            }
            done.fetch_add(1, Ordering::SeqCst);
        })
    }

    #[tokio::test]
    async fn an_agent_lends_its_slot_only_when_its_tools_take_a_while() {
        let ms = Duration::from_millis;
        let pool = Pool::new(1);
        let slot = AgentSlot::new(pool.clone(), quiet());
        slot.acquire(false).await;
        let mut other = Box::pin(async {
            let _permit = pool.acquire(false, &quiet()).await;
            tokio::time::sleep(ms(50)).await;
        });
        assert!(futures_util::poll!(&mut other).is_pending());
        // A quick command keeps the slot: no switch.
        tokio::select! {
            _ = slot.lend_after(ms(2_000), tokio::time::sleep(ms(30))) => {}
            _ = &mut other => panic!("the slot was handed over"),
        }
        assert!(slot.held() && pool.stats().queued == 1);
        // A long one hands it over, and the agent has it back afterwards.
        tokio::join!(slot.lend_after(ms(30), tokio::time::sleep(ms(400))), other);
        assert!(slot.held());
    }

    /// An agent that never waits hands its slot on between two requests.
    #[tokio::test]
    async fn a_waiting_agent_gets_the_slot_of_one_that_works_on() {
        let pool = Pool::new(1);
        let slot = AgentSlot::new(pool.clone(), quiet());
        slot.take_turn(false, None).await;
        slot.take_turn(false, None).await;
        assert!(slot.held(), "nobody waits: it goes on");
        let waits = AgentSlot::new(pool.clone(), quiet());
        let (mut second, mut first) = (Box::pin(waits.take_turn(false, None)), Box::pin(slot.take_turn(false, None)));
        assert!(futures_util::poll!(&mut second).is_pending());
        assert!(futures_util::poll!(&mut first).is_pending(), "it stands behind the one that waited");
        second.await;
        assert!(waits.held() && !slot.held());
        // Nobody gives away a slot it has not used yet, or no one would work.
        let mut second = Box::pin(waits.take_turn(false, None));
        assert!(futures_util::poll!(&mut second).is_pending());
        first.await;
        assert!(slot.held() && !waits.held());
    }

    /// Handing it on is put off while reading the prompt again costs more
    /// than it is worth, and where a person waits, another hands on first.
    #[test]
    fn a_slot_is_handed_on_when_that_is_worth_it() {
        let (pool, ms) = (Pool::new(2), Duration::from_millis);
        let turn = |held, keeps| pool.others_turn(held, keeps, 10_000, Some(1_000.0));
        assert!(!turn(ms(60_000), false), "nobody waits");
        {
            let mut inner = pool.inner.lock().unwrap();
            inner.in_use = 2;
            inner.priority.push_back(Waiter { ticket: 1, tx: oneshot::channel().0, notifier: quiet(), shown_position: 1 });
        }
        assert!(turn(ms(0), false) && !turn(ms(60_000), true));
        pool.inner.lock().unwrap().after_switch = AfterSwitch::KeptUpTo(4_000);
        assert!(!turn(ms(23_000), false) && turn(ms(24_000), false), "six seconds of reading, four times");
        {
            let mut inner = pool.inner.lock().unwrap();
            let waits = inner.priority.pop_front().unwrap();
            inner.fresh.push_back(waits);
        }
        assert!(!turn(ms(600_000), false), "one that has not begun pushes nobody out");
        pool.inner.lock().unwrap().after_switch = AfterSwitch::Lost(0);
        assert!(turn(ms(1), false), "a server that keeps every prompt takes turns");
        {
            let mut inner = pool.inner.lock().unwrap();
            inner.after_switch = AfterSwitch::KeptUpTo(4_000);
            let waits = inner.fresh.pop_front().unwrap();
            inner.priority.push_back(waits);
        }
        pool.inner.lock().unwrap().in_use = 1;
        assert!(turn(ms(24_000), true), "nobody else has one");
    }

    /// Many servers keep a prompt in pieces and lose the last one: of a small
    /// prompt that is a good part, and yet nothing to a large one. Taken for
    /// a server that forgets, it once made another agent wait two minutes.
    #[test]
    fn a_small_loss_does_not_make_a_server_one_that_forgets() {
        let pool = Pool::new(1);
        pool.inner.lock().unwrap().priority.push_back(Waiter { ticket: 1, tx: oneshot::channel().0, notifier: quiet(), shown_position: 1 });
        let back = |before: u64, cached: u64| {
            let slot = AgentSlot::new(pool.clone(), quiet());
            slot.note_reuse(0, before);
            slot.displaced.store(true, Ordering::SeqCst);
            slot.note_reuse(cached, before + 8_000);
        };
        let turn = |seconds| pool.others_turn(Duration::from_secs(seconds), false, 163_704, Some(2_000.0));
        back(15_214, 12_288);
        assert!(!turn(3) && turn(180), "2,926 tokens are read again in a second and a half");
        // One that does forget is known by a large prompt, and a small one
        // that is mostly the shared start says nothing against it.
        back(150_000, 12_288);
        assert!(!turn(180));
        back(12_000, 12_000);
        back(15_214, 12_288);
        assert!(!turn(180));
        back(150_000, 149_000);
        assert!(turn(180));
    }

    /// What a reply after a switch reuses says what the next one costs.
    #[test]
    fn patience_follows_what_the_server_forgets() {
        let slot = AgentSlot::new(Pool::new(1), quiet());
        let speed = Some(1_000.0);
        let reply = |switched: bool, cached: u64, prompt: u64| {
            slot.displaced.store(switched, Ordering::SeqCst);
            slot.note_reuse(cached, prompt);
            slot.patience(speed)
        };
        assert_eq!(reply(false, 0, 10_000), LEND_FIRST, "not known yet: try it soon");
        assert_eq!(slot.patience(None), LEND_AFTER, "nor how fast it reads");
        assert_eq!(reply(true, 9_900, 11_000), LEND_AFTER, "it was all there");
        assert_eq!(reply(true, 5_000, 12_000), Duration::from_secs(14), "only the shared start was, and whoever took it reads too");
        assert_eq!(reply(false, 11_900, 15_000), Duration::from_secs(20), "no switch: nothing new about that");
        slot.rewritten.store(true, Ordering::SeqCst);
        assert_eq!(reply(true, 0, 15_000), Duration::from_secs(20), "it was rewritten: nothing new either");
        assert_eq!(reply(true, 0, 14_500), Duration::from_millis(19_000), "older pictures were left out: the same");
        assert_eq!(reply(true, 0, 900_000), LEND_AFTER_MOST);
    }

    #[tokio::test]
    async fn nested_delegation_never_deadlocks_with_one_slot() {
        for capacity in [1usize, 2, 3] {
            let pool = Pool::new(capacity);
            let running = Arc::new(AtomicUsize::new(0));
            let peak = Arc::new(AtomicUsize::new(0));
            let done = Arc::new(AtomicUsize::new(0));
            // 3 levels below the root, fan-out 3: 1 + 3 + 9 + 27 agents.
            tokio::time::timeout(
                Duration::from_secs(10),
                run_tree(pool.clone(), 3, 3, running, peak.clone(), done.clone()),
            )
            .await
            .expect("tree finished without deadlock");
            assert_eq!(done.load(Ordering::SeqCst), 40);
            assert!(peak.load(Ordering::SeqCst) <= capacity);
            assert_eq!(pool.stats().in_use, 0);
            assert_eq!(pool.stats().queued, 0);
        }
    }

    #[test]
    fn a_thousand_queued_agents_are_cheap() {
        // A runtime without timers: a queue that polled or slept would panic.
        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        runtime.block_on(a_thousand_queued_agents());
    }

    async fn a_thousand_queued_agents() {
        let pool = Pool::new(4);
        let running = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let cpu = crate::robustness::CpuTimer::start();
        let agents = (0..1000).map(|i| {
            let pool = pool.clone();
            let running = running.clone();
            let peak = peak.clone();
            let notifier = Notifier::new(Some(format!("a{i}")), Some(tx.clone()));
            async move {
                let _p = pool.acquire(false, &notifier).await;
                let now = running.fetch_add(1, Ordering::SeqCst) + 1;
                peak.fetch_max(now, Ordering::SeqCst);
                tokio::task::yield_now().await;
                running.fetch_sub(1, Ordering::SeqCst);
            }
        });
        futures_util::future::join_all(agents).await;
        drop(tx);
        assert!(cpu.spent() < Duration::from_secs(2), "{:?}", cpu.spent());
        assert!(peak.load(Ordering::SeqCst) <= 4);
        let mut events = 0usize;
        while rx.recv().await.is_some() {
            events += 1;
        }
        // Linear in the number of agents, not quadratic.
        assert!(events < 1000 * (POSITION_WINDOW + 4), "{events} events");
    }

    #[tokio::test]
    async fn side_calls_take_what_the_work_leaves_and_never_hold_it_up() {
        let line = Pool::new(2);
        let soon = |line: &Arc<Pool>, work| {
            let line = line.clone();
            async move { tokio::time::timeout(Duration::from_millis(50), next_in_line(&line, work)).await.ok() }
        };
        let first = soon(&line, false).await.unwrap();
        let second = soon(&line, false).await.unwrap();
        // Both places are taken by side calls: the work goes out all the same.
        let work = soon(&line, true).await.unwrap();
        assert!(soon(&line, false).await.is_none());
        drop(first);
        assert!(soon(&line, false).await.is_none(), "the work and a side call fill it");
        drop(second);
        assert!(soon(&line, false).await.is_some());
        let helper = soon(&line, true).await.unwrap();
        assert!(soon(&line, false).await.is_none(), "two that work leave nothing");
        drop((work, helper));
        assert!(soon(&line, false).await.is_some());
        assert_eq!((line.stats().in_use, line.stats().queued), (0, 0));
    }

    #[tokio::test]
    async fn queue_positions_are_reported() {
        let pool = Pool::new(1);
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let held = pool.acquire(false, &quiet()).await;
        let mut waiters = Vec::new();
        for i in 0..3 {
            let pool = pool.clone();
            let notifier = Notifier::new(Some(format!("a{i}")), Some(tx.clone()));
            waiters.push(tokio::spawn(async move {
                let _p = pool.acquire(false, &notifier).await;
            }));
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        drop(held);
        for w in waiters {
            w.await.unwrap();
        }
        drop(tx);
        let mut seen = Vec::new();
        while let Some(AgentEvent::SubagentState { id, state }) = rx.recv().await {
            seen.push((id, state));
        }
        assert!(seen.contains(&("a2".to_string(), SubagentState::Queued { position: 3 })));
        assert!(seen.contains(&("a2".to_string(), SubagentState::Queued { position: 1 })));
        assert!(seen.contains(&("a2".to_string(), SubagentState::Running)));
        assert!(seen.contains(&("a0".to_string(), SubagentState::Running)));
    }

    #[tokio::test]
    async fn shrinking_and_growing_capacity_dispatches() {
        let pool = Pool::new(1);
        let a = pool.acquire(false, &quiet()).await;
        let b = {
            let pool = pool.clone();
            tokio::spawn(async move { pool.acquire(false, &quiet()).await })
        };
        tokio::time::sleep(Duration::from_millis(5)).await;
        pool.set_capacity(2);
        let b = tokio::time::timeout(Duration::from_secs(30), b).await.unwrap().unwrap();
        assert_eq!(pool.stats().in_use, 2);
        drop((a, b));
        assert_eq!(pool.stats().in_use, 0);
    }

    async fn probe_with(table: &'static [(usize, Option<f64>)]) -> Option<ProbeResult> {
        run_probe(
            MAX_SLOTS,
            |k| async move { table.iter().find(|(kk, _)| *kk == k).and_then(|(_, t)| *t) },
            |_| {},
        )
        .await
    }

    #[tokio::test]
    async fn probe_picks_the_knee_of_the_curve() {
        // Plateau: 4 is not 10% better than 3.
        let r = probe_with(&[(1, Some(18.0)), (2, Some(31.0)), (3, Some(41.0)), (4, Some(40.0)), (5, Some(60.0))])
            .await
            .unwrap();
        assert_eq!(r.k, 3);
        assert_eq!(r.samples.len(), 4);
        assert_eq!(r.summary(), "3 (41 tok/s total; 1→18, 2→31, 3→41, 4→40)");
        // A marginal gain (< 10%) does not justify another agent.
        let r = probe_with(&[(1, Some(20.0)), (2, Some(21.0))]).await.unwrap();
        assert_eq!(r.k, 1);
        // Errors stop the walk and keep the best so far.
        let r = probe_with(&[(1, Some(10.0)), (2, Some(19.0)), (3, None)]).await.unwrap();
        assert_eq!(r.k, 2);
        // Nothing answered.
        assert!(probe_with(&[(1, None)]).await.is_none());
    }

    #[tokio::test]
    async fn a_model_that_thinks_unseen_first_is_measured_all_the_same() {
        // Nothing for a while, then the whole reply at once.
        let events = [
            r#"{"type":"message_start","message":{"id":"m","role":"assistant","content":[],"usage":{"input_tokens":5,"output_tokens":0}}}"#,
            r#"{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}"#,
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"one"}}"#,
            r#"{"type":"content_block_stop","index":0}"#,
            r#"{"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":192}}"#,
            r#"{"type":"message_stop"}"#,
        ];
        let burst: String = events.iter().map(|e| format!("event: {}\ndata: {e}\n\n", serde_json::from_str::<serde_json::Value>(e).unwrap()["type"].as_str().unwrap())).collect();
        let reply = crate::mock_server::Reply::Chunks { content_type: Some("text/event-stream".into()), pieces: vec![b": thinking\n\n".to_vec(), burst.into_bytes()], gap: Duration::from_millis(200) };
        let server = crate::mock_server::MockServer::start(vec![reply]).await;
        let config = ProviderConfig { base_url: server.url.clone(), model: "mock".into(), auth: Some("none".into()), ..Default::default() };
        let client = ProviderClient::new(config).unwrap();
        let speed = measure_streams(&client, "mock", 1).await.expect("measured");
        assert!(speed > 100.0 && speed < 1_000.0, "{speed}");
    }

    #[tokio::test]
    async fn probe_is_bounded() {
        let calls = Arc::new(AtomicUsize::new(0));
        let c = calls.clone();
        let r = run_probe(
            MAX_SLOTS,
            move |k| {
                c.fetch_add(1, Ordering::SeqCst);
                async move { Some(10.0 * 2f64.powi(k as i32)) }
            },
            |_| {},
        )
        .await
        .unwrap();
        assert_eq!(r.k, MAX_SLOTS);
        assert_eq!(calls.load(Ordering::SeqCst), 12);
        assert_eq!(r.samples.iter().map(|s| s.0).collect::<Vec<_>>(), [1, 2, 3, 4, 6, 8, 12, 16, 24, 32, 48, 64]);
    }

    #[test]
    fn a_hosted_service_gets_as_many_agents_as_it_answers() {
        let at = |in_use, queued| PoolStats { capacity: in_use, in_use, queued, returning: 0 };
        let long_ago = Some(EASED_FOR * 2);
        // Nobody waits: as it was. Somebody does: one more for each answer.
        assert_eq!(next_room(8, at(8, 0), false, None, true), 8);
        assert_eq!(next_room(8, at(8, 5), false, None, true), 9);
        assert_eq!((8..108).fold(8, |room, _| next_room(room, at(room, 900), false, None, true)), 108);
        // Too many: half, once for all that were under way, and no more for a while.
        assert_eq!(next_room(40, at(40, 9), true, None, true), 20);
        assert_eq!(next_room(20, at(30, 9), true, Some(Duration::from_secs(1)), true), 20);
        assert_eq!(next_room(20, at(20, 9), false, Some(Duration::from_secs(1)), true), 20);
        assert_eq!(next_room(20, at(20, 9), false, long_ago, true), 21);
        // One agent that meets a limit still leaves room for a helper.
        assert_eq!(next_room(8, at(1, 0), true, None, true), UNMEASURED);
        // The machine is full: not one more.
        assert_eq!(next_room(8, at(8, 5), false, None, false), 8);
    }

    /// Live check against a real server:
    /// `MECCHA_PROBE_CONFIG=~/.config/meccha/config.json cargo test live_probe -- --ignored --nocapture`
    #[tokio::test]
    #[ignore]
    async fn live_probe() {
        let path = std::env::var("MECCHA_PROBE_CONFIG").expect("MECCHA_PROBE_CONFIG");
        let app: crate::config::AppConfigFile =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        let config = app.provider.unwrap();
        let client = ProviderClient::new(config.clone()).unwrap();
        for k in 1..=4 {
            let started = Instant::now();
            let t = measure_streams(&client, &config.model, k).await;
            eprintln!("k={k}: {t:?} tok/s ({:.1}s)", started.elapsed().as_secs_f64());
        }
    }

    #[test]
    fn limits_parse_and_endpoints_classify() {
        assert_eq!(Limit::parse("auto"), Some(Limit::Auto));
        assert_eq!(Limit::parse(" 4 "), Some(Limit::Fixed(4)));
        assert_eq!(Limit::parse("500"), Some(Limit::Fixed(500)), "the person's number is taken as it is");
        assert_eq!(Limit::parse("0"), None);
        assert_eq!(Limit::parse("lots"), None);
        assert_eq!(Limit::from_value(&serde_json::json!(3)), Some(Limit::Fixed(3)));
        assert_eq!(Limit::from_value(&serde_json::json!("auto")), Some(Limit::Auto));
        assert!(is_local_endpoint("http://localhost:8080"));
        assert!(is_local_endpoint("http://127.0.0.1:11434/v1"));
        assert!(is_local_endpoint("http://192.168.1.20:8731"));
        assert!(is_local_endpoint("http://10.0.0.5"));
        assert!(is_local_endpoint("http://gpu-box:8000"));
        assert!(is_local_endpoint("http://llm.lan:8000"));
        assert!(is_local_endpoint("http://[::1]:8000"));
        assert!(!is_local_endpoint("https://api.anthropic.com"));
        assert!(!is_local_endpoint("https://api.openai.com/v1"));
        assert!(!is_local_endpoint("https://openrouter.ai/api/v1"));
    }

    #[tokio::test]
    async fn background_reports_are_routed_to_their_parent() {
        let bg = Arc::new(BackgroundAgents::default());
        bg.register("a", "p1", "first");
        bg.register("b", "p1", "second");
        bg.register("c", "p2", "other parent");
        assert_eq!(bg.running("p1").len(), 2);
        let waiter = {
            let bg = bg.clone();
            tokio::spawn(async move { bg.wait_any("p1").await })
        };
        tokio::time::sleep(Duration::from_millis(5)).await;
        assert!(!waiter.is_finished());
        bg.complete(AgentReport {
            id: "a".into(),
            parent: "p1".into(),
            description: "first".into(),
            status: "done".into(),
            text: "ok".into(),
        });
        tokio::time::timeout(Duration::from_secs(30), waiter).await.unwrap().unwrap();
        let reports = bg.take_reports("p1", None);
        assert_eq!(reports.len(), 1);
        assert!(reports[0].to_message_text().starts_with("<agent-report id=\"a\""));
        assert!(bg.take_reports("p1", None).is_empty());
        assert_eq!(bg.stop("b").as_deref(), Some("second"));
        // A stopped agent's late report is dropped.
        bg.complete(AgentReport {
            id: "b".into(),
            parent: "p1".into(),
            description: "second".into(),
            status: "done".into(),
            text: "late".into(),
        });
        assert!(bg.take_reports("p1", None).is_empty());
        assert_eq!(bg.stop_children("p2"), 1);
        assert!(bg.running("p2").is_empty());
    }
}
