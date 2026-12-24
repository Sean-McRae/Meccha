//! What a cycle measurably changed, as Meccha saw it.
//!
//! An agent's own account of progress is not progress. At the start of each
//! cycle Meccha takes a [`Mark`] from its own records (criteria met with
//! current evidence, merge-gate oracle runs, the best metric it measured,
//! merges, dead ends, tokens); at `Board cycle` it compares the two and
//! writes one line, "Measured this cycle: +0 criteria · gate oracles 3/5 ·
//! metric 1.92 → 1.91 · 3 merges · 1 new dead end · 410k tokens", into the
//! journal, the cycle's result and the steward's turn context.
//!
//! It is information only: no threshold, no nudge, no verdict. The steward
//! decides what a flat cycle means.

use crate::harness::Mission;
use serde::{Deserialize, Serialize};

/// Merge-gate outcomes, counted by Meccha as they happen.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Gates {
    #[serde(default)]
    pub passed: u64,
    #[serde(default)]
    pub total: u64,
}

impl Gates {
    pub fn record(&mut self, passed: bool) {
        self.total += 1;
        if passed {
            self.passed += 1;
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Mark {
    #[serde(default)]
    pub criteria_met: usize,
    #[serde(default)]
    pub criteria_total: usize,
    /// Merge gates whose oracles all passed, and gates that ran oracles.
    #[serde(default)]
    pub gate_passed: usize,
    #[serde(default)]
    pub gate_total: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metric: Option<f64>,
    #[serde(default)]
    pub merges: usize,
    #[serde(default)]
    pub dead_ends: usize,
    #[serde(default)]
    pub tokens: u64,
    #[serde(default)]
    pub at: String,
}

/// Mark the mission now (`merges` and `dead_ends` from the board and the
/// graveyard).
pub fn mark(m: &Mission, merges: usize, dead_ends: usize) -> Mark {
    let goal_max = m.ext.charter.as_ref().map(|c| c.metric_goal != "min").unwrap_or(true);
    let (gate_passed, gate_total) = m.ext.org.as_ref().map(|o| (o.gates.passed as usize, o.gates.total as usize)).unwrap_or((0, 0));
    let metric = m.ext.org.as_ref().and_then(|o| o.arms.loop_best(goal_max));
    let metric = match (metric, m.ext.lines.iter().filter_map(|l| l.score).reduce(|a, b| if (a > b) == goal_max { a } else { b })) {
        (Some(a), Some(b)) => Some(if (a > b) == goal_max { a } else { b }),
        (a, b) => a.or(b),
    };
    Mark {
        criteria_met: m.done_criteria(),
        criteria_total: m.criteria.len(),
        gate_passed,
        gate_total,
        metric,
        merges,
        dead_ends,
        tokens: m.ext.tokens_used,
        at: crate::daemon::now_iso(),
    }
}

fn signed(n: i64) -> String {
    if n >= 0 { format!("+{n}") } else { n.to_string() }
}

/// "Measured this cycle: …" between two marks.
pub fn delta_line(from: &Mark, to: &Mark) -> String {
    let mut parts = vec![format!("{} criteria ({}/{} met)", signed(to.criteria_met as i64 - from.criteria_met as i64), to.criteria_met, to.criteria_total)];
    let gp = to.gate_passed.saturating_sub(from.gate_passed);
    let gt = to.gate_total.saturating_sub(from.gate_total);
    if gt > 0 {
        parts.push(format!("gate oracles {gp}/{gt} passed"));
    }
    match (from.metric, to.metric) {
        (Some(a), Some(b)) => parts.push(format!("metric {a} → {b}")),
        (None, Some(b)) => parts.push(format!("metric none → {b}")),
        _ => {}
    }
    let merges = to.merges.saturating_sub(from.merges);
    parts.push(format!("{merges} merge{}", if merges == 1 { "" } else { "s" }));
    let dead = to.dead_ends.saturating_sub(from.dead_ends);
    if dead > 0 {
        parts.push(format!("{dead} new dead end{}", if dead == 1 { "" } else { "s" }));
    }
    parts.push(format!("{} tokens", crate::theme::format_tokens(to.tokens.saturating_sub(from.tokens) as usize)));
    format!("Measured this cycle: {}", parts.join(" · "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cycle_delta_comes_from_meccha_records_only() {
        let from = Mark { criteria_met: 2, criteria_total: 5, gate_passed: 4, gate_total: 6, metric: Some(1.92), merges: 3, dead_ends: 1, tokens: 1_000_000, ..Default::default() };
        let to = Mark { criteria_met: 2, criteria_total: 5, gate_passed: 7, gate_total: 11, metric: Some(1.91), merges: 6, dead_ends: 2, tokens: 1_410_000, ..Default::default() };
        let line = delta_line(&from, &to);
        assert!(line.starts_with("Measured this cycle: +0 criteria (2/5 met) · gate oracles 3/5 passed · metric 1.92 → 1.91 · 3 merges · 1 new dead end · "), "{line}");
        assert!(line.ends_with(" tokens"), "{line}");
        let flat = delta_line(&to, &to);
        assert!(flat.contains("+0 criteria") && flat.contains("0 merges") && !flat.contains("dead end"), "{flat}");
    }

    #[test]
    fn a_mark_reads_gate_oracle_runs_and_the_best_measured_score() {
        let mut m = Mission::new("goal");
        let mut org = super::super::OrgState::default();
        org.gates.record(true);
        org.gates.record(false);
        m.ext.org = Some(org);
        m.ext.lines.push(crate::mission::LineOfWork { name: "a".into(), score: Some(3.0), ..Default::default() });
        m.ext.lines.push(crate::mission::LineOfWork { name: "b".into(), score: Some(5.0), ..Default::default() });
        let k = mark(&m, 2, 0);
        assert_eq!((k.gate_passed, k.gate_total, k.metric, k.merges), (1, 2, Some(5.0), 2));
    }
}
