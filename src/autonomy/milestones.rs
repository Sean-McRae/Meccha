//! The milestone plan as a checkable DAG with stop-and-fix.
//!
//! Criteria may name the criteria they depend on (`dependsOn`, ids or
//! texts) and a `milestone` label. The **frontier** is the open criteria
//! whose dependencies are met; the turn context shows it and the current
//! milestone's validation commands. Stop-and-fix is structural: when a met
//! criterion's check fails in a run by the harness (at an audit, or when
//! met milestones are re-validated as a new criterion becomes met), the
//! criterion is reopened, and its dependents leave the frontier until it
//! passes again. Changing the plan's dependencies is recorded in the
//! decision log with the reason given (`replanReason`), so the history of
//! the plan is visible to every agent instead of oscillating silently.

use super::clip;
use crate::harness::{CheckRun, Criterion, Mission};
use anyhow::{bail, Result};
use serde_json::Value;

/// Whether the mission declared any plan structure (flat lists are left
/// exactly as they were).
pub fn has_dag(mission: &Mission) -> bool {
    mission.criteria.iter().any(|c| !c.depends_on.is_empty() || !c.milestone.is_empty())
}

/// The criterion a dependency names (id first, then text).
pub fn resolve<'a>(mission: &'a Mission, dep: &str) -> Option<&'a Criterion> {
    let dep = dep.trim();
    mission
        .criteria
        .iter()
        .find(|c| c.id.eq_ignore_ascii_case(dep))
        .or_else(|| mission.criteria.iter().find(|c| c.text.eq_ignore_ascii_case(dep)))
}

/// The dependencies of `c` that are not met yet (ids, or the raw text when
/// it names no criterion).
pub fn waiting_on(mission: &Mission, c: &Criterion) -> Vec<String> {
    c.depends_on
        .iter()
        .filter_map(|dep| match resolve(mission, dep) {
            Some(d) if d.is_met() => None,
            Some(d) => Some(d.id.clone()),
            None => Some(dep.clone()),
        })
        .collect()
}

/// Open criteria whose dependencies are all met.
pub fn frontier(mission: &Mission) -> Vec<&Criterion> {
    mission.open_criteria().into_iter().filter(|c| waiting_on(mission, c).is_empty()).collect()
}

/// Open criteria, frontier first, each with what it waits on.
pub fn ordered_open(mission: &Mission) -> Vec<(&Criterion, Vec<String>)> {
    let mut out: Vec<(&Criterion, Vec<String>)> = mission.open_criteria().into_iter().map(|c| (c, waiting_on(mission, c))).collect();
    out.sort_by_key(|(_, w)| !w.is_empty());
    out
}

/// The first milestone (in criterion order) with open work.
pub fn current_milestone(mission: &Mission) -> Option<String> {
    mission.criteria.iter().find(|c| !c.milestone.is_empty() && !c.is_met()).map(|c| c.milestone.clone())
}

/// Turn-context lines for a mission with a plan (empty otherwise).
pub fn prompt_lines(mission: &Mission) -> String {
    if !has_dag(mission) {
        return String::new();
    }
    let mut out = String::new();
    let front: Vec<String> = frontier(mission).iter().map(|c| c.id.clone()).collect();
    let waiting: Vec<String> = ordered_open(mission)
        .into_iter()
        .filter(|(_, w)| !w.is_empty())
        .map(|(c, w)| format!("{} (on {})", c.id, w.join(", ")))
        .collect();
    out.push_str(&format!(
        "Plan: frontier {}{}\n",
        if front.is_empty() { "empty".to_string() } else { front.join(", ") },
        if waiting.is_empty() { String::new() } else { format!(" · waiting: {}", waiting.join("; ")) }
    ));
    if let Some(m) = current_milestone(mission) {
        let checks: Vec<String> = mission.criteria.iter().filter(|c| c.milestone == m).filter_map(|c| c.check.as_deref().map(|ch| format!("{} `{}`", c.id, clip(ch, 100)))).collect();
        out.push_str(&format!(
            "Current milestone {m}{}. A milestone whose validation fails is reopened and its dependents wait until it passes again (fix it before moving on).\n",
            if checks.is_empty() { String::new() } else { format!(" · validation: {}", checks.join("; ")) }
        ));
    }
    let reopened: Vec<&crate::mission::LogEntry> = mission.ext.log.iter().filter(|e| e.kind == "reopen").collect();
    if let Some(last) = reopened.last() {
        out.push_str(&format!("Last reopened: {}\n", clip(&last.text, 200)));
    }
    out
}

