//! Missions, steering and the absent human.
//!
//! A mission is the persisted ledger in `harness::Mission`; this module adds
//! what lets it run without the human at the keyboard:
//!
//! - the **charter** (estimate, non-goals, budget, stop rule), versioned,
//!   written by the agent when it promotes a request to a mission itself or
//!   by the user (`/mission edit`);
//! - the **decision log**: every steer, quick request, charter change,
//!   assumption, decision and held action, shown to every agent through the
//!   turn context;
//! - **questions with deadlines**: AskUserQuestion during a mission never
//!   blocks; the question waits for the human until its deadline, then the
//!   agent decides it itself ([`decide`]), knowing what independent advisers
//!   say ([`collective`]); what cannot be undone stays the human's;
//! - **decision records** with the rollback checkpoint taken right before
//!   acting, so the human can overrule one later;
//! - **held actions**: irreversible or external actions the agent may
//!   not take, queued for the human;
//! - **lines of work** with their own kill criteria and the **best result
//!   so far**.
//!
//! None of it adds prompt text, model calls or checks without a live
//! mission. It builds on the daemon's APIs (`src/daemon/*`): held actions
//! are stored with `daemon::held` (mirrored here for the turn context),
//! notifications go through `daemon::notify`, option worktrees are
//! registered with `daemon::janitor`, and checkable waits are the daemon's
//! `Wait` tool. The daemon steers a running agent through [`steer`],
//! [`control`] and [`answer`] (keyed by session id).

use crate::harness::Mission;
use anyhow::{anyhow, bail, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub mod chosen;
pub mod collective;
pub mod decide;
pub mod grants;

fn now_iso() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

fn clip(text: &str, max: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max {
        return flat;
    }
    let cut: String = flat.chars().take(max.saturating_sub(1)).collect();
    format!("{cut}…")
}

pub(crate) fn parse_time(text: &str) -> Option<chrono::DateTime<chrono::Utc>> {
    chrono::DateTime::parse_from_rfc3339(text).ok().map(|t| t.with_timezone(&chrono::Utc))
}

/// `1h 5m`, `12m`, `40s`.
static WAITING_FOR_ANSWER: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Set while the main agent waits for a question's deadline or the user
/// (the status line says so instead of `waiting for model`).
pub fn set_waiting_for_answer(on: bool) {
    WAITING_FOR_ANSWER.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn waiting_for_answer() -> bool {
    WAITING_FOR_ANSWER.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn short_duration(secs: i64) -> String {
    let secs = secs.max(0);
    if secs >= 86_400 {
        format!("{}d {}h", secs / 86_400, (secs % 86_400) / 3600)
    } else if secs >= 3600 {
        let m = (secs % 3600) / 60;
        if m == 0 { format!("{}h", secs / 3600) } else { format!("{}h {m}m", secs / 3600) }
    } else if secs >= 60 {
        format!("{}m", (secs + 30) / 60)
    } else {
        format!("{secs}s")
    }
}

/// Local wall-clock time of an RFC 3339 stamp (`14:05`).
pub fn clock(stamp: &str) -> String {
    parse_time(stamp)
        .map(|t| t.with_timezone(&chrono::Local).format("%H:%M").to_string())
        .unwrap_or_else(|| stamp.to_string())
}

// ───────────────────────────── settings ─────────────────────────────

/// `"missions": {…}` in settings.json.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MissionSettings {
    /// Seconds a question waits for the human when someone is at the
    /// terminal (default 300).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question_deadline_secs: Option<u64>,
    /// Seconds when no one is (headless, daemon, a mission marked
    /// unattended). Default 0: decide at once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unattended_deadline_secs: Option<u64>,
    /// Independent advisers heard on an unanswered question, 3–5 (default 3).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collective_size: Option<usize>,
    /// Models the advisers use in turn (default: the session's model).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub collective_models: Vec<String>,
    /// Longest the agent waits in-process on a checkable condition before
    /// ending its turn (default 3600).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_inline_wait_secs: Option<u64>,
    /// Seconds without focus or a key after which the user counts as away:
    /// questions then follow the unattended rule (default 600).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub away_after_secs: Option<u64>,
    /// Blind agents asked for a distinguishing command when the checks
    /// cannot tell prepared options apart (default 2; 0 turns it off).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub distinguishers: Option<usize>,
    /// Recombine the advisers' answers (recursive self-aggregation) when
    /// evidence, the audit and the weighted vote leave a tie (default on).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aggregate_ties: Option<bool>,
}

impl MissionSettings {
    pub fn merge(&mut self, other: MissionSettings) {
        if other.question_deadline_secs.is_some() {
            self.question_deadline_secs = other.question_deadline_secs;
        }
        if other.unattended_deadline_secs.is_some() {
            self.unattended_deadline_secs = other.unattended_deadline_secs;
        }
        if other.collective_size.is_some() {
            self.collective_size = other.collective_size;
        }
        if !other.collective_models.is_empty() {
            self.collective_models = other.collective_models;
        }
        if other.max_inline_wait_secs.is_some() {
            self.max_inline_wait_secs = other.max_inline_wait_secs;
        }
        if other.away_after_secs.is_some() {
            self.away_after_secs = other.away_after_secs;
        }
        if other.distinguishers.is_some() {
            self.distinguishers = other.distinguishers;
        }
        if other.aggregate_ties.is_some() {
            self.aggregate_ties = other.aggregate_ties;
        }
    }
    pub fn away_after(&self) -> u64 {
        self.away_after_secs.unwrap_or(600)
    }
    /// `unattended`: no one is present (see `presence::attended_for_question`).
    pub fn deadline_secs(&self, unattended: bool) -> u64 {
        if unattended {
            self.unattended_deadline_secs.unwrap_or(0)
        } else {
            self.question_deadline_secs.unwrap_or(300)
        }
    }
    pub fn collective(&self) -> usize {
        self.collective_size.unwrap_or(3).clamp(3, 5)
    }
    pub fn max_inline_wait(&self) -> u64 {
        self.max_inline_wait_secs.unwrap_or(3600)
    }
    pub fn distinguisher_count(&self) -> usize {
        self.distinguishers.unwrap_or(2).min(4)
    }
    pub fn aggregate_on(&self) -> bool {
        self.aggregate_ties.unwrap_or(true)
    }
}

// ───────────────────────────── ledger types ─────────────────────────────

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CharterVersion {
    pub version: u64,
    pub at: String,
    /// `agent` or `user`.
    pub by: String,
    pub change: String,
}

/// The mission's charter. The goal and acceptance criteria live in the
/// ledger itself; the charter adds scope and effort.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Charter {
    #[serde(default)]
    pub version: u64,
    /// The agent's size estimate when it sized the job (`~3h`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub estimate: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub non_goals: Vec<String>,
    /// Wall-clock budget in minutes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget_minutes: Option<u64>,
    /// Who set the wall-clock budget: `person` when the person gave the time
    /// (their words, or `/mission edit budget`). A budget a model made up is
    /// not a limit, so anything else is ignored.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub budget_source: String,
    /// Token budget (all agents of the mission).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget_tokens: Option<u64>,
    /// When to stop for an open-ended goal.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub stop_rule: String,
    /// The agent promoted the request to a mission itself.
    #[serde(default)]
    pub promoted: bool,
    /// `organized` (steward cycles over a board of specialists) or
    /// `discovery` (open-ended lines with kill conditions and a control
    /// arm); empty for an ordinary mission. See `crate::org`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub mode: String,
    /// Check commands (oracles) that gate every merge into the mission
    /// branch and a steward's `success` verdict.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub oracles: Vec<String>,
    /// The oracles and metric the user wrote themselves (`/mission edit`):
    /// Meccha runs these without asking them again.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub user_commands: Vec<String>,
    /// A command whose output's last number is the charter's metric
    /// (discovery mode compares the loop with the control arm on it).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub metric: String,
    /// `max` (default) or `min`: which way the metric improves.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub metric_goal: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub history: Vec<CharterVersion>,
}

impl Charter {
    /// The wall-clock budget when the person set it, never a model's guess.
    pub fn person_budget(&self) -> Option<u64> {
        (self.budget_source == "person").then_some(self.budget_minutes).flatten()
    }
}

/// One entry of the decision log.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LogEntry {
    pub at: String,
    /// steer, quick, message, charter, assumption, question, decision,
    /// answer, overrule, held, approved, denied, control.
    pub kind: String,
    /// user, agent, collective, harness.
    pub by: String,
    pub text: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct QOption {
    pub label: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// Whether choosing this option is easy to undo (the asker's view).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reversible: Option<bool>,
}

/// A question to the human with a deadline.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PendingQuestion {
    pub id: String,
    pub header: String,
    pub question: String,
    pub options: Vec<QOption>,
    #[serde(default)]
    pub multi: bool,
    /// The option the asker leans to (empty: it named none). It never takes
    /// effect by itself.
    pub default: String,
    /// critical, divergent or benign.
    pub impact: String,
    pub reversible: bool,
    /// Criterion ids this question blocks.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocks: Vec<String>,
    pub asked_at: String,
    pub deadline_at: String,
    /// pending, with_agent (nobody answered in time: the agent decides),
    /// answered, decided, assumed, awaiting_human, moot.
    pub status: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub answer: String,
    /// user, agent.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub answered_by: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub decision: String,
    /// Prepared worktrees, one per option: (label, path).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub worktrees: Vec<(String, String)>,
    /// The answer has reached the agent.
    #[serde(default)]
    pub delivered: bool,
    /// What a wrong call would touch, in a word or two (the asker's view):
    /// `file`, `module`, `project`, `data`, `users`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub blast_radius: String,
    /// What the person asked for, in an ordinary session: its advisers have
    /// no charter to read it from.
    #[serde(skip)]
    pub about: String,
    /// What the checks and the advisers said when nobody had answered in
    /// time, for the agent's decision.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weighed: Option<Box<DecisionRecord>>,
}

