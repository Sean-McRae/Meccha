//! Pacing: a reserve for the audit, measured finishability, and slack
//! spent on stronger verification.
//!
//! A budget stated in the prompt alone does not make an agent pace itself,
//! and agents rarely use spare time well. So the harness computes two
//! figures for a mission with a time budget and shows them beside the
//! existing pace line:
//!
//! - **reserve**: time kept for the final audit and report, from measured
//!   audit durations (this mission's, else the model's history, else 5
//!   minutes), at most a quarter of the budget. The *working* budget is the
//!   budget minus the reserve; when it is spent the mission wraps up and
//!   the audit still runs inside the reserve.
//! - **finishability**: open criteria × the median measured time per met
//!   criterion in this mission.
//!
//! When every criterion is met with at least half the working budget left
//! and some verification is weak (a pass-to-pass check, a criterion with no
//! check), the gate spends one round strengthening it before the audit.

use super::{clip, parse_time};
use crate::harness::Mission;

pub const DEFAULT_AUDIT_SECS: u64 = 300;
const REPORT_SECS: u64 = 60;

fn elapsed_secs(mission: &Mission) -> i64 {
    parse_time(&mission.created_at).map(|t| (chrono::Utc::now() - t).num_seconds()).unwrap_or(0).max(0)
}

fn budget_secs(mission: &Mission) -> Option<i64> {
    mission.ext.charter.as_ref()?.person_budget().map(|m| m as i64 * 60)
}

/// The reserve in seconds for this mission (0 without a time budget):
/// measured audit time per remaining round plus the report.
pub fn compute_reserve(mission: &Mission, history_audit_secs: Option<u64>, rounds: usize) -> u64 {
    let Some(budget) = budget_secs(mission) else { return 0 };
    let mut own: Vec<u64> = mission.autonomy.audits.iter().map(|a| a.secs).filter(|s| *s > 0).collect();
    own.sort_unstable();
    let per_audit = own.get(own.len() / 2).copied().or(history_audit_secs).unwrap_or(DEFAULT_AUDIT_SECS);
    let reserve = per_audit * rounds.max(1) as u64 + REPORT_SECS;
    reserve.min((budget as u64) / 4)
}

/// Seconds of working budget left (negative when spent), or None without a
/// time budget.
pub fn working_left(mission: &Mission) -> Option<i64> {
    let budget = budget_secs(mission)?;
    Some(budget - mission.autonomy.reserve_secs as i64 - elapsed_secs(mission))
}

/// The working budget (the time budget less the reserve) is spent.
pub fn working_budget_spent(mission: &Mission) -> bool {
    mission.autonomy.reserve_secs > 0 && working_left(mission).is_some_and(|left| left <= 0)
}

/// (open criteria, median seconds per met criterion, seconds needed), from
/// the measured times criteria became met. None until one is met.
pub fn finishability(mission: &Mission) -> Option<(usize, i64, i64)> {
    let start = parse_time(&mission.created_at)?;
    let mut times: Vec<chrono::DateTime<chrono::Utc>> = mission.autonomy.met_at.values().filter_map(|t| parse_time(t)).collect();
    if times.is_empty() {
        return None;
    }
    times.sort();
    let mut gaps: Vec<i64> = Vec::new();
    let mut prev = start;
    for t in times {
        gaps.push((t - prev).num_seconds().max(0));
        prev = t;
    }
    gaps.sort_unstable();
    let median = gaps[gaps.len() / 2].max(1);
    let open = mission.open_criteria().len();
    Some((open, median, median * open as i64))
}

/// Share of the working budget still left (0–1), or None without a budget.
pub fn slack(mission: &Mission) -> Option<f64> {
    let budget = budget_secs(mission)?;
    let working = (budget - mission.autonomy.reserve_secs as i64).max(1);
    Some((working_left(mission)? as f64 / working as f64).clamp(0.0, 1.0))
}

/// The pacing line for the turn context, or None without a time budget.
pub fn pace_extra(mission: &Mission) -> Option<String> {
    budget_secs(mission)?;
    let short = crate::mission::short_duration;
    let mut parts = Vec::new();
    let reserve = mission.autonomy.reserve_secs;
    if reserve > 0 {
        let left = working_left(mission).unwrap_or(0);
        if left <= 0 {
            parts.push(format!("the working budget is spent: wrap up now; {} stays reserved for the audit and report", short(reserve as i64)));
        } else {
            parts.push(format!("{} of working budget left ({} reserved for the audit and report)", short(left), short(reserve as i64)));
        }
    }
    if let Some((open, per, needed)) = finishability(mission) {
        if open > 0 {
            parts.push(format!("{open} open criteria × ~{} per met criterion so far ≈ {}", short(per), short(needed)));
        }
    }
    (!parts.is_empty()).then(|| format!("Pace (measured by Meccha): {}", parts.join(" · ")))
}

