//! Autonomy upgrades: what makes a long mission's "done" mean done, and
//! what it spends spare compute on.
//!
//! Every piece is triggered by an event the harness already observes (a
//! check's exit code, an audit verdict, a criterion becoming met, a budget
//! fraction), never by a judgement that the agent is "stuck": there are no
//! loop detectors, nudges or confidence-gated actions here.
//!
//! - [`attempts`]: a verified failure closes the attempt with a summary;
//!   the next attempt starts at a shift with the best summaries, alone on a
//!   slow provider or as a small team in worktrees where the swarm probe
//!   shows headroom.
//! - [`proof`]: agent checks also run against the pre-mission code, so a
//!   check is known to be fail-to-pass, pass-to-pass or unknown.
//! - [`audit`]: the auditor pre-registers its expectations, challenges what
//!   every account agrees on, and runs on a different model when one is
//!   configured; [`audit::audit_claim`] audits one disputed claim.
//! - [`rubric`]: a hidden repo-grounded rubric for criteria without a check.
//! - [`milestones`]: criteria as a DAG; a failed validation reopens one.
//! - [`oracles`]: known-good oracles named at charter time, validated by
//!   running them, with a built-in differential runner.
//! - [`calibration`]: past estimates against actuals and done-claims
//!   against audits, shown to the model as data.
//! - [`pacing`]: time reserved for the audit, finishability, and slack
//!   spent on stronger verification.
//! - [`profile`]: the knobs all of this reads, per model.
//!
//! None of it adds prompt text, model calls or checks without a live
//! mission.

pub mod attempts;
pub mod audit;
pub mod calibration;
pub mod milestones;
pub mod oracles;
pub mod pacing;
pub mod profile;
pub mod proof;
pub mod rubric;

pub use profile::{AutonomySettings, Fanout, Knobs};

use crate::harness::Mission;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub(crate) fn now_iso() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

pub(crate) fn clip(text: &str, max: usize) -> String {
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

pub(crate) fn secs_between(from: &str, to: &str) -> Option<i64> {
    Some((parse_time(to)? - parse_time(from)?).num_seconds())
}

/// Run git in `dir`; stdout on success.
pub(crate) fn git(dir: &std::path::Path, args: &[&str]) -> Option<String> {
    let out = crate::security::gitcfg::command(dir)
        .args(crate::security::gitcfg::args(args))
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(std::process::Stdio::null())
        .output()
        .ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim_end().to_string())
}

/// What this layer keeps in the mission ledger (the `autonomy` key of the
/// mission in `state.json`; absent while empty, so old ledgers load
/// unchanged).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MissionAuto {
    /// Closed attempts, oldest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attempts: Vec<attempts::AttemptSummary>,
    /// The attempt in progress (started at the mission or the last close).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_attempt: Option<attempts::AttemptStart>,
    /// Differential proof of check commands (one per command and base).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub proofs: Vec<proof::ProofRecord>,
    /// The auditor's latest pre-registered expectations.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plan: Vec<audit::Expectation>,
    /// What the plan was written from.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub plan_for: String,
    /// Every audit round: verdict, assertions, duration, model.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub audits: Vec<audit::AuditRecord>,
    /// The hidden rubric's bookkeeping (its items stay sealed on disk).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rubric: Option<rubric::RubricState>,
    /// Known-good oracles named at charter time.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub oracles: Vec<oracles::OracleSpec>,
    /// The agent answered the charter's oracle question (possibly "none").
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub oracles_declared: bool,
    /// Criterion id → when it first became met (for pacing).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub met_at: BTreeMap<String, String>,
    /// Keep-going continuations the gate sent.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub continuations: u64,
    /// Attempt summaries a shift carries (the `attemptSummaries` knob).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub carry: Option<usize>,
    /// An attempt closed at the gate: the next one starts as a shift.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub retry_pending: bool,
    /// Fresh attempts begun this turn because the work stood still.
    #[serde(default, skip_serializing_if = "is_none")]
    pub fresh_starts: usize,
    /// News, commands run and tool calls at the last stop.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_stop: Option<(u64, u64, u64)>,
    /// Tool calls when the gate first said to go on.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub at_first_nudge: u64,
    /// The attempt that closed last had stood still.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stalled: bool,
    /// The version with the most goals proven so far.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub best: Option<attempts::Best>,
    /// The one slack-driven verification round ran.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub strengthened: bool,
    /// This mission is in the calibration history.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub calibrated: bool,
    /// Seconds kept for the audit and report (see [`pacing`]); 0 = none.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub reserve_secs: u64,
    /// The measured calibration line for this mission's model, computed
    /// when the mission started (data, not a rule).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub calibration_note: String,
}

