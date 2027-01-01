//! The daemon process (`meccha daemon serve`, started by the watchdog): runs
//! missions, parks them on wake-up conditions, wakes them, supervises
//! crashes, enforces the provider circuit breaker and budgets, runs the
//! janitor and digest, and serves the control socket.
//!
//! Control protocol: newline-delimited JSON over the Unix socket
//! `daemon.sock`. One request per line, one response line each (except
//! `subscribe`, which streams):
//!
//! - `{"op":"ping"}` → `{"ok":true,"pid":…,"version":…}`
//! - `{"op":"status"}` → `{"ok":true,"missions":[…],"slots":…,"breakers":[…],"today":…}`
//! - `{"op":"submit","goal":…,"cwd":…,"model"?:…,"permission_mode"?:…,"ledger"?:bool}` → `{"ok":true,"mission":{…}}`
//! - `{"op":"steer","id":…,"text":…}` (mission id or any agent id) → `{"ok":true}`
//! - `{"op":"stop","id":…}` / `{"op":"resume","id":…}` → `{"ok":true}`
//! - `{"op":"subscribe"}` → `{"type":"records","records":[SubagentRecord…]}` whenever
//!   anything changes, and `{"type":"notify",…}` for each notification
//! - `{"op":"shutdown"}` → `{"ok":true}`, then the daemon exits 0

use super::budget::{self, DayLedger, Spend, Verdict};
use super::mission::{self, MissionRecord, MissionSpec, Status};
use super::supervisor::{self, Restart};
use super::wake::{self, Condition, Then, Wait};
use super::DaemonConfig;
use crate::agent::{create_main_agent, Agent, AgentEvent};
use crate::runtime::Runtime;
use crate::sessions::SessionStore;
use crate::tools::{AppState, SubagentEntry, SubagentRecord};
use anyhow::{anyhow, Result};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc::{unbounded_channel, UnboundedSender};

mod attend;

pub type RuntimeFuture = Pin<Box<dyn Future<Output = Result<Arc<Runtime>>> + Send>>;
/// Builds the runtime a mission's agent runs on (provider, context, tools,
/// permissions) for its working directory and pinned model.
pub type RuntimeFactory = Arc<dyn Fn(PathBuf, MissionRecord) -> RuntimeFuture + Send + Sync>;

/// Why an agent is being (re)started.
#[derive(Clone, Debug)]
pub enum Activation {
    Start,
    Wake(Vec<String>),
    Restart { cold: bool },
}

#[derive(Debug)]
enum Outcome {
    Park(Vec<Wait>, mission::ParkSnapshot),
    ProviderDown(String),
    Done(String),
    NeedsHuman(String),
    /// The turn ended with the goal open and nothing only the user can
    /// settle: it tries another way after a pause.
    Stalled(String),
    Crash(String),
    /// A budget ran out during the turn.
    OverBudget,
}

/// Failed activations in a row, with nothing answered, before the server
/// counts as one that is up but does not work: the pauses grow from there.
const MAX_OUTAGES: u32 = 12;

/// Stalls in a row before the user hears of it, and again every
/// [`TELL_EVERY`] after that. The mission goes on trying until it is done,
/// they stop it, or a budget is used up.
const TELL_AFTER_STALLS: u32 = 4;
const TELL_EVERY: u32 = 8;
/// The longest pause between two tries.
const MAX_STALL_PAUSE_SECS: u64 = 6 * 3600;

/// How long a mission pauses after its `n`th stall in a row with no new goal
/// proven: a minute, then four times as long each time, up to six hours. A
/// goal that cannot be met so costs a few turns a day.
fn stall_pause(base: u64, n: u32) -> u64 {
    base.saturating_mul(4u64.saturating_pow(n.saturating_sub(1).min(12))).min(MAX_STALL_PAUSE_SECS)
}

/// What only the user can settle in this ledger: decisions that cannot be
/// undone and actions held for their permission.
fn only_theirs(ledger: &crate::harness::Mission) -> Vec<String> {
    let asked = ledger.ext.questions.iter().filter(|q| q.status == "awaiting_human").map(|q| format!("{} {}", q.id, q.question));
    asked.chain(ledger.ext.pending_held().into_iter().map(|h| format!("{} {}", h.id, h.summary))).collect()
}

/// A turn that ended with the goal still open. The user is needed only when
/// what is left is theirs to settle: the ledger says everything waits on it,
/// or another try with it pending got no further.
fn open_ended(record: &MissionRecord, ledger: Option<&crate::harness::Mission>, why: String) -> Outcome {
    let Some(ledger) = ledger else { return Outcome::Stalled(why) };
    // Ended by their word, by its own budget or by an audit that found the
    // goal cannot be met as it stands: only they can change that.
    if matches!(ledger.status.as_str(), "stopped" | "paused" | "impossible") {
        let said = ledger.outcome.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("").to_string();
        return Outcome::NeedsHuman(if ledger.status == "impossible" { format!("the audit found the goal cannot be met as it stands: {said}") } else { why });
    }
    let theirs = only_theirs(ledger);
    let no_further = record.stalls > 0 && ledger.done_criteria() <= record.proven;
    if !theirs.is_empty() && (no_further || crate::mission::blocked_on_human(ledger)) {
        return Outcome::NeedsHuman(format!("only you can settle what is left: {}", theirs.join("; ")));
    }
    // It was sent on once and still says it needs this from them.
    let needs = crate::attention::in_the_way(ledger);
    if !needs.is_empty() && no_further {
        return Outcome::NeedsHuman(format!("it cannot go on without this: {needs}"));
    }
    Outcome::Stalled(why)
}

struct Live {
    abort: tokio::task::AbortHandle,
    state: Mutex<Option<Arc<AppState>>>,
    session_id: Mutex<Option<String>>,
    /// What the running turn has spent so far.
    spent: Mutex<Option<Arc<dyn Fn() -> Spend + Send + Sync>>>,
    root: Arc<Mutex<SubagentRecord>>,
}

pub struct Daemon {
    pub state_dir: PathBuf,
    pub config: DaemonConfig,
    factory: RuntimeFactory,
    pool: Arc<crate::swarm::Pool>,
    missions: Mutex<BTreeMap<String, MissionRecord>>,
    live: Mutex<HashMap<String, Arc<Live>>>,
    day: Mutex<DayLedger>,
    version: AtomicU64,
    subscribers: Mutex<Vec<UnboundedSender<String>>>,
    shutdown: tokio::sync::Notify,
    last_janitor: Mutex<String>,
    /// When doubtful memory was last looked for, and the pass in progress.
    last_memory_look: Mutex<Option<Instant>>,
    memory_pass: tokio::sync::Mutex<()>,
    /// When each mission's current turn began: its spend is only added once
    /// the turn ends, so status adds the turn in progress to show live time.
    turn_started: Mutex<HashMap<String, Instant>>,
    pub started_at: String,
}

fn root_record(record: &MissionRecord) -> SubagentRecord {
    SubagentRecord {
        id: record.id.clone(),
        agent_type: "mission".to_string(),
        description: record.goal.lines().next().unwrap_or("").to_string(),
        model: record.model.clone(),
        parent_id: String::new(),
        status: match record.status {
            Status::Running | Status::Queued => "running",
            Status::Parked => "parked",
            Status::Done => "done",
            Status::Stopped => "stopped",
            Status::NeedsHuman => "needs you",
        }
        .to_string(),
        started_at: record.created_at.clone(),
        duration_ms: record.spend.wall_ms,
        turns: 0,
        tool_calls: 0,
        thinking: String::new(),
        report: record.last_result.clone(),
        entries: Vec::new(),
        prompt: record.goal.clone(),
        session_dir: record.session_dir.as_ref().map(|d| d.display().to_string()).unwrap_or_default(),
        called: String::new(),
    }
}

/// Keep a mission root's record current from its event stream (the same
/// events a local turn renders), so attached sessions show it like any
/// other agent.
fn apply_event(record: &mut SubagentRecord, event: &AgentEvent) {
    match event {
        AgentEvent::TextDelta(text) => match record.entries.last_mut() {
            Some(last) if last.kind == "text" => last.text.push_str(text),
            _ => record.entries.push(SubagentEntry::new("text", None, text.clone(), false)),
        },
        AgentEvent::ToolStart { name, input, .. } => {
            let mut entry = SubagentEntry::new("tool", Some(name.clone()), crate::render::activity_target(name, input), false);
            entry.input = Some(input.clone());
            record.entries.push(entry);
            record.tool_calls += 1;
        }
        AgentEvent::ToolResult { name, output, is_error, .. } => {
            let text: String = output.chars().take(20_000).collect();
            record.entries.push(SubagentEntry::new("tool_result", Some(name.clone()), text, *is_error));
        }
        AgentEvent::Notice(text) => record.entries.push(SubagentEntry::new("notice", None, text.clone(), false)),
        AgentEvent::AssistantMeta { model, .. } => {
            record.model = model.clone();
            record.turns += 1;
        }
        _ => {}
    }
    const MAX_ENTRIES: usize = 400;
    if record.entries.len() > MAX_ENTRIES {
        let drop = record.entries.len() - MAX_ENTRIES;
        record.entries.drain(..drop);
    }
}

fn agent_spend(state: &crate::tools::AppState, pricing: Option<&crate::config::ProviderPricing>, tokens_before: u64, wall: Duration) -> Spend {
    let usage = state.total_usage();
    let usd = pricing.filter(|p| p.configured()).map(|p| usage.cost_usd(p)).unwrap_or(0.0);
    Spend { tokens: usage.total().saturating_sub(tokens_before), wall_ms: wall.as_millis() as u64, usd }
}

/// The first thing an audit that did not pass says is missing.
fn first_gap(report: &str) -> Option<String> {
    let after = &report[report.to_ascii_uppercase().find("AUDIT:")?..];
    if crate::harness::parse_audit_verdict(after) != crate::harness::AuditVerdict::NotMet {
        return None;
    }
    let gap = after.lines().skip(1).map(str::trim).find(|l| l.starts_with(['-', '*', '•']) || l.starts_with(|c: char| c.is_ascii_digit()))?;
    Some(crate::tools::truncate_text(gap.trim_start_matches(|c: char| !c.is_alphabetic() && c != '`'), 200))
}

impl Daemon {
    pub fn new(state_dir: PathBuf, config: DaemonConfig, factory: RuntimeFactory, pool: Arc<crate::swarm::Pool>) -> Arc<Self> {
        let missions: BTreeMap<String, MissionRecord> =
            mission::load_all(&state_dir).into_iter().map(|m| (m.id.clone(), m)).collect();
        let day = DayLedger::load(&state_dir, chrono::Local::now());
        Arc::new(Self {
            state_dir,
            config,
            factory,
            pool,
            missions: Mutex::new(missions),
            live: Mutex::new(HashMap::new()),
            turn_started: Mutex::new(HashMap::new()),
            last_memory_look: Mutex::new(None),
            memory_pass: tokio::sync::Mutex::new(()),
            day: Mutex::new(day),
            version: AtomicU64::new(1),
            subscribers: Mutex::new(Vec::new()),
            shutdown: tokio::sync::Notify::new(),
            last_janitor: Mutex::new(String::new()),
            started_at: super::now_iso(),
        })
    }

    fn bump(&self) {
        self.version.fetch_add(1, Ordering::SeqCst);
    }

    pub fn mission(&self, id: &str) -> Option<MissionRecord> {
        self.missions.lock().unwrap().get(id).cloned()
    }

    pub fn missions(&self) -> Vec<MissionRecord> {
        self.missions.lock().unwrap().values().cloned().collect()
    }

    /// Agents held in memory right now (parked missions hold none).
    pub fn live_agents(&self) -> usize {
        self.live.lock().unwrap().len()
    }

    fn update(&self, id: &str, f: impl FnOnce(&mut MissionRecord)) -> Option<MissionRecord> {
        let mut guard = self.missions.lock().unwrap();
        let record = guard.get_mut(id)?;
        f(record);
        let _ = mission::save(&self.state_dir, record);
        let copy = record.clone();
        drop(guard);
        self.bump();
        Some(copy)
    }

    /// Submit a mission (API for `meccha mission` and `/mission`). It starts
    /// at once unless a budget says otherwise.
    pub fn submit(self: &Arc<Self>, spec: MissionSpec) -> Result<MissionRecord> {
        self.submit_as(spec, false)
    }

    /// [`Daemon::submit`]; `by_user` once the request is known to be the
    /// user's own (`daemon_guard::check_submit`), so what it chose is theirs.
    pub fn submit_as(self: &Arc<Self>, spec: MissionSpec, by_user: bool) -> Result<MissionRecord> {
        if spec.goal.trim().is_empty() {
            return Err(anyhow!("a mission needs a goal"));
        }
        if !spec.cwd.is_dir() {
            return Err(anyhow!("{} is not a directory", spec.cwd.display()));
        }
        let mut record = MissionRecord::new(&spec);
        if by_user {
            let bypass = spec.permission_mode == Some(crate::config::PermissionMode::BypassPermissions);
            crate::mission::chosen::seal(&mut record, &self.state_dir, bypass, spec.allow_commands, spec.full_autonomy == Some(true));
        }
        record.event("submitted", record.goal.clone());
        mission::save(&self.state_dir, &record)?;
        self.missions.lock().unwrap().insert(record.id.clone(), record.clone());
        self.bump();
        self.activate(&record.id, Activation::Start);
        Ok(record)
    }

