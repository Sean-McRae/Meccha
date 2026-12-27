//! Population aggregation for questions no probe can settle (recursive
//! self-aggregation, Self-MoA).
//!
//! When nothing can run (a design choice, a root-cause narrative, a
//! synthesis), the best verifier-free way to combine independent drafts is
//! to aggregate *one* model's own samples: a population of `n` drafts; each
//! step, `n` fresh agents each see a random subset of `k` drafts and write
//! one improved answer, using what is right in each and noting what
//! conflicts; after `steps` steps one fresh agent picks the answer most
//! consistent with the others (universal self-consistency). Mixing in a
//! weaker model hurts, so every call uses the same model.
//!
//! Used for `Board aggregate` (an explicit question), to recombine a
//! brainstorm's ideas into new ones before the tournament, and for the
//! residue of a collective decision that evidence, the audit and the
//! weighted vote left tied. Cost: `n · steps + 1` short calls without
//! tools; run one after another on a one- or two-slot pool.

use super::track::Rng;
use crate::tools::ToolContext;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PopulationPlan {
    pub n: usize,
    pub k: usize,
    pub steps: usize,
}

impl Default for PopulationPlan {
    fn default() -> Self {
        PopulationPlan { n: 3, k: 2, steps: 1 }
    }
}

/// `count` subsets of `k` distinct indices below `n`, deterministic for a
/// seed, each different from the previous one when that is possible.
pub fn subsets(n: usize, k: usize, count: usize, rng: &mut Rng) -> Vec<Vec<usize>> {
    let mut out: Vec<Vec<usize>> = Vec::new();
    for _ in 0..count {
        let mut s = rng.subset(n, k);
        for _ in 0..4 {
            if out.last() != Some(&s) || n <= k {
                break;
            }
            s = rng.subset(n, k);
        }
        out.push(s);
    }
    out
}

pub fn draft_prompt(task: &str, n: usize, total: usize) -> String {
    format!("You write draft {n} of {total} for the question below, independently: other drafts exist and you do not see them.\n\n{task}\n\nLook at the real workspace as far as it helps, read-only. Reply with your answer only.")
}

pub fn aggregation_prompt(task: &str, drafts: &[&str]) -> String {
    let mut out = format!("You improve an answer by aggregating independent drafts.\n\n{task}\n\nDrafts (independent, in no particular order):\n");
    for (i, d) in drafts.iter().enumerate() {
        out.push_str(&format!("\n--- Draft {} ---\n{}\n", i + 1, crate::tools::truncate_text(d.trim(), 2500)));
    }
    out.push_str("\nWrite ONE improved answer: keep what is right in each draft, drop what is wrong, and say in one line what the drafts disagree on. Do not mention the drafts by number. Reply with the answer only, in the form the question asks for.");
    out
}

pub fn pick_prompt(task: &str, answers: &[String]) -> String {
    let mut out = format!("Several independent answers to one question follow. Pick the answer that is most consistent with the others (the one whose substance the rest agree with most).\n\n{task}\n");
    for (i, a) in answers.iter().enumerate() {
        out.push_str(&format!("\n--- Answer {} ---\n{}\n", i + 1, crate::tools::truncate_text(a.trim(), 2500)));
    }
    out.push_str("\nReply in exactly this form:\nPICK: <answer number>\nWHY: <one sentence>");
    out
}

/// The answer number a pick names (0-based), if valid.
pub fn parse_pick(reply: &str, n: usize) -> Option<usize> {
    for line in reply.lines() {
        let up = line.trim().trim_start_matches(['*', '#', ' ']).to_ascii_uppercase();
        if let Some(rest) = up.strip_prefix("PICK") {
            let digits: String = rest.chars().skip_while(|c| !c.is_ascii_digit()).take_while(|c| c.is_ascii_digit()).collect();
            if let Ok(k) = digits.parse::<usize>() {
                if (1..=n).contains(&k) {
                    return Some(k - 1);
                }
            }
        }
    }
    None
}