/// Read a criterion item's `dependsOn` and `milestone` into `criterion`.
/// Returns a decision-log line when an existing criterion's dependencies
/// changed (a replan).
pub fn apply_fields(criterion: &mut Criterion, previous: Option<&Criterion>, item: &Value, reason: &str) -> Result<Option<String>> {
    if let Some(deps) = item.get("dependsOn").or_else(|| item.get("depends_on")).filter(|v| !v.is_null()) {
        let Some(array) = deps.as_array() else { bail!("dependsOn must be an array of criterion ids or texts") };
        criterion.depends_on = array.iter().filter_map(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).collect();
    } else if let Some(prev) = previous {
        criterion.depends_on = prev.depends_on.clone();
    }
    if let Some(m) = item.get("milestone").and_then(Value::as_str) {
        criterion.milestone = m.trim().to_string();
    } else if let Some(prev) = previous {
        criterion.milestone = prev.milestone.clone();
    }
    let Some(prev) = previous else { return Ok(None) };
    if prev.depends_on == criterion.depends_on {
        return Ok(None);
    }
    let reason = if reason.trim().is_empty() { "no reason given".to_string() } else { clip(reason, 240) };
    Ok(Some(format!(
        "replan: {} now depends on {} (was {}) — {reason}",
        criterion.id,
        if criterion.depends_on.is_empty() { "nothing".to_string() } else { criterion.depends_on.join(", ") },
        if prev.depends_on.is_empty() { "nothing".to_string() } else { prev.depends_on.join(", ") }
    )))
}

/// Refuse a plan with a cycle (a criterion that, through its dependencies,
/// waits on itself).
pub fn check_acyclic(criteria: &[Criterion]) -> Result<()> {
    let index = |dep: &str| criteria.iter().position(|c| c.id.eq_ignore_ascii_case(dep.trim()) || c.text.eq_ignore_ascii_case(dep.trim()));
    // 0 unvisited, 1 on the stack, 2 done.
    fn visit(i: usize, criteria: &[Criterion], state: &mut [u8], index: &dyn Fn(&str) -> Option<usize>, path: &mut Vec<String>) -> Option<Vec<String>> {
        state[i] = 1;
        path.push(criteria[i].id.clone());
        for dep in &criteria[i].depends_on {
            if let Some(j) = index(dep) {
                if state[j] == 1 {
                    let mut cycle = path.clone();
                    cycle.push(criteria[j].id.clone());
                    return Some(cycle);
                }
                if state[j] == 0 {
                    if let Some(c) = visit(j, criteria, state, index, path) {
                        return Some(c);
                    }
                }
            }
        }
        path.pop();
        state[i] = 2;
        None
    }
    let mut state = vec![0u8; criteria.len()];
    for i in 0..criteria.len() {
        if state[i] == 0 {
            if let Some(cycle) = visit(i, criteria, &mut state, &index, &mut Vec::new()) {
                bail!("the plan has a cycle: {} (a criterion cannot wait on itself)", cycle.join(" → "));
            }
        }
    }
    Ok(())
}

/// Stop-and-fix: a met criterion whose check just failed in the harness's
/// run is reopened. Returns whether it was.
pub fn reopen(mission: &mut Mission, run: &CheckRun) -> bool {
    if run.passed || !run.skipped.is_empty() {
        return false;
    }
    let id = run.label.split_whitespace().next().unwrap_or("").to_string();
    let Some(c) = mission.criteria.iter_mut().find(|c| c.id == id) else { return false };
    if !c.is_met() {
        return false;
    }
    c.status = "pending".into();
    c.belief.mark_suspect(&format!("its validation failed when Meccha re-ran it: {}", run.line()));
    mission.autonomy.met_at.remove(&id);
    let deps: Vec<String> = mission.criteria.iter().filter(|d| d.depends_on.iter().any(|x| x.eq_ignore_ascii_case(&id))).map(|d| d.id.clone()).collect();
    let text = format!(
        "{id} reopened: {}{}",
        run.line(),
        if deps.is_empty() { String::new() } else { format!(" · waiting until it passes again: {}", deps.join(", ")) }
    );
    mission.ext.record("reopen", "harness", &text);
    true
}