fn is_none(n: &usize) -> bool {
    *n == 0
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

impl MissionAuto {
    pub fn is_empty(&self) -> bool {
        *self == MissionAuto::default()
    }
}

/// Bookkeeping after any ledger change: when criteria became met, and the
/// first attempt's start. Cheap and idempotent.
pub fn note_progress(mission: &mut Mission, tokens_used: u64) {
    let now = now_iso();
    let met: Vec<String> = mission.criteria.iter().filter(|c| c.is_met()).map(|c| c.id.clone()).collect();
    for id in met {
        mission.autonomy.met_at.entry(id).or_insert_with(|| now.clone());
    }
    if mission.autonomy.open_attempt.is_none() && mission.is_live() {
        mission.autonomy.open_attempt = Some(attempts::AttemptStart::begin(mission, tokens_used));
    }
}

/// The autonomy layer's lines for the turn context of a live mission (empty
/// when it has nothing to say).
pub fn prompt_lines(mission: &Mission) -> String {
    if !mission.is_live() {
        return String::new();
    }
    let mut out = String::new();
    out.push_str(&milestones::prompt_lines(mission));
    if let Some(line) = pacing::pace_extra(mission) {
        out.push_str(&line);
        out.push('\n');
    }
    if !mission.autonomy.calibration_note.is_empty() {
        out.push_str(&format!("Your measured track record (data, not a rule): {}\n", mission.autonomy.calibration_note));
    }
    out.push_str(&oracles::prompt_lines(mission));
    // What it said it is trying: gone from its context with a compaction,
    // the same would be tried again as if it were new.
    if let Some(open) = mission.autonomy.open_attempt.as_ref().filter(|a| !a.approach.is_empty() || !a.hypothesis.is_empty()) {
        let parts = [("trying", open.approach.clone()), ("because", open.hypothesis.clone()), ("not tried yet", open.untried.join("; "))];
        let said: Vec<String> = parts.iter().filter(|(_, text)| !text.is_empty()).map(|(what, text)| format!("{what}: {}", clip(text, 600))).collect();
        out.push_str(&format!("Attempt {} (your own account): {}\n", open.id, said.join(" · ")));
    }
    out
}

/// Lines for the final report: proof strength, attempts, audit assertions.
pub fn report_lines(mission: &Mission) -> String {
    let mut out = String::new();
    let auto = &mission.autonomy;
    if !auto.proofs.is_empty() {
        out.push_str("Check strength (run against the pre-mission code too):\n");
        for p in &auto.proofs {
            out.push_str(&format!("- {}\n", p.line()));
        }
    }
    if let Some(last) = auto.audits.last() {
        let failed = last.assertions.iter().filter(|a| a.result == audit::AssertionResult::Failed).count();
        let untested = last.assertions.iter().filter(|a| a.result == audit::AssertionResult::Untested).count();
        if !last.assertions.is_empty() {
            out.push_str(&format!(
                "Auditor's pre-registered assertions: {} passed, {failed} failed, {untested} untested\n",
                last.assertions.len() - failed - untested
            ));
        }
        if !last.omitted.is_empty() {
            out.push_str("Requirements the auditor found missing from every account:\n");
            for o in &last.omitted {
                out.push_str(&format!("- {}\n", clip(o, 200)));
            }
        }
    }
    if let Some(line) = rubric::summary(mission) {
        out.push_str(&format!("{}{}\n", line[..1].to_uppercase(), &line[1..]));
    }
    if !auto.attempts.is_empty() {
        out.push_str(&format!("Attempts closed by a verified failure: {}\n", auto.attempts.len()));
    }
    out
}