impl PendingQuestion {
    pub fn is_pending(&self) -> bool {
        matches!(self.status.as_str(), "pending" | "with_agent" | "awaiting_human")
    }
    /// What becomes of it if the person says nothing: `likely SQLite in 3m`.
    pub fn outlook(&self) -> String {
        if self.status == "awaiting_human" {
            return "needs you".to_string();
        }
        let left = if self.status == "with_agent" { 0 } else { self.remaining_secs() };
        outlook(&self.default, &if left > 0 { short_duration(left) } else { String::new() })
    }
    pub fn labels(&self) -> Vec<String> {
        self.options.iter().map(|o| o.label.clone()).collect()
    }
    /// The option `raw` names: its label (any case), its number, or None.
    pub fn option_named(&self, raw: &str) -> Option<String> {
        let raw = raw.trim().trim_matches(['"', '\'', '`', '*', '.']).trim();
        if let Ok(n) = raw.parse::<usize>() {
            return self.options.get(n.wrapping_sub(1)).map(|o| o.label.clone());
        }
        self.options.iter().find(|o| o.label.trim().eq_ignore_ascii_case(raw)).map(|o| o.label.clone())
    }
    fn reversibility(&self, label: &str) -> u8 {
        match self.options.iter().find(|o| o.label == label).and_then(|o| o.reversible) {
            Some(true) => 2,
            None => 1,
            Some(false) => 0,
        }
    }
    pub fn remaining_secs(&self) -> i64 {
        parse_time(&self.deadline_at).map(|d| (d - chrono::Utc::now()).num_seconds()).unwrap_or(0)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Vote {
    pub model: String,
    pub choice: String,
    pub why: String,
    /// The part of the evidence this adviser read mainly (its lens).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub lens: String,
    /// Claims backing the choice, each checked by Meccha.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub claims: Vec<VoteClaim>,
    /// The track-record weight its vote carried (0: not weighed).
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub weight: f64,
}

/// What becomes of a question the agent leans to answer with `lean`, `left`
/// from now (empty: the time is up).
pub fn outlook(lean: &str, left: &str) -> String {
    match (lean, left) {
        ("", "") => "deciding".to_string(),
        ("", left) => format!("decides in {left}"),
        (lean, "") => format!("deciding · likely {lean}"),
        (lean, left) => format!("likely {lean} in {left}"),
    }
}

fn is_zero_f64(x: &f64) -> bool {
    *x == 0.0
}

/// One claim an adviser made, and what Meccha found when it checked it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct VoteClaim {
    pub text: String,
    /// The evidence as the adviser cited it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cite: String,
    /// Meccha confirmed the cited evidence (an unverified claim carries no
    /// weight).
    #[serde(default)]
    pub verified: bool,
    /// What the check found (the evidence label, or why it failed).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub check: String,
    /// The divergence audit's finding on it: upheld, rejected, unclear.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub verdict: String,
}

/// A decision made while the human was away.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DecisionRecord {
    pub id: String,
    pub question_id: String,
    pub question: String,
    pub options: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub votes: Vec<Vote>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub judge: String,
    /// What the checks or the advisers came to (empty: to nothing).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub pick: String,
    /// How they came to it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub advice: String,
    pub decision: String,
    /// How it is undone, in the agent's words.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub undo: String,
    /// Who decided: agent (older records: evidence, collective).
    pub method: String,
    /// The probe matrix over the prepared options, a row per check.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub readout: Vec<String>,
    /// The divergence audit: each contested claim and its finding.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub audit: Vec<String>,
    /// The auditor's model.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub auditor: String,
    /// Shadow-git commit of the workspace right before acting on it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub checkpoint: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub checkpoint_note: String,
    pub at: String,
    /// The human has seen it (`/mission decisions`).
    #[serde(default)]
    pub seen: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub overruled: String,
    /// The memory register record (`decisions/NNNN-…md`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub register: String,
    /// Each option not chosen, and why (from the advisers who chose it, or
    /// that nobody did).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rejected: Vec<crate::talk::Rejected>,
    /// `two-way` (easy to undo) or `one-way`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub door: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub blast_radius: String,
    /// The decision this one replaces, when it does.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub supersedes: String,
}

impl DecisionRecord {
    /// Fill the record's rejected options and door from its question and
    /// what was said for each (the checks, or the advisers).
    pub fn complete_from(&mut self, q: &PendingQuestion) {
        let decision = self.decision.clone();
        self.rejected = self
            .options
            .iter()
            .filter(|o| **o != decision)
            .map(|o| {
                let why: Vec<String> = self.votes.iter().filter(|v| v.choice == *o).map(|v| clip(&v.why, 160)).collect();
                let why = if !why.is_empty() {
                    format!("{} of {} advisers were for it: {}", why.len(), self.votes.len(), why.join(" / "))
                } else if self.votes.is_empty() && !self.pick.is_empty() {
                    format!("Meccha's checks favoured {}", self.pick)
                } else if self.votes.is_empty() {
                    "not chosen".to_string()
                } else {
                    "no adviser chose it".to_string()
                };
                crate::talk::Rejected { option: o.clone(), why }
            })
            .collect();
        let chosen_reversible = q.options.iter().find(|o| o.label == self.decision).and_then(|o| o.reversible).unwrap_or(q.reversible);
        self.door = if chosen_reversible { "two-way" } else { "one-way" }.to_string();
        self.blast_radius = if q.blast_radius.is_empty() { "project".to_string() } else { q.blast_radius.clone() };
    }
}

/// An irreversible or external action waiting for the human (a mirror of
/// the `daemon::held` record with the same id).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct HeldAction {
    pub id: String,
    pub tool: String,
    pub input: Value,
    pub summary: String,
    pub reason: String,
    pub at: String,
    /// pending, approved, denied.
    pub status: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub result: String,
    /// What the user may allow beyond this one call.
    #[serde(default, skip_serializing_if = "Reach::is_once")]
    pub reach: Reach,
}

/// How far an approval of a held call may go.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reach {
    /// This call only: it leaves the project (a push, a message, a deploy)
    /// or was stopped for what it would send.
    #[default]
    Once,
    /// Calls like it may be allowed for the mission.
    Like,
    /// A command that works inside the project: "approve all" covers it too.
    Project,
}

/// The decision that approves a held call and calls like it for the rest of
/// the mission.
pub const ALWAYS: &str = "always";

impl Reach {
    /// The reach recorded with a held call, checked against the call itself:
    /// what leaves the project is approved one at a time, whatever its
    /// record says.
    pub fn for_call(self, tool: &str, input: &Value, cwd: &Path) -> Reach {
        let within = |p: &Path| p.starts_with(cwd);
        if !self.is_once() && crate::permissions::external_effect(tool, input, cwd, &within).is_some() { Reach::Once } else { self }
    }

    pub fn is_once(&self) -> bool {
        *self == Reach::Once
    }
}

/// A line of work with its own kill criterion.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LineOfWork {
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub prediction: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub budget: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub kill: String,
    /// active, killed, done.
    pub status: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reason: String,
    // Discovery mode (`crate::org::discovery`); empty otherwise.
    /// Niche tags the proposer gives (the archive keeps one elite per niche).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub niche: Vec<String>,
    /// The cheapest experiment that could verify or kill the idea.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub experiment: String,
    /// Confidence (0–1) the prediction holds, written before the experiment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prior: Option<f64>,
    /// Confidence after the experiment, and what it showed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub posterior: Option<f64>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub result: String,
    /// The cheapest experiment ran and its result has observed evidence.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub verified: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evidence: Vec<String>,
    /// The metric as measured by Meccha for this line's best attempt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub score: Option<f64>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub opened_at: String,
    /// The line this one extends ("" for a root line).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub parent: String,
    /// The rated idea it tests (`org::ratings` key).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub idea: String,
}

impl LineOfWork {
    /// |posterior − prior|: how much the experiment moved the belief.
    pub fn surprise(&self) -> Option<f64> {
        Some((self.posterior? - self.prior?).abs())
    }
}

/// `90s`, `10m`, `2h`, `1d`, or plain seconds.
pub fn parse_span(raw: &str) -> Option<u64> {
    let raw = raw.trim();
    let (num, unit) = raw.split_at(raw.find(|c: char| !c.is_ascii_digit()).unwrap_or(raw.len()));
    let n: u64 = num.parse().ok()?;
    Some(match unit.trim() {
        "" | "s" => n,
        "m" | "min" => n * 60,
        "h" => n * 3600,
        "d" => n * 86_400,
        _ => return None,
    })
}

/// Everything this module keeps in the mission ledger (flattened into
/// `harness::Mission`, so old ledgers load unchanged).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Extras {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub charter: Option<Charter>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub log: Vec<LogEntry>,
    /// Entries of the log no longer kept.
    #[serde(default, skip_serializing_if = "is_none_dropped")]
    pub log_dropped: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub questions: Vec<PendingQuestion>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub decisions: Vec<DecisionRecord>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub held: Vec<HeldAction>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lines: Vec<LineOfWork>,
    /// The best result so far (open-ended goals).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub best: String,
    /// The user asked to wrap up (`/mission tighten`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub tighten: bool,
    /// Nobody answers questions: deadlines are the unattended ones.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unattended: bool,
    /// The one-line promotion notice was shown.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub announced: bool,
    /// Tokens spent by every agent while the mission was live.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub tokens_used: u64,
    /// Charter version the last shift saw.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub charter_seen: u64,
    /// What was done in each slice of its time (`trail`).
    #[serde(default, skip_serializing_if = "crate::trail::Ribbon::is_empty")]
    pub ribbon: crate::trail::Ribbon,
    /// What the user allowed this mission to do without asking.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub grants: Vec<grants::MissionGrant>,
    /// Where it wanted to send, and to whom, and the user wants to be asked
    /// each time.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub asked_each_time: Vec<(String, String)>,
    /// The organization running this mission (`crate::org`), once its
    /// charter asked for one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org: Option<crate::org::OrgState>,
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

fn is_none_dropped(n: &usize) -> bool {
    *n == 0
}

/// Entries kept beside those of the user.
const MAX_LOG: usize = 300;

impl Extras {
    pub fn is_empty(&self) -> bool {
        *self == Extras::default()
    }

    pub fn record(&mut self, kind: &str, by: &str, text: &str) {
        self.log.push(LogEntry { at: now_iso(), kind: kind.to_string(), by: by.to_string(), text: text.trim().to_string() });
        // What the user said holds to the end: the audit goes by it.
        let more = self.log.iter().filter(|e| e.by != "user").count().saturating_sub(MAX_LOG);
        let mut left = more;
        self.log.retain(|e| {
            let goes = left > 0 && e.by != "user";
            left -= usize::from(goes);
            !goes
        });
        self.log_dropped += more;
    }

    /// Entries the log ever had.
    pub fn logged(&self) -> usize {
        self.log_dropped + self.log.len()
    }

    pub fn pending_questions(&self) -> Vec<&PendingQuestion> {
        self.questions.iter().filter(|q| q.is_pending()).collect()
    }

    pub fn pending_held(&self) -> Vec<&HeldAction> {
        self.held.iter().filter(|h| h.status == "pending").collect()
    }

    pub fn unseen_decisions(&self) -> Vec<&DecisionRecord> {
        self.decisions.iter().filter(|d| !d.seen && d.overruled.is_empty()).collect()
    }

    fn next_id(prefix: &str, count: usize) -> String {
        format!("{prefix}{}", count + 1)
    }
}

// ───────────────────────────── charter and GoalUpdate fields ─────────────────────────────

pub const GOAL_FIELDS: &[&str] = &["charter", "lines", "best", "decide", "sends"];