    /// After the daemon itself restarted: missions that were running when
    /// it died crashed with it; missions stopped by a clean shutdown resume.
    pub fn recover_after_restart(self: &Arc<Self>) {
        let ids: Vec<(String, Status)> = self.missions().into_iter().map(|m| (m.id, m.status)).collect();
        for (id, status) in ids {
            match status {
                Status::Running => self.handle_crash(&id, "the daemon stopped while it was running".to_string()),
                Status::Queued => {
                    let resumed = self.mission(&id).map(|m| m.session_id.is_some()).unwrap_or(false);
                    self.activate(&id, if resumed { Activation::Restart { cold: false } } else { Activation::Start });
                }
                _ => {}
            }
        }
    }

    /// Start (or restart, or wake) a mission's agent unless one is live.
    pub fn activate(self: &Arc<Self>, id: &str, activation: Activation) {
        if self.live.lock().unwrap().contains_key(id) {
            return;
        }
        let Some(record) = self.mission(id) else { return };
        if record.status.is_finished() {
            return;
        }
        // What confused its last session stays behind, whatever wakes it.
        let activation = match activation {
            Activation::Wake(_) if record.cold_restart => Activation::Restart { cold: true },
            other => other,
        };
        // Over a budget: sleep until it resets instead of starting.
        if let Some(parked) = self.budget_gate(&record) {
            self.update(id, |r| *r = parked);
            return;
        }
        let root = Arc::new(Mutex::new({
            let mut r = root_record(&record);
            r.status = "running".into();
            r
        }));
        let me = self.clone();
        let id_owned = id.to_string();
        let inner_root = root.clone();
        let inner = tokio::spawn({
            let me = me.clone();
            let id = id_owned.clone();
            let activation = activation.clone();
            async move { me.run_activation(id, activation, inner_root).await }
        });
        let live = Arc::new(Live {
            abort: inner.abort_handle(),
            state: Mutex::new(None),
            session_id: Mutex::new(None),
            spent: Mutex::new(None),
            root,
        });
        self.live.lock().unwrap().insert(id.to_string(), live);
        self.update(id, |r| {
            r.waits.clear();
            r.attention = None;
            r.set_status(Status::Running, match &activation {
                Activation::Start => "",
                Activation::Wake(_) => "woken",
                Activation::Restart { cold: false } => "restarted from its journal",
                Activation::Restart { cold: true } => "restarted from its brief",
            });
            if let Activation::Wake(fired) = &activation {
                r.event("wake", fired.join("; "));
            }
        });
        tokio::spawn(async move {
            let outcome = match inner.await {
                Ok(outcome) => Some(outcome),
                Err(err) if err.is_panic() => Some(Outcome::Crash("the agent panicked".to_string())),
                Err(_) => None, // stopped
            };
            me.live.lock().unwrap().remove(&id_owned);
            match outcome {
                Some(outcome) => me.finish(&id_owned, outcome),
                None => {
                    me.bump();
                }
            }
        });
    }

    /// The budgets' word on `record`, with `more` spent since it was saved.
    fn verdict(&self, record: &MissionRecord, more: &Spend) -> Verdict {
        let now = chrono::Local::now();
        let mut day = self.day.lock().unwrap().clone();
        day.roll(now);
        day.add(&record.id, more);
        let mut spend = record.spend.clone();
        spend.add(more);
        budget::verdict(&self.config.budget, &spend, &day.mission(&record.id), &day, now)
    }

    fn add_spend(&self, id: &str, spend: &Spend) {
        {
            let mut day = self.day.lock().unwrap();
            day.roll(chrono::Local::now());
            day.add(id, spend);
            day.save(&self.state_dir);
        }
        self.update(id, |r| r.spend.add(spend));
    }

    /// Stop mission `id`'s agent now (a pause, a cancel, a shutdown); what
    /// its turn spent so far still counts.
    fn abort_live(&self, id: &str) {
        let Some(live) = self.live.lock().unwrap().remove(id) else { return };
        let spent = live.spent.lock().unwrap().take();
        live.abort.abort();
        if let Some(spent) = spent {
            self.add_spend(id, &spent());
        }
    }

    fn budget_gate(&self, record: &MissionRecord) -> Option<MissionRecord> {
        match self.verdict(record, &Spend::default()) {
            Verdict::Within => None,
            Verdict::ParkUntil { at, scope, detail } => {
                let mut r = record.clone();
                let already = r.waits.iter().any(|w| matches!(w.condition, Condition::BudgetReset { .. }));
                if !already {
                    r.waits.push(Wait {
                        id: "budget".into(),
                        condition: Condition::BudgetReset { at: at.with_timezone(&chrono::Utc).to_rfc3339(), scope: scope.to_string() },
                        reason: detail.clone(),
                        then: Then::Park,
                        registered_at: super::now_iso(),
                        last_checked: 0,
                    });
                    super::notify::notify(
                        super::notify::Kind::Escalation,
                        "Meccha mission paused for budget",
                        &format!("{}: the {scope} budget is used ({detail}); it sleeps until {}", r.goal, at.format("%H:%M")),
                    );
                }
                r.set_status(Status::Parked, &format!("{scope} budget used ({detail})"));
                Some(r)
            }
            Verdict::Exhausted { detail } => {
                let mut r = record.clone();
                if r.status != Status::NeedsHuman {
                    super::notify::notify(
                        super::notify::Kind::Escalation,
                        "Meccha mission budget used up",
                        &format!("{}: {detail}. Raise daemon.budget.mission and resume it.", r.goal),
                    );
                }
                r.attention = Some(format!("the mission budget is used up ({detail}); raise `daemon.budget.mission` and resume it"));
                r.set_status(Status::NeedsHuman, "mission budget used up");
                Some(r)
            }
        }
    }

    async fn build_agent(&self, record: &MissionRecord, runtime: Arc<Runtime>, fresh: bool) -> Result<(Agent, Vec<String>)> {
        let prompter: Arc<dyn crate::ui::Prompter> = Arc::new(crate::ui::DenyPrompter);
        if fresh {
            let title = record.goal.lines().next().unwrap_or("mission").chars().take(80).collect::<String>();
            let store = SessionStore::create(&record.cwd, &runtime.model, None, Some(title), None)?;
            let mut agent = create_main_agent(runtime, Some(store), Vec::new(), prompter, None, None, Vec::new(), true)?;
            *agent.state.daemon.mission_id.lock().unwrap() = Some(record.id.clone());
            // What the person wants kept to goes over to the new session.
            agent.state.rules.open(&agent.session_dir);
            if let Some(old) = record.session_dir.as_deref() {
                agent.state.rules.carry_from(old);
            }
            if record.ledger {
                agent.set_mission_goal(&record.goal)?;
                self.carry_grants(record, &agent);
            }
            return Ok((agent, Vec::new()));
        }
        let sid = record.session_id.clone().ok_or_else(|| anyhow!("mission has no session"))?;
        let (mut store, messages) = SessionStore::open(&record.cwd, &sid)?;
        // The journal gives the precise note; the generic one is not needed.
        store.resumed_mid_turn = false;
        let mut agent = create_main_agent(runtime, Some(store), messages, prompter, None, None, Vec::new(), true)?;
        *agent.state.daemon.mission_id.lock().unwrap() = Some(record.id.clone());
        super::jobs::restore_background(&agent.state, &agent.session_dir);
        let mut messages = std::mem::take(&mut agent.messages);
        let recovered = super::journal::recover(&agent.tool_context(), &mut messages).await;
        agent.messages = messages;
        if !recovered.is_empty() {
            if let Some(session) = agent.session.as_mut() {
                let _ = session.save_snapshot(&agent.messages);
            }
        }
        Ok((agent, recovered))
    }

    /// What the user allowed the mission, in its new session's ledger: their
    /// answer at the start, and what they allowed a session it replaces.
    fn carry_grants(&self, record: &MissionRecord, agent: &Agent) {
        use crate::mission::grants::{allow, carried, Allowed};
        let mut allowed: Vec<Allowed> = Vec::new();
        if crate::mission::chosen::commands(record, &self.state_dir) {
            allowed.push(Allowed::Commands);
        }
        if let Some((dir, old)) = record.session_dir.as_deref().and_then(|dir| Some((dir, crate::harness::SessionState::load(dir).mission?))) {
            allowed.extend(carried(&old, dir));
        }
        if let Some(mission) = agent.state.mission.lock().unwrap().as_mut() {
            for what in allowed {
                allow(mission, &agent.session_dir, what);
            }
        }
        let _ = agent.persist_harness_state();
    }

    async fn run_activation(self: Arc<Self>, id: String, activation: Activation, root: Arc<Mutex<SubagentRecord>>) -> Outcome {
        let Some(mut record) = self.mission(&id) else { return Outcome::NeedsHuman("the mission record is gone".into()) };
        // The person may be at work in the mission's session: they go first,
        // and the mission goes on with what was said there.
        let working = match record.session_dir.as_deref().filter(|_| record.session_id.is_some() && !record.cold_restart) {
            Some(dir) => Some(crate::sessions::held::when_free(&dir.with_extension("jsonl")).await),
            None => None,
        };
        if working.is_some() {
            record = self.mission(&id).unwrap_or(record);
        }
        let runtime = match (self.factory)(record.cwd.clone(), record.clone()).await {
            Ok(r) => r,
            Err(err) => return Outcome::Crash(format!("could not set up the agent: {err:#}")),
        };
        let fresh = record.session_id.is_none() || record.cold_restart;
        let (mut agent, recovered) = match self.build_agent(&record, runtime.clone(), fresh).await {
            Ok(built) => built,
            Err(err) => return Outcome::Crash(format!("could not load the mission's session: {err:#}")),
        };
        agent.slot = Some(crate::swarm::AgentSlot::new(self.pool.clone(), crate::swarm::Notifier::default()));
        // The model is pinned between shifts; a wake-up is a shift, so the
        // configured model is picked up then (and the swap recorded).
        let pinned = record.model.clone();
        let mut swap: Option<(String, String)> = None;
        if !pinned.is_empty() {
            match &activation {
                Activation::Wake(_) if pinned != runtime.model => swap = Some((pinned.clone(), runtime.model.clone())),
                _ => agent.model = pinned.clone(),
            }
        }
        let model_now = agent.model.clone();
        let session_id = agent.session_id.clone();
        if let Some(live) = self.live.lock().unwrap().get(&id) {
            *live.state.lock().unwrap() = Some(agent.state.clone());
            *live.session_id.lock().unwrap() = Some(session_id.clone());
        }
        let steers = self
            .update(&id, |r| {
                r.session_id = Some(session_id.clone());
                r.session_dir = Some(agent.session_dir.clone());
                r.model = model_now.clone();
                r.cold_restart = false;
                if let Some((from, to)) = &swap {
                    r.event("model", format!("{from} → {to} at a wake-up"));
                }
                if fresh && !matches!(activation, Activation::Start) {
                    r.event("restart", "fresh session from the brief");
                }
            })
            .map(|r| r.pending_steers.clone())
            .unwrap_or_default();
        self.update(&id, |r| r.pending_steers.clear());
        *agent.state.daemon.pace.lock().unwrap() = self.pace(&id);
        // Its own name on the project's Talk, before anything is said: what
        // the user answers this mission reaches no other.
        let store = crate::talk::store_for(&record.cwd);
        let name = crate::talk::keep_steward(&store, &session_id, record.talk_name.as_deref());
        self.update(&id, |r| r.talk_name = Some(name));
        // What of the prompt below is the person's.
        agent.typed = Some(match &activation {
            Activation::Wake(_) => steers.iter().map(|s| crate::mission::answered_need(s).unwrap_or(s)).collect::<Vec<_>>().join("\n\n"),
            Activation::Start | Activation::Restart { .. } if fresh => record.goal.clone(),
            Activation::Restart { cold: true } => record.goal.clone(),
            _ => String::new(),
        });
        let mut prompt = match &activation {
            Activation::Start if fresh => mission::start_prompt(&record.goal),
            Activation::Start => mission::restart_prompt(&record.goal, false, &recovered),
            Activation::Restart { cold } if fresh || *cold => mission::restart_prompt(&record.goal, true, &recovered),
            Activation::Restart { .. } => mission::restart_prompt(&record.goal, false, &recovered),
            Activation::Wake(fired) => {
                let delta = mission::wake_delta(fired, record.parked.as_ref(), &record.cwd, Some(&agent.session_dir), &model_now, &steers);
                super::shift_on_wake(&mut agent, delta)
            }
        };
        let (tx, mut rx) = unbounded_channel::<AgentEvent>();
        let forward = {
            let me = self.clone();
            let root = root.clone();
            tokio::spawn(async move {
                while let Some(event) = rx.recv().await {
                    apply_event(&mut root.lock().unwrap(), &event);
                    me.bump();
                }
            })
        };
        let tokens_before = agent.state.total_usage().total();
        let started = Instant::now();
        self.turn_started.lock().unwrap().insert(id.clone(), started);
        let spent: Arc<dyn Fn() -> Spend + Send + Sync> = {
            // (Weak: the agent's state holds the budget check below.)
            let state = Arc::downgrade(&agent.state);
            let pricing = agent.runtime.provider.config.pricing.clone();
            Arc::new(move || state.upgrade().map(|s| agent_spend(&s, pricing.as_ref(), tokens_before, started.elapsed())).unwrap_or_default())
        };
        if let Some(live) = self.live.lock().unwrap().get(&id) {
            *live.spent.lock().unwrap() = Some(spent.clone());
        }
        *agent.state.daemon.spent.lock().unwrap() = Some({
            let (me, id, spent) = (Arc::downgrade(&self), id.clone(), spent.clone());
            Box::new(move || {
                let Some(me) = me.upgrade() else { return false };
                let Some(record) = me.mission(&id) else { return false };
                !matches!(me.verdict(&record, &spent()), Verdict::Within)
            })
        });
        if let Some(more) = self.another_way(&record, &agent).await {
            prompt.push_str(&format!("\n\n{more}"));
        }
        let result = agent.run_turn(&prompt, &Some(tx)).await;
        self.turn_started.lock().unwrap().remove(&id);
        let _ = forward.await;
        // The whole conversation, for attached views of the mission while
        // it is not running (the same file finished subagents leave).
        if let Ok(text) = serde_json::to_string(&agent.messages) {
            let _ = super::write_durable(&agent.session_dir.join("messages.json"), text.as_bytes());
        }
        let over_budget = agent.state.daemon.over_budget();
        let spend = spent();
        if let Some(live) = self.live.lock().unwrap().get(&id) {
            *live.spent.lock().unwrap() = None;
        }
        self.add_spend(&id, &spend);
        self.update(&id, |r| {
            if spend.tokens > 0 {
                r.outages = 0;
            }
            r.last_result = result.result.chars().take(4000).collect();
        });
        let waits = agent.state.daemon.take_waits();
        if !waits.is_empty() {
            let snap = mission::snapshot(&record.cwd, Some(&agent.session_dir), &agent.model);
            return Outcome::Park(waits, snap);
        }
        let base_url = agent.runtime.provider.config.base_url.clone();
        if result.is_error && super::breaker::trip(&base_url) {
            // Up when asked, down for every request: waiting will not help.
            let outages = self.update(&id, |r| r.outages += 1).map(|r| r.outages).unwrap_or(0);
            if outages > MAX_OUTAGES {
                return Outcome::Stalled(format!("the model server failed {outages} times in a row: {}", result.result.lines().next().unwrap_or("no answer")));
            }
            return Outcome::ProviderDown(base_url);
        }
        let ledger = agent.harness_state().mission;
        match result.subtype.as_str() {
            "success" => {
                let done = !record.ledger || ledger.as_ref().is_some_and(|m| m.status == "done");
                if done {
                    Outcome::Done(result.result)
                } else if over_budget {
                    Outcome::OverBudget
                } else if let Some(gap) = first_gap(&result.result) {
                    open_ended(&record, ledger.as_ref(), format!("the audit still finds something missing: {gap}"))
                } else {
                    // What it said last is why, in its own words.
                    let said = result.result.lines().map(str::trim).find(|l| !l.is_empty()).map(|l| crate::tools::truncate_text(l, 160));
                    open_ended(&record, ledger.as_ref(), said.map_or("it stopped before finishing".to_string(), |s| format!("it stopped before finishing and said: {s}")))
                }
            }
            "error_during_execution" => Outcome::Crash(result.result),
            // The turn ended, not the work.
            "error_max_turns" | "error_empty_response" | "error_invalid_output" if !over_budget => {
                open_ended(&record, ledger.as_ref(), result.result.lines().next().unwrap_or("the turn ended").to_string())
            }
            _ if over_budget => Outcome::OverBudget,
            _ => Outcome::NeedsHuman(result.result.lines().next().unwrap_or("stopped").to_string()),
        }
    }