/// Met criteria whose checks should be re-run when a new criterion becomes
/// met: in a mission with a plan, those with a check that others depend on
/// or that belong to a milestone. `(label, command)`, the label starting
/// with the criterion id.
pub fn revalidation_targets(mission: &Mission) -> Vec<(String, String)> {
    if !has_dag(mission) {
        return Vec::new();
    }
    mission
        .criteria
        .iter()
        .filter(|c| c.is_met())
        .filter(|c| !c.milestone.is_empty() || mission.criteria.iter().any(|d| d.depends_on.iter().any(|x| x.eq_ignore_ascii_case(&c.id) || x.eq_ignore_ascii_case(&c.text))))
        .filter_map(|c| c.check.clone().map(|cmd| (format!("{} {}", c.id, clip(&c.text, 80)), cmd)))
        .take(8)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::evidence::{Belief, Evidence};

    fn met(id: &str, text: &str) -> Criterion {
        let mut c = Criterion::new(text);
        c.id = id.into();
        c.status = "done".into();
        c.check = Some(format!("check-{id}"));
        c.belief = Belief::with_evidence(id, text, vec![Evidence::Command { command: "true".into(), exit_code: Some(0), excerpt: String::new(), call_id: "x".into(), by_harness: true }], false);
        c
    }

    fn open(id: &str, text: &str, deps: &[&str], milestone: &str) -> Criterion {
        let mut c = Criterion::new(text);
        c.id = id.into();
        c.depends_on = deps.iter().map(|d| d.to_string()).collect();
        c.milestone = milestone.into();
        c
    }

    #[test]
    fn the_frontier_holds_open_criteria_whose_dependencies_are_met() {
        let mut m = Mission::new("g");
        let mut a = met("C1", "schema migrated");
        a.milestone = "M1".into();
        m.criteria = vec![a, open("C2", "API uses the schema", &["C1"], "M2"), open("C3", "UI shows it", &["API uses the schema"], "M2")];
        assert!(has_dag(&m));
        assert_eq!(frontier(&m).iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), vec!["C2"]);
        let lines = prompt_lines(&m);
        assert!(lines.contains("Plan: frontier C2 · waiting: C3 (on C2)"), "{lines}");
        assert!(lines.contains("Current milestone M2"), "{lines}");
        assert_eq!(revalidation_targets(&m), vec![("C1 schema migrated".to_string(), "check-C1".to_string())]);
        // Stop-and-fix: C1's validation fails, it reopens, C2 leaves the frontier.
        let run = CheckRun { label: "C1 schema migrated".into(), command: "check-C1".into(), exit_code: Some(1), passed: false, ..Default::default() };
        assert!(reopen(&mut m, &run));
        assert!(!m.criteria[0].is_met());
        assert_eq!(frontier(&m).iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), vec!["C1"]);
        let log = m.ext.log.iter().find(|e| e.kind == "reopen").unwrap();
        assert!(log.text.contains("C1 reopened") && log.text.contains("waiting until it passes again: C2"), "{}", log.text);
        assert!(!reopen(&mut m, &run), "only a met criterion reopens");
        // A flat list has no plan lines and no revalidation.
        let mut flat = Mission::new("g");
        flat.criteria = vec![met("C1", "x"), open("C2", "y", &[], "")];
        assert!(prompt_lines(&flat).is_empty() && revalidation_targets(&flat).is_empty());
    }

    #[test]
    fn replans_are_logged_with_their_reason_and_cycles_are_refused() {
        let prev = open("C2", "b", &["C1"], "");
        let mut next = open("C2", "b", &[], "");
        let note = apply_fields(&mut next, Some(&prev), &serde_json::json!({"dependsOn": ["C3"]}), "C3 turned out to be the real prerequisite").unwrap().unwrap();
        assert_eq!(note, "replan: C2 now depends on C3 (was C1) — C3 turned out to be the real prerequisite");
        let mut same = open("C2", "b", &[], "");
        assert!(apply_fields(&mut same, Some(&prev), &serde_json::json!({}), "").unwrap().is_none());
        assert_eq!(same.depends_on, vec!["C1".to_string()]);
        assert!(apply_fields(&mut same, None, &serde_json::json!({"dependsOn": "C1"}), "").is_err());
        let cyclic = vec![open("C1", "a", &["C2"], ""), open("C2", "b", &["a"], "")];
        let err = check_acyclic(&cyclic).unwrap_err().to_string();
        assert!(err.contains("C1 → C2 → C1"), "{err}");
        assert!(check_acyclic(&[open("C1", "a", &[], ""), open("C2", "b", &["C1"], "")]).is_ok());
    }
}
