//! Daemon missions: the durable record of each one (`missions/<id>.json`)
//! and the "what changed while you slept" delta a woken agent starts from.
//!
//! API for the missions layer: [`MissionSpec`] is what `/mission` (or
//! `meccha mission`) submits; send it with `client::submit` (over the
//! control socket) or `server::Daemon::submit` in-process.

use super::budget::Spend;
use super::wake::Wait;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// Submitted, not started yet.
    Queued,
    /// An agent is working on it now.
    Running,
    /// Asleep on wake-up conditions; holds no slot and no memory.
    Parked,
    /// The goal is met (or, without a ledger, the run finished).
    Done,
    /// The human stopped it.
    Stopped,
    /// It needs the human: a decision or permission only they can give,
    /// an exhausted budget, or an escalated crash. A turn that merely ended
    /// with the goal open parks and tries another way.
    NeedsHuman,
}

impl Status {
    pub fn label(self) -> &'static str {
        match self {
            Status::Queued => "queued",
            Status::Running => "running",
            Status::Parked => "parked",
            Status::Done => "done",
            Status::Stopped => "stopped",
            Status::NeedsHuman => "needs you",
        }
    }

    pub fn is_finished(self) -> bool {
        matches!(self, Status::Done | Status::Stopped)
    }
}

/// What a submitter asks for.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct MissionSpec {
    pub goal: String,
    pub cwd: PathBuf,
    /// Model to pin (default: the configured one). Swaps happen only at a
    /// wake-up (a shift).
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub permission_mode: Option<crate::config::PermissionMode>,
    /// Track the goal in the harness ledger (the mission gate keeps the
    /// agent going until it is met). Default on.
    #[serde(default = "yes")]
    pub ledger: bool,
    /// Commands that work inside the project run without asking. Pushes,
    /// deploys and messages still wait for the user.
    #[serde(default)]
    pub allow_commands: bool,
    /// Programs, the browser and listening without a question, or not;
    /// their settings say it where this does not.
    #[serde(default)]
    pub full_autonomy: Option<bool>,
}

fn yes() -> bool {
    true
}

/// The world as the agent left it when it went to sleep.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct ParkSnapshot {
    pub at: String,
    #[serde(default)]
    pub head: Option<String>,
    #[serde(default)]
    pub porcelain: String,
    #[serde(default)]
    pub model: String,
    /// Job id → state label when parked.
    #[serde(default)]
    pub jobs: Vec<(String, String)>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Event {
    pub at: String,
    pub kind: String,
    pub text: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MissionRecord {
    pub id: String,
    pub goal: String,
    pub cwd: PathBuf,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub session_dir: Option<PathBuf>,
    /// The pinned model ("" = configured default at first start).
    #[serde(default)]
    pub model: String,
    pub status: Status,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default)]
    pub waits: Vec<Wait>,
    #[serde(default)]
    pub parked: Option<ParkSnapshot>,
    /// Crash times (Unix seconds) inside the supervisor window.
    #[serde(default)]
    pub crashes: Vec<i64>,
    #[serde(default)]
    pub restarts: u32,
    #[serde(default)]
    pub spend: Spend,
    #[serde(default = "yes")]
    pub ledger: bool,
    #[serde(default)]
    pub permission_mode: Option<crate::config::PermissionMode>,
    /// What the user themselves chose when they started it.
    #[serde(default, skip_serializing_if = "crate::mission::chosen::Chosen::is_empty")]
    pub chosen: crate::mission::chosen::Chosen,
    /// Started without full autonomy, also where their settings have it.
    #[serde(default)]
    pub autonomy_off: bool,
    /// Status changes, crashes, wake-ups, model swaps: what the digest reads.
    #[serde(default)]
    pub events: Vec<Event>,
    #[serde(default)]
    pub last_result: String,
    /// Why it needs the human, when it does.
    #[serde(default)]
    pub attention: Option<String>,
    /// Steers that arrived while it was asleep, delivered on wake.
    #[serde(default)]
    pub pending_steers: Vec<String>,
    /// The name this mission speaks under on its project's Talk
    /// (`steward`, `steward-2`, …): its own for as long as it is open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub talk_name: Option<String>,
    /// Times in a row the model server failed before answering anything.
    #[serde(default)]
    pub outages: u32,
    /// Times in a row it stopped short of its goal with nothing new proven,
    /// why the last time, and the most goals it had proven at a stop.
    #[serde(default)]
    pub stalls: u32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub stalled_on: String,
    #[serde(default)]
    pub proven: usize,
    /// Restart from the brief alone at the next activation (cold restart).
    #[serde(default)]
    pub cold_restart: bool,
}

const MAX_EVENTS: usize = 500;