    /// What a mission that stalled is told as it starts again: how the last
    /// try ended, not to repeat it, and from the second stall on what
    /// independent advisers would try instead.
    async fn another_way(&self, record: &MissionRecord, agent: &Agent) -> Option<String> {
        if record.stalls == 0 {
            return None;
        }
        // It called itself blocked with nothing only the user can settle.
        if let Some(m) = agent.state.mission.lock().unwrap().as_mut().filter(|m| m.status == "blocked" && only_theirs(m).is_empty()) {
            m.status = "active".into();
            m.touch();
        }
        let why = record.stalled_on.as_str();
        if record.outages > 0 {
            return Some(format!("<stalled>\nThe last try ended because {why}. Go on from the ledger.\n</stalled>"));
        }
        let open = agent.harness_state().open_work_lines();
        let mut out = format!("<stalled>\nThis mission stopped short of its goal {} in a row, the last time because {why}. Do not repeat what was tried: read the ledger and the workspace, find out what really stands in the way, and take another way.\n", if record.stalls == 1 { "once".to_string() } else { format!("{} times", record.stalls) });
        if record.stalls > 1 {
            let ways = crate::mission::collective::other_ways(&agent.tool_context(), &record.goal, &open, why).await;
            if !ways.is_empty() {
                out.push_str(&format!("Advisers who looked at it on their own, none seeing the others' answers, would try this. Weigh it against what you see:\n{}\n", ways.join("\n")));
            }
        }
        out.push_str("If something left truly takes the user (permission, credentials, money, a decision that cannot be undone), ask exactly that with AskUserQuestion, impact critical, reversible false, naming the criteria it blocks. Nothing else waits for them.\n</stalled>");
        Some(out)
    }

    fn pace(&self, id: &str) -> Option<String> {
        let record = self.mission(id)?;
        let day = self.day.lock().unwrap().clone();
        budget::pace_text(&self.config.budget, &record.spend, record.created(), &day.mission(id), &day, chrono::Local::now())
    }

    fn handle_crash(self: &Arc<Self>, id: &str, error: String) {
        let now = super::now_secs();
        let window = self.config.crash_window_secs;
        let Some(record) = self.update(id, |r| {
            r.crashes.push(now);
            supervisor::prune(&mut r.crashes, now, window);
            r.event("crash", error.clone());
        }) else {
            return;
        };
        match supervisor::decide(&record.crashes, now, window) {
            Restart::Warm => {
                self.update(id, |r| {
                    r.restarts += 1;
                    r.status = Status::Queued;
                });
                self.activate(id, Activation::Restart { cold: false });
            }
            Restart::Cold => {
                self.update(id, |r| {
                    r.restarts += 1;
                    r.cold_restart = true;
                    r.status = Status::Queued;
                });
                self.activate(id, Activation::Restart { cold: true });
            }
            Restart::Escalate => {
                let why = format!(
                    "it crashed {} times within {}; last error: {}",
                    record.crashes.len(),
                    crate::theme::format_duration(window * 1000),
                    error.lines().next().unwrap_or("")
                );
                // Often the machine's trouble of the hour (a full disk, no
                // memory, an update): it passes, so the mission waits it out.
                if record.stalls == 0 {
                    super::notify::notify(
                        super::notify::Kind::Warning,
                        "A Meccha mission keeps crashing",
                        &format!("{}: {why}. It starts again from its brief after a pause, less and less often, until you stop it.", record.goal),
                    );
                }
                self.update(id, |r| {
                    r.restarts += 1;
                    r.cold_restart = true;
                });
                self.finish(id, Outcome::Stalled(why));
            }
        }
    }

    fn finish(self: &Arc<Self>, id: &str, outcome: Outcome) {
        match outcome {
            Outcome::Park(waits, snap) => {
                let what: Vec<String> = waits.iter().map(|w| w.condition.describe()).collect();
                self.update(id, |r| {
                    r.waits = waits;
                    r.parked = Some(snap);
                    r.set_status(Status::Parked, &what.join("; "));
                });
            }
            Outcome::ProviderDown(base_url) => {
                self.update(id, |r| {
                    r.waits = vec![Wait {
                        id: "provider".into(),
                        condition: Condition::Provider { base_url: base_url.clone() },
                        reason: "the provider is down".into(),
                        then: Then::Park,
                        registered_at: super::now_iso(),
                        last_checked: 0,
                    }];
                    r.parked = Some(mission::snapshot(&r.cwd, r.session_dir.as_deref(), &r.model));
                    r.set_status(Status::Parked, "the model provider is down; waiting for it to answer again");
                });
            }
            Outcome::Done(text) => {
                if let Some(r) = self.update(id, |r| {
                    r.last_result = text.chars().take(4000).collect();
                    r.set_status(Status::Done, "");
                }) {
                    super::notify::notify(super::notify::Kind::MissionDone, "Meccha mission done", &r.goal);
                }
            }
            Outcome::NeedsHuman(why) => {
                if let Some(r) = self.update(id, |r| {
                    r.attention = Some(why.clone());
                    r.set_status(Status::NeedsHuman, &why);
                }) {
                    super::notify::notify(super::notify::Kind::Escalation, "Meccha mission needs you", &format!("{}: {why}", r.goal));
                }
            }
            Outcome::Stalled(why) => {
                let proven = self.mission(id).and_then(|r| self.ledger(&r)).map_or(0, |m| m.done_criteria());
                let base = self.config.stall_pause_secs;
                let stalled = self.update(id, |r| {
                    r.stalls = if proven > r.proven { 1 } else { r.stalls + 1 };
                    r.proven = r.proven.max(proven);
                    r.stalled_on = why.clone();
                    let secs = stall_pause(base, r.stalls);
                    let at = (chrono::Utc::now() + chrono::Duration::seconds(secs as i64)).to_rfc3339();
                    r.waits = vec![Wait {
                        id: "another-try".into(),
                        condition: Condition::Time { at, boot: wake::BootDeadline::after(secs) },
                        reason: why.clone(),
                        then: Then::Park,
                        registered_at: super::now_iso(),
                        last_checked: 0,
                    }];
                    r.parked = Some(mission::snapshot(&r.cwd, r.session_dir.as_deref(), &r.model));
                    r.set_status(Status::Parked, &format!("{why} · tries another way in {}", crate::mission::short_duration(secs as i64)));
                });
                if let Some(r) = stalled.filter(|r| r.stalls % TELL_EVERY == TELL_AFTER_STALLS) {
                    super::notify::notify(
                        super::notify::Kind::Warning,
                        "A Meccha mission is not getting further",
                        &format!("{}: {why}. It keeps trying other ways, less and less often, until you stop it; a word from you may help.", r.goal),
                    );
                }
            }
            Outcome::OverBudget => {
                if let Some(parked) = self.mission(id).and_then(|r| self.budget_gate(&r)) {
                    self.update(id, |r| *r = parked);
                }
            }
            Outcome::Crash(error) => self.handle_crash(id, error),
        }
    }

    /// One pass over parked missions: wake those whose condition holds.
    pub async fn tick(self: &Arc<Self>) {
        let parked: Vec<MissionRecord> = self
            .missions()
            .into_iter()
            .filter(|m| matches!(m.status, Status::Parked | Status::Queued))
            .filter(|m| !self.live.lock().unwrap().contains_key(&m.id))
            .collect();
        for record in parked {
            if record.status == Status::Queued {
                let resumed = record.session_id.is_some();
                self.activate(&record.id, if resumed { Activation::Restart { cold: record.cold_restart } } else { Activation::Start });
                continue;
            }
            for wait in &record.waits {
                if let Condition::Provider { base_url } = &wait.condition {
                    super::breaker::probe_if_due(base_url).await;
                }
            }
            let now = chrono::Utc::now();
            let session_dir = record.session_dir.clone().unwrap_or_else(|| self.state_dir.clone());
            let cwd = record.cwd.clone();
            let mut waits = record.waits.clone();
            let steward = record.steward().to_string();
            let checked = tokio::task::spawn_blocking(move || {
                let env = wake::CheckEnv { session_dir: &session_dir, cwd: &cwd, now };
                let mut fired = Vec::new();
                for wait in waits.iter_mut() {
                    if wake::due(wait, now.timestamp()) {
                        if let Some(what) = wake::check(wait, &env) {
                            fired.push(what);
                        }
                    }
                }
                // A mention of the parked mission's steward (or of an agent
                // only it can start) wakes it, with every waiting item.
                let talk = crate::talk::store_for(&cwd);
                if talk.exists() && (talk.wants_run(&steward) || !crate::talk::deliver::wanted(&talk).is_empty()) {
                    fired.push("Someone addressed this mission on Talk".to_string());
                } else if talk.exists() {
                    // A press on one of this mission's held actions or
                    // decisions (another mission's presses are its own).
                    let ours = crate::harness::SessionState::load(&session_dir).mission.map(|m| {
                        crate::talk::unresolved_presses(&talk).iter().any(|(msg, _)| match &msg.data {
                            Some(crate::talk::Data::Held { action }) => m.ext.held.iter().any(|h| h.id == action.id && h.status == "pending"),
                            Some(crate::talk::Data::Decision { record }) => m.ext.decisions.iter().any(|d| d.id == record.id && d.overruled.is_empty() && !d.seen),
                            _ => false,
                        })
                    });
                    if ours == Some(true) {
                        fired.push("You approved, denied or overruled something on Talk".to_string());
                    }
                }
                (fired, waits)
            })
            .await;
            let Ok((fired, waits)) = checked else { continue };
            if fired.is_empty() {
                // Keep command baselines and poll times.
                let id = record.id.clone();
                let mut guard = self.missions.lock().unwrap();
                if let Some(r) = guard.get_mut(&id) {
                    r.waits = waits;
                }
                continue;
            }
            self.activate(&record.id, Activation::Wake(fired));
        }
        self.housekeeping();
        self.practice_when_idle();
        self.verify_memory_when_idle();
    }

