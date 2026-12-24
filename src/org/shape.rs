//! How wide to fan out, computed from the board.
//!
//! Multi-agent work pays off only where the task structure is parallel and
//! a single agent's first-try success is low; on sequential work extra
//! agents mostly coordinate. So the steward does not pick a width: Meccha
//! reads it off the board each round, as the number of ready tasks that can
//! run together (read-only tasks, and writers whose file scopes do not
//! overlap), capped by the pool's slots and `org.workersPerPlanner`. One
//! slot means one task at a time.
//!
//! The steward sees the shape as information in its turn context ("Ready:
//! 5 independent (3 read-only) · chain depth 4 · slots 2 · first-try pass
//! 72%"), and Meccha keeps matched-compute accounting: tokens per merge in
//! rounds that ran one worker against rounds that ran several, so whether
//! the parallelism paid is measured, not assumed.

use super::board::{self, Task};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Shape {
    /// Ready tasks that can run together now.
    pub independent: usize,
    pub read_only: usize,
    /// Ready writers that must wait for an overlapping writer.
    pub serialized: usize,
    /// The longest dependency chain among unfinished tasks.
    pub depth: usize,
    pub slots: usize,
    /// Share of the organization's merge gates passed on a first attempt.
    pub first_try: Option<f64>,
}

impl Shape {
    pub fn line(&self) -> String {
        let mut out = format!("Ready: {} independent ({} read-only)", self.independent, self.read_only);
        if self.serialized > 0 {
            out.push_str(&format!(" · {} waiting on an overlapping writer", self.serialized));
        }
        out.push_str(&format!(" · chain depth {} · slots {}", self.depth, self.slots));
        if let Some(p) = self.first_try {
            out.push_str(&format!(" · first-try pass {:.0}%", p * 100.0));
        }
        out
    }
}

/// The longest chain of dependencies among unfinished tasks (1 for a task
/// with none; 0 for an empty board).
pub fn chain_depth(tasks: &[Task]) -> usize {
    fn depth(id: &str, tasks: &[Task], seen: &mut Vec<String>) -> usize {
        if seen.iter().any(|s| s == id) {
            return 0;
        }
        let Some(t) = tasks.iter().find(|t| t.id == id && !t.is_finished()) else { return 0 };
        seen.push(id.to_string());
        let d = 1 + t.deps.iter().map(|d| depth(d, tasks, seen)).max().unwrap_or(0);
        seen.pop();
        d
    }
    tasks.iter().filter(|t| !t.is_finished()).map(|t| depth(&t.id, tasks, &mut Vec::new())).max().unwrap_or(0)
}

/// The shape of `parent`'s part of the board right now.
pub fn shape(tasks: &[Task], parent: &str, files: &[String], slots: usize, first_try: Option<f64>) -> Shape {
    let ready = board::ready(tasks, parent);
    let running: Vec<Task> = tasks.iter().filter(|t| t.status == "claimed").cloned().collect();
    let (chosen, waits) = board::runnable(&ready, &running, files, usize::MAX);
    Shape {
        independent: chosen.len(),
        read_only: chosen.iter().filter(|t| !t.writes).count(),
        serialized: waits.len(),
        depth: chain_depth(&tasks.iter().filter(|t| t.parent == parent).cloned().collect::<Vec<_>>()),
        slots,
        first_try,
    }
}

/// How many tasks one round runs: what can run together, capped by the
/// slots and the planner's span of control.
pub fn fan_out(runnable: usize, slots: usize, workers: usize) -> usize {
    runnable.min(slots.max(1)).min(workers.max(1))
}

/// Tokens per merge, one worker at a time against several.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Compute {
    #[serde(default)]
    pub solo_tokens: u64,
    #[serde(default)]
    pub solo_merges: u64,
    #[serde(default)]
    pub solo_rounds: u64,
    #[serde(default)]
    pub multi_tokens: u64,
    #[serde(default)]
    pub multi_merges: u64,
    #[serde(default)]
    pub multi_rounds: u64,
}

impl Compute {
    pub fn add(&mut self, workers: usize, tokens: u64, merges: u64) {
        if workers <= 1 {
            self.solo_tokens += tokens;
            self.solo_merges += merges;
            self.solo_rounds += 1;
        } else {
            self.multi_tokens += tokens;
            self.multi_merges += merges;
            self.multi_rounds += 1;
        }
    }
    pub fn is_empty(&self) -> bool {
        self.solo_rounds + self.multi_rounds == 0
    }
    /// "Tokens per merge: one worker 120k (3 rounds) · several 210k (2 rounds)".
    pub fn line(&self) -> String {
        let per = |tokens: u64, merges: u64, rounds: u64| -> String {
            let s = if rounds == 1 { "" } else { "s" };
            match tokens.checked_div(merges) {
                Some(per) => format!("{} ({rounds} round{s})", crate::theme::format_tokens(per as usize)),
                None => format!("{} with no merge ({rounds} round{s})", crate::theme::format_tokens(tokens as usize)),
            }
        };
        let mut parts = Vec::new();
        if self.solo_rounds > 0 {
            parts.push(format!("one worker {}", per(self.solo_tokens, self.solo_merges, self.solo_rounds)));
        }
        if self.multi_rounds > 0 {
            parts.push(format!("several {}", per(self.multi_tokens, self.multi_merges, self.multi_rounds)));
        }
        format!("Tokens per merge: {}", parts.join(" · "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(id: &str, deps: &[&str], writes: bool, scope: &[&str], status: &str) -> Task {
        Task { id: id.into(), title: id.into(), deps: deps.iter().map(|s| s.to_string()).collect(), writes, scope: scope.iter().map(|s| s.to_string()).collect(), status: status.into(), kind: "work".into(), ..Default::default() }
    }

    #[test]
    fn the_width_comes_from_the_board_and_the_slots() {
        let tasks = vec![
            t("T1", &[], false, &[], "open"),
            t("T2", &[], false, &[], "open"),
            t("T3", &[], true, &["src/a/"], "open"),
            t("T4", &[], true, &["src/a/x.rs"], "open"),
            t("T5", &["T3"], true, &["src/b/"], "open"),
            t("T6", &["T5"], false, &[], "open"),
            t("T0", &[], false, &[], "done"),
        ];
        let s = shape(&tasks, "", &[], 2, Some(0.72));
        assert_eq!((s.independent, s.read_only, s.serialized, s.depth), (3, 2, 1, 3));
        assert_eq!(s.line(), "Ready: 3 independent (2 read-only) · 1 waiting on an overlapping writer · chain depth 3 · slots 2 · first-try pass 72%");
        assert_eq!(fan_out(s.independent, s.slots, 4), 2);
        assert_eq!(fan_out(s.independent, 1, 4), 1, "one slot: one at a time");
        assert_eq!(fan_out(0, 4, 4), 0);
        assert_eq!(fan_out(9, 8, 4), 4, "the planner's span of control");
    }

    #[test]
    fn tokens_per_merge_are_kept_apart_for_one_and_several_workers() {
        let mut c = Compute::default();
        assert!(c.is_empty());
        c.add(1, 100_000, 1);
        c.add(1, 140_000, 1);
        c.add(3, 600_000, 2);
        c.add(2, 50_000, 0);
        assert_eq!((c.solo_rounds, c.multi_rounds, c.multi_merges), (2, 2, 2));
        let line = c.line();
        assert!(line.starts_with("Tokens per merge: one worker ") && line.contains("several ") && line.contains("(2 rounds)"), "{line}");
    }
}