impl MissionRecord {
    pub fn new(spec: &MissionSpec) -> Self {
        let now = super::now_iso();
        let id = uuid::Uuid::new_v4().simple().to_string()[..12].to_string();
        Self {
            id,
            goal: spec.goal.trim().to_string(),
            cwd: spec.cwd.clone(),
            session_id: None,
            session_dir: None,
            model: spec.model.clone().unwrap_or_default(),
            status: Status::Queued,
            created_at: now.clone(),
            updated_at: now,
            waits: Vec::new(),
            parked: None,
            crashes: Vec::new(),
            restarts: 0,
            spend: Spend::default(),
            ledger: spec.ledger,
            permission_mode: spec.permission_mode,
            chosen: Default::default(),
            autonomy_off: spec.full_autonomy == Some(false),
            events: Vec::new(),
            last_result: String::new(),
            attention: None,
            pending_steers: Vec::new(),
            talk_name: None,
            outages: 0,
            stalls: 0,
            stalled_on: String::new(),
            proven: 0,
            cold_restart: false,
        }
    }

    pub fn event(&mut self, kind: &str, text: impl Into<String>) {
        self.events.push(Event { at: super::now_iso(), kind: kind.to_string(), text: text.into() });
        if self.events.len() > MAX_EVENTS {
            let drop = self.events.len() - MAX_EVENTS;
            self.events.drain(..drop);
        }
        self.updated_at = super::now_iso();
    }

    pub fn set_status(&mut self, status: Status, why: &str) {
        if self.status != status {
            self.status = status;
            self.event("status", format!("{}{}", status.label(), if why.is_empty() { String::new() } else { format!(": {why}") }));
        }
    }

    /// Who the user speaks to when they steer this mission.
    pub fn steward(&self) -> &str {
        self.talk_name.as_deref().unwrap_or(crate::talk::STEWARD)
    }

    pub fn created(&self) -> chrono::DateTime<chrono::Local> {
        chrono::DateTime::parse_from_rfc3339(&self.created_at)
            .map(|t| t.with_timezone(&chrono::Local))
            .unwrap_or_else(|_| chrono::Local::now())
    }

    pub fn short_id(&self) -> &str {
        &self.id[..self.id.len().min(8)]
    }
}

pub fn missions_dir(state_dir: &Path) -> PathBuf {
    state_dir.join("missions")
}

pub fn save(state_dir: &Path, record: &MissionRecord) -> anyhow::Result<()> {
    super::write_durable(&missions_dir(state_dir).join(format!("{}.json", record.id)), &serde_json::to_vec_pretty(record)?)
}

pub fn load_all(state_dir: &Path) -> Vec<MissionRecord> {
    let Ok(entries) = std::fs::read_dir(missions_dir(state_dir)) else { return Vec::new() };
    let mut out: Vec<MissionRecord> = entries
        .flatten()
        .filter(|e| e.path().extension().and_then(|x| x.to_str()) == Some("json"))
        .filter_map(|e| super::read_durable(&e.path()))
        .collect();
    out.sort_by(|a, b| a.created_at.cmp(&b.created_at));
    out
}

// ── Sleeping and waking ─────────────────────────────────────────────────────

fn git(cwd: &Path, args: &[&str]) -> Option<String> {
    crate::shift::git(cwd, args)
}

/// What the world looks like as the agent goes to sleep.
pub fn snapshot(cwd: &Path, session_dir: Option<&Path>, model: &str) -> ParkSnapshot {
    ParkSnapshot {
        at: super::now_iso(),
        head: crate::shift::head_commit(cwd),
        porcelain: git(cwd, &["status", "--porcelain"]).unwrap_or_default(),
        model: model.to_string(),
        jobs: session_dir
            .map(|dir| super::jobs::all(dir).into_iter().map(|j| (j.id.clone(), super::jobs::state(&j).label())).collect())
            .unwrap_or_default(),
    }
}

fn porcelain_paths(text: &str) -> Vec<String> {
    text.lines().filter_map(|l| l.get(3..)).map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect()
}

