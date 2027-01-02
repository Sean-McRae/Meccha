//! How the session stands: told on every change, at most five times a
//! second, and changed from outside by `set` and `stop`.

use super::{closed, lock};
use crate::agent::Agent;
use crate::attention::Kind;
use crate::config::PermissionMode;
use crate::filling::Filling;
use crate::models::Effort;
use crate::tools::{SubagentRecord, ToolContext};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// What is known of the agent, which is busy most of the time.
#[derive(Clone)]
pub(super) struct Seen {
    pub(super) ctx: ToolContext,
    pub(super) model: String,
    pub(super) filling: Filling,
    pub(super) messages: usize,
    pub(super) session: Option<crate::sessions::SessionStore>,
    pub(super) system_prompt: String,
    pub(super) allowed_tools: Option<Vec<String>>,
    pub(super) disallowed_tools: Vec<String>,
    title: Option<String>,
    trust: &'static str,
}

static SEEN: Mutex<Option<Seen>> = Mutex::new(None);

/// A state is due although nothing may have changed.
static ASKED: AtomicBool = AtomicBool::new(false);

const APART: Duration = Duration::from_millis(200);
/// Lines of a background command in the state.
const TAIL: usize = 5;

/// Look at the agent: its session, its model, how full its context is.
pub(crate) fn watch(agent: &Agent) {
    if agent.depth > 0 {
        return;
    }
    super::set_session(&agent.session_id);
    let before = lock(&SEEN).as_ref().filter(|seen| super::turn_open() && seen.ctx.session_id == agent.session_id).map(|seen| seen.trust);
    let trust = before.unwrap_or_else(|| {
        let restricted = crate::security::trust::state(&agent.runtime.config_dir, &agent.runtime.cwd).restricted();
        if restricted { "restricted" } else { "trusted" }
    });
    let seen = Seen {
        // A sender kept here would keep a turn's renderer waiting.
        ctx: ToolContext { event_tx: None, ..agent.tool_context() },
        model: agent.model.clone(),
        filling: Filling::of(agent),
        messages: agent.messages.len(),
        session: agent.session.clone(),
        system_prompt: agent.system_prompt.clone(),
        allowed_tools: agent.allowed_tools.clone(),
        disallowed_tools: agent.disallowed_tools.clone(),
        title: agent.session_meta().and_then(|meta| meta.title.clone()),
        trust,
    };
    *lock(&SEEN) = Some(seen);
    let early = lock(&AUTONOMY).take();
    if let Some((on, how)) = early {
        autonomy(on, how);
    }
}

pub(super) fn seen() -> Option<Seen> {
    lock(&SEEN).clone()
}

/// How many things wait for the person anywhere: what this session asks, and
/// what its mission and the others left for them. That is read from disk, so
/// once a second at most.
fn needs() -> usize {
    static LEFT: Mutex<Option<(Instant, Vec<String>)>> = Mutex::new(None);
    let mut left = lock(&LEFT);
    if left.as_ref().is_none_or(|(at, _)| at.elapsed() >= Duration::from_secs(1)) {
        // The dialogs of this session are its open questions.
        let items = crate::attention::needs_you().into_iter().filter(|item| item.kind != Kind::Permission);
        *left = Some((Instant::now(), items.map(|item| item.detail).collect()));
    }
    let left = left.as_ref().map_or(&[][..], |(_, items)| items);
    super::asks::count() + left.iter().filter(|text| !super::asks::asks(text)).count()
}

fn ask() {
    ASKED.store(true, Ordering::SeqCst);
}

/// Tell every change from now on.
pub(super) fn start() {
    std::thread::spawn(|| {
        let mut last = String::new();
        while !closed() {
            let asked = ASKED.swap(false, Ordering::SeqCst);
            if let Some(state) = now() {
                let text = state.to_string();
                if asked || text != last {
                    super::emit(state);
                    last = text;
                }
            }
            std::thread::sleep(APART);
        }
    });
}

