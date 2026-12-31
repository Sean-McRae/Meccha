//! Several drafts of one answer: told apart, or recombined.
//!
//! When nothing can run (a design choice, a root-cause narrative, a
//! synthesis), `Board aggregate` asks `n` agents that do not see each other
//! and gives the caller what each wrote, with one more look at what the
//! drafts differ in and what would show who is right. None is picked, and
//! nobody counts which one the others resemble: copies of one model go wrong
//! together, so the answer most of them share is no better known for it.
//!
//! To recombine a brainstorm's ideas into new ones before the tournament,
//! `n` fresh agents each see a random subset of `k` drafts and write one
//! improved answer, all with one model.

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

/// What the drafts differ in: the caller is told, and decides.
pub fn difference_prompt(task: &str, drafts: &[String]) -> String {
    let mut out = format!("Several answers to one question were written without sight of each other.\n\n{task}\n");
    for (i, d) in drafts.iter().enumerate() {
        out.push_str(&format!("\n--- Draft {} ---\n{}\n", i + 1, d.trim()));
    }
    out.push_str("\nSay what they differ in, one line for each point: what each of them says about it, and what could be run, read or looked up that shows which is so. Leave out what they share, and do not say which is best or how many say a thing. When they differ in nothing that matters, say that in one line.");
    out
}

/// Refine a population: from `initial` drafts, `plan.steps` aggregation
/// steps. Every call uses `model`.
pub async fn refine(ctx: &ToolContext, task: &str, initial: Vec<String>, plan: PopulationPlan, model: &str, rng: &mut Rng) -> Vec<String> {
    let models = vec![model.to_string()];
    let mut population = initial;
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

/// `Board action=aggregate`: a question no command can settle, answered by
/// a few independent drafts. The caller gets them all, and what they differ
/// in. Saved beside the handoffs.
pub async fn board_aggregate(ctx: &ToolContext, org: &super::OrgState, input: &serde_json::Value) -> anyhow::Result<String> {
    super::dispatch::planner_task(ctx)?;
    let question = input.get("question").or_else(|| input.get("text")).and_then(serde_json::Value::as_str).map(str::trim).unwrap_or("").to_string();
    if question.is_empty() {
        anyhow::bail!("aggregate needs 'question': what the drafts should answer");
    }
    let n = input.get("n").and_then(serde_json::Value::as_u64).map(|n| n as usize).unwrap_or(3).clamp(2, 5);
    let models = super::dispatch::models_for(ctx, super::track::role::AGGREGATOR, n, &[]);
    let goal = ctx.state.mission.lock().unwrap().as_ref().map(|m| m.goal.clone()).unwrap_or_default();
    let task = format!("Mission goal (context): {goal}\nQuestion: {question}");
    let prompts = (1..=n).map(|i| draft_prompt(&task, i, n)).collect();
    let replies = super::dispatch::run_blind(ctx, "Draft", prompts, 8, &models).await;
    let several = models.iter().any(|m| *m != models[0]);
    let mut drafts: Vec<String> = Vec::new();
    let mut by: Vec<String> = Vec::new();
    for (i, reply) in replies.iter().enumerate() {
        let reply = reply.trim().to_string();
        if reply.is_empty() || drafts.contains(&reply) {
            continue;
        }
        drafts.push(reply);
        by.push(if several { format!(" (from {})", super::dispatch::resolved_model(ctx, &models[i % models.len()])) } else { String::new() });
    }
    if drafts.is_empty() {
        anyhow::bail!("no draft came back");
    }
    let differ = if drafts.len() < 2 {
        "Nothing: they are the same.".to_string()
    } else {
        super::dispatch::run_blind(ctx, "Differences between drafts", vec![difference_prompt(&task, &drafts)], 4, &models[..1]).await.pop().unwrap_or_default()
    };
    let mut out = format!("What they differ in:\n{}\n", differ.trim());
    for (i, (draft, by)) in drafts.iter().zip(&by).enumerate() {
        out.push_str(&format!("\n## Draft {}{by}\n{draft}\n", i + 1));
    }
    let hdir = super::handoff_dir(&org.path());
    let _ = std::fs::create_dir_all(&hdir);
    let path = hdir.join(format!("A{}.md", chrono::Utc::now().format("%Y%m%dT%H%M%S")));
    let _ = std::fs::write(&path, format!("# Drafts · {question}\n\n{out}"));
    Ok(format!("Drafts written without sight of each other. That they agree on something does not show it; the answer is yours.\n{out}\nSaved in {}", meccha_sys::path::shown(&path)))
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
    }
}