/// The short delta a woken agent starts from: why it woke, how long it
/// slept, git HEAD and changed files, jobs that ended, a model change.
/// Built from observations, not from the agent's notes.
pub fn wake_delta(fired: &[String], parked: Option<&ParkSnapshot>, cwd: &Path, session_dir: Option<&Path>, model: &str, steers: &[String]) -> String {
    let mut out = String::from("<wakeup>\nYou were asleep in the Meccha daemon and have just been woken (a fresh context: what follows was observed by the harness).\n");
    for what in fired {
        out.push_str(&format!("Woke because: {what}\n"));
    }
    if let Some(p) = parked {
        if let Ok(at) = chrono::DateTime::parse_from_rfc3339(&p.at) {
            let ms = (chrono::Utc::now() - at.with_timezone(&chrono::Utc)).num_milliseconds().max(0) as u64;
            out.push_str(&format!("Asleep for: {}\n", crate::theme::format_duration(ms)));
        }
        let head = crate::shift::head_commit(cwd);
        match (&p.head, &head) {
            (Some(before), Some(now)) if before != now => {
                out.push_str(&format!("Git HEAD moved: {} → {}\n", &before[..before.len().min(10)], &now[..now.len().min(10)]));
                if let Some(log) = git(cwd, &["log", "--oneline", "-n", "10", &format!("{before}..{now}")]) {
                    out.push_str(&format!("New commits:\n{}\n", log.trim()));
                }
            }
            (Some(_), Some(_)) => out.push_str("Git HEAD unchanged\n"),
            _ => {}
        }
        let before: Vec<String> = porcelain_paths(&p.porcelain);
        let now_status = git(cwd, &["status", "--porcelain"]).unwrap_or_default();
        let now: Vec<String> = porcelain_paths(&now_status);
        let changed: Vec<&String> = now.iter().filter(|f| !before.contains(f)).chain(before.iter().filter(|f| !now.contains(f))).collect();
        if !changed.is_empty() {
            let shown: Vec<String> = changed.iter().take(30).map(|s| s.to_string()).collect();
            out.push_str(&format!("Working-tree changes since you slept: {}{}\n", shown.join(", "), if changed.len() > 30 { format!(" (+{} more)", changed.len() - 30) } else { String::new() }));
        }
        if let Some(dir) = session_dir {
            for job in super::jobs::all(dir) {
                let state = super::jobs::state(&job).label();
                let was = p.jobs.iter().find(|(id, _)| *id == job.id).map(|(_, s)| s.as_str());
                if was == Some("running") && state != "running" {
                    out.push_str(&format!("Job {} {} · log {}\n", job.id, state, meccha_sys::path::shown(&job.log)));
                }
            }
        }
        if !p.model.is_empty() && p.model != model {
            out.push_str(&format!("Model changed at this shift: {} → {model}\n", p.model));
        }
    }
    for steer in steers {
        out.push_str(&format!("Message from the human while you slept:\n{steer}\n"));
    }
    out.push_str("Check the real state, then continue toward the goal. Register another Wait only on a checkable condition.\n</wakeup>");
    out
}

/// The opening prompt of a first start.
pub fn start_prompt(goal: &str) -> String {
    format!(
        "{}\n\n<daemon>\nYou are running unattended in the Meccha daemon: nobody is at the terminal and nobody will answer questions. Work toward the goal on your own. Start long jobs (builds, training, renders) with Bash run_in_background and register Wait on them instead of polling. When something you need is not ready, register Wait with a checkable condition, and first do any other work that moves the goal forward. Actions that need approval are held for the human; carry on without them.\n</daemon>",
        goal.trim()
    )
}

/// The opening prompt after a crash.
pub fn restart_prompt(goal: &str, cold: bool, recovered: &[String]) -> String {
    if cold {
        return format!(
            "{}\n\n<daemon>\nRestarted from the brief alone: earlier attempts at this mission crashed twice within the supervisor window, so their context was discarded. The workspace may hold their partial work: inspect it (git status, files, logs) before deciding what to keep. You are unattended; nobody will answer questions.\n</daemon>",
            goal.trim()
        );
    }
    let mut text = String::from("<daemon>\nThe daemon restarted you after a crash, from your saved session and journal.");
    if !recovered.is_empty() {
        text.push_str(" Calls that were running when it happened have results explaining what is known about them (re-run, reattached, or interrupted with unknown effects).");
    }
    text.push_str(" Verify the real state before continuing toward the goal.\n</daemon>");
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_round_trip_and_keep_their_history() {
        let dir = tempfile::tempdir().unwrap();
        let spec = MissionSpec { goal: "Speed up the parser".into(), cwd: dir.path().into(), ledger: true, ..Default::default() };
        let mut record = MissionRecord::new(&spec);
        record.set_status(Status::Running, "");
        record.set_status(Status::Parked, "waiting on job bg_1");
        save(dir.path(), &record).unwrap();
        let loaded = load_all(dir.path());
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].status, Status::Parked);
        assert_eq!(loaded[0].events.len(), 2);
        assert!(loaded[0].events[1].text.contains("bg_1"));
    }

    #[test]
    fn the_wake_delta_names_what_changed() {
        let dir = tempfile::tempdir().unwrap();
        let parked = ParkSnapshot { at: super::super::now_iso(), model: "small-model".into(), ..Default::default() };
        let text = wake_delta(&["Job bg_1 exited 0".into()], Some(&parked), dir.path(), None, "big-model", &["also update docs".into()]);
        assert!(text.contains("Woke because: Job bg_1 exited 0"), "{text}");
        assert!(text.contains("Model changed at this shift: small-model → big-model"), "{text}");
        assert!(text.contains("also update docs"), "{text}");
    }
}