/// Weak verification worth strengthening with slack: checks that pass on
/// the pre-mission code too, met criteria without a check.
pub fn weak_items(mission: &Mission) -> Vec<String> {
    let mut out = Vec::new();
    for p in &mission.autonomy.proofs {
        if p.strength == super::proof::Strength::PassToPass {
            out.push(format!("{}: its check `{}` passes on the pre-mission code too, so it does not show the change; add a check that fails without it", p.label, clip(&p.command, 100)));
        }
    }
    for c in mission.criteria.iter().filter(|c| c.is_met() && c.check.is_none()) {
        out.push(format!("{} \"{}\" has no check command; add one if any command can show it", c.id, clip(&c.text, 100)));
    }
    out.truncate(8);
    out
}

/// Whether the gate should spend one round on stronger verification now.
pub fn should_strengthen(mission: &Mission) -> bool {
    !mission.autonomy.strengthened && mission.open_criteria().is_empty() && !mission.criteria.is_empty() && slack(mission).is_some_and(|s| s >= 0.5) && !weak_items(mission).is_empty()
}

pub fn strengthen_prompt(mission: &Mission) -> String {
    let mut out = String::from("<verification_slack>\nEvery criterion is met with more than half of the working budget left, and some verification is weak (measured by Meccha):\n");
    for item in weak_items(mission) {
        out.push_str(&format!("- {item}\n"));
    }
    out.push_str("Spend this round strengthening it: add checks that fail without your change (give the criterion that `check`), run them, and record the evidence with GoalUpdate. If a criterion cannot be checked by any command, say why. Then finish; the independent audit follows.\n</verification_slack>");
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::evidence::{Belief, Evidence};
    use crate::harness::Criterion;

    fn mission(budget_minutes: u64, elapsed_secs: i64) -> Mission {
        let mut m = Mission::new("g");
        m.ext.charter = Some(crate::mission::Charter { budget_minutes: Some(budget_minutes), budget_source: "person".into(), ..Default::default() });
        m.created_at = (chrono::Utc::now() - chrono::Duration::seconds(elapsed_secs)).to_rfc3339();
        m
    }

    fn met(id: &str, check: Option<&str>) -> Criterion {
        let mut c = Criterion::new(&format!("criterion {id}"));
        c.id = id.into();
        c.status = "done".into();
        c.check = check.map(str::to_string);
        c.belief = Belief::with_evidence(id, "x", vec![Evidence::Command { command: "true".into(), exit_code: Some(0), excerpt: String::new(), call_id: "c".into(), by_harness: true }], false);
        c
    }

    #[test]
    fn the_reserve_comes_from_measured_audits_and_is_kept_out_of_the_working_budget() {
        let mut m = mission(120, 60);
        assert_eq!(compute_reserve(&m, None, 2), 2 * DEFAULT_AUDIT_SECS + REPORT_SECS);
        assert_eq!(compute_reserve(&m, Some(100), 1), 160);
        m.autonomy.audits.push(super::super::audit::AuditRecord { secs: 400, ..Default::default() });
        assert_eq!(compute_reserve(&m, Some(100), 1), 460);
        // At most a quarter of the budget.
        assert_eq!(compute_reserve(&mission(10, 0), None, 2), 150);
        assert_eq!(compute_reserve(&Mission::new("no budget"), None, 2), 0);
        m.autonomy.reserve_secs = 460;
        assert!(!working_budget_spent(&m));
        let line = pace_extra(&m).unwrap();
        assert!(line.contains("reserved for the audit and report"), "{line}");
        let mut late = mission(120, 120 * 60 - 300);
        late.autonomy.reserve_secs = 460;
        assert!(working_budget_spent(&late));
        assert!(pace_extra(&late).unwrap().contains("the working budget is spent: wrap up now"));
    }

    #[test]
    fn finishability_is_open_criteria_times_the_measured_pace() {
        let mut m = mission(600, 3600);
        m.created_at = "2026-12-01T00:00:00Z".into();
        m.autonomy.met_at.insert("C1".into(), "2026-12-01T00:20:00Z".into());
        m.autonomy.met_at.insert("C2".into(), "2026-12-01T00:50:00Z".into());
        m.criteria = vec![met("C1", None), met("C2", None), Criterion::new("open one"), Criterion::new("open two")];
        assert_eq!(finishability(&m), Some((2, 1800, 3600)));
    }

    #[test]
    fn slack_with_weak_verification_earns_one_strengthening_round() {
        let mut m = mission(600, 60);
        m.criteria = vec![met("C1", Some("make test")), met("C2", None)];
        m.autonomy.proofs.push(super::super::proof::ProofRecord { label: "C1".into(), command: "make test".into(), head_passed: true, strength: super::super::proof::Strength::PassToPass, ..Default::default() });
        assert!(should_strengthen(&m));
        let p = strengthen_prompt(&m);
        assert!(p.contains("C1: its check `make test` passes on the pre-mission code too") && p.contains("C2 \"criterion C2\" has no check"), "{p}");
        m.autonomy.strengthened = true;
        assert!(!should_strengthen(&m));
        // Not when time is short.
        let mut tight = mission(10, 9 * 60);
        tight.criteria = m.criteria.clone();
        tight.autonomy.proofs = m.autonomy.proofs.clone();
        assert!(!should_strengthen(&tight));
    }
}