/// The end of what a background command has printed.
fn tail(path: &std::path::Path) -> Vec<String> {
    use std::io::{Read as _, Seek as _, SeekFrom};
    let read = || -> std::io::Result<Vec<u8>> {
        let mut file = std::fs::File::open(path)?;
        let len = file.metadata()?.len();
        file.seek(SeekFrom::Start(len.saturating_sub(4096)))?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        Ok(bytes)
    };
    let text = meccha_sys::term::decode(&read().unwrap_or_default());
    let lines: Vec<String> = text.lines().map(|line| crate::render::sanitize(line).trim_end().to_string()).filter(|line| !line.is_empty()).collect();
    lines[lines.len().saturating_sub(TAIL)..].to_vec()
}

/// When a background command was first seen to have ended.
fn ended_at(task: &crate::tools::BackgroundTask, status: &str) -> Option<String> {
    static ENDED: Mutex<Vec<(PathBuf, String)>> = Mutex::new(Vec::new());
    if status == "running" {
        return None;
    }
    let mut ended = lock(&ENDED);
    if let Some((_, at)) = ended.iter().find(|(path, _)| *path == task.output_path) {
        return Some(at.clone());
    }
    let at = chrono::Utc::now().to_rfc3339();
    ended.push((task.output_path.clone(), at.clone()));
    Some(at)
}

/// What is told of a helper beside its session. Its tokens only when it is
/// done: until then its `agent` lines count them, and each would be a change.
pub(crate) fn about(a: &SubagentRecord) -> Value {
    let mut facts = json!({"id": a.id, "parent_id": a.parent_id, "agent_type": a.agent_type, "description": a.description, "model": a.model, "status": a.status, "started_at": a.started_at, "tool_calls": a.tool_calls});
    if crate::tools::screens::has(&a.id) {
        facts["screen"] = json!("own");
    }
    if a.status != "running" {
        facts["duration_ms"] = json!(a.duration_ms);
        facts["tokens"] = json!(super::events::tokens(&a.id));
    }
    if let Some(called) = crate::tools::tell::name_of(&a.id).or_else(|| Some(a.called.clone()).filter(|name| !name.is_empty())) {
        facts["called"] = json!(called);
    }
    facts
}

fn now() -> Option<Value> {
    let seen = seen()?;
    let (state, permissions) = (&seen.ctx.state, &seen.ctx.permissions);
    let effort = seen.ctx.runtime.provider.models.resolve(&seen.model).profile.effort.default;
    let modes: Vec<String> = crate::interactive::modes_here(permissions).iter().map(|(mode, _)| mode.to_string()).collect();
    let mut background: Vec<crate::tools::BackgroundTask> = lock(&state.background).values().cloned().collect();
    background.sort_by(|a, b| a.started_at.cmp(&b.started_at).then_with(|| a.id.cmp(&b.id)));
    let tasks: Vec<Value> = background
        .iter()
        .map(|task| {
            let status = lock(&task.status).clone();
            json!({"id": task.id, "command": task.command, "description": task.description, "status": status, "started_at": task.started_at, "ended_at": ended_at(task, &status), "tail": tail(&task.output_path)})
        })
        .collect();
    let agents: Vec<Value> = lock(&state.subagents).iter().map(about).collect();
    let mission = lock(&state.mission).as_ref().map(|m| {
        let criteria: Vec<Value> = m.criteria.iter().map(|c| json!({"id": c.id, "text": c.text, "status": c.status})).collect();
        let sends = crate::mission::grants::sends_facts(m, &seen.ctx.session_dir);
        json!({"goal": m.goal, "criteria": criteria, "phase": m.status, "next": m.next_steps, "blockers": m.blockers, "sends": sends})
    });
    // Models keep one of two lists.
    let mut todos = lock(&state.todos).clone();
    if todos.is_empty() {
        todos = lock(&state.tasks).clone();
        for todo in &mut todos {
            todo["content"] = todo["subject"].clone();
        }
    }
    Some(json!({
        "type": "state",
        "session_id": seen.ctx.session_id,
        "mode": permissions.chosen_mode().to_string(),
        "modes": modes,
        "autonomy": if permissions.chose_full_autonomy() { "full" } else { "ask" },
        "model": seen.model,
        "effort": effort.map(Effort::as_str),
        "context": seen.filling.facts(),
        "todos": todos,
        "tasks": tasks,
        "agents": agents,
        "mission": mission,
        // Which brain this chat works with; `rev` grows with every change.
        "brain": state.brain.brain().map(|b| json!({"id": b.about.id, "name": b.about.name, "rev": b.rows})),
        "needs": needs(),
        "title": seen.title,
        "trust": seen.trust,
        // Grows with every skill, command, plugin and server that comes or goes.
        "abilities": seen.ctx.runtime.abilities.changes(),
        "new_skills": crate::abilities::new_skills(&seen.ctx.runtime),
        "listening": crate::tools::listen::now_here(&seen.ctx.session_id),
        "listening_waits": crate::tools::listen::waits_here(&seen.ctx.session_id),
        "watching": crate::tools::watch::now_here(&seen.ctx.session_id),
        "camera": crate::tools::watch::camera_state(&seen.ctx),
        "recording": crate::tools::record::now_here(&seen.ctx.session_id),
    }))
}