/// Apply the GoalUpdate fields this module owns (`charter`, `lines`, `best`,
/// `wait`) to `mission`. `created`: this update started the mission.
pub fn apply_goal_fields(mission: &mut Mission, input: &Value, created: bool) -> Result<Vec<String>> {
    let mut notes = Vec::new();
    if let Some(charter) = input.get("charter").filter(|v| !v.is_null()) {
        let object = charter.as_object().ok_or_else(|| anyhow!("'charter' must be an object: {{\"estimate\": \"~3h\", \"nonGoals\": [...], \"budgetMinutes\": 240, \"stopRule\": \"…\"}}"))?;
        let mut next = mission.ext.charter.clone().unwrap_or_default();
        let before = next.clone();
        let text = |k: &str| object.get(k).and_then(Value::as_str).map(str::trim).map(str::to_string);
        if let Some(estimate) = text("estimate") {
            next.estimate = estimate;
        }
        if let Some(items) = object.get("nonGoals").or_else(|| object.get("non_goals")) {
            let items = items.as_array().ok_or_else(|| anyhow!("charter.nonGoals must be an array of strings"))?;
            next.non_goals = items.iter().filter_map(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).collect();
        }
        let number = |k: &str| object.get(k).and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok())));
        if let Some(minutes) = number("budgetMinutes").or_else(|| number("budget_minutes")) {
            // A time budget counts only when the person gave the time: the
            // caller marks its source as `person`. A model cannot know how
            // long work takes, so a budget it made up is ignored.
            if text("budgetSource").as_deref() == Some("person") && minutes > 0 {
                next.budget_minutes = Some(minutes);
                next.budget_source = "person".to_string();
            } else {
                notes.push("charter.budgetMinutes ignored: a wall-clock budget comes only from a time the person gave (or /mission edit budget), never an estimate".to_string());
            }
        }
        if let Some(tokens) = number("budgetTokens").or_else(|| number("budget_tokens")) {
            next.budget_tokens = Some(tokens).filter(|t| *t > 0);
        }
        if let Some(rule) = text("stopRule").or_else(|| text("stop_rule")) {
            next.stop_rule = rule;
        }
        if let Some(flag) = object.get("unattended").and_then(Value::as_bool) {
            mission.ext.unattended = flag;
        }
        // An organization costs many times the work of one agent: whether
        // this is worth one is the person's to say. `askedFor` is true once
        // Meccha found the quoted words in what they wrote.
        if let Some(mode) = text("mode").map(|m| crate::org::parse_mode(&m)).transpose()?.filter(|m| *m != next.mode) {
            if object.get("askedFor") == Some(&Value::Bool(true)) {
                next.mode = mode;
            } else {
                notes.push("charter.mode left as it is: an organization starts only when the person asked for one (charter.askedFor holds their words, exactly as written) or with /org start. Work on yourself, with helpers (Agent) wherever they save time.".to_string());
            }
        }
        if let Some(items) = object.get("oracles") {
            let items = items.as_array().ok_or_else(|| anyhow!("charter.oracles must be an array of check commands"))?;
            let (commands, left_out) = check_commands(items);
            // Nothing in it could be read: the checks there are stay.
            if !commands.is_empty() || left_out.is_empty() {
                next.oracles = commands;
            }
            notes.extend(left_out);
        }
        if let Some(metric) = text("metric") {
            next.metric = metric;
        }
        if let Some(goal) = text("metricGoal").or_else(|| text("metric_goal")) {
            next.metric_goal = match goal.to_ascii_lowercase().as_str() {
                "" | "max" | "maximize" | "higher" => "max".to_string(),
                "min" | "minimize" | "lower" => "min".to_string(),
                other => bail!("charter.metricGoal '{other}' (use max or min)"),
            };
        }
        if created && before == Charter::default() {
            next.promoted = true;
        }
        if next != before || next.version == 0 {
            let change = charter_change(&before, &next);
            bump_charter(&mut next, "agent", &change);
            mission.ext.record("charter", "agent", &format!("charter v{}: {change}", next.version));
        }
        mission.ext.charter = Some(next);
    }
    if let Some(lines) = input.get("lines").filter(|v| !v.is_null()) {
        if mission.ext.charter.as_ref().is_some_and(|c| c.mode == "discovery") {
            bail!("in discovery mode lines of work open and close through the Board tool (action open_line, record, kill), so each one has a prediction, budget and kill condition and dead ones reach the graveyard");
        }
        let array = lines.as_array().ok_or_else(|| anyhow!("'lines' must be an array of {{\"name\", \"kill\", \"status\", …}}"))?;
        for (index, item) in array.iter().enumerate() {
            let field = |k: &str| item.get(k).and_then(Value::as_str).map(str::trim).unwrap_or("").to_string();
            let name = field("name");
            if name.is_empty() {
                bail!("lines[{index}] needs a 'name'");
            }
            let status = match field("status").as_str() {
                "" => "active".to_string(),
                s @ ("active" | "killed" | "done") => s.to_string(),
                other => bail!("lines[{index}] has invalid status '{other}' (use active, killed or done)"),
            };
            let reason = field("reason");
            if status == "killed" && reason.is_empty() {
                bail!("lines[{index}] (\"{name}\") is killed without a reason: say which kill criterion it met and what showed it");
            }
            let existing = mission.ext.lines.iter_mut().find(|l| l.name.eq_ignore_ascii_case(&name));
            let line = match existing {
                Some(line) => line,
                None => {
                    mission.ext.lines.push(LineOfWork { name: name.clone(), status: "active".into(), ..Default::default() });
                    mission.ext.lines.last_mut().unwrap()
                }
            };
            for (key, slot) in [("prediction", &mut line.prediction), ("budget", &mut line.budget), ("kill", &mut line.kill)] {
                let value = field(key);
                if !value.is_empty() {
                    *slot = value;
                }
            }
            if line.status != status {
                let text = if reason.is_empty() { format!("line \"{name}\" {status}") } else { format!("line \"{name}\" {status}: {reason}") };
                line.status = status;
                line.reason = reason;
                mission.ext.record("line", "agent", &text);
            }
        }
    }
    if let Some(best) = input.get("best").and_then(Value::as_str).map(str::trim).filter(|b| !b.is_empty()) {
        mission.ext.best = best.to_string();
    }
    Ok(notes)
}

/// The check commands in `charter.oracles`, and a line for each entry that
/// holds none. Models also write an entry like one of GoalUpdate's own
/// `oracles`; its command is meant, unless its result is to be compared.
fn check_commands(items: &[Value]) -> (Vec<String>, Vec<String>) {
    use crate::autonomy::oracles::OracleKind;
    let (mut commands, mut left_out) = (Vec::new(), Vec::new());
    for (i, item) in items.iter().enumerate() {
        let field = |k: &str| item.get(k).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
        let compared = matches!(field("kind").and_then(OracleKind::parse), Some(OracleKind::Golden | OracleKind::Differential)) || field("golden").is_some();
        match item.as_str().map(str::trim).or_else(|| field("command")).or_else(|| field("check")) {
            Some("") => {}
            Some(command) if !compared => commands.push(command.to_string()),
            _ if compared => left_out.push(format!("charter.oracles[{i}] was left out: it holds commands that pass or fail by themselves. A result to compare goes in `oracles` beside `charter`, with the command that makes it.")),
            _ => left_out.push(format!("charter.oracles[{i}] was left out: there is no command in it.")),
        }
    }
    (commands, left_out)
}

fn charter_change(before: &Charter, after: &Charter) -> String {
    let mut parts = Vec::new();
    if before.estimate != after.estimate && !after.estimate.is_empty() {
        parts.push(format!("estimate {}", after.estimate));
    }
    if before.non_goals != after.non_goals {
        parts.push(format!("non-goals: {}", if after.non_goals.is_empty() { "none".into() } else { after.non_goals.join("; ") }));
    }
    if before.budget_minutes != after.budget_minutes {
        parts.push(match after.budget_minutes {
            Some(m) => format!("budget {}", short_duration(m as i64 * 60)),
            None => "no time budget".to_string(),
        });
    }
    if before.budget_tokens != after.budget_tokens {
        parts.push(match after.budget_tokens {
            Some(t) => format!("token budget {t}"),
            None => "no token budget".to_string(),
        });
    }
    if before.stop_rule != after.stop_rule {
        parts.push(format!("stop rule: {}", if after.stop_rule.is_empty() { "none" } else { &after.stop_rule }));
    }
    if before.mode != after.mode {
        parts.push(format!("mode {}", if after.mode.is_empty() { "ordinary" } else { &after.mode }));
    }
    if before.oracles != after.oracles {
        parts.push(format!("oracles: {}", if after.oracles.is_empty() { "none".into() } else { after.oracles.join("; ") }));
    }
    if before.metric != after.metric || before.metric_goal != after.metric_goal {
        parts.push(format!("metric: {} ({})", if after.metric.is_empty() { "none" } else { &after.metric }, if after.metric_goal.is_empty() { "max" } else { &after.metric_goal }));
    }
    if parts.is_empty() {
        "charter written".to_string()
    } else {
        parts.join(" · ")
    }
}

fn bump_charter(charter: &mut Charter, by: &str, change: &str) {
    charter.version += 1;
    charter.history.push(CharterVersion { version: charter.version, at: now_iso(), by: by.to_string(), change: change.to_string() });
    if charter.history.len() > 50 {
        charter.history.remove(0);
    }
}

/// The one-line promotion notice, once, when the agent promoted a request
/// to a mission itself: `Running this as a mission (est. ~3h) · /mission
/// tighten to keep it small`.
pub fn take_announcement(mission: &mut Mission) -> Option<String> {
    let charter = mission.ext.charter.as_ref()?;
    if mission.ext.announced || !charter.promoted || !mission.is_live() {
        return None;
    }
    mission.ext.announced = true;
    let estimate = charter.estimate.trim();
    let est = if estimate.is_empty() {
        String::new()
    } else {
        format!(" (est. {})", if estimate.starts_with('~') { estimate.to_string() } else { format!("~{estimate}") })
    };
    Some(format!("Running this as a mission{est} · /mission tighten to keep it small"))
}

/// A user edit of the charter (`/mission edit <field> <value>`): `goal`,
/// `budget` (`3h`, `90m`, `none`), `tokens`, `stop`, `nongoal` (adds one),
/// `nongoals` (`none` clears), `estimate`, `unattended` (`on`/`off`).
/// Returns the change, recorded as a new charter version.
pub fn edit_charter(mission: &mut Mission, field: &str, value: &str) -> Result<String> {
    let value = value.trim();
    let mut charter = mission.ext.charter.clone().unwrap_or_default();
    let change = match field.to_ascii_lowercase().as_str() {
        "goal" => {
            if value.is_empty() {
                bail!("the goal must not be empty");
            }
            mission.goal = value.to_string();
            format!("goal: {value}")
        }
        "budget" | "time" => {
            if value.eq_ignore_ascii_case("none") {
                charter.budget_minutes = None;
                charter.budget_source = String::new();
                "no time budget".to_string()
            } else {
                let secs = parse_span(value).filter(|s| *s > 0).ok_or_else(|| anyhow!("unreadable budget '{value}' (use 90m, 3h, 2d or none)"))?;
                charter.budget_minutes = Some(secs.div_ceil(60));
                charter.budget_source = "person".to_string();
                format!("budget {}", short_duration(secs as i64))
            }
        }
        "tokens" => {
            if value.eq_ignore_ascii_case("none") {
                charter.budget_tokens = None;
                "no token budget".to_string()
            } else {
                let tokens: u64 = value.trim_end_matches(['k', 'K']).parse().map_err(|_| anyhow!("unreadable token budget '{value}' (e.g. 2000000 or 500k)"))?;
                let tokens = if value.ends_with(['k', 'K']) { tokens * 1000 } else { tokens };
                charter.budget_tokens = Some(tokens);
                format!("token budget {tokens}")
            }
        }
        "stop" | "stoprule" | "stop-rule" => {
            charter.stop_rule = if value.eq_ignore_ascii_case("none") { String::new() } else { value.to_string() };
            format!("stop rule: {}", if charter.stop_rule.is_empty() { "none" } else { value })
        }
        "nongoal" | "non-goal" => {
            if value.is_empty() {
                bail!("name the non-goal");
            }
            charter.non_goals.push(value.to_string());
            format!("non-goal added: {value}")
        }
        "nongoals" | "non-goals" => {
            if value.eq_ignore_ascii_case("none") || value.is_empty() {
                charter.non_goals.clear();
                "non-goals cleared".to_string()
            } else {
                charter.non_goals = value.split(';').map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).collect();
                format!("non-goals: {}", charter.non_goals.join("; "))
            }
        }
        "estimate" => {
            charter.estimate = value.to_string();
            format!("estimate {value}")
        }
        "unattended" => {
            let on = matches!(value.to_ascii_lowercase().as_str(), "on" | "yes" | "true" | "1" | "");
            mission.ext.unattended = on;
            format!("unattended {}", if on { "on" } else { "off" })
        }
        "mode" => {
            charter.mode = if value.eq_ignore_ascii_case("none") || value.eq_ignore_ascii_case("ordinary") { String::new() } else { crate::org::parse_mode(value)? };
            format!("mode {}", if charter.mode.is_empty() { "ordinary" } else { &charter.mode })
        }
        "oracle" => {
            if value.is_empty() {
                bail!("name the check command");
            }
            charter.oracles.push(value.to_string());
            charter.user_commands.push(value.to_string());
            format!("oracle added: {value}")
        }
        "oracles" => {
            charter.oracles = if value.eq_ignore_ascii_case("none") { Vec::new() } else { value.split(';').map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).collect() };
            charter.user_commands.extend(charter.oracles.iter().cloned());
            format!("oracles: {}", if charter.oracles.is_empty() { "none".to_string() } else { charter.oracles.join("; ") })
        }
        "metric" => {
            charter.metric = if value.eq_ignore_ascii_case("none") { String::new() } else { value.to_string() };
            if !charter.metric.is_empty() {
                charter.user_commands.push(charter.metric.clone());
            }
            format!("metric: {}", if charter.metric.is_empty() { "none" } else { value })
        }
        other => bail!("unknown charter field '{other}' (goal, budget, tokens, stop, nongoal, nongoals, estimate, unattended, mode, oracle, oracles, metric)"),
    };
    bump_charter(&mut charter, "user", &change);
    mission.ext.record("charter", "user", &format!("charter v{}: {change}", charter.version));
    mission.ext.charter = Some(charter);
    mission.touch();
    Ok(change)
}