/// Refine a population: from `initial` drafts (or `plan.n` blind drafts
/// when empty), `plan.steps` aggregation steps. Every call uses `model`.
pub async fn refine(ctx: &ToolContext, task: &str, initial: Vec<String>, plan: PopulationPlan, model: &str, rng: &mut Rng) -> Vec<String> {
    let models = vec![model.to_string()];
    let mut population = initial;
    if population.is_empty() {
        let prompts = (1..=plan.n).map(|i| draft_prompt(task, i, plan.n)).collect();
        population = super::dispatch::run_blind(ctx, "Draft", prompts, 8, &models).await;
    }
    population.retain(|d| !d.trim().is_empty());
    for _ in 0..plan.steps {
        if population.len() < 2 {
            break;
        }
        let picks = subsets(population.len(), plan.k.max(2), plan.n.max(1), rng);
        let prompts: Vec<String> = picks.iter().map(|s| aggregation_prompt(task, &s.iter().map(|&i| population[i].as_str()).collect::<Vec<_>>())).collect();
        let next: Vec<String> = super::dispatch::run_blind(ctx, "Aggregator", prompts, 4, &models).await.into_iter().filter(|d| !d.trim().is_empty()).collect();
        if next.is_empty() {
            break;
        }
        population = next;
    }
    population
}

/// The population's most consistent answer (index and text), picked by one
/// fresh agent; the first when it names none.
pub async fn pick_consistent(ctx: &ToolContext, task: &str, population: &[String], model: &str) -> Option<(usize, String)> {
    match population.len() {
        0 => None,
        1 => Some((0, population[0].clone())),
        n => {
            let reply = super::dispatch::run_blind(ctx, "Consistency pick", vec![pick_prompt(task, population)], 2, &[model.to_string()]).await;
            let k = reply.first().and_then(|r| parse_pick(r, n)).unwrap_or(0);
            Some((k, population[k].clone()))
        }
    }
}

/// `Board action=aggregate`: a question no command can settle, answered
/// by a small population of independent drafts recombined, with the
/// answer most consistent with the others returned. Saved beside the
/// handoffs.
pub async fn board_aggregate(ctx: &ToolContext, org: &super::OrgState, input: &serde_json::Value) -> anyhow::Result<String> {
    super::dispatch::planner_task(ctx)?;
    let question = input.get("question").or_else(|| input.get("text")).and_then(serde_json::Value::as_str).map(str::trim).unwrap_or("").to_string();
    if question.is_empty() {
        anyhow::bail!("aggregate needs 'question': what the drafts should answer");
    }
    let n = input.get("n").and_then(serde_json::Value::as_u64).map(|n| n as usize).unwrap_or(3).clamp(2, 5);
    let plan = PopulationPlan { n, k: 2, steps: 1 };
    let model = super::dispatch::models_for(ctx, super::track::role::AGGREGATOR, 1, &[]).remove(0);
    let mut rng = Rng::from_text(&format!("{}{question}", org.id));
    let goal = ctx.state.mission.lock().unwrap().as_ref().map(|m| m.goal.clone()).unwrap_or_default();
    let task = format!("Mission goal (context): {goal}\nQuestion: {question}");
    let population = refine(ctx, &task, Vec::new(), plan, &model, &mut rng).await;
    let Some((k, answer)) = pick_consistent(ctx, &task, &population, &model).await else {
        anyhow::bail!("no draft came back");
    };
    let hdir = super::handoff_dir(&org.path());
    let _ = std::fs::create_dir_all(&hdir);
    let path = hdir.join(format!("A{}.md", chrono::Utc::now().format("%Y%m%dT%H%M%S")));
    let mut file = format!("# Aggregate · {question}\n\n{n} drafts, one aggregation step, the most consistent answer picked ({}).\n\n## Answer\n{answer}\n", k + 1);
    for (i, d) in population.iter().enumerate() {
        file.push_str(&format!("\n## Recombined {}\n{d}\n", i + 1));
    }
    let _ = std::fs::write(&path, file);
    Ok(format!("Aggregated from {n} independent drafts (one recombination step; same model throughout). Answer:\n{}\nAll versions: {}", answer.trim(), meccha_sys::path::shown(&path)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subsets_are_distinct_indices_and_prompts_hide_draft_order() {
        let mut rng = Rng::seeded(3);
        let s = subsets(4, 2, 3, &mut rng);
        assert_eq!(s.len(), 3);
        for set in &s {
            assert_eq!(set.len(), 2);
            assert!(set[0] < set[1] && set[1] < 4);
        }
        assert!(s.windows(2).all(|w| w[0] != w[1]), "{s:?}");
        let p = aggregation_prompt("Why is the build slow?", &["the linker", "debug info"]);
        assert!(p.contains("the linker") && p.contains("debug info") && p.contains("ONE improved answer"));
        assert_eq!(parse_pick("PICK: 2\nWHY: most agree", 3), Some(1));
        assert_eq!(parse_pick("**PICK:** answer 3", 3), Some(2));
        assert_eq!(parse_pick("PICK: 9", 3), None);
        assert_eq!(parse_pick("none", 3), None);
    }
}