    /// Look for memory notes in doubt, at most every ten minutes.
    fn verify_memory_when_idle(self: &Arc<Self>) {
        {
            let mut last = self.last_memory_look.lock().unwrap();
            if last.is_some_and(|t| t.elapsed() < Duration::from_secs(600)) {
                return;
            }
            *last = Some(Instant::now());
        }
        let daemon = self.clone();
        tokio::spawn(async move {
            daemon.verify_memory(&|| crate::sessions::active_within(Duration::from_secs(600))).await;
        });
    }

    /// Nobody needs the model: no mission live or about to start, no one at
    /// an attached session, no session in use, and budget left today.
    fn quiet(&self, in_use: &(dyn Fn() -> bool + Sync)) -> bool {
        self.live.lock().unwrap().is_empty()
            && !self.missions.lock().unwrap().values().any(|m| matches!(m.status, Status::Queued | Status::Running))
            && budget::over(&self.config.budget.day, &self.day.lock().unwrap().total).is_none()
            && crate::presence::remote() != Some(crate::presence::Presence::Present)
            && !in_use()
    }

    /// Check doubtful notes of the projects this daemon has had missions in
    /// (see `crate::memory::verify`): at most one pass a day for each, one
    /// project per look. No runtime is built and no model called unless a
    /// note is in doubt.
    async fn verify_memory(&self, in_use: &(dyn Fn() -> bool + Sync)) -> Option<crate::memory::verify::Report> {
        use crate::memory::verify;
        let _pass = self.memory_pass.try_lock().ok()?;
        if !self.quiet(in_use) {
            return None;
        }
        let today = budget::today(chrono::Local::now());
        let mut recent = self.missions();
        recent.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        let mut seen = std::collections::BTreeSet::new();
        for record in recent {
            if !seen.insert(record.cwd.clone()) || verify::checked_today(&self.state_dir, &record.cwd, &today) {
                continue;
            }
            let cwd = record.cwd.clone();
            let checks = tokio::task::spawn_blocking(move || if verify::enabled(&cwd) { verify::pending(&cwd) } else { Vec::new() }).await.unwrap_or_default();
            if checks.is_empty() {
                continue;
            }
            let cwd = record.cwd.clone();
            let Ok(runtime) = (self.factory)(cwd.clone(), record).await else { continue };
            if super::breaker::gate_open(&runtime.provider.config.base_url) || !self.quiet(in_use) {
                return None;
            }
            let _remembers = crate::memory::clear::begins(&runtime.config_dir);
            let (report, spend) = verify::run(&runtime, checks, &|| self.quiet(in_use)).await;
            if report.calls > 0 {
                verify::mark_checked(&self.state_dir, &cwd, &today);
                let mut day = self.day.lock().unwrap();
                day.roll(chrono::Local::now());
                day.add("memory", &spend);
                day.save(&self.state_dir);
            }
            log::info!("memory check {}: {}", cwd.display(), report.summary());
            return Some(report);
        }
        None
    }

    /// Idle-time practice (`"autonomy": {"practice": true}`): with no
    /// mission live or waiting to start, run a practice cycle on the most
    /// recent mission's project (see `crate::bench::practice`).
    fn practice_when_idle(self: &Arc<Self>) {
        if !self.live.lock().unwrap().is_empty() || !crate::bench::practice::check_due() {
            return;
        }
        let missions = self.missions();
        if missions.iter().any(|m| matches!(m.status, Status::Queued | Status::Running)) {
            return;
        }
        let Some(recent) = missions.into_iter().max_by(|a, b| a.updated_at.cmp(&b.updated_at)) else { return };
        let factory = self.factory.clone();
        tokio::spawn(async move {
            let Ok(runtime) = factory(recent.cwd.clone(), recent.clone()).await else { return };
            let settings = runtime.loaded.settings.autonomy.clone();
            let root = crate::bench::tasks::bench_root(&runtime.config_dir);
            if !settings.practice_enabled() || !crate::bench::practice::due(&root, &recent.cwd, settings.practice_interval_secs()) {
                return;
            }
            let config_dir = runtime.config_dir.clone();
            let cwd = recent.cwd.clone();
            let bench: crate::bench::run::Factory = Arc::new(move |cwd: PathBuf| {
                let (factory, record) = (factory.clone(), recent.clone());
                Box::pin(async move { Ok(factory(cwd.clone(), record).await?.with_cwd(cwd, Vec::new())) })
            });
            match crate::bench::practice::cycle(&cwd, &config_dir, &bench, settings.practice_batch()).await {
                Ok(report) => log::info!("practice: {} ran · {} proposed", report.ran.len(), report.proposed),
                Err(err) => log::info!("practice skipped: {err:#}"),
            }
        });
    }

    fn housekeeping(&self) {
        let now = chrono::Local::now();
        {
            let mut day = self.day.lock().unwrap();
            if day.roll(now) {
                day.save(&self.state_dir);
            }
        }
        // Idle-time memory upkeep (once a day per project, proposals only):
        // only while no mission agent is running.
        if self.live.lock().unwrap().is_empty() {
            crate::memory::maintain::spawn_due(self.state_dir.clone(), self.missions().into_iter().map(|m| m.cwd).collect());
        }
        use chrono::Timelike as _;
        let today = budget::today(now);
        if now.hour() != self.config.janitor_hour || *self.last_janitor.lock().unwrap() == today {
            return;
        }
        *self.last_janitor.lock().unwrap() = today;
        let missions = self.missions();
        let report = super::janitor::run(&self.state_dir, &missions, self.config.disk_warn_mib);
        if let Some(warning) = &report.disk_warning {
            super::notify::notify(super::notify::Kind::Warning, "Meccha: low disk space", warning);
        }
        if !report.is_empty() {
            log::info!("janitor: {report:?}");
        }
        super::digest::write(&self.state_dir, &missions, now);
    }

    /// Records for attached sessions: each mission's root plus its agents.
    pub fn records(&self) -> Vec<SubagentRecord> {
        let live = self.live.lock().unwrap();
        let mut out = Vec::new();
        for record in self.missions() {
            if record.status.is_finished() && !live.contains_key(&record.id) && !attend::paused_by_you(&record) {
                // Finished missions stay listed for a day.
                let recent = chrono::DateTime::parse_from_rfc3339(&record.updated_at)
                    .map(|t| (chrono::Utc::now() - t.with_timezone(&chrono::Utc)).num_hours() < 24)
                    .unwrap_or(false);
                if !recent {
                    continue;
                }
            }
            match live.get(&record.id) {
                Some(l) => {
                    let mut root = l.root.lock().unwrap().clone();
                    root.duration_ms = record.spend.wall_ms;
                    let ledger = l.state.lock().unwrap().as_ref().and_then(|s| s.mission.lock().unwrap().clone());
                    root.entries.extend(Self::progress_notice(ledger));
                    out.push(root);
                    let session = l.session_id.lock().unwrap().clone().unwrap_or_default();
                    if let Some(state) = l.state.lock().unwrap().as_ref() {
                        for mut sub in state.subagents.lock().unwrap().iter().cloned() {
                            if sub.parent_id == session {
                                sub.parent_id = record.id.clone();
                            }
                            out.push(sub);
                        }
                    }
                }
                None => {
                    let mut root = root_record(&record);
                    if attend::paused_by_you(&record) {
                        root.entries.push(SubagentEntry::new("notice", None, "Paused by you · /resume all".to_string(), false));
                    }
                    if let Some(why) = &record.attention {
                        root.entries.push(SubagentEntry::new("notice", None, format!("Needs you: {why}"), false));
                    }
                    for wait in &record.waits {
                        root.entries.push(SubagentEntry::new("notice", None, format!("Asleep · wakes {}", wait.condition.describe()), false));
                    }
                    root.entries.extend(Self::progress_notice(record.session_dir.as_deref().and_then(attend::saved_ledger)));
                    out.push(root);
                }
            }
        }
        out
    }

    /// Steer a mission (by mission id) or one of its agents (by agent id).
    pub fn steer(self: &Arc<Self>, id: &str, text: &str) -> Result<()> {
        let text = text.trim();
        if text.is_empty() {
            return Err(anyhow!("nothing to send"));
        }
        if let Some(record) = self.mission(id) {
            let live = self.live.lock().unwrap().get(id).cloned();
            if live.as_ref().is_some_and(|l| l.session_id.lock().unwrap().is_some()) {
                // Durable and acked: delivered before its next model call.
                crate::mission::steer(&record.cwd, record.steward(), text)?;
                self.update(id, |r| r.event("steer", text.to_string()));
                return Ok(());
            }
            let paused = attend::paused_by_you(&record);
            if record.status == Status::Stopped && !paused {
                return Err(anyhow!("that mission was stopped; resume it first"));
            }
            crate::mission::steer(&record.cwd, record.steward(), text)?;
            if paused {
                // It reads this when it is resumed.
                self.update(id, |r| r.event("steer", text.to_string()));
                return Ok(());
            }
            self.update(id, |r| {
                r.stalls = 0;
                r.event("steer", text.to_string());
                if r.status == Status::NeedsHuman || r.status == Status::Done {
                    r.status = Status::Parked;
                }
            });
            self.activate(id, Activation::Wake(vec!["The human sent a message".to_string()]));
            return Ok(());
        }
        // A subagent inside one of the missions.
        self.known_agent(id)?;
        crate::agent_control::steer(id, text);
        Ok(())
    }

    /// `id` is an agent working inside a live mission.
    fn known_agent(&self, id: &str) -> Result<()> {
        let known = self.live.lock().unwrap().values().any(|live| {
            live.state.lock().unwrap().as_ref().is_some_and(|state| state.subagents.lock().unwrap().iter().any(|a| a.id == id))
        });
        if known { Ok(()) } else { Err(anyhow!("no mission {id} · `meccha daemon status` lists them")) }
    }

    pub fn stop(self: &Arc<Self>, id: &str) -> Result<()> {
        if self.mission(id).is_some() {
            self.abort_live(id);
            self.update(id, |r| {
                r.waits.clear();
                // A paused one is stopped already: this one is for good, so
                // `resume all` leaves it.
                if r.status == Status::Stopped {
                    r.event("status", "stopped: stopped by the human");
                }
                r.set_status(Status::Stopped, "stopped by the human");
            });
            return Ok(());
        }
        self.known_agent(id)?;
        crate::agent_control::stop(id);
        Ok(())
    }

    /// Resume a mission that needs the human, or a stopped one.
    pub fn resume(self: &Arc<Self>, id: &str) -> Result<()> {
        let record = self.mission(id).ok_or_else(|| anyhow!("no mission '{id}'"))?;
        if record.status == Status::Running {
            return Ok(());
        }
        self.update(id, |r| {
            r.crashes.clear();
            r.stalls = 0;
            r.status = Status::Parked;
        });
        self.activate(id, Activation::Wake(vec!["The human resumed the mission".to_string()]));
        Ok(())
    }

    pub fn status_json(&self) -> Value {
        let missions: Vec<Value> = self
            .missions()
            .into_iter()
            .map(|m| {
                let held = m.session_dir.as_deref().map(super::held::pending).unwrap_or_default();
                let in_turn_ms = self
                    .turn_started
                    .lock()
                    .unwrap()
                    .get(&m.id)
                    .map(|t| t.elapsed().as_millis() as u64)
                    .unwrap_or(0);
                let hours = (m.spend.wall_ms + in_turn_ms) as f64 / 3_600_000.0;
                let now = match m.status {
                    Status::Running => self.ledger(&m).map(|l| l.now_line()).unwrap_or_default(),
                    Status::Parked if m.stalls > 0 => format!("no further after {} tr{}, another way next: {}", m.stalls, if m.stalls == 1 { "y" } else { "ies" }, m.stalled_on),
                    _ => String::new(),
                };
                json!({
                    "id": m.id,
                    "goal": m.goal,
                    "status": m.status.label(),
                    "cwd": m.cwd,
                    "session_id": m.session_id,
                    "model": m.model,
                    "updated_at": m.updated_at,
                    "waits": m.waits.iter().map(|w| w.condition.describe()).collect::<Vec<_>>(),
                    "attention": m.attention,
                    "now": now,
                    "spend": {"tokens": m.spend.tokens, "hours": hours, "usd": m.spend.usd},
                    "restarts": m.restarts,
                    "held": held.len(),
                })
            })
            .collect();
        let stats = self.pool.stats();
        let day = self.day.lock().unwrap().clone();
        json!({
            "ok": true,
            "pid": std::process::id(),
            "version": crate::config::VERSION,
            "started_at": self.started_at,
            "missions": missions,
            "slots": {"capacity": stats.capacity, "in_use": stats.in_use, "queued": stats.queued},
            "live_agents": self.live_agents(),
            "today": {"tokens": day.total.tokens, "hours": day.total.hours(), "usd": day.total.usd},
        })
    }

    fn broadcast(&self, line: String) {
        self.subscribers.lock().unwrap().retain(|tx| tx.send(line.clone()).is_ok());
    }

    /// Is `session` (as `daemon_guard` names it) one of this daemon's agents?
    fn is_ours(&self, session: &str) -> bool {
        session == format!("in process {}", std::process::id())
            || self.missions.lock().unwrap().values().filter_map(|m| m.session_id.as_deref()).any(|s| session == s || session.starts_with(&format!("{s}-sub-")))
    }