/// Charter versions newer than the last shift saw (for the shift's ground
/// truth); marks them seen.
pub fn charter_changes_since_shift(mission: &mut Mission) -> Vec<String> {
    let Some(charter) = mission.ext.charter.as_ref() else { return Vec::new() };
    let seen = mission.ext.charter_seen;
    let out = charter
        .history
        .iter()
        .filter(|v| v.version > seen)
        .map(|v| format!("v{} by the {} at {}: {}", v.version, v.by, clock(&v.at), v.change))
        .collect();
    mission.ext.charter_seen = charter.version;
    out
}

/// Time and token pace against the charter's budget, or None without one.
pub fn pace_line(mission: &Mission) -> Option<String> {
    let charter = mission.ext.charter.as_ref()?;
    let mut parts = Vec::new();
    if let Some(minutes) = charter.person_budget() {
        let elapsed = parse_time(&mission.created_at).map(|t| (chrono::Utc::now() - t).num_seconds()).unwrap_or(0);
        let pct = (elapsed as f64 / (minutes as f64 * 60.0) * 100.0).round() as i64;
        parts.push(format!("{} of {} ({pct}%)", short_duration(elapsed), short_duration(minutes as i64 * 60)));
    }
    if let Some(tokens) = charter.budget_tokens {
        let pct = (mission.ext.tokens_used as f64 / tokens.max(1) as f64 * 100.0).round() as i64;
        parts.push(format!("{} of {} tokens ({pct}%)", crate::theme::format_tokens(mission.ext.tokens_used as usize), crate::theme::format_tokens(tokens as usize)));
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

/// The charter's budget is used up (time or tokens).
pub fn over_budget(mission: &Mission) -> bool {
    let Some(charter) = mission.ext.charter.as_ref() else { return false };
    let time = charter.person_budget().is_some_and(|m| {
        parse_time(&mission.created_at).is_some_and(|t| (chrono::Utc::now() - t).num_seconds() >= m as i64 * 60)
    });
    let tokens = charter.budget_tokens.is_some_and(|t| mission.ext.tokens_used >= t);
    time || tokens
}

// ───────────────────────────── prompt text ─────────────────────────────

/// The mission's extra ledger lines for the turn context (empty when it
/// has none of these). Rules apply only while the mission is live.
pub fn prompt_lines(mission: &Mission) -> String {
    let ext = &mission.ext;
    let mut out = String::new();
    if let Some(charter) = &ext.charter {
        let mut head = format!("Charter v{}", charter.version);
        if !charter.estimate.is_empty() {
            head.push_str(&format!(" · estimate {}", charter.estimate));
        }
        if let Some(pace) = pace_line(mission) {
            head.push_str(&format!(" · {pace}"));
        }
        out.push_str(&head);
        out.push('\n');
        if !charter.non_goals.is_empty() {
            out.push_str(&format!("Non-goals (do not work on these): {}\n", charter.non_goals.join("; ")));
        }
        if !charter.stop_rule.is_empty() {
            out.push_str(&format!("Stop rule: {}\n", charter.stop_rule));
        } else if charter.person_budget().is_none() && charter.budget_tokens.is_none() && mission.criteria.is_empty() {
            out.push_str("No budget or stop rule: an open-ended goal runs until the user stops it. Keep the best result so far current (GoalUpdate best).\n");
        }
    }
    match mission.status.as_str() {
        "paused" => out.push_str("The user PAUSED this mission: do not continue mission work unless the user asks; answer what they ask.\n"),
        "stopped" => out.push_str("The user STOPPED this mission: it is finished; do not continue it.\n"),
        _ => {}
    }
    if mission.is_live() && (ext.tighten || over_budget(mission)) {
        out.push_str(if ext.tighten {
            "The user asked to TIGHTEN: finish what is in flight, start nothing new, record the evidence you have, then end your turn; Meccha writes the final report.\n"
        } else {
            "The charter's budget is used up: finish what is in flight, start nothing new, record the evidence you have and the best result so far, then end your turn; Meccha writes the final report. (The user can raise it with /mission edit budget.)\n"
        });
    }
    if !ext.best.is_empty() {
        out.push_str(&format!("Best result so far: {}\n", clip(&ext.best, 300)));
    }
    let steers: Vec<&LogEntry> = ext.log.iter().filter(|e| matches!(e.kind.as_str(), "steer" | "message")).collect();
    if !steers.is_empty() {
        out.push_str("Steering from the user (verbatim, oldest first; it applies to every agent of this mission):\n");
        let (lines, earlier) = crate::harness::newest(&steers, 4_000, |entry| format!("- [{}] {}\n", clock(&entry.at), clip(&entry.text, 1_500)));
        if earlier > 0 {
            out.push_str(&format!("- … {earlier} earlier; {}\n", crate::harness::FIND_THEM));
        }
        out.push_str(&lines.concat());
    }
    let (yours, pending): (Vec<&PendingQuestion>, Vec<&PendingQuestion>) = ext.pending_questions().into_iter().partition(|q| q.status == "with_agent");
    if !yours.is_empty() {
        out.push_str("Nobody answered these in time, so you decide them now (GoalUpdate decide):\n");
        for q in yours {
            let advice = q.weighed.as_deref().map(|r| format!(" · {}", decide::advice_line(r))).unwrap_or_default();
            out.push_str(&format!("- {} {}: {}{advice}\n", q.id, q.header, clip(&q.question, 200)));
        }
    }
    if !pending.is_empty() {
        out.push_str("Questions waiting for the human (keep working on everything they do not block):\n");
        for q in pending {
            let when = if q.status == "awaiting_human" {
                "no deadline: it cannot be undone, so it stays with the human".to_string()
            } else {
                format!("yours to decide from {} if they have not", clock(&q.deadline_at))
            };
            let blocks = if q.blocks.is_empty() { String::new() } else { format!(" · blocks {}", q.blocks.join(", ")) };
            out.push_str(&format!("- {} {}: {} ({when}{blocks})\n", q.id, q.header, clip(&q.question, 200)));
            for (label, path) in &q.worktrees {
                out.push_str(&format!("  - option \"{label}\" prepared in {path}\n"));
            }
        }
    }
    let decided: Vec<&DecisionRecord> = ext.decisions.iter().rev().take(6).collect::<Vec<_>>().into_iter().rev().collect();
    if !decided.is_empty() {
        out.push_str("Decisions made without the human (assumed, not confirmed; the human may overrule them):\n");
        for d in decided {
            let state = if d.overruled.is_empty() { String::new() } else { format!(" · OVERRULED by the human: \"{}\"", d.overruled) };
            let undo = if d.undo.is_empty() { String::new() } else { format!(" · undo: {}", clip(&d.undo, 120)) };
            out.push_str(&format!("- {} on {}: {} ({}){undo}{state}\n", d.id, d.question_id, d.decision, d.method));
        }
    }
    if let Some(line) = grants::sends_line(mission).filter(|_| mission.is_live()) {
        out.push_str(&line);
    }
    let held = ext.pending_held();
    if !held.is_empty() {
        out.push_str("Held for the human (irreversible or external; do not retry or work around them, continue elsewhere):\n");
        for h in held {
            out.push_str(&format!("- {} {} — {}\n", h.id, clip(&h.summary, 160), h.reason));
        }
    }
    let lines: Vec<&LineOfWork> = ext.lines.iter().filter(|l| l.status == "active").collect();
    if !lines.is_empty() {
        out.push_str("Lines of work (drop one when its kill criterion is met: GoalUpdate lines status killed with the reason):\n");
        for l in lines {
            let mut line = format!("- {}", l.name);
            if !l.kill.is_empty() {
                line.push_str(&format!(" · kill if: {}", l.kill));
            }
            if !l.budget.is_empty() {
                line.push_str(&format!(" · budget {}", l.budget));
            }
            out.push_str(&line);
            out.push('\n');
        }
    }
    if let Some(org) = ext.org.as_ref().filter(|_| mission.is_live()) {
        out.push_str(&crate::org::prompt_lines(mission, org));
    }
    if mission.is_live() {
        out.push_str("Mission conduct:\n");
        out.push_str("- A <steer> message during the mission either changes it (follow it from now on; it is in this ledger for every agent) or is a separate quick request (do that briefly first, then resume). Decide from the message; a <quick_request> is always the latter.\n");
        out.push_str("- Questions to the user never block: AskUserQuestion returns at once. Keep working; the answer arrives as a message. If none comes in time you are told what independent advisers say, and you decide.\n");
        out.push_str("- Never idle while the goal is unmet: ending your turn with open work, or waiting on something nothing can check, is not done. When everything left waits on the human: prepare every option of each pending question (in its prepared worktree when listed), strengthen verification, work open questions and dead ends, then maintenance.\n");
    }
    out
}

/// Lines for the open-work list (and the continuation's signature).
pub fn open_lines(mission: &Mission) -> Vec<String> {
    let mut out = Vec::new();
    for q in mission.ext.pending_questions() {
        let state = if q.status == "with_agent" { "is yours to decide (GoalUpdate decide)" } else { "pending" };
        out.push(format!("question {} {state}: {}", q.id, clip(&q.question, 160)));
    }
    for h in mission.ext.pending_held() {
        out.push(format!("held for the human: {} {}", h.id, clip(&h.summary, 120)));
    }
    out
}

/// True when everything left is blocked on the human: the mission is
/// blocked, or questions/held actions are pending and every open criterion
/// is blocked by a pending question.
pub fn blocked_on_human(mission: &Mission) -> bool {
    let ext = &mission.ext;
    // One whose time is up is the agent's own next step.
    let pending: Vec<&PendingQuestion> = ext.pending_questions().into_iter().filter(|q| q.status != "with_agent").collect();
    if pending.is_empty() && ext.pending_held().is_empty() {
        return mission.status == "blocked";
    }
    if mission.status == "blocked" {
        return true;
    }
    let blocked: Vec<&String> = pending.iter().flat_map(|q| &q.blocks).collect();
    let open = mission.open_criteria();
    !open.is_empty() && open.iter().all(|c| blocked.iter().any(|b| b.eq_ignore_ascii_case(&c.id)))
}

/// The never-idle order, for a continuation when everything left waits on
/// the human.
pub fn never_idle_note(mission: &Mission) -> String {
    let mut out = String::from("Everything left waits on the human. Do not stop: work in this order.\n");
    out.push_str("1. Prepare every option of each pending question so the answer applies at once");
    let prepared: Vec<String> = mission
        .ext
        .pending_questions()
        .iter()
        .flat_map(|q| q.worktrees.iter().map(move |(label, path)| format!("{} \"{label}\" → {path}", q.id)))
        .collect();
    if prepared.is_empty() {
        out.push_str(" (on separate branches or files, never by guessing the answer into the main work).\n");
    } else {
        out.push_str(&format!(", each in its own worktree: {}.\n", prepared.join("; ")));
    }
    out.push_str("2. Strengthen verification of what is done: add or run checks, cite evidence.\n");
    out.push_str("3. Work the open questions and dead-ends registers (MemorySearch, Memory).\n");
    out.push_str("4. Maintenance: tidy, document, and keep the ledger current.\n");
    out.push_str("Irreversible or external actions stay held for the human; never retry them.");
    out
}

// ───────────────────────────── questions ─────────────────────────────

/// Read AskUserQuestion's input into questions, validated. Refuses compound
/// questions (more than one question mark) and defaults that are not one of
/// the options.
pub fn parse_questions(input: &Value) -> Result<Vec<PendingQuestion>> {
    let items = input.get("questions").and_then(Value::as_array).ok_or_else(|| anyhow!("AskUserQuestion requires 'questions'."))?;
    if items.is_empty() {
        bail!("AskUserQuestion requires at least one question.");
    }
    let mut out = Vec::new();
    for (index, item) in items.iter().enumerate() {
        let field = |k: &str| item.get(k).and_then(Value::as_str).map(str::trim).unwrap_or("").to_string();
        let question = field("question");
        if question.is_empty() {
            bail!("questions[{index}] needs 'question'");
        }
        let marks = question.matches(['?', '？']).count();
        if marks > 1 {
            bail!("questions[{index}] asks more than one thing (\"{}\"). Ask one decision per question: split it into separate questions, each with its own options and default.", clip(&question, 120));
        }
        let options: Vec<QOption> = item
            .get("options")
            .and_then(Value::as_array)
            .map(|opts| {
                opts.iter()
                    .filter_map(|o| {
                        let label = o.get("label").and_then(Value::as_str).map(str::trim).unwrap_or("").to_string();
                        (!label.is_empty()).then(|| QOption {
                            label,
                            description: o.get("description").and_then(Value::as_str).unwrap_or("").trim().to_string(),
                            reversible: o.get("reversible").and_then(Value::as_bool),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        if options.len() < 2 {
            bail!("questions[{index}] needs at least two options to choose from");
        }
        let impact = match field("impact").to_ascii_lowercase().as_str() {
            "" | "divergent" => "divergent".to_string(),
            s @ ("critical" | "benign") => s.to_string(),
            other => bail!("questions[{index}] has impact '{other}' (use critical, divergent or benign)"),
        };
        let reversible = item.get("reversible").and_then(Value::as_bool).unwrap_or(true);
        let mut q = PendingQuestion {
            header: {
                let h = field("header");
                if h.is_empty() { "Question".to_string() } else { h }
            },
            question,
            options,
            multi: item.get("multiSelect").and_then(Value::as_bool).unwrap_or(false),
            impact,
            reversible,
            blocks: item
                .get("blocks")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_str).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect())
                .unwrap_or_default(),
            status: "pending".into(),
            blast_radius: clip(&field("blast_radius"), 40),
            ..Default::default()
        };
        let default = field("default");
        q.default = if default.is_empty() {
            String::new()
        } else {
            q.option_named(&default).ok_or_else(|| {
                anyhow!("questions[{index}] default \"{default}\" is not one of its options ({})", q.labels().join(", "))
            })?
        };
        out.push(q);
    }
    Ok(out)
}

/// How the result of a question asked during a mission starts.
pub const QUESTIONS_RECORDED: &str = "Question(s) recorded";

/// The questions named in [`ask`]'s result, in order: `(id, what becomes of
/// it)`, for the screen.
pub fn recorded_questions(output: &str) -> Vec<(&str, String)> {
    let quoted = |line: &str| line.split('"').nth(1).unwrap_or("").to_string();
    output
        .lines()
        .filter_map(|l| l.strip_prefix("- Q").map(|_| &l[2..]))
        .filter_map(|line| {
            let (id, rest) = line.split_once(' ')?;
            let lean = quoted(rest);
            let state = if rest.starts_with("(benign)") {
                if lean.is_empty() { "not asked".to_string() } else { format!("assumed {lean}") }
            } else if rest.starts_with("(cannot be undone") || rest.starts_with("(critical") {
                "waits for you".to_string()
            } else {
                outlook(&lean, rest.split_once("(in ").and_then(|(_, r)| r.split_once(')')).map_or("", |(left, _)| left))
            };
            Some((id, state))
        })
        .collect()
}

/// Add questions to the mission. What cannot be undone waits for the human
/// with no deadline. Benign ones are not asked: the option the agent named is
/// its choice, logged. The rest wait until `deadline_secs` from now, and then
/// the agent decides them. Returns the tool result.
pub fn ask(mission: &mut Mission, mut questions: Vec<PendingQuestion>, deadline_secs: u64, unattended: bool) -> String {
    let now = chrono::Utc::now();
    let deadline = (now + chrono::Duration::seconds(deadline_secs as i64)).to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let mut lines = Vec::new();
    for q in questions.iter_mut() {
        q.id = Extras::next_id("Q", mission.ext.questions.len());
        q.asked_at = now_iso();
        q.deadline_at = deadline.clone();
        if !q.reversible {
            beat(mission, crate::trail::Beat::NeedsYou);
            q.status = "awaiting_human".into();
            mission.ext.record("question", "agent", &format!("{} {} (cannot be undone: waits for the human)", q.id, q.question));
            lines.push(format!(
                "{} (cannot be undone): waits for the human with no deadline; no one decides it in their absence. Work on everything it does not block.",
                q.id
            ));
        } else if q.impact == "benign" {
            q.status = "assumed".into();
            q.answer = q.default.clone();
            q.answered_by = "agent".into();
            q.delivered = true;
            if q.default.is_empty() {
                mission.ext.record("assumption", "agent", &format!("{} {}: left to the agent (benign, not asked)", q.id, q.question));
                lines.push(format!("{} (benign): not asked. Choose yourself, go on with it, and say at the end what you chose.", q.id));
            } else {
                mission.ext.record("assumption", "agent", &format!("{} {}: assumed \"{}\" (benign, not asked)", q.id, q.question, q.default));
                lines.push(format!("{} (benign): not asked. You chose \"{}\"; it is logged, so go on with it.", q.id, q.default));
            }
        } else {
            beat(mission, crate::trail::Beat::NeedsYou);
            mission.ext.record("question", "agent", &format!("{} {}", q.id, q.question));
            let when = if deadline_secs == 0 {
                if unattended { "now (no one is attending this mission)".to_string() } else { "now".to_string() }
            } else {
                format!("at {} (in {})", clock(&deadline), short_duration(deadline_secs as i64))
            };
            let lean = if q.default.is_empty() { String::new() } else { format!(" You lean to \"{}\"; nothing takes effect until you decide.", q.default) };
            lines.push(format!("{} pending: if the human has not answered {when}, you decide it, told what independent advisers say.{lean}", q.id));
        }
        mission.ext.questions.push(q.clone());
    }
    mission.touch();
    let mut out = format!("{QUESTIONS_RECORDED}; this call does not wait for an answer.\n");
    for line in lines {
        out.push_str(&format!("- {line}\n"));
    }
    out.push_str("Keep working on everything these do not block. The answer arrives as a message, or the word that it is yours to decide; do not ask again.");
    out
}

/// Questions whose deadline has passed and that are still pending.
pub fn due_questions(mission: &Mission) -> Vec<PendingQuestion> {
    mission
        .ext
        .questions
        .iter()
        .filter(|q| q.status == "pending" && q.remaining_secs() <= 0)
        .cloned()
        .collect()
}

/// The earliest deadline of a pending question, in seconds from now.
pub fn next_deadline_secs(mission: &Mission) -> Option<i64> {
    mission.ext.questions.iter().filter(|q| q.status == "pending").map(|q| q.remaining_secs()).min()
}

/// Record the human's answer. Returns the message for the agent, and the
/// decision it overrules (when the question was already decided
/// differently).
pub fn record_answer(mission: &mut Mission, id: &str, answer: &str) -> Result<(String, Option<String>)> {
    let q = mission
        .ext
        .questions
        .iter_mut()
        .find(|q| q.id.eq_ignore_ascii_case(id))
        .ok_or_else(|| anyhow!("no question {id}"))?;
    let answer = q.option_named(answer).unwrap_or_else(|| answer.trim().to_string());
    if answer.is_empty() {
        bail!("the answer is empty");
    }
    let overrules = (q.status == "decided" && !q.answer.eq_ignore_ascii_case(&answer)).then(|| q.decision.clone()).filter(|d| !d.is_empty());
    let header = q.header.clone();
    let question = q.question.clone();
    q.status = "answered".into();
    q.answer = answer.clone();
    q.answered_by = "user".into();
    q.delivered = true;
    let qid = q.id.clone();
    mission.ext.record("answer", "user", &format!("{qid} {question}: {answer}"));
    if overrules.is_none() {
        if let Some(d) = mission.ext.decisions.iter_mut().find(|d| d.question_id == qid) {
            d.seen = true;
        }
    }
    mission.touch();
    let text = format!(
        "<question-answer id=\"{qid}\" by=\"user\">\n{header} — {question}\nAnswer: {answer}\n</question-answer>"
    );
    Ok((text, overrules))
}

// ───────────────────────────── the advisers ─────────────────────────────

/// The prompt for one independent adviser. It names the question, the
/// options and the adviser's lens (the part of the evidence it reads
/// mainly): never another adviser's answer.
pub fn adviser_prompt(q: &PendingQuestion, n: usize, total: usize, lens: &str) -> String {
    let mut out = format!(
        "You are adviser {n} of {total}, advising on one question for {} while the user is away; the agent that asked decides. Advisers work independently and never see each other's answers.\n\nRead the real state as far as it helps, briefly. Change nothing.\n{}{}\nQuestion ({}): {}\nOptions:\n",
        if q.about.is_empty() { "an autonomous mission" } else { "an agent at work" },
        if lens.is_empty() { String::new() } else { format!("Your lens: {lens}\n") },
        if q.about.is_empty() { String::new() } else { format!("\nWhat the user asked for:\n<request>\n{}\n</request>\n", q.about) },
        q.header,
        q.question
    );
    for (i, o) in q.options.iter().enumerate() {
        let rev = match o.reversible {
            Some(true) => " (easy to undo)",
            Some(false) => " (hard to undo)",
            None => "",
        };
        if o.description.is_empty() {
            out.push_str(&format!("{}. {}{rev}\n", i + 1, o.label));
        } else {
            out.push_str(&format!("{}. {} — {}{rev}\n", i + 1, o.label, o.description));
        }
    }
    if !q.default.is_empty() {
        out.push_str(&format!("The asker leans to: {}\n", q.default));
    }
    out.push('\n');
    out.push_str("Reply in exactly this form, nothing after it:\nCHOICE: <the exact option label>\nWHY: <one or two sentences grounded in what you observed>\nCLAIM: <one checkable fact behind your choice> | EVIDENCE: <path:line \"quote\", `command`, url \"quote\", or call <id>>\n(Up to 3 CLAIM lines. Meccha checks each one itself; a claim it cannot confirm carries no weight.)");
    out
}

/// Read `CHOICE:`, `WHY:` and `CLAIM: … | EVIDENCE: …` from an adviser's
/// reply.
pub fn parse_vote(q: &PendingQuestion, model: &str, reply: &str) -> Vote {
    let mut choice = String::new();
    let mut why = String::new();
    let mut claims = Vec::new();
    for line in reply.lines() {
        let trimmed = line.trim().trim_start_matches(['*', '-', ' ']);
        let lower = trimmed.to_ascii_lowercase();
        if choice.is_empty() && lower.starts_with("choice") {
            let value = trimmed.split_once(':').map(|(_, v)| v).unwrap_or("");
            choice = q.option_named(value.trim_start_matches(['*', ' '])).unwrap_or_default();
        } else if why.is_empty() && lower.starts_with("why") {
            why = trimmed.split_once(':').map(|(_, v)| v.trim().to_string()).unwrap_or_default();
        } else if lower.starts_with("claim") && claims.len() < 3 {
            let body = trimmed.split_once(':').map(|(_, v)| v.trim()).unwrap_or("");
            let (text, cite) = match body.split_once('|') {
                Some((t, c)) => (t.trim(), c.trim()),
                None => (body, ""),
            };
            let cite = cite.split_once(':').filter(|(k, _)| k.trim().eq_ignore_ascii_case("evidence")).map(|(_, v)| v.trim()).unwrap_or(cite);
            if !text.is_empty() {
                claims.push(VoteClaim { text: clip(text, 300), cite: clip(cite, 300), ..Default::default() });
            }
        }
    }
    if choice.is_empty() {
        // A reply that names exactly one option label counts.
        let named: Vec<String> = q.options.iter().filter(|o| reply.contains(&o.label)).map(|o| o.label.clone()).collect();
        if named.len() == 1 {
            choice = named[0].clone();
        }
    }
    if why.is_empty() {
        why = clip(reply, 300);
    }
    Vote { model: model.to_string(), choice, why: clip(&why, 500), claims, ..Default::default() }
}

/// The most reversible of `voted` (what the asker leans to breaks ties).
pub fn most_reversible(q: &PendingQuestion, voted: &[String]) -> Option<String> {
    let mut best = voted.to_vec();
    best.sort_by_key(|c| (std::cmp::Reverse(q.reversibility(c)), u8::from(*c != q.default)));
    best.into_iter().next()
}

/// Apply a decision to its question and log it. Returns the message for the
/// agent.
pub fn record_decision(mission: &mut Mission, mut record: DecisionRecord) -> String {
    record.id = Extras::next_id("D", mission.ext.decisions.len());
    record.at = now_iso();
    if let Some(q) = mission.ext.questions.iter_mut().find(|q| q.id == record.question_id) {
        q.weighed = None;
        q.status = "decided".into();
        q.answer = record.decision.clone();
        q.answered_by = record.method.clone();
        q.decision = record.id.clone();
        q.delivered = true;
    }
    let checkpoint = if record.checkpoint.is_empty() {
        format!("no rollback checkpoint ({})", if record.checkpoint_note.is_empty() { "none taken" } else { &record.checkpoint_note })
    } else {
        format!("checkpoint {} taken right before acting", &record.checkpoint[..record.checkpoint.len().min(10)])
    };
    mission.ext.record(
        "decision",
        &record.method,
        &format!("{} on {}: {} — {} · {checkpoint}", record.id, record.question_id, record.decision, record.judge),
    );
    let text = format!(
        "{} is decided: \"{}\". Recorded as {} (not confirmed by the user, who can overrule it later); {checkpoint}. Go on with it, and name it in your report with how it is undone.",
        record.question_id, record.decision, record.id
    );
    mission.ext.decisions.push(record);
    mission.touch();
    text
}

// ───────────────────────────── held actions ─────────────────────────────

/// Count `beat` in the mission's ribbon, now.
pub fn beat(mission: &mut Mission, beat: crate::trail::Beat) {
    let since = parse_time(&mission.created_at).map_or(0, |t| (chrono::Utc::now() - t).num_seconds());
    mission.ext.ribbon.add(since, beat);
}

/// Mirror an action queued with `daemon::held::hold` (id `id`) in the
/// ledger, so every agent sees it is held. Returns the tool result.
pub fn hold(mission: &mut Mission, id: &str, tool: &str, input: &Value, reason: &str, reach: Reach) -> String {
    let summary = held_summary(tool, input);
    if let Some(existing) = mission.ext.held.iter().find(|h| h.status == "pending" && h.tool == tool && crate::daemon::held::same_act(tool, &h.input, input)) {
        return format!(
            "{}\nIt is already queued and did not run. Do not retry it or work around it; continue with everything else.",
            held_line(&existing.id, &existing.summary, &existing.reason)
        );
    }
    mission.ext.record("held", "harness", &format!("{id} {summary}: {reason}"));
    beat(mission, crate::trail::Beat::NeedsYou);
    mission.ext.held.push(HeldAction {
        id: id.to_string(),
        tool: tool.to_string(),
        input: input.clone(),
        summary: summary.clone(),
        reason: reason.to_string(),
        at: now_iso(),
        status: "pending".into(),
        result: String::new(),
        reach,
    });
    mission.touch();
    format!(
        "{}\nIt needs the user, who is not there to decide, so it did not run; it is queued as {id} for them to approve or deny, and they were notified. Do not retry it or work around it; continue with everything else and prepare so it can be applied the moment it is approved.",
        held_line(id, &summary, reason)
    )
}

const HELD_FOR_USER: &str = "Held for the user";

/// The first line of a held call's result: the queue id, what it was, why.
pub fn held_line(id: &str, summary: &str, reason: &str) -> String {
    format!("{HELD_FOR_USER} ({id}): {summary} — {}", reason.split_whitespace().collect::<Vec<_>>().join(" "))
}

/// Read [`held_line`] back from a tool result: `(id, reason)`.
pub fn parse_held_line(output: &str) -> Option<(&str, &str)> {
    let rest = output.lines().next()?.strip_prefix(HELD_FOR_USER)?.strip_prefix(" (")?;
    let (id, rest) = rest.split_once("): ")?;
    let (_, reason) = rest.rsplit_once(" — ")?;
    Some((id, reason))
}

pub fn held_summary(tool: &str, input: &Value) -> String {
    match tool {
        "Bash" => format!("`{}`", clip(input.get("command").and_then(Value::as_str).unwrap_or(""), 200)),
        other => format!("{other} {}", clip(&input.to_string(), 120)),
    }
}

/// The user approved or denied held action `id`: update the mirror.
pub fn resolve_held(mission: &mut Mission, id: &str, approved: bool, result: &str) {
    if let Some(h) = mission.ext.held.iter_mut().find(|h| h.id == id) {
        h.status = if approved { "approved" } else { "denied" }.into();
        h.result = clip(result, 600);
    }
    mission.ext.record(if approved { "approved" } else { "denied" }, "user", &format!("held action {id}"));
    mission.touch();
}

// ───────────────────────────── option worktrees ─────────────────────────────

fn git(cwd: &Path, args: &[&str]) -> Option<String> {
    let out = crate::security::gitcfg::command(cwd).args(crate::security::gitcfg::args(args)).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Prepare one git worktree per option of a pending question, at
/// `<repo>/.meccha/options/<question>-<n>` on branch
/// `meccha/options/<question>-<n>` (from HEAD), so whichever answer comes
/// applies at once. Existing ones are kept. Empty outside git.
pub fn prepare_option_worktrees(cwd: &Path, question: &str, options: &[String]) -> Vec<(String, String)> {
    let Some(root) = git(cwd, &["rev-parse", "--show-toplevel"]) else { return Vec::new() };
    let root = PathBuf::from(root);
    if git(&root, &["rev-parse", "--verify", "-q", "HEAD"]).is_none() {
        return Vec::new();
    }
    let safe: String = question.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
    let mut out = Vec::new();
    for (n, label) in options.iter().enumerate() {
        let name = format!("{safe}-{}", n + 1);
        let path = root.join(".meccha").join("options").join(&name);
        let branch = format!("meccha/options/{name}");
        if !path.exists() {
            let _ = std::fs::create_dir_all(path.parent().unwrap());
            let path_text = path.display().to_string();
            let made = git(&root, &["worktree", "add", "-q", "-b", &branch, &path_text, "HEAD"])
                .or_else(|| git(&root, &["worktree", "add", "-q", &path_text, &branch]));
            if made.is_none() {
                continue;
            }
        }
        out.push((label.clone(), path.display().to_string()));
    }
    crate::context::exclude_private_dir_from_git(&root);
    out
}

/// Remove the prepared worktrees of options that were not chosen (only when
/// clean: a worktree with uncommitted work is kept). Returns what was kept.
pub fn remove_unchosen_worktrees(cwd: &Path, worktrees: &[(String, String)], chosen: &str) -> Vec<String> {
    let mut kept = Vec::new();
    for (label, path) in worktrees {
        if label == chosen {
            continue;
        }
        if git(cwd, &["worktree", "remove", path]).is_none() && Path::new(path).exists() {
            kept.push(path.clone());
        } else if let Some(name) = Path::new(path).file_name().and_then(|n| n.to_str()) {
            let _ = git(cwd, &["branch", "-D", &format!("meccha/options/{name}")]);
        }
    }
    kept
}

// ───────────────────────────── live controls (steer, control, answer) ─────────────────────────────

/// Key for the interactive main agent (the composer of this terminal).
pub const MAIN: &str = "main";

/// Prefix that forces a typed message to be a quick side request.
pub const QUICK_PREFIXES: &[&str] = &["/quick ", "/btw "];

/// Commands that change a running mission at once (typed mid-turn).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Control {
    Pause,
    Resume,
    Stop,
    Tighten,
    /// `/answer` with no arguments: open the question dialog.
    OpenQuestions,
    /// Something was changed at once; this says so in the turn's text.
    Said(&'static str),
}

#[derive(Default)]
struct Queues {
    controls: HashMap<String, VecDeque<Control>>,
}

static QUEUES: Mutex<Option<Queues>> = Mutex::new(None);

fn with_queues<T>(f: impl FnOnce(&mut Queues) -> T) -> T {
    let mut guard = QUEUES.lock().unwrap();
    f(guard.get_or_insert_with(Queues::default))
}

/// How a message from an agent's shell starts (`daemon_guard::tag_steer`).
pub const FROM_AN_AGENT: &str = "[sent from a shell inside Meccha session";

/// Delivered as a steer, but Meccha (or an agent's shell) wrote it.
pub fn is_notice(text: &str) -> bool {
    let text = text.trim();
    text.starts_with(FROM_AN_AGENT) || (text.starts_with("<held-action ") && text.ends_with("</held-action>"))
}

const ANSWER_OPEN: &str = "<question-answer by=\"user\">\nYou said you cannot go on without: ";
const ANSWER_CLOSE: &str = "\n</question-answer>";

/// The person's `answer` to what a blocked mission said it `needs`, as the
/// mission reads it.
pub fn answer_to_need(needs: &str, answer: &str) -> String {
    // One line, so that what follows `Answer:` is theirs alone.
    let needs = needs.split_whitespace().collect::<Vec<_>>().join(" ");
    format!("{ANSWER_OPEN}{needs}\nAnswer: {answer}{ANSWER_CLOSE}")
}

/// Their own words in an [`answer_to_need`].
pub fn answered_need(text: &str) -> Option<&str> {
    let body = text.trim().strip_prefix(ANSWER_OPEN)?.strip_suffix(ANSWER_CLOSE)?;
    body.split_once("\nAnswer: ").map(|(_, answer)| answer)
}

/// A delivered message as a person reads it: what Meccha wrote for the
/// agent about a decision of theirs, in a few words, the rest as it is.
pub fn said(text: &str) -> std::borrow::Cow<'_, str> {
    if let Some(answer) = answered_need(text) {
        return answer.into();
    }
    let held = text.trim().strip_prefix("<held-action ").and_then(|t| t.strip_suffix("</held-action>")).and_then(|t| t.split_once(">\n"));
    let Some((_, body)) = held else { return text.into() };
    let decided = [". It has not been done", ". Run that exact", ". It will not run", "; Meccha ran"].iter().filter_map(|end| body.find(end)).min().map_or(body.trim(), |at| &body[..at]);
    // `The user approved h1a2 Bash(git push)`: without the id.
    let mut words = decided.trim_start_matches("The user ").splitn(3, ' ');
    let (did, _, what) = (words.next().unwrap_or(""), words.next(), words.next().unwrap_or(""));
    format!("{did} {what}").into()
}

/// Steer identity `to` (the mission's root is [`crate::talk::STEWARD`])
/// of the project at `cwd`: a durable, acked message on Talk, delivered
/// before its next model call (or when the daemon wakes it).
pub fn steer(cwd: &Path, to: &str, text: &str) -> Result<()> {
    crate::talk::post_steer(&crate::talk::store_for(cwd), to, text).map(|_| ())
}

/// Change a running mission (`/mission pause|resume|stop|tighten`).
/// Controls are commands, not conversation: they stay in memory.
pub fn control(key: &str, control: Control) {
    with_queues(|q| q.controls.entry(key.to_string()).or_default().push_back(control));
}

/// Deliver the human's answer to question `id` of the mission whose root
/// is bound as `key`: a reply in the question's thread on Talk.
pub fn answer(key: &str, id: &str, text: &str) -> Result<u64> {
    let binding = crate::talk::binding(key).ok_or_else(|| anyhow!("no mission is running here"))?;
    let thread = crate::talk::question_thread_of(&binding.store, Some(&binding.name), id, "").ok_or_else(|| anyhow!("no question {id}"))?;
    let posted = binding.store.post(crate::talk::Post {
        author: crate::talk::YOU.into(),
        text: text.to_string(),
        reply_to: Some(thread),
        data: Some(crate::talk::Data::Answer { question: id.to_ascii_uppercase(), answer: text.to_string() }),
        ..Default::default()
    })?;
    Ok(posted.msg.id)
}

static ACKNOWLEDGED: Mutex<Vec<(PathBuf, u64)>> = Mutex::new(Vec::new());

/// Message `id` of `store` said nothing new to whoever it is delivered to:
/// an answer or press confirmed on screen when it was given (`ctrl+g`), or
/// the record of a held action the agent was already told about. Its
/// delivery needs no line of its own.
pub fn acknowledge(store: &crate::talk::Store, id: u64) {
    ACKNOWLEDGED.lock().unwrap().push((store.dir.clone(), id));
}

pub fn acknowledged(store: &crate::talk::Store, id: u64) -> bool {
    ACKNOWLEDGED.lock().unwrap().iter().any(|(dir, i)| *i == id && *dir == store.dir)
}

/// The mission is done: questions no one answered are moot. Returns them.
pub fn close_questions(mission: &mut Mission) -> Vec<PendingQuestion> {
    let open: Vec<PendingQuestion> = mission.ext.questions.iter().filter(|q| q.is_pending()).cloned().collect();
    for q in mission.ext.questions.iter_mut().filter(|q| q.is_pending()) {
        q.status = "moot".into();
    }
    open
}

/// The controls waiting for agent `keys`, oldest first. Of pause, resume and
/// stop only the last one is left (it is what the user wants now), and it
/// comes after the rest, because it can end the turn.
pub fn drain_controls(keys: &[&str]) -> Vec<Control> {
    let mut all: Vec<Control> = with_queues(|q| keys.iter().flat_map(|k| q.controls.remove(*k).unwrap_or_default()).collect());
    let runs = |c: &Control| matches!(c, Control::Pause | Control::Resume | Control::Stop);
    if let Some(last) = all.iter().rfind(|c| runs(c)).cloned() {
        all.retain(|c| !runs(c));
        all.push(last);
    }
    all
}

/// Any control waiting for agent `keys`?
pub fn has_input(keys: &[&str]) -> bool {
    with_queues(|q| keys.iter().any(|k| q.controls.get(*k).is_some_and(|v| !v.is_empty())))
}

/// A message typed mid-turn: is it a mission command to apply at once?
/// `/mission pause|resume|stop|tighten|sending off|commands off` (or
/// `/goal …`), `/answer [Q1 x]`.
pub fn live_command(message: &str) -> Option<Result<(), String>> {
    let trimmed = message.trim();
    let mut words = trimmed.split_whitespace();
    let head = words.next()?;
    match head {
        "/mission" | "/goal" => {
            // What is taken back does not wait for the turn's next step.
            let taken = crate::attention::session_state().and_then(|state| {
                let rest = trimmed[head.len()..].trim();
                grants::take_back(rest, &state, crate::attention::session_dir().as_deref())
            });
            if let Some(said) = taken {
                if crate::live::on() {
                    crate::live::notice(said);
                } else {
                    control_main(Control::Said(said));
                }
                return Some(Ok(()));
            }
            let control = match words.next()?.to_ascii_lowercase().as_str() {
                "pause" => Control::Pause,
                "resume" => Control::Resume,
                "stop" => Control::Stop,
                "tighten" => Control::Tighten,
                _ => return None,
            };
            control_main(control);
            Some(Ok(()))
        }
        // Mid-turn `/pause all` pauses this session's mission too (the
        // daemon's are paused when the turn ends).
        "/pause" | "/resume" if words.next().is_some_and(|w| w.eq_ignore_ascii_case("all")) => {
            control_main(if head == "/pause" { Control::Pause } else { Control::Resume });
            None
        }
        "/answer" => {
            let rest: Vec<&str> = words.collect();
            match rest.as_slice() {
                [] => {
                    control_main(Control::OpenQuestions);
                    Some(Ok(()))
                }
                [id, text @ ..] if !text.is_empty() => Some(answer(MAIN, id, &text.join(" ")).map(|_| ()).map_err(|e| format!("{e:#}"))),
                _ => Some(Err("/answer Q1 <option or text> · /answer opens the questions".to_string())),
            }
        }
        _ => None,
    }
}

fn control_main(c: Control) {
    control(MAIN, c);
}

/// Strip a quick-request prefix: `Some(request)` when the message forces a
/// quick side request.
pub fn quick_request(message: &str) -> Option<&str> {
    let trimmed = message.trim_start();
    QUICK_PREFIXES.iter().find_map(|p| trimmed.strip_prefix(p).map(str::trim)).filter(|r| !r.is_empty())
}

// ───────────────────────────── the questions dialog ─────────────────────────────

/// The questions as AskUserQuestion input, for the interactive dialog.
pub fn dialog_input(questions: &[&PendingQuestion]) -> Value {
    Value::Array(
        questions
            .iter()
            .map(|q| {
                let header = clip(&format!("{} {}", q.id, q.header), 24);
                json!({
                    "header": header,
                    "question": if q.default.is_empty() { q.question.clone() } else { format!("{} (Meccha leans to {})", q.question, q.default) },
                    "multiSelect": q.multi,
                    "options": q.options.iter().map(|o| json!({"label": o.label, "description": o.description})).collect::<Vec<_>>(),
                })
            })
            .collect(),
    )
}

/// Answers from the dialog's result text, in question order.
pub fn dialog_answers(text: &str) -> Vec<String> {
    text.lines().filter_map(|l| l.strip_prefix("Answer: ").map(|a| a.trim().to_string())).collect()
}

/// Lines for the final report: decisions made in the user's absence,
/// assumptions, held actions, best result so far.
pub fn report_lines(mission: &Mission) -> String {
    let ext = &mission.ext;
    let mut out = String::new();
    let decided: Vec<&DecisionRecord> = ext.decisions.iter().collect();
    if !decided.is_empty() {
        out.push_str("Decided without the user (assumed, not confirmed):\n");
        for d in decided {
            let cp = if d.checkpoint.is_empty() { "no checkpoint".to_string() } else { format!("revert to checkpoint {}", &d.checkpoint[..d.checkpoint.len().min(10)]) };
            let state = if d.overruled.is_empty() { String::new() } else { format!(" · overruled: {}", d.overruled) };
            let why = if d.judge.is_empty() { String::new() } else { format!(" — {}", clip(&d.judge, 160)) };
            let undo = if d.undo.is_empty() { String::new() } else { format!("; undo: {}", clip(&d.undo, 160)) };
            out.push_str(&format!("- {} {}: {}{why} (by {}; {cp}{undo}){state}\n", d.id, clip(&d.question, 120), d.decision, d.method));
        }
    }
    let assumed: Vec<&PendingQuestion> = ext.questions.iter().filter(|q| q.status == "assumed").collect();
    if !assumed.is_empty() {
        out.push_str("Assumptions (benign, not asked):\n");
        for q in assumed {
            out.push_str(&format!("- {} {}: {}\n", q.id, clip(&q.question, 120), if q.answer.is_empty() { "the agent chose" } else { &q.answer }));
        }
    }
    let waiting: Vec<&PendingQuestion> = ext.questions.iter().filter(|q| q.is_pending()).collect();
    if !waiting.is_empty() {
        out.push_str("Still waiting for the user:\n");
        for q in waiting {
            out.push_str(&format!("- {} {}\n", q.id, clip(&q.question, 140)));
        }
    }
    let held = ext.pending_held();
    if !held.is_empty() {
        out.push_str("Held for the user (not run):\n");
        for h in held {
            out.push_str(&format!("- {} {} — {}\n", h.id, clip(&h.summary, 140), h.reason));
        }
    }
    if !ext.best.is_empty() {
        out.push_str(&format!("Best result so far: {}\n", clip(&ext.best, 400)));
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn what_the_user_said_early_outlasts_a_long_log() {
        let mut x = super::Extras::default();
        x.record("steer", "user", "leave the billing alone");
        for i in 0..1000 {
            x.record("attempt", "harness", &format!("step {i}"));
        }
        assert_eq!((x.log[0].text.as_str(), x.log.len(), x.logged()), ("leave the billing alone", 301, 1001));
        assert_eq!(x.log[300].text, "step 999");
    }

    use super::*;

    fn mission() -> Mission {
        Mission::new("Ship the parser")
    }

    fn question(default: &str) -> PendingQuestion {
        parse_questions(&json!({"questions": [{
            "question": "Which store should the cache use?",
            "header": "Store",
            "options": [
                {"label": "Postgres", "description": "existing db", "reversible": false},
                {"label": "SQLite", "description": "file", "reversible": true},
                {"label": "Memory", "description": "none"}
            ],
            "default": default,
            "impact": "divergent",
            "reversible": true
        }]}))
        .unwrap()
        .remove(0)
    }

    #[test]
    fn a_question_and_a_held_call_read_back_for_the_screen() {
        let mut m = mission();
        let qs = parse_questions(&json!({"questions": [
            {"question": "Tabs or spaces?", "header": "Indent", "options": [{"label": "spaces"}, {"label": "tabs"}], "default": "spaces", "impact": "benign"},
            {"question": "Drop it?", "header": "Prod", "options": [{"label": "keep"}, {"label": "drop"}], "impact": "critical", "reversible": false},
            {"question": "Which store?", "header": "Store", "options": [{"label": "SQLite"}, {"label": "Postgres"}], "default": "SQLite"}
        ]}))
        .unwrap();
        let text = ask(&mut m, qs.clone(), 300, false);
        let states: Vec<String> = recorded_questions(&text).into_iter().map(|(id, s)| format!("{id} {s}")).collect();
        assert_eq!(states, ["Q1 assumed spaces", "Q2 waits for you", "Q3 likely SQLite in 5m"], "{text}");
        let now = ask(&mut m, vec![qs[2].clone()], 0, true);
        assert_eq!(recorded_questions(&now)[0].1, "deciding · likely SQLite", "{now}");
        let held = hold(&mut m, "h1a2", "Bash", &json!({"command": "git push"}), "pushes to a\nremote", Reach::Once);
        assert_eq!(parse_held_line(&held), Some(("h1a2", "pushes to a remote")), "{held}");
        let again = hold(&mut m, "h9", "Bash", &json!({"command": "git push"}), "x", Reach::Once);
        assert_eq!(parse_held_line(&again).unwrap().0, "h1a2", "the one already queued");
        assert_eq!(parse_held_line("Held for the user (not run):"), None);
    }

    #[test]
    fn compound_questions_and_foreign_defaults_are_refused() {
        let compound = json!({"questions": [{"question": "Which db? And which port?", "header": "Db", "options": [{"label": "a"}, {"label": "b"}]}]});
        assert!(parse_questions(&compound).unwrap_err().to_string().contains("split it"));
        let wrong = json!({"questions": [{"question": "Which db?", "header": "Db", "options": [{"label": "a"}, {"label": "b"}], "default": "c"}]});
        assert!(parse_questions(&wrong).unwrap_err().to_string().contains("not one of its options"));
        let q = question("");
        assert_eq!(q.default, "", "no option is taken for the agent's when it named none");
        assert_eq!(question("2").default, "SQLite");
    }

    #[test]
    fn small_things_are_the_agents_and_what_cannot_be_undone_waits_for_the_human() {
        let mut m = mission();
        let qs = parse_questions(&json!({"questions": [
            {"question": "Tabs or spaces?", "header": "Indent", "options": [{"label": "spaces"}, {"label": "tabs"}], "impact": "benign"},
            {"question": "Drop the prod table?", "header": "Prod", "options": [{"label": "keep"}, {"label": "drop"}], "impact": "benign", "reversible": false, "default": "keep"},
            {"question": "Which store?", "header": "Store", "options": [{"label": "a"}, {"label": "b"}]}
        ]}))
        .unwrap();
        let text = ask(&mut m, qs, 300, false);
        assert!(text.contains("Q1 (benign): not asked"), "{text}");
        assert!(text.contains("Choose yourself"), "no option is chosen for it: {text}");
        assert!(text.contains("Q2 (cannot be undone)"), "whatever impact it was given: {text}");
        assert!(text.contains("Q3 pending"), "{text}");
        assert_eq!(m.ext.questions[0].status, "assumed");
        assert_eq!(m.ext.questions[1].status, "awaiting_human");
        assert!(due_questions(&m).is_empty(), "nothing is due before the deadline");
        m.ext.questions[2].deadline_at = "2000-01-01T00:00:00Z".into();
        assert_eq!(due_questions(&m).len(), 1);
        // With the agent it is neither due again nor the human's to unblock.
        m.ext.questions[2].status = "with_agent".into();
        assert!(due_questions(&m).is_empty() && next_deadline_secs(&m).is_none());
        assert!(m.ext.pending_questions().iter().any(|q| q.id == "Q3"), "the human can still answer it");
        assert!(prompt_lines(&m).contains("you decide them now"), "{}", prompt_lines(&m));
    }

    #[test]
    fn votes_carry_claims_with_their_evidence_and_ties_go_to_the_easiest_undo() {
        let q = question("Postgres");
        // Votes are read from free-form replies, claims with their citations.
        let vote = parse_vote(&q, "m", "Looked at Cargo.toml.\nCHOICE: sqlite\nWHY: no server needed\nCLAIM: no db server in compose | EVIDENCE: docker-compose.yml:3 \"services\"\n- CLAIM: tests use a file | EVIDENCE: `grep -r sqlite tests`");
        assert_eq!((vote.choice.as_str(), vote.why.as_str()), ("SQLite", "no server needed"));
        assert_eq!(vote.claims.len(), 2);
        assert_eq!(vote.claims[0].cite, "docker-compose.yml:3 \"services\"");
        assert_eq!(vote.claims[1].cite, "`grep -r sqlite tests`");
        assert!(!vote.claims[0].verified, "parsing never verifies: Meccha checks claims itself");
        assert_eq!(parse_vote(&q, "m", "**CHOICE:** 3").choice, "Memory");
        // Postgres is hard to undo, SQLite easy.
        assert_eq!(most_reversible(&q, &["Postgres".into(), "SQLite".into(), "Memory".into()]).as_deref(), Some("SQLite"));
    }

    #[test]
    fn advisers_never_see_each_other_and_read_through_their_own_lens() {
        let q = question("Postgres");
        let a = adviser_prompt(&q, 2, 3, "the git history of what the question touches");
        assert!(a.contains("adviser 2 of 3") && a.contains("CHOICE:") && a.contains("CLAIM:") && a.contains("SQLite — file (easy to undo)"), "{a}");
        assert!(a.contains("Your lens: the git history"), "{a}");
    }

    #[test]
    fn the_charter_is_versioned_and_announced_once_when_promoted() {
        let mut m = mission();
        let notes = apply_goal_fields(&mut m, &json!({"charter": {"estimate": "3h", "nonGoals": ["no UI"], "budgetMinutes": 240}}), true).unwrap();
        // A model does not know how long work takes: its time budget is ignored.
        assert!(notes.iter().any(|n| n.contains("budgetMinutes ignored")), "{notes:?}");
        let c = m.ext.charter.clone().unwrap();
        assert_eq!((c.version, c.promoted, c.budget_minutes, c.person_budget()), (1, true, None, None));
        assert_eq!(take_announcement(&mut m).unwrap(), "Running this as a mission (est. ~3h) · /mission tighten to keep it small");
        assert!(take_announcement(&mut m).is_none(), "announced once");
        // Not every long job is an organization, and no model makes it one.
        let mut long = m.clone();
        let notes = apply_goal_fields(&mut long, &json!({"charter": {"mode": "organized", "budgetMinutes": 600}}), false).unwrap();
        assert!(notes.iter().any(|n| n.contains("only when the person asked")), "{notes:?}");
        assert_eq!(long.ext.charter.as_ref().unwrap().mode, "");
        assert!(crate::org::ensure(&mut long, Path::new("/nowhere"), &Default::default()).is_none());
        let change = edit_charter(&mut m, "budget", "90m").unwrap();
        assert_eq!(change, "budget 1h 30m");
        assert_eq!(m.ext.charter.as_ref().unwrap().person_budget(), Some(90));
        assert_eq!(m.ext.charter.as_ref().unwrap().version, 2);
        assert!(m.ext.log.iter().any(|e| e.kind == "charter" && e.by == "user" && e.text.contains("v2")));
        let changes = charter_changes_since_shift(&mut m);
        assert_eq!(changes.len(), 2, "{changes:?}");
        assert!(charter_changes_since_shift(&mut m).is_empty());
        assert!(prompt_lines(&m).contains("Charter v2 · estimate 3h"), "{}", prompt_lines(&m));
    }

    #[test]
    fn lines_of_work_need_kill_reasons() {
        let mut m = mission();
        let err = apply_goal_fields(&mut m, &json!({"lines": [{"name": "vectorize", "status": "killed"}]}), false).unwrap_err();
        assert!(err.to_string().contains("without a reason"));
        apply_goal_fields(&mut m, &json!({"lines": [{"name": "vectorize", "kill": "no 10% gain after 2 tries"}]}), false).unwrap();
        assert!(prompt_lines(&m).contains("vectorize · kill if: no 10% gain"));
    }

    #[test]
    fn mid_turn_commands_and_quick_requests_are_recognized() {
        assert_eq!(quick_request("/btw what time is it"), Some("what time is it"));
        assert_eq!(quick_request("what time is it"), None);
        assert!(live_command("/mission status").is_none());
        assert!(live_command("/goal tighten").is_some());
        assert_eq!(drain_controls(&[MAIN]), vec![Control::Tighten]);
        // An answer is a reply on Talk (an error when no mission is bound).
        assert!(live_command("/answer Q1 Postgres").is_some());
        // `/pause all` pauses this session's mission now and still runs
        // after the turn (for the daemon's missions).
        assert!(live_command("/pause all").is_none());
        assert!(live_command("/pause").is_none());
        assert!(matches!(live_command("/answer Q1"), Some(Err(_))));
    }

    #[test]
    fn an_answer_after_a_decision_overrules_it() {
        let mut m = mission();
        ask(&mut m, vec![question("Postgres")], 0, true);
        let text = record_decision(
            &mut m,
            DecisionRecord { question_id: "Q1".into(), question: "Which store?".into(), decision: "SQLite".into(), method: "agent".into(), checkpoint: "abc123def456".into(), ..Default::default() },
        );
        assert!(text.contains("Recorded as D1") && text.contains("checkpoint abc123def4"), "{text}");
        let (message, overrules) = record_answer(&mut m, "q1", "1").unwrap();
        assert_eq!(overrules.as_deref(), Some("D1"));
        assert!(message.contains("Answer: Postgres"), "{message}");
        let (_, again) = record_answer(&mut m, "Q1", "Postgres").unwrap();
        assert!(again.is_none(), "an answer to an answered question overrules nothing");
    }
}