// ── `set` ───────────────────────────────────────────────────────────────

/// A model or an effort that is to be used from the next call on.
#[derive(Default)]
struct Wanted {
    /// None inside: the one of the configuration.
    model: Option<Option<String>>,
    effort: Option<Option<Effort>>,
}

static WANTED: Mutex<Wanted> = Mutex::new(Wanted { model: None, effort: None });

/// Said before the session had begun.
static AUTONOMY: Mutex<Option<(bool, &'static str)>> = Mutex::new(None);

/// The person switched full autonomy in the app: it counts for the very next
/// step, also of helpers, and for the questions that are open (see
/// [`super::asks::End::Freed`]).
fn autonomy(on: bool, how: &'static str) {
    let Some(permissions) = lock(&SEEN).as_ref().map(|seen| seen.ctx.permissions.clone()) else {
        *lock(&AUTONOMY) = Some((on, how));
        return;
    };
    if let Err(why) = permissions.choose_full_autonomy(on, how) {
        super::notice(&why);
    }
}

/// The person clicked the camera button.
pub(super) fn camera(on: bool) {
    match seen() {
        Some(seen) => crate::tools::watch::click(&seen.ctx, on),
        None => super::notice("The camera can be opened once the session has begun"),
    }
    ask();
}

/// Whether full autonomy would do nothing in the mode this is.
pub(super) fn holds_autonomy_back() -> bool {
    lock(&SEEN).as_ref().is_some_and(|seen| seen.ctx.permissions.holds_autonomy_back())
}

/// Whether the person chose that nothing waits for them.
pub(super) fn nothing_waits() -> bool {
    lock(&SEEN).as_ref().is_some_and(|seen| seen.ctx.permissions.nothing_waits())
}

pub(crate) fn set_waits() -> bool {
    let wanted = lock(&WANTED);
    wanted.model.is_some() || wanted.effort.is_some()
}

/// Change what is given. The mode counts for the very next check; a model
/// and an effort for the next call, which the turn makes at once when the
/// one it waits for has brought nothing yet.
pub(super) fn set(said: &Value) {
    let text = |key: &str| said[key].as_str().unwrap_or("").trim();
    // `null` means the default; a key that is not there, nothing.
    let default = |key: &str| said.get(key).is_some_and(Value::is_null);
    let (mode, model, effort) = (text("mode"), text("model"), text("effort"));
    if !mode.is_empty() {
        let permissions = lock(&SEEN).as_ref().map(|seen| seen.ctx.permissions.clone());
        match (mode.parse::<PermissionMode>(), permissions) {
            (Ok(PermissionMode::Sandbox), Some(permissions)) if !permissions.sandbox_available() => super::notice("There is no sandbox on this system; the mode is unchanged"),
            (Ok(mode), Some(permissions)) => permissions.set_users_mode(mode),
            (Err(err), _) => super::notice(&format!("The mode is unchanged: {err:#}")),
            _ => {}
        }
    }
    match (text("autonomy"), default("autonomy")) {
        ("", false) => {}
        ("full", _) => autonomy(true, "in the app, for this session"),
        ("ask", _) => autonomy(false, "in the app, for this session"),
        ("", true) => autonomy(crate::security::agreed::app_config().is_ok_and(|app| crate::tools::computer::full_autonomy(&app)), "in their settings"),
        (other, _) => super::notice(&format!("Full autonomy is unchanged: '{other}' is none of ask, full")),
    }
    let level = if default("effort") { Some(None) } else { Effort::parse(effort).map(Some) };
    if !effort.is_empty() && level.is_none() {
        super::notice(&format!("The effort is unchanged: '{effort}' is none of off, low, medium, high, max"));
    }
    let model = if default("model") { Some(None) } else { (!model.is_empty()).then(|| Some(model.to_string())) };
    if model.is_none() && level.is_none() {
        return ask();
    }
    {
        let mut wanted = lock(&WANTED);
        wanted.model = model.or(wanted.model.take());
        wanted.effort = level.or(wanted.effort);
    }
    crate::input::look_again();
    super::waiting::wake();
}

/// Use what was set. True when that changes who answers.
pub(crate) async fn apply(agent: &mut Agent) -> bool {
    let Wanted { model, effort } = std::mem::take(&mut *lock(&WANTED));
    if model.is_none() && effort.is_none() {
        return false;
    }
    if let Some(effort) = effort {
        agent.runtime.provider.models.set_effort(effort);
    }
    let before = agent.model.clone();
    if let Some(model) = model {
        if let Some(model) = model.or_else(|| usual_model(agent)) {
            crate::interactive::use_model(agent, &model).await;
        }
    }
    let changed = agent.model != before;
    watch(agent);
    ask();
    changed
}

/// The model a session begins with when none is asked for.
fn usual_model(agent: &Agent) -> Option<String> {
    let saved = || crate::config::resolve_provider(&Default::default()).ok().map(|resolved| resolved.config.model);
    agent.runtime.loaded.settings.model.clone().or_else(saved).filter(|model| !model.trim().is_empty())
}

// ── `get` and `stop` ────────────────────────────────────────────────────

pub(super) fn get(id: Value, said: &Value) {
    let text = |key: &str| said[key].as_str().unwrap_or("").to_string();
    let (what, agent_id, task_id, before) = (text("what"), text("agent_id"), text("task_id"), said["before"].as_u64());
    tokio::spawn(async move {
        let found = match what.as_str() {
            "commands" => {
                // What somebody put there since the last step is meant too.
                if let Some(runtime) = runtime() {
                    crate::abilities::look_again(&runtime);
                }
                Ok(commands())
            }
            "state" => now().ok_or_else(|| "the session has not begun".to_string()),
            "models" => models().await,
            "agent" => helper_record(&agent_id).map(|record| super::helper::session(&record).0),
            "agents" => helpers().map(|all| all.iter().map(told).collect()),
            "words" => words(),
            "output" => job(&task_id).and_then(|task| super::job::output(&task, before)),
            other => Err(format!("'{other}' is none of commands, state, models, agent, agents, words, output")),
        };
        let mut event = json!({"type": "got", "id": id, "what": what});
        match found {
            Ok(value) => event["value"] = value,
            Err(why) => event["error"] = json!(why),
        }
        super::emit(event);
    });
}

fn runtime() -> Option<std::sync::Arc<crate::runtime::Runtime>> {
    lock(&SEEN).as_ref().map(|seen| seen.ctx.runtime.clone())
}

pub(crate) fn commands() -> Value {
    let all = crate::interactive::complete::published();
    let there = runtime().map(|runtime| runtime.now());
    all.iter()
        .map(|entry| {
            let subcommands: Vec<Value> = entry.subcommands.iter().map(|(name, about)| json!({"name": name, "description": super::keys_as_commands(about)})).collect();
            let mut said = json!({"name": entry.name, "description": super::keys_as_commands(&entry.description), "group": entry.group, "subcommands": subcommands});
            let others = crate::interactive::complete::other_names(entry.command_plain());
            if !others.is_empty() {
                said["aliases"] = json!(others);
            }
            if let Some(skill) = there.as_ref().filter(|_| entry.group == "Skills").and_then(|now| now.skills.get(entry.command_plain())) {
                said["kind"] = json!("skill");
                let changed = std::fs::metadata(&skill.path).ok().and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
                said["plugin"] = json!(skill.plugin.as_ref().map(|p| &p.name));
                said["changed"] = json!(changed.map(|d| d.as_millis() as u64));
            }
            said
        })
        .collect()
}

async fn models() -> Result<Value, String> {
    let runtime = lock(&SEEN).as_ref().map(|seen| seen.ctx.runtime.clone()).ok_or("the session has not begun")?;
    let list = runtime.provider.list_models().await.map_err(|err| crate::render::friendly_error(&format!("{err:#}")))?;
    serde_json::to_value(&list.models).map_err(|err| err.to_string())
}

/// One helper of this session, also one from before it was opened again.
pub(super) fn helper_record(id: &str) -> Result<SubagentRecord, String> {
    let ctx = lock(&SEEN).as_ref().map(|seen| seen.ctx.clone()).ok_or("the session has not begun")?;
    if id.is_empty() {
        return Err("say which helper in agent_id".into());
    }
    let running = lock(&ctx.state.subagents).iter().find(|record| record.id == id).cloned();
    running
        .or_else(|| crate::agent::saved_helpers(&ctx.session_dir, &ctx.session_id).into_iter().find(|record| record.id == id))
        .ok_or_else(|| format!("there is no helper {id}"))
}

/// The same for a list that is asked for: with the beginning of its answer,
/// which its `agent` line gave while the session ran.
pub(crate) fn told(a: &SubagentRecord) -> Value {
    let mut facts = about(a);
    if a.status != "running" {
        facts["summary"] = json!(a.report.chars().take(600).collect::<String>());
    }
    facts
}

/// What the agents of this session wrote to each other, from its first turn on.
fn words() -> Result<Value, String> {
    let ctx = lock(&SEEN).as_ref().map(|seen| seen.ctx.clone()).ok_or("the session has not begun")?;
    Ok(json!(crate::tools::tell::kept(&ctx.session_id, &ctx.session_dir.with_extension("jsonl"), &helpers()?)))
}

/// Every helper this session ever had, the oldest first.
fn helpers() -> Result<Vec<SubagentRecord>, String> {
    let ctx = lock(&SEEN).as_ref().map(|seen| seen.ctx.clone()).ok_or("the session has not begun")?;
    let mut now = lock(&ctx.state.subagents).clone();
    for record in &mut now {
        record.called = crate::tools::tell::name_of(&record.id).unwrap_or_default();
    }
    let mut all = crate::agent::saved_helpers(&ctx.session_dir, &ctx.session_id);
    all.retain(|saved| !now.iter().any(|record| record.id == saved.id));
    all.extend(now);
    Ok(all)
}

fn job(id: &str) -> Result<crate::tools::BackgroundTask, String> {
    let state = lock(&SEEN).as_ref().map(|seen| seen.ctx.state.clone()).ok_or("the session has not begun")?;
    let task = lock(&state.background).get(id).cloned();
    task.ok_or_else(|| format!("there is no background command {id}"))
}

/// Tell what a background command prints, or no longer.
pub(super) fn watch_job(id: &str, on: bool) {
    match job(id) {
        Ok(task) => super::job::watch(task, on),
        Err(why) if on => super::emit(json!({"type": "job", "task_id": id, "error": why})),
        Err(_) => {}
    }
}

/// Stop one background command or one helper.
pub(super) fn stop(id: &str) {
    let Some(ctx) = lock(&SEEN).as_ref().map(|seen| seen.ctx.clone()) else { return };
    if lock(&ctx.state.background).contains_key(id) {
        let id = id.to_string();
        tokio::spawn(async move {
            let outcome = crate::tools::execute_tool(&ctx, "TaskStop", &json!({"task_id": id})).await;
            if outcome.is_error {
                super::notice(&outcome.output);
            }
            ask();
        });
    } else if lock(&ctx.state.subagents).iter().any(|record| record.id == id) {
        crate::agent_control::stop(id);
        ask();
    } else {
        super::notice(&format!("Nothing runs under the name {id}"));
    }
}