    async fn handle(self: &Arc<Self>, request: Value, peer: &crate::security::daemon_guard::Peer) -> Value {
        let op = request.get("op").and_then(Value::as_str).unwrap_or("");
        let id = request.get("id").and_then(Value::as_str).unwrap_or("").to_string();
        let err = |e: anyhow::Error| json!({"ok": false, "error": format!("{e:#}")});
        if let Err(refused) = crate::security::daemon_guard::check_human(op, peer) {
            crate::security::audit::record("daemon-refused", op, &peer.describe(), &refused);
            return json!({"ok": false, "error": refused});
        }
        // A mission's own agent does not run the daemon it runs in: it could
        // cancel the others, or itself out of an audit.
        if matches!(op, "stop" | "pause" | "pause_all" | "freeze" | "resume" | "resume_all" | "shutdown") {
            if let Some(session) = peer.agent_session.as_deref().filter(|s| self.is_ours(s)) {
                let refused = format!("Refused: an agent of a background mission (session {session}) cannot {} missions. That is the user's to do.", op.replace('_', " "));
                crate::security::audit::record("daemon-refused", op, &peer.describe(), &refused);
                return json!({"ok": false, "error": refused});
            }
            crate::security::audit::record("daemon-control", op, &peer.describe(), &id);
        }
        if let Some(answer) = self.handle_attend(op, &id, &request) {
            return answer;
        }
        match op {
            "ping" => json!({"ok": true, "pid": std::process::id(), "version": crate::config::VERSION}),
            "status" => self.status_json(),
            "submit" => {
                // The mode ceiling (U13): bypass needs the user's own say.
                let bypass_configured = self.config.permission_mode == crate::config::PermissionMode::BypassPermissions;
                if let Err(refused) = crate::security::daemon_guard::check_submit(&request, peer, bypass_configured, self.config.allow_socket_bypass, &self.state_dir) {
                    crate::security::audit::record("daemon-refused", "submit", &peer.describe(), &refused);
                    return json!({"ok": false, "error": refused});
                }
                match serde_json::from_value::<MissionSpec>(request.clone()) {
                    Ok(spec) => {
                        if spec.permission_mode == Some(crate::config::PermissionMode::BypassPermissions) {
                            crate::security::audit::record("bypass-mission", "submit", &peer.describe(), &spec.goal);
                        }
                        if spec.full_autonomy == Some(true) {
                            crate::security::audit::record("autonomy-mission", "submit", &peer.describe(), &spec.goal);
                        }
                        match self.submit_as(spec, peer.agent_session.is_none()) {
                            Ok(record) => json!({"ok": true, "mission": record}),
                            Err(e) => err(e),
                        }
                    }
                    Err(e) => json!({"ok": false, "error": format!("bad submit request: {e}")}),
                }
            }
            "steer" => {
                let text = request.get("text").and_then(Value::as_str).unwrap_or("");
                // A steer from an agent's shell is not the human's voice.
                let text = crate::security::daemon_guard::tag_steer(text, peer);
                self.steer(&id, &text).map(|_| json!({"ok": true})).unwrap_or_else(err)
            }
            // One stop for every mission, under two names; `resume_all`
            // brings back exactly what it paused.
            "freeze" | "pause_all" => {
                let count = self.pause_all();
                crate::security::audit::record("daemon-freeze", op, &peer.describe(), &format!("{count} missions paused"));
                json!({"ok": true, "count": count})
            }
            "stop" => self.stop(&id).map(|_| json!({"ok": true})).unwrap_or_else(err),
            "resume" => self.resume(&id).map(|_| json!({"ok": true})).unwrap_or_else(err),
            "records" => json!({"ok": true, "records": self.records()}),
            // The daemon is the single writer of Talk stores while it runs.
            "talk" => {
                let dir = request.get("dir").and_then(Value::as_str).unwrap_or("");
                match serde_json::from_value::<crate::talk::cli::Op>(request.get("call").cloned().unwrap_or(Value::Null)) {
                    // The peer check covers Talk: an agent's shell never
                    // acts as the human through the socket either.
                    Ok(op) if !dir.is_empty() => match crate::talk::cli::refuse_as_human_from(&op, peer.agent_session.as_deref()) {
                        Err(refused) => {
                            crate::security::audit::record("daemon-refused", "talk", &peer.describe(), &refused.to_string());
                            err(refused)
                        }
                        Ok(()) => match crate::talk::cli::apply(&crate::talk::Store::open(dir), op) {
                            Ok(value) => json!({"ok": true, "result": value}),
                            Err(e) => err(e),
                        },
                    },
                    Ok(_) => json!({"ok": false, "error": "talk needs 'dir'"}),
                    Err(e) => json!({"ok": false, "error": format!("bad talk request: {e}")}),
                }
            }
            // The connection answers first and then shuts down (see
            // `serve_connection`); here only the answer and the audit line.
            "shutdown" => {
                crate::security::audit::record("daemon-shutdown", "shutdown", &peer.describe(), "");
                json!({"ok": true})
            }
            other => json!({"ok": false, "error": format!("unknown op '{other}'")}),
        }
    }

    async fn serve_connection(self: Arc<Self>, stream: meccha_sys::ipc::Stream) {
        // Only this user's processes may talk to the daemon (V9, U13).
        let peer = crate::security::daemon_guard::Peer::of(&stream);
        if !peer.same_user() {
            crate::security::audit::record("daemon-refused", "connect", &peer.uid.map_or_else(|| peer.describe(), |uid| format!("uid {uid}")), "another user's process");
            return;
        }
        let limit = crate::security::daemon_guard::RateLimit::new(120, Duration::from_secs(10));
        let (read, mut write) = stream.into_split();
        let mut lines = BufReader::new(read).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            if !limit.allow() {
                let _ = write.write_all(b"{\"ok\":false,\"error\":\"too many requests; slow down\"}\n").await;
                continue;
            }
            let Ok(request) = serde_json::from_str::<Value>(line.trim()) else {
                let _ = write.write_all(b"{\"ok\":false,\"error\":\"not JSON\"}\n").await;
                continue;
            };
            if request.get("op").and_then(Value::as_str) == Some("subscribe") {
                let (tx, mut rx) = unbounded_channel::<String>();
                let first = json!({"type": "records", "records": self.records(), "attention": self.attention(), "missions": self.faces()}).to_string();
                let _ = tx.send(first);
                self.subscribers.lock().unwrap().push(tx);
                // The client reports whether its user is present.
                let client = attend::connection_id();
                loop {
                    tokio::select! {
                        line = rx.recv() => {
                            let Some(line) = line else { break };
                            if write.write_all(format!("{line}\n").as_bytes()).await.is_err() {
                                break;
                            }
                        }
                        incoming = lines.next_line() => {
                            let Ok(Some(incoming)) = incoming else { break };
                            if let Ok(report) = serde_json::from_str::<Value>(incoming.trim()) {
                                if report.get("op").and_then(Value::as_str) == Some("presence") {
                                    let state = report.get("state").and_then(Value::as_str).and_then(crate::presence::Presence::parse);
                                    crate::presence::set_remote(client, state);
                                }
                            }
                        }
                    }
                }
                crate::presence::set_remote(client, None);
                return;
            }
            let shutdown = request.get("op").and_then(Value::as_str) == Some("shutdown");
            let response = self.handle(request, &peer).await;
            if write.write_all(format!("{response}\n").as_bytes()).await.is_err() && !shutdown {
                return;
            }
            if shutdown {
                // Only once the answer is written: the process exits soon
                // after the run loop ends, and an answer still waiting for
                // its turn on a busy machine was lost with it (the client
                // saw the connection close and took the daemon for gone).
                let _ = write.flush().await;
                self.shutdown.notify_waiters();
                self.shutdown.notify_one();
                return;
            }
        }
    }

    /// Push record snapshots to subscribers when anything changed.
    async fn broadcaster(self: Arc<Self>) {
        let mut seen = 0u64;
        let mut ticks = 0u64;
        let mut attention = String::new();
        loop {
            tokio::time::sleep(Duration::from_millis(100)).await;
            ticks += 1;
            if self.subscribers.lock().unwrap().is_empty() {
                continue;
            }
            let now = self.version.load(Ordering::SeqCst);
            // Questions and held actions live in the ledgers: look about
            // once a second even when no record changed.
            if now == seen && ticks % 9 != 0 {
                continue;
            }
            let items = serde_json::to_value(self.attention()).unwrap_or(Value::Null);
            let text = items.to_string();
            if now != seen || text != attention {
                seen = now;
                attention = text;
                self.broadcast(json!({"type": "records", "records": self.records(), "attention": items, "missions": self.faces()}).to_string());
            }
        }
    }

    /// Run the socket, the scheduler and the broadcaster until `shutdown`.
    pub async fn run(self: &Arc<Self>, socket: &Path, tick: Duration) -> Result<()> {
        // Before touching the socket: it may belong to a daemon still
        // serving (one whose watchdog was killed, or a second `serve`).
        let _serving = serve_lock(socket).await?;
        let _ = std::fs::remove_file(socket);
        let mut listener = meccha_sys::ipc::Listener::bind(socket)?;
        let me = self.clone();
        super::notify::set_listener(Box::new(move |n| {
            me.broadcast(json!({"type": "notify", "kind": n.kind, "title": n.title, "body": n.body, "bell": n.bell}).to_string());
        }));
        tokio::spawn(self.clone().broadcaster());
        let scheduler = {
            let me = self.clone();
            tokio::spawn(async move {
                loop {
                    me.tick().await;
                    tokio::time::sleep(tick).await;
                }
            })
        };
        self.recover_after_restart();
        loop {
            tokio::select! {
                accepted = listener.accept() => {
                    if let Ok(stream) = accepted {
                        tokio::spawn(self.clone().serve_connection(stream));
                    }
                }
                _ = self.shutdown.notified() => break,
            }
        }
        scheduler.abort();
        // Missions mid-turn resume (warm, not counted as a crash) next time.
        let running: Vec<String> = self.live.lock().unwrap().keys().cloned().collect();
        for id in running {
            self.abort_live(&id);
            self.update(&id, |r| {
                r.status = Status::Queued;
                r.event("shutdown", "the daemon stopped mid-turn; it resumes when the daemon starts");
            });
        }
        let _ = std::fs::remove_file(socket);
        Ok(())
    }
}

/// One process serves a socket. Without this a second daemon would delete
/// the first one's socket, bind its own and resume the same missions: two
/// agents working each mission, both writing its records. The second one
/// waits (its watchdog sees it running) and takes over when the first exits.
async fn serve_lock(socket: &Path) -> Result<std::fs::File> {
    let name = socket.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let path = socket.with_file_name(format!("{name}.lock"));
    let file = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(&path)?;
    if meccha_sys::fs::try_lock(&file).is_ok() {
        return Ok(file);
    }
    eprintln!("[{}] another daemon is serving {}; waiting for it to exit", super::now_iso(), socket.display());
    tokio::task::spawn_blocking(move || match meccha_sys::fs::lock(&file) {
        Ok(()) => Ok(file),
        Err(err) => Err(anyhow::anyhow!("locking {}: {err}", path.display())),
    })
    .await?
}

/// The runtime a daemon mission runs on: like an interactive session's,
/// but unattended (nobody can approve, questions are not answered), with
/// bounded model retries so the circuit breaker, not a retry loop, handles
/// outages.
pub async fn build_runtime(cwd: &Path, record: &MissionRecord, config: &DaemonConfig) -> Result<Arc<Runtime>> {
    use crate::context::{build_system_prompt, load_context, LoadOptions, PromptContext, SettingSources};
    let resolved = crate::config::resolve_provider(&crate::config::ProviderOverrides::default())?;
    let app = crate::security::agreed::app_config().unwrap_or_default();
    let mut loaded = load_context(&LoadOptions {
        cwd: cwd.to_path_buf(),
        add_dirs: Vec::new(),
        sources: SettingSources::default(),
        settings_override: None,
        agents_json: None,
        plugin_dirs: Vec::new(),
        mcp_configs: Vec::new(),
        bare: false,
        // The daemon never asks: a folder not trusted runs restricted.
        trust: None,
    });
    if !loaded.restricted.is_empty() {
        log::warn!("{} is not trusted: its {} are ignored (meccha trust {})", cwd.display(), loaded.restricted.join(", "), cwd.display());
        crate::security::audit::record("restricted", "daemon", &cwd.display().to_string(), &loaded.restricted.join(", "));
    }
    // Nobody to ask here: it stays out, and the log and the mission say so.
    if let Some(line) = crate::security::agreed::line(&crate::security::agreed::strangers(&crate::config::config_dir()), "start meccha in a terminal to decide") {
        log::warn!("{line}");
        loaded.warnings.push(line);
    }
    let mcp = Arc::new(crate::mcp::McpManager::connect_all(&loaded.mcp_servers, cwd).await);
    loaded.warnings.extend(mcp.warnings());
    // The configured model; the record's pin is applied by the caller.
    let model = loaded.settings.model.clone().unwrap_or_else(|| resolved.config.model.clone());
    let auto_verify = loaded.settings.auto_verify.or(app.auto_verify).unwrap_or(true);
    let mode = record.permission_mode.unwrap_or(config.permission_mode);
    let system_prompt = build_system_prompt(&PromptContext {
        loaded: &loaded,
        cwd,
        model: &model,
        base_system_prompt: None,
        append_system_prompt: None,
        memory_extra: None,
    });
    let permissions = Arc::new(crate::permissions::PermissionEngine::new(
        cwd.to_path_buf(),
        Vec::new(),
        mode,
        false,
        &loaded.settings.permissions,
        &[],
        &[],
    ));
    // Bypass is the user's when their config sets it or they started this
    // mission with it; written into a record by anything else, it is not.
    let users = match record.permission_mode {
        None => true,
        Some(_) => crate::mission::chosen::bypass(record, &super::state_dir()),
    };
    if users {
        permissions.set_users_mode(mode);
    }
    if crate::mission::chosen::autonomy(record, &super::state_dir()) {
        permissions.put_full_autonomy(true, "for this mission, when they started it");
    } else if !record.autonomy_off && crate::tools::computer::full_autonomy(&app) {
        permissions.put_full_autonomy(true, "in their settings");
    }
    let _ = crate::tools::sandbox::configure(&permissions, &loaded.settings.sandbox, cwd, &[]);
    let hooks = Arc::new(crate::hooks::HookEngine::new(loaded.settings.hooks.clone(), cwd.to_path_buf(), false));
    let mut provider = crate::provider::ProviderClient::new(resolved.config.clone())?;
    provider.retry.max_retries = Some(config.provider_retries);
    super::breaker::enforce(&resolved.config.base_url, config.breaker_threshold, config.breaker_cooldown_secs);
    let agents = loaded.agents.clone();
    // Which subagent types only read in this folder, from their definitions.
    crate::permissions::set_read_only_agents(cwd, &agents.values().cloned().collect::<Vec<_>>());
    // Model adaptivity, fixed for the mission's session: probe (cached),
    // profile, output budget, prompt/tool tier.
    crate::models::session::probe(&provider, &model).await;
    let mut tool_defs = crate::tools::builtin_tool_defs();
    tool_defs.extend(mcp.tool_defs());
    let start = crate::models::session::plan(&provider, &model, Some(resolved.config.max_tokens), &system_prompt, &tool_defs, &loaded.settings.tools);
    Ok(Arc::new(Runtime {
        provider,
        provider_source: resolved.source.clone(),
        server_version: start.server_version.clone(),
        model,
        small_model: resolved.config.small_model.clone(),
        fallback_model: app.fallback_model.clone(),
        max_tokens: start.max_tokens,
        context_window: start.plan.window,
        cwd: cwd.to_path_buf(),
        config_dir: crate::config::config_dir(),
        loaded,
        abilities: Default::default(),
        system_prompt: start.system_prompt,
        permissions,
        hooks,
        mcp,
        agents,
        auto_verify,
        verbose: false,
        interactive: false,
        unattended: true,
        max_turns: app.max_turns.map(|n| n.max(1)).unwrap_or(usize::MAX),
        max_total_tokens: None,
        max_budget_usd: None,
        app_config: app,
        session_start_context: None,
        add_dirs: Vec::new(),
        initial_permission_mode: mode,
        plan: start.plan,
    }))
}

/// `meccha daemon serve`: the daemon process itself.
pub async fn serve() -> Result<i32> {
    let state_dir = super::state_dir();
    std::fs::create_dir_all(&state_dir)?;
    // Only this user can reach the socket and the missions' records (U13).
    crate::security::paths::make_private(&state_dir);
    crate::security::daemon_guard::serves_missions();
    crate::security::init(&crate::config::config_dir());
    let app = crate::security::agreed::app_config().unwrap_or_default();
    let resolved = crate::config::resolve_provider(&crate::config::ProviderOverrides::default())?;
    crate::swarm::prepare(&resolved.config, &resolved.config.model);
    let config = DaemonConfig::from_app(&app, &resolved.config);
    crate::swarm::set_limit(match config.agents_open {
        true => crate::swarm::Limit::Auto,
        false => crate::swarm::Limit::Fixed(config.max_agents),
    });
    super::breaker::enforce(&resolved.config.base_url, config.breaker_threshold, config.breaker_cooldown_secs);
    super::notify::configure(config.notify.clone(), Some(state_dir.join("notifications.jsonl")));
    let _ = std::fs::write(state_dir.join("serve.pid"), std::process::id().to_string());
    let factory_config = config.clone();
    let factory: RuntimeFactory = Arc::new(move |cwd: PathBuf, record: MissionRecord| {
        let config = factory_config.clone();
        Box::pin(async move { build_runtime(&cwd, &record, &config).await }) as RuntimeFuture
    });
    let daemon = Daemon::new(state_dir.clone(), config, factory, crate::swarm::pool().clone());
    log::info!("daemon serving at {}", super::socket_path(&state_dir).display());
    daemon.run(&super::socket_path(&state_dir), Duration::from_secs(1)).await?;
    let _ = std::fs::remove_file(state_dir.join("serve.pid"));
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock_server::{MockServer, Reply};
    use crate::provider::{Block, Message};

    fn test_config() -> DaemonConfig {
        let mut config = DaemonConfig::resolve(&Default::default(), &crate::config::ProviderConfig::default());
        config.budget = budget::Budgets {
            agent: Default::default(),
            mission: Default::default(),
            day: Default::default(),
            mission_days: 7,
        };
        config
    }

    fn factory(url: String) -> RuntimeFactory {
        Arc::new(move |cwd: PathBuf, _record: MissionRecord| {
            let url = url.clone();
            Box::pin(async move {
                let runtime = crate::tools::tests::test_runtime(&cwd, &url, 100_000, usize::MAX);
                let mut runtime = Arc::try_unwrap(runtime).ok().expect("fresh runtime");
                runtime.unattended = true;
                runtime.provider.retry.max_retries = Some(1);
                super::super::breaker::enforce(&url, 2, 1);
                Ok(Arc::new(runtime))
            }) as RuntimeFuture
        })
    }

    /// [`factory`], where questions wait for the human instead of going to
    /// advisers.
    fn asking_factory(url: String) -> RuntimeFactory {
        Arc::new(move |cwd: PathBuf, _record: MissionRecord| {
            let url = url.clone();
            Box::pin(async move {
                let runtime = crate::tools::tests::test_runtime(&cwd, &url, 100_000, usize::MAX);
                let mut runtime = Arc::try_unwrap(runtime).ok().expect("fresh runtime");
                runtime.unattended = true;
                runtime.provider.retry.max_retries = Some(1);
                runtime.loaded.settings.missions.unattended_deadline_secs = Some(3600);
                Ok(Arc::new(runtime))
            }) as RuntimeFuture
        })
    }

    async fn until(daemon: &Arc<Daemon>, id: &str, status: Status, secs: u64) -> MissionRecord {
        let deadline = Instant::now() + Duration::from_secs(secs);
        loop {
            let record = daemon.mission(id).unwrap();
            if record.status == status && !daemon.live.lock().unwrap().contains_key(id) {
                return record;
            }
            assert!(Instant::now() < deadline, "mission stuck in {:?}: {:?}", record.status, record.events);
            daemon.tick().await;
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    fn spec(cwd: &Path) -> MissionSpec {
        MissionSpec { goal: "Train the model and report".into(), cwd: cwd.into(), ledger: false, ..Default::default() }
    }

    #[tokio::test]
    async fn status_counts_the_turn_in_progress_as_worked_time() {
        super::super::notify::silence_for_tests();
        let work = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        let server = MockServer::start(vec![
            Reply::Tool { name: "Bash".into(), input: json!({"command": "sleep 2"}) },
            Reply::Text("done".into()),
        ])
        .await;
        let pool = crate::swarm::Pool::new(1);
        let daemon = Daemon::new(state.path().into(), test_config(), factory(server.url.clone()), pool);
        let record = daemon.submit(spec(work.path())).unwrap();
        // Mid-turn the mission's own spend is still zero (it is added when the
        // turn ends), yet status must show the time it has been working.
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut live_hours = 0.0;
        while Instant::now() < deadline && live_hours == 0.0 {
            daemon.tick().await;
            tokio::time::sleep(Duration::from_millis(200)).await;
            let status = daemon.status_json();
            let mission = status["missions"].as_array().unwrap().iter().find(|m| m["id"] == record.id.as_str()).cloned().unwrap();
            if daemon.mission(&record.id).unwrap().spend.wall_ms == 0 {
                live_hours = mission["spend"]["hours"].as_f64().unwrap();
            } else {
                break;
            }
        }
        assert!(live_hours > 0.0, "status showed no worked time during the turn");
        until(&daemon, &record.id, Status::Done, 30).await;
        let _ = std::fs::remove_dir_all(crate::sessions::project_sessions_dir(work.path()));
    }

    #[tokio::test]
    async fn doubtful_memory_is_checked_only_when_idle_within_budget_and_once_a_day() {
        super::super::notify::silence_for_tests();
        let server = MockServer::start(vec![Reply::Text(
            json!({"verdict": "correct", "evidence": ["ep:run1-1"], "edits": [{"old": "port 8080", "new": "port 9090"}], "why": "the server said so"}).to_string(),
        )])
        .await;
        let built = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let daemon_for = |state: &Path, cwd: &Path, day: budget::Limit| {
            let mut m = MissionRecord::new(&spec(cwd));
            m.set_status(Status::Done, "");
            let mut config = test_config();
            config.budget.day = day;
            let (built, inner) = (built.clone(), factory(server.url.clone()));
            let counting: RuntimeFactory = Arc::new(move |cwd, record| {
                built.fetch_add(1, Ordering::SeqCst);
                inner(cwd, record)
            });
            let daemon = Daemon::new(state.into(), config, counting, crate::swarm::Pool::new(1));
            daemon.missions.lock().unwrap().insert(m.id.clone(), m);
            daemon
        };
        let calls = || (server.hits.load(Ordering::SeqCst), built.load(Ordering::SeqCst));
        let work = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        let daemon = daemon_for(state.path(), work.path(), Default::default());
        // No memory at all, then memory with nothing in doubt: no runtime,
        // no model.
        assert!(daemon.verify_memory(&|| false).await.is_none());
        let notes = crate::memory::project_root(work.path()).join("notes");
        std::fs::create_dir_all(&notes).unwrap();
        std::fs::write(notes.join("fine.md"), "# Fine\nThe sky is blue.\n").unwrap();
        assert!(daemon.verify_memory(&|| false).await.is_none());
        assert_eq!(calls(), (0, 0));
        // A note in doubt, but the user is working, a mission waits to
        // start, or the day's budget is spent.
        crate::memory::verify::tests::plant(work.path(), "port");
        assert!(daemon.verify_memory(&|| true).await.is_none());
        let queued = MissionRecord::new(&spec(work.path()));
        daemon.missions.lock().unwrap().insert(queued.id.clone(), queued.clone());
        assert_eq!(queued.status, Status::Queued);
        assert!(daemon.verify_memory(&|| false).await.is_none());
        daemon.missions.lock().unwrap().remove(&queued.id);
        let spent_state = tempfile::tempdir().unwrap();
        let spent = daemon_for(spent_state.path(), work.path(), budget::Limit { tokens: Some(1), ..Default::default() });
        spent.day.lock().unwrap().add("m", &Spend { tokens: 5, ..Default::default() });
        assert!(spent.verify_memory(&|| false).await.is_none());
        // A daemon without missions has no project to look at.
        let empty = Daemon::new(spent_state.path().into(), test_config(), factory(server.url.clone()), crate::swarm::Pool::new(1));
        assert!(empty.verify_memory(&|| false).await.is_none());
        assert_eq!(calls(), (0, 0));
        // Idle: one call, charged to the day, reported in the digest.
        let report = daemon.verify_memory(&|| false).await.unwrap();
        assert_eq!(report.summary(), "corrected notes/port.md");
        assert_eq!(calls(), (1, 1));
        assert!(DayLedger::load(state.path(), chrono::Local::now()).mission("memory").tokens > 0);
        let digest = super::super::digest::build(state.path(), &daemon.missions(), chrono::Utc::now() - chrono::Duration::hours(1), chrono::Local::now()).unwrap();
        assert!(digest.contains("### Memory") && digest.contains("corrected notes/port.md: \"port 8080\" → \"port 9090\"") && digest.contains("ep:run1-1"), "{digest}");
        // Again the same day, with a new doubt: tomorrow.
        crate::memory::verify::tests::plant(work.path(), "survey");
        assert!(daemon.verify_memory(&|| false).await.is_none());
        assert_eq!(calls(), (1, 1));
    }

    #[tokio::test]
    async fn a_mission_sleeps_on_a_job_without_a_slot_and_wakes_when_it_exits() {
        super::super::notify::silence_for_tests();
        let work = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        let server = MockServer::start(vec![
            Reply::Tool { name: "Bash".into(), input: json!({"command": "sleep 3; echo trained", "run_in_background": true}) },
            Reply::Tool { name: "Wait".into(), input: json!({"condition": {"type": "job", "job": "bg_1"}, "reason": "training"}) },
            Reply::Text("finished: trained".into()),
        ])
        .await;
        let pool = crate::swarm::Pool::new(1);
        let daemon = Daemon::new(state.path().into(), test_config(), factory(server.url.clone()), pool.clone());
        let record = daemon.submit(spec(work.path())).unwrap();
        let parked = until(&daemon, &record.id, Status::Parked, 30).await;
        assert!(matches!(parked.waits[0].condition, Condition::Job { .. }), "{:?}", parked.waits);
        // Asleep: no agent in memory and no slot held.
        assert_eq!(daemon.live_agents(), 0);
        assert_eq!(pool.stats().in_use, 0);
        let hits_parked = server.hits.load(Ordering::SeqCst);
        let done = until(&daemon, &record.id, Status::Done, 30).await;
        assert_eq!(done.last_result, "finished: trained", "what is said after the wake-up");
        assert_eq!(server.hits.load(Ordering::SeqCst), hits_parked + 1, "no model calls while asleep");
        let bodies = server.bodies.lock().unwrap().clone();
        let woke = bodies.last().unwrap().to_string();
        assert!(woke.contains("wakeup") && woke.contains("Job bg_1 exited 0"), "{woke}");
        // The Wait tool was offered; every tool call was journaled.
        assert!(bodies[0]["tools"].to_string().contains("\"Wait\""));
        let journal = super::super::journal::read(done.session_dir.as_ref().unwrap());
        assert!(super::super::journal::open_intents(&journal).is_empty());
        assert!(journal.iter().any(|r| matches!(r, super::super::journal::Record::Turn { .. })));
        let _ = std::fs::remove_dir_all(crate::sessions::project_sessions_dir(work.path()));
    }

    #[tokio::test]
    async fn a_provider_outage_parks_the_mission_and_it_resumes_when_the_provider_answers() {
        super::super::notify::silence_for_tests();
        let work = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        let outage = Reply::Status { code: 503, headers: vec![], body: "{}".into() };
        let server = MockServer::start(vec![outage.clone(), outage, Reply::Text("probe".into()), Reply::Text("back at work, done".into())]).await;
        let daemon = Daemon::new(state.path().into(), test_config(), factory(server.url.clone()), crate::swarm::Pool::new(1));
        let record = daemon.submit(spec(work.path())).unwrap();
        let parked = until(&daemon, &record.id, Status::Parked, 30).await;
        assert!(matches!(parked.waits[0].condition, Condition::Provider { .. }), "{:?}", parked.waits);
        assert_eq!(server.hits.load(Ordering::SeqCst), 2, "it stopped retrying once the circuit opened");
        let done = until(&daemon, &record.id, Status::Done, 30).await;
        assert!(done.last_result.contains("back at work"), "{}", done.last_result);
        assert_eq!(super::super::breaker::state(&server.url), super::super::breaker::State::Closed);
        assert!(done.crashes.is_empty(), "an outage is not a crash");
        let _ = std::fs::remove_dir_all(crate::sessions::project_sessions_dir(work.path()));
    }

    #[tokio::test]
    async fn a_crash_mid_tool_call_is_recovered_from_the_journal() {
        super::super::notify::silence_for_tests();
        let work = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        let notes = work.path().join("notes.txt");
        std::fs::write(&notes, "hello-from-file").unwrap();
        // A session that died while two calls ran: a Read and a Bash.
        let session_id = format!("crash-{}", uuid::Uuid::new_v4().simple());
        let mut store = SessionStore::create(work.path(), "test", Some(session_id.clone()), None, None).unwrap();
        store.append_message(&Message::user_text("Clean up the build")).unwrap();
        store
            .append_message(&Message::assistant_blocks(vec![
                Block::ToolUse { id: "toolu_read".into(), name: "Read".into(), input: json!({"file_path": notes.display().to_string()}) },
                Block::ToolUse { id: "toolu_bash".into(), name: "Bash".into(), input: json!({"command": "rm -rf build && make"}) },
                Block::ToolUse { id: "toolu_never".into(), name: "Write".into(), input: json!({"file_path": "x", "content": "y"}) },
            ]))
            .unwrap();
        let session_dir = store.files_dir();
        for (id, tool) in [("toolu_read", "Read"), ("toolu_bash", "Bash")] {
            super::super::append_jsonl_synced(
                &super::super::journal::journal_path(&session_dir),
                &super::super::journal::Record::Intent { call_id: id.into(), tool: tool.into(), args_hash: String::new(), ts: String::new() },
            )
            .unwrap();
        }
        let mut record = MissionRecord::new(&spec(work.path()));
        record.status = Status::Running;
        record.session_id = Some(session_id);
        record.session_dir = Some(session_dir);
        mission::save(state.path(), &record).unwrap();
        let server = MockServer::start(vec![Reply::Text("state verified, done".into())]).await;
        let daemon = Daemon::new(state.path().into(), test_config(), factory(server.url.clone()), crate::swarm::Pool::new(1));
        // The daemon starts after the crash.
        daemon.recover_after_restart();
        let done = until(&daemon, &record.id, Status::Done, 30).await;
        assert_eq!((done.crashes.len(), done.restarts), (1, 1));
        let sent = server.bodies.lock().unwrap()[0]["messages"].to_string();
        assert!(sent.contains("hello-from-file"), "the read-only call re-ran: {sent}");
        assert!(sent.contains("effects are unknown"), "the command is reported as unknown: {sent}");
        assert!(sent.contains("never started"), "the call with no intent never ran: {sent}");
        assert!(sent.contains("restarted you after a crash"), "{sent}");
        let _ = std::fs::remove_dir_all(crate::sessions::project_sessions_dir(work.path()));
    }

    #[tokio::test]
    async fn a_mission_waits_for_the_person_who_is_at_work_in_its_session() {
        super::super::notify::silence_for_tests();
        let work = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        let session_id = format!("shared-{}", uuid::Uuid::new_v4().simple());
        let mut store = SessionStore::create(work.path(), "test", Some(session_id.clone()), None, None).unwrap();
        store.append_message(&Message::user_text("Clean up the build")).unwrap();
        let mut record = MissionRecord::new(&spec(work.path()));
        record.status = Status::Running;
        record.session_id = Some(session_id);
        record.session_dir = Some(store.files_dir());
        mission::save(state.path(), &record).unwrap();
        // Another open file has the lock, as another process would.
        let person = std::fs::File::options().create(true).truncate(false).write(true).open(store.path.with_extension("working")).unwrap();
        meccha_sys::fs::try_lock(&person).unwrap();
        let server = MockServer::start(vec![Reply::Text("cleaned up".into())]).await;
        let daemon = Daemon::new(state.path().into(), test_config(), factory(server.url.clone()), crate::swarm::Pool::new(1));
        daemon.recover_after_restart();
        tokio::time::sleep(std::time::Duration::from_millis(800)).await;
        assert!(server.bodies.lock().unwrap().is_empty(), "it does not work beside the person");
        assert!(daemon.mission(&record.id).unwrap().attention.is_none(), "nor ask them for anything");
        drop(person);
        let done = until(&daemon, &record.id, Status::Done, 30).await;
        assert!(done.last_result.contains("cleaned up"), "{}", done.last_result);
        let _ = std::fs::remove_dir_all(crate::sessions::project_sessions_dir(work.path()));
    }

    #[tokio::test]
    async fn a_mission_that_keeps_crashing_waits_and_starts_again_from_its_brief() {
        super::super::notify::silence_for_tests();
        let work = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        let server = MockServer::start(vec![Reply::Text("done after all".into())]).await;
        let works = factory(server.url.clone());
        let tries = Arc::new(AtomicU64::new(0));
        let breaks: RuntimeFactory = Arc::new(move |cwd, record| {
            if tries.fetch_add(1, Ordering::SeqCst) < 3 {
                return Box::pin(async { Err::<Arc<Runtime>, _>(anyhow!("no space left on device")) }) as RuntimeFuture;
            }
            works(cwd, record)
        });
        let mut config = test_config();
        config.stall_pause_secs = 1;
        let daemon = Daemon::new(state.path().into(), config, breaks, crate::swarm::Pool::new(1));
        let record = daemon.submit(spec(work.path())).unwrap();
        let parked = until(&daemon, &record.id, Status::Parked, 30).await;
        assert!(parked.stalled_on.contains("crashed 3 times") && parked.stalled_on.contains("no space left"), "{}", parked.stalled_on);
        assert!(parked.attention.is_none(), "nothing is asked of the person");
        // The disk has room again.
        let done = until(&daemon, &record.id, Status::Done, 60).await;
        assert_eq!((done.crashes.len(), done.stalls), (3, 1), "the fourth start is the one that works");
        let sent = server.bodies.lock().unwrap()[0]["messages"].to_string();
        assert!(sent.contains("Train the model and report") && sent.contains("Restarted from the brief alone"), "{sent}");
        let _ = std::fs::remove_dir_all(crate::sessions::project_sessions_dir(work.path()));
    }

    #[tokio::test]
    async fn steering_a_sleeping_mission_wakes_it_with_the_message() {
        super::super::notify::silence_for_tests();
        let work = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        let server = MockServer::start(vec![
            Reply::Tool { name: "Wait".into(), input: json!({"condition": {"type": "time", "after_secs": 3600}, "reason": "nightly"}) },
            Reply::Text("done after the steer".into()),
        ])
        .await;
        let daemon = Daemon::new(state.path().into(), test_config(), factory(server.url.clone()), crate::swarm::Pool::new(1));
        let record = daemon.submit(spec(work.path())).unwrap();
        until(&daemon, &record.id, Status::Parked, 30).await;
        // A conditionless wait would have been refused; this one names a time.
        daemon.steer(&record.id, "also update the changelog").unwrap();
        let done = until(&daemon, &record.id, Status::Done, 30).await;
        assert!(done.last_result.contains("after the steer"));
        let woke = server.bodies.lock().unwrap().last().unwrap().to_string();
        assert!(woke.contains("also update the changelog"), "{woke}");
        assert!(daemon.records().iter().any(|r| r.id == record.id && r.agent_type == "mission"));
        let _ = std::fs::remove_dir_all(crate::sessions::project_sessions_dir(work.path()));
    }

    #[tokio::test]
    async fn questions_and_held_actions_are_answered_from_any_client_and_pause_all_pauses() {
        super::super::notify::silence_for_tests();
        let work = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        let ask = json!({"questions": [{"question": "Which store?", "header": "Store", "options": [{"label": "SQLite", "description": "one file"}, {"label": "Postgres", "description": "a server"}], "default": "SQLite", "impact": "divergent"}]});
        let push = json!({"command": "git push origin main", "description": "Publish"});
        let wait = json!({"condition": {"type": "time", "after_secs": 3600}, "reason": "waiting for the answer"});
        let server = MockServer::start(vec![
            Reply::Tool { name: "AskUserQuestion".into(), input: ask },
            Reply::Tool { name: "Bash".into(), input: push.clone() },
            Reply::Tool { name: "Wait".into(), input: wait.clone() },
            // Woken by the approval: the same call runs once, then sleeps again.
            Reply::Tool { name: "Bash".into(), input: push },
            Reply::Tool { name: "Wait".into(), input: wait },
        ])
        .await;
        let daemon = Daemon::new(state.path().into(), test_config(), asking_factory(server.url.clone()), crate::swarm::Pool::new(1));
        let mut wanted = spec(work.path());
        wanted.ledger = true;
        let record = daemon.submit(wanted).unwrap();
        // The records snapshot never blocks while the mission is live.
        for _ in 0..20 {
            let records = tokio::time::timeout(Duration::from_secs(5), tokio::task::spawn_blocking({
                let daemon = daemon.clone();
                move || daemon.records().len()
            }))
            .await;
            assert!(records.is_ok(), "records() blocked while a mission was live");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        until(&daemon, &record.id, Status::Parked, 30).await;
        let items = daemon.attention();
        let question = items.iter().find(|i| i.kind == crate::attention::Kind::Question).expect("the question");
        let held = items.iter().find(|i| i.kind == crate::attention::Kind::Held).expect("the held push");
        assert_eq!(question.mission, record.id);
        assert!(held.title.contains("git push origin main"), "{held:?}");
        assert!(held.reply_command().unwrap().starts_with(&format!("meccha approve {}", &record.id[..8])));
        // The agent's own shell cannot approve what is held for the human.
        let me = crate::security::daemon_guard::Peer { same_user: true, ..Default::default() };
        let agent = crate::security::daemon_guard::Peer { agent_session: Some("s1".into()), ..me.clone() };
        let approve = json!({"op": "held", "id": record.id, "h": held.local_id, "decision": "approve"});
        let refused = daemon.handle(approve.clone(), &agent).await;
        assert!(refused["ok"] == json!(false) && refused["error"].as_str().unwrap().contains("cannot answer or approve"), "{refused}");
        assert!(daemon.attention().iter().any(|i| i.local_id == held.local_id), "still held");
        // Approve from the user's shell: allowed once, the mission wakes and runs it.
        let handled = daemon.handle(approve, &me).await;
        assert_eq!(handled["ok"], json!(true), "{handled}");
        until(&daemon, &record.id, Status::Parked, 30).await;
        let session_dir = daemon.mission(&record.id).unwrap().session_dir.unwrap();
        let list = super::super::held::list(&session_dir);
        assert!(list.iter().any(|a| a.status == "approved"), "the allowance was used: {list:?}");
        assert!(!daemon.attention().iter().any(|i| i.kind == crate::attention::Kind::Held && i.local_id == held.local_id));
        // Its Talk thread is settled, so no inbox still asks for it.
        let store = crate::talk::store_for(work.path());
        assert_eq!(crate::talk::held_pressed(&store, &held.local_id).as_deref(), Some("approve"));
        // Answer the question from a shell.
        let answered = daemon.handle_attend("answer", &record.id, &json!({"q": question.local_id, "text": "Postgres"})).unwrap();
        assert_eq!(answered["ok"], json!(true), "{answered}");
        // Pause everything, then resume what was paused.
        until(&daemon, &record.id, Status::Parked, 30).await;
        // (`freeze` and `pause_all` are one operation, so either comes back.)
        assert_eq!(daemon.handle(json!({"op": "freeze"}), &me).await["count"], json!(1));
        let paused = daemon.mission(&record.id).unwrap();
        assert_eq!(paused.status, Status::Stopped);
        assert!(attend::paused_by_you(&paused));
        assert!(daemon.records().iter().any(|r| r.id == record.id && r.entries.iter().any(|e| e.text.starts_with("Paused by you"))));
        assert_eq!(daemon.handle(json!({"op": "resume_all"}), &me).await["count"], json!(1));
        assert_ne!(daemon.mission(&record.id).unwrap().status, Status::Stopped);
        let _ = std::fs::remove_dir_all(crate::sessions::project_sessions_dir(work.path()));
    }

    #[tokio::test]
    async fn an_answer_reaches_a_mission_after_the_default_was_taken_and_where_it_only_said_what_it_needs() {
        super::super::notify::silence_for_tests();
        let (work, state) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let server = MockServer::start(vec![
            Reply::Tool { name: "GoalUpdate".into(), input: json!({"goal": "Make the flyer", "status": "blocked", "blockers": ["The opening date"]}) },
            Reply::Text("I need the opening date.".into()),
        ])
        .await;
        let daemon = Daemon::new(state.path().into(), test_config(), factory(server.url.clone()), crate::swarm::Pool::new(1));
        let mut wanted = spec(work.path());
        wanted.ledger = true;
        let id = daemon.submit(wanted).unwrap().id;
        let parked = until(&daemon, &id, Status::Parked, 60).await;
        assert!(parked.stalled_on.contains("I need the opening date."), "{}", parked.stalled_on);
        // What it needs is there to be answered, by the short id or none.
        let item = daemon.attention().into_iter().find(|i| i.local_id == crate::attention::IN_THE_WAY).expect("asked in the inbox");
        assert_eq!(item.detail, "The opening date");
        let answered = daemon.handle_attend("answer", "", &json!({"q": "Q0", "text": "3 May 2027"})).unwrap();
        assert_eq!((answered["ok"].clone(), answered["question"].clone()), (json!(true), json!("The opening date")), "{answered}");
        until(&daemon, &id, Status::Parked, 60).await;
        assert!(server.bodies.lock().unwrap().iter().any(|b| b["messages"].to_string().contains("Answer: 3 May 2027")), "it heard the answer");
        let ledger = daemon.ledger(&daemon.mission(&id).unwrap()).unwrap();
        assert!(ledger.status == "active" && ledger.blockers.is_empty(), "settled: {} {:?}", ledger.status, ledger.blockers);
        assert!(!daemon.attention().iter().any(|i| i.local_id == crate::attention::IN_THE_WAY));
        // A question whose default was taken meanwhile still takes one.
        let dir = daemon.mission(&id).unwrap().session_dir.unwrap();
        let mut saved = crate::harness::SessionState::load(&dir);
        saved.mission.as_mut().unwrap().ext.questions.push(crate::mission::PendingQuestion { id: "Q1".into(), question: "When does it open?".into(), status: "decided".into(), answer: "Placeholder".into(), ..Default::default() });
        saved.save(&dir).unwrap();
        assert!(daemon.handle_attend("attention", "", &json!({})).unwrap()["decided"][0].as_str().unwrap().contains("When does it open? Placeholder"));
        assert_eq!(daemon.asked_in(&id[..6], "q1").unwrap(), (id.clone(), "When does it open?".to_string()));
        assert!(daemon.asked_in("", "Q7").is_err());
        daemon.stop(&id).unwrap();
        let _ = std::fs::remove_dir_all(crate::sessions::project_sessions_dir(work.path()));
    }

    #[tokio::test]
    async fn unknown_ids_are_errors_and_an_agent_allows_nothing_for_the_user() {
        super::super::notify::silence_for_tests();
        let (work, state) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let server = MockServer::start(vec![Reply::Text("done".into())]).await;
        let daemon = Daemon::new(state.path().into(), test_config(), factory(server.url.clone()), crate::swarm::Pool::new(1));
        let me = crate::security::daemon_guard::Peer { same_user: true, ..Default::default() };
        for op in ["stop", "steer", "resume", "pause"] {
            let answer = daemon.handle(json!({"op": op, "id": "zzzz", "text": "hello"}), &me).await;
            assert!(answer["ok"] == json!(false) && answer["error"].as_str().unwrap().contains("zzzz"), "{op}: {answer}");
        }
        let submit = json!({"op": "submit", "goal": "g", "cwd": work.path(), "ledger": false, "allow_commands": true});
        let agent = crate::security::daemon_guard::Peer { agent_session: Some("s1".into()), ..me.clone() };
        let refused = daemon.handle(submit.clone(), &agent).await;
        assert!(refused["ok"] == json!(false) && daemon.missions().is_empty(), "{refused}");
        let started = daemon.handle(submit, &me).await;
        assert_eq!(started["ok"], json!(true), "{started}");
        assert!(crate::mission::chosen::commands(&daemon.missions()[0], state.path()));
        until(&daemon, started["mission"]["id"].as_str().unwrap(), Status::Done, 30).await;
        let _ = std::fs::remove_dir_all(crate::sessions::project_sessions_dir(work.path()));
    }

    #[test]
    fn a_failed_audit_names_the_first_thing_missing() {
        let report = "Long-horizon note: …\n\nAUDIT: NOT MET\nGaps:\n- `cargo test` fails in parser::tests\n- no docs";
        assert_eq!(first_gap(report).as_deref(), Some("`cargo test` fails in parser::tests"));
        assert!(first_gap("AUDIT: MET\n- all good").is_none() && first_gap("done").is_none());
    }

    #[test]
    fn pauses_grow_and_only_what_is_the_users_waits_for_them() {
        assert_eq!([1, 2, 3, 4, 5, 6, 40].map(|n| stall_pause(60, n)), [60, 240, 960, 3840, 15360, 21600, 21600]);
        let mut record = MissionRecord::new(&spec(Path::new("/w")));
        let mut ledger = crate::harness::Mission::new("Ship it");
        let stalls = |o: Outcome| matches!(o, Outcome::Stalled(_));
        assert!(stalls(open_ended(&record, None, "x".into())));
        assert!(stalls(open_ended(&record, Some(&ledger), "x".into())));
        // Blocked in its own words, with nothing that is the user's.
        ledger.status = "blocked".into();
        assert!(stalls(open_ended(&record, Some(&ledger), "x".into())));
        // A push held for them: one more try, then it is theirs.
        ledger.status = "active".into();
        crate::mission::hold(&mut ledger, "h1", "Bash", &json!({"command": "git push"}), "pushes to a remote", Default::default());
        assert!(stalls(open_ended(&record, Some(&ledger), "x".into())));
        record.stalls = 1;
        match open_ended(&record, Some(&ledger), "x".into()) {
            Outcome::NeedsHuman(why) => assert!(why.contains("only you can settle") && why.contains("git push"), "{why}"),
            other => panic!("{other:?}"),
        }
        ledger.ext.held.clear();
        assert!(stalls(open_ended(&record, Some(&ledger), "x".into())));
        // What it says it needs from them, after another try, is theirs.
        ledger.status = "blocked".into();
        ledger.blockers = vec!["The opening date".into()];
        match open_ended(&record, Some(&ledger), "x".into()) {
            Outcome::NeedsHuman(why) => assert!(why.contains("cannot go on without this: The opening date"), "{why}"),
            other => panic!("{other:?}"),
        }
        ledger.status = "impossible".into();
        assert!(matches!(open_ended(&record, Some(&ledger), "x".into()), Outcome::NeedsHuman(_)));
    }

    #[tokio::test]
    async fn a_mission_that_stops_short_tries_another_way_with_advice_instead_of_calling_the_user() {
        super::super::notify::silence_for_tests();
        let (work, state) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let server = MockServer::start(Vec::new()).await;
        // It gives up at once, every time; its advisers have an idea.
        *server.router.lock().unwrap() = Some(Box::new(|body: &Value| {
            let first = body["messages"].to_string();
            Some(Reply::Text(if first.contains("You are adviser") { "Use the prebuilt weights: they need no training.".into() } else { "I stop here.".into() }))
        }));
        let mut config = test_config();
        config.stall_pause_secs = 1;
        let daemon = Daemon::new(state.path().into(), config, factory(server.url.clone()), crate::swarm::Pool::new(1));
        let mut wanted = spec(work.path());
        wanted.ledger = true;
        let id = daemon.submit(wanted).unwrap().id;
        let first = until(&daemon, &id, Status::Parked, 60).await;
        assert_eq!((first.stalls, first.attention.is_none()), (1, true), "{:?}", first.events);
        assert!(matches!(first.waits[0].condition, Condition::Time { .. }));
        assert!(first.events.iter().any(|e| e.text.contains("tries another way")), "{:?}", first.events);
        assert!(!daemon.attention().iter().any(|i| i.needs_you()), "nothing is asked of the user");
        let deadline = Instant::now() + Duration::from_secs(90);
        while daemon.mission(&id).unwrap().stalls < 3 {
            assert!(Instant::now() < deadline, "{:?}", daemon.mission(&id).unwrap().events);
            daemon.tick().await;
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let bodies: Vec<String> = server.bodies.lock().unwrap().iter().map(|b| b["messages"].to_string()).collect();
        assert!(bodies.iter().any(|b| b.contains("stopped short of its goal once in a row") && b.contains("take another way")), "the second try hears why");
        assert!(bodies.iter().any(|b| b.contains("<stalled>") && b.contains("Use the prebuilt weights")), "the third hears its advisers");
        // It does not give up by itself, however often: it waits longer.
        daemon.update(&id, |r| r.stalls = 40);
        let deadline = Instant::now() + Duration::from_secs(60);
        while daemon.mission(&id).unwrap().stalls < 41 {
            assert!(Instant::now() < deadline, "{:?}", daemon.mission(&id).unwrap().events);
            daemon.tick().await;
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let waits = until(&daemon, &id, Status::Parked, 60).await;
        assert!(waits.attention.is_none() && matches!(waits.waits[0].condition, Condition::Time { .. }), "{waits:?}");
        assert!(waits.events.last().unwrap().text.contains("tries another way in 6h"), "{:?}", waits.events.last());
        daemon.steer(&id, "Try the other library.").unwrap();
        assert_eq!(daemon.mission(&id).unwrap().stalls, 0);
        daemon.stop(&id).unwrap();
        let _ = std::fs::remove_dir_all(crate::sessions::project_sessions_dir(work.path()));
    }

    #[tokio::test]
    async fn two_missions_in_one_project_get_their_own_answers_and_cancel_is_final() {
        super::super::notify::silence_for_tests();
        let work = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        let ask = json!({"questions": [{"question": "Which license?", "header": "License", "options": [{"label": "MIT", "description": "short"}, {"label": "GPL", "description": "copyleft"}], "default": "MIT", "impact": "divergent"}]});
        let wait = json!({"condition": {"type": "time", "after_secs": 3600}, "reason": "waiting for the answer"});
        let mut replies = Vec::new();
        for _ in 0..2 {
            replies.push(Reply::Tool { name: "AskUserQuestion".into(), input: ask.clone() });
            replies.push(Reply::Tool { name: "Wait".into(), input: wait.clone() });
        }
        for _ in 0..4 {
            replies.push(Reply::Tool { name: "Wait".into(), input: wait.clone() });
        }
        let server = MockServer::start(replies).await;
        let daemon = Daemon::new(state.path().into(), test_config(), asking_factory(server.url.clone()), crate::swarm::Pool::new(1));
        let mut ids = Vec::new();
        for _ in 0..2 {
            let mut wanted = spec(work.path());
            wanted.ledger = true;
            let id = daemon.submit(wanted).unwrap().id;
            until(&daemon, &id, Status::Parked, 30).await;
            ids.push(id);
        }
        let names: Vec<String> = ids.iter().map(|id| daemon.mission(id).unwrap().steward().to_string()).collect();
        assert_ne!(names[0], names[1]);
        // Paused, both still say what they wait for, and take the answer.
        assert_eq!(daemon.pause_all(), 2);
        let asked: Vec<_> = daemon.attention().into_iter().filter(|i| i.kind == crate::attention::Kind::Question).collect();
        assert_eq!(asked.len(), 2, "{asked:?}");
        assert!(asked.iter().all(|i| ids.contains(&i.mission) && i.reply_command().is_some()));
        for (id, answer) in ids.iter().zip(["MIT", "GPL"]) {
            daemon.answer(id, "Q1", answer).unwrap();
        }
        assert_eq!(daemon.resume_all(), 2);
        for (id, answer) in ids.iter().zip(["MIT", "GPL"]) {
            until(&daemon, id, Status::Parked, 30).await;
            let ledger = daemon.ledger(&daemon.mission(id).unwrap()).unwrap();
            assert_eq!(ledger.ext.questions[0].answer, answer, "{id}");
        }
        // Cancelled while paused: `resume all` leaves it.
        daemon.pause_all();
        daemon.stop(&ids[0]).unwrap();
        assert_eq!(daemon.resume_all(), 1);
        assert_eq!(daemon.mission(&ids[0]).unwrap().status, Status::Stopped);
        daemon.stop(&ids[1]).unwrap();
        // An agent of a mission does not cancel missions.
        let session = daemon.mission(&ids[1]).unwrap().session_id.unwrap();
        let agent = crate::security::daemon_guard::Peer { agent_session: Some(session), ..Default::default() };
        assert_eq!(daemon.handle(json!({"op": "stop", "id": ids[0]}), &agent).await["ok"], json!(false));
        let _ = std::fs::remove_dir_all(crate::sessions::project_sessions_dir(work.path()));
    }
}
