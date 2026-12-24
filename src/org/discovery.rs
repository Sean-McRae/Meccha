//! Discovery mode: open-ended search that stays honest.
//!
//! - Every line of work opens with a written prediction, a budget, a kill
//!   condition, its cheapest experiment and a prior confidence; it stays
//!   *unverified* until that experiment ran with observed evidence, and the
//!   posterior confidence is recorded beside the prior (the surprise).
//! - Dead lines go to a graveyard (`graveyard.jsonl`, every organization of
//!   the project) that blocks near-duplicate re-proposals: word and bigram
//!   shingles, compared with a 64-hash MinHash signature (no embeddings,
//!   so every provider gets the same filter).
//! - An archive keeps the elite (best measured score) of every niche, so
//!   stepping stones survive even when another niche leads.
//! - A plain resampling control arm gets a share of the work (15% by
//!   default); when the elaborate loop is not beating it on the charter's
//!   metric, the share moves toward the control arm automatically.
//! - Brainstorming is blind: independent generators never see each other
//!   or the ledger's hypotheses; their ideas are pooled, ranked by a
//!   pairwise tournament judged against the charter, then tested as
//!   competing hypotheses by one read-only investigator each.

use crate::mission::LineOfWork;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

pub const GRAVEYARD: &str = "graveyard.jsonl";
const SIGNATURE: usize = 64;

// ───────────────────────────── similarity ─────────────────────────────

const STOP: &[&str] = &[
    "a", "an", "the", "of", "to", "in", "on", "for", "and", "or", "by", "with", "is", "are", "be", "it", "its", "this", "that", "from", "at",
    "as", "into", "we", "our", "use", "using", "via", "then", "so", "if", "will", "would", "can", "could", "should",
];

fn tokens(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty() && !STOP.contains(w))
        .map(|w| {
            // A crude, language-neutral plural fold: "asts" ≈ "ast".
            if w.chars().count() > 3 && w.ends_with('s') && !w.ends_with("ss") { w[..w.len() - 1].to_string() } else { w.to_string() }
        })
        .collect()
}

/// Word and adjacent-word-pair shingles.
pub fn shingles(text: &str) -> BTreeSet<String> {
    let words = tokens(text);
    let mut out: BTreeSet<String> = words.iter().cloned().collect();
    for pair in words.windows(2) {
        out.insert(format!("{} {}", pair[0], pair[1]));
    }
    out
}

fn fnv(seed: u64, text: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325 ^ seed.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    for b in text.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    // Final avalanche so seeds decorrelate.
    h ^= h >> 33;
    h = h.wrapping_mul(0xff51_afd7_ed55_8ccd);
    h ^ (h >> 33)
}

/// The MinHash signature of a text's shingles.
pub fn signature(text: &str) -> Vec<u64> {
    let set = shingles(text);
    (0..SIGNATURE as u64).map(|seed| set.iter().map(|s| fnv(seed, s)).min().unwrap_or(u64::MAX)).collect()
}

/// Estimated Jaccard similarity of two signatures (0–1).
pub fn similarity(a: &[u64], b: &[u64]) -> f64 {
    if a.is_empty() || a.len() != b.len() || a.iter().all(|h| *h == u64::MAX) || b.iter().all(|h| *h == u64::MAX) {
        return 0.0;
    }
    a.iter().zip(b).filter(|(x, y)| x == y).count() as f64 / a.len() as f64
}

/// What a line is about, for the similarity filter.
pub fn idea_text(name: &str, prediction: &str, experiment: &str) -> String {
    format!("{name} {prediction} {experiment}")
}

// ───────────────────────────── graveyard ─────────────────────────────

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Grave {
    pub name: String,
    pub prediction: String,
    pub reason: String,
    #[serde(default)]
    pub evidence: Vec<String>,
    pub at: String,
    pub org: String,
    pub signature: Vec<u64>,
}

pub fn bury(dir: &Path, line: &LineOfWork, org: &str) -> anyhow::Result<Grave> {
    let grave = Grave {
        name: line.name.clone(),
        prediction: line.prediction.clone(),
        reason: line.reason.clone(),
        evidence: line.evidence.clone(),
        at: crate::daemon::now_iso(),
        org: org.to_string(),
        signature: signature(&idea_text(&line.name, &line.prediction, &line.experiment)),
    };
    crate::daemon::append_jsonl_synced(&dir.join(GRAVEYARD), &grave)?;
    Ok(grave)
}

/// Every grave of every organization in the project (`orgs` is
/// `.meccha/org/`), so an idea killed in one mission is not re-proposed by
/// the next.
pub fn graveyard(orgs: &Path) -> Vec<Grave> {
    let mut out = Vec::new();
    if let Ok(entries) = std::fs::read_dir(orgs) {
        let mut dirs: Vec<_> = entries.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
        dirs.sort();
        for dir in dirs {
            out.extend(crate::daemon::read_jsonl::<Grave>(&dir.join(GRAVEYARD)));
        }
    }
    out
}

/// The dead line this idea is a near-duplicate of, with the similarity.
pub fn near_grave<'a>(graves: &'a [Grave], idea: &str, threshold: f64) -> Option<(&'a Grave, f64)> {
    let sig = signature(idea);
    graves
        .iter()
        .map(|g| (g, similarity(&sig, &g.signature)))
        .filter(|(_, s)| *s >= threshold)
        .max_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))
}

// ───────────────────────────── archive ─────────────────────────────

/// The elite of each niche: the verified line with the best measured score
/// (`max` or `min` per the charter), by niche tag.
pub fn elites(lines: &[LineOfWork], goal_max: bool) -> BTreeMap<String, (String, f64)> {
    let mut out: BTreeMap<String, (String, f64)> = BTreeMap::new();
    for line in lines.iter().filter(|l| l.verified) {
        let Some(score) = line.score else { continue };
        let niches: Vec<String> = if line.niche.is_empty() { vec!["untagged".into()] } else { line.niche.iter().map(|n| n.to_lowercase()).collect() };
        for niche in niches {
            let better = match out.get(&niche) {
                None => true,
                Some((_, best)) => if goal_max { score > *best } else { score < *best },
            };
            if better {
                out.insert(niche, (line.name.clone(), score));
            }
        }
    }
    out
}

// ───────────────────────────── control arm ─────────────────────────────

/// Work split between the elaborate loop and the plain resampling control.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Arms {
    /// Share of runs that go to the control arm (0–1).
    pub share: f64,
    #[serde(default)]
    pub loop_runs: u64,
    #[serde(default)]
    pub control_runs: u64,
    /// Scores Meccha measured with the charter's metric, per arm.
    #[serde(default)]
    pub loop_scores: Vec<f64>,
    #[serde(default)]
    pub control_scores: Vec<f64>,
    /// Shifts made, newest last (`c3: 15% → 30%: loop best 1.2 vs control 1.4`).
    #[serde(default)]
    pub shifts: Vec<String>,
}

impl Default for Arms {
    fn default() -> Self {
        Arms { share: 0.15, loop_runs: 0, control_runs: 0, loop_scores: Vec::new(), control_scores: Vec::new(), shifts: Vec::new() }
    }
}

fn best(scores: &[f64], goal_max: bool) -> Option<f64> {
    scores.iter().copied().filter(|s| s.is_finite()).fold(None, |acc, s| match acc {
        None => Some(s),
        Some(b) => Some(if goal_max { b.max(s) } else { b.min(s) }),
    })
}

impl Arms {
    pub fn loop_best(&self, goal_max: bool) -> Option<f64> {
        best(&self.loop_scores, goal_max)
    }
    pub fn control_best(&self, goal_max: bool) -> Option<f64> {
        best(&self.control_scores, goal_max)
    }

    /// Whether the next run should go to the control arm, keeping its share
    /// of runs at `share`.
    pub fn control_due(&self) -> bool {
        let total = self.loop_runs + self.control_runs;
        (self.control_runs + 1) as f64 <= self.share * (total + 1) as f64 + 1e-9
    }

    /// Move the share toward the control arm when the loop is not beating
    /// it (best measured score, `min_samples` scores in each arm), and back
    /// toward `base` once the loop leads again. Returns the change, if any.
    pub fn rebalance(&mut self, goal_max: bool, base: f64, min_samples: usize, cycle: u64) -> Option<String> {
        if self.loop_scores.len() < min_samples.max(1) || self.control_scores.len() < min_samples.max(1) {
            return None;
        }
        let (l, c) = (self.loop_best(goal_max)?, self.control_best(goal_max)?);
        let loop_wins = if goal_max { l > c } else { l < c };
        let before = self.share;
        let after = if loop_wins { (before - 0.05).max(base) } else { (before + 0.15).min(0.85) };
        if (after - before).abs() < 1e-9 {
            return None;
        }
        self.share = after;
        let line = format!(
            "c{cycle}: control share {:.0}% → {:.0}%: loop best {l} vs control best {c}{}",
            before * 100.0,
            after * 100.0,
            if loop_wins { " (the loop leads)" } else { " (the loop is not beating plain resampling)" }
        );
        self.shifts.push(line.clone());
        if self.shifts.len() > 20 {
            self.shifts.remove(0);
        }
        Some(line)
    }
}

/// The last number in a command's output (the metric's value).
pub fn parse_metric(output: &str) -> Option<f64> {
    output
        .split(|c: char| c.is_whitespace() || c == ',' || c == ';' || c == '=' || c == ':')
        .filter_map(|w| w.trim_matches(|c: char| !c.is_ascii_digit() && c != '.' && c != '-').parse::<f64>().ok())
        .filter(|n| n.is_finite())
        .last()
}

// ───────────────────────────── which line to extend, with which model ─────────────────────────────

/// Weights for extending each open line: `sigmoid((score − median) / MAD)
/// × 1 / (1 + children)`, so good lines with few children are favoured
/// and none is starved. An unscored line counts at the median.
pub fn parent_weights(lines: &[LineOfWork], goal_max: bool) -> Vec<(String, f64)> {
    let open: Vec<&LineOfWork> = lines.iter().filter(|l| l.status == "active").collect();
    if open.is_empty() {
        return Vec::new();
    }
    let mut scores: Vec<f64> = open.iter().filter_map(|l| l.score).map(|s| if goal_max { s } else { -s }).collect();
    scores.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let median = |v: &[f64]| if v.is_empty() { 0.0 } else if v.len() % 2 == 1 { v[v.len() / 2] } else { (v[v.len() / 2 - 1] + v[v.len() / 2]) / 2.0 };
    let med = median(&scores);
    let mut dev: Vec<f64> = scores.iter().map(|s| (s - med).abs()).collect();
    dev.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let mad = median(&dev).max(1e-9);
    open.iter()
        .map(|l| {
            let s = l.score.map(|s| if goal_max { s } else { -s }).unwrap_or(med);
            let fit = 1.0 / (1.0 + (-(s - med) / mad).exp());
            let children = lines.iter().filter(|c| c.parent.eq_ignore_ascii_case(&l.name)).count();
            (l.name.clone(), fit / (1.0 + children as f64))
        })
        .collect()
}

/// One line to extend next, sampled by [`parent_weights`] (seeded, so a
/// cycle's suggestion is reproducible).
pub fn sample_parent(lines: &[LineOfWork], goal_max: bool, rng: &mut super::track::Rng) -> Option<String> {
    let w = parent_weights(lines, goal_max);
    let total: f64 = w.iter().map(|(_, x)| x).sum();
    if w.is_empty() || total <= 0.0 {
        return None;
    }
    let mut at = rng.f64() * total;
    for (name, x) in &w {
        if at < *x {
            return Some(name.clone());
        }
        at -= x;
    }
    w.last().map(|(n, _)| n.clone())
}

/// UCB1 over the configured models for work on discovery lines; the
/// reward is the relative improvement Meccha measured on the line's
/// metric (0 when none).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ModelBandit {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub arms: BTreeMap<String, (u64, f64)>,
}

impl ModelBandit {
    /// The model to try next: each once, then the highest
    /// `mean + sqrt(2 ln N / n)`.
    pub fn choose(&self, models: &[String]) -> Option<String> {
        if let Some(m) = models.iter().find(|m| !self.arms.contains_key(*m)) {
            return Some(m.clone());
        }
        let total: u64 = models.iter().map(|m| self.arms[m].0).sum::<u64>().max(1);
        models
            .iter()
            .map(|m| {
                let (n, sum) = self.arms[m];
                let n = n.max(1) as f64;
                (m, sum / n + (2.0 * (total as f64).ln() / n).sqrt())
            })
            .max_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))
            .map(|(m, _)| m.clone())
    }
    pub fn reward(&mut self, model: &str, reward: f64) {
        let e = self.arms.entry(model.to_string()).or_insert((0, 0.0));
        e.0 += 1;
        e.1 += reward.clamp(0.0, 1.0);
    }
}

/// Relative improvement of `new` over `old` toward the goal, in 0–1.
pub fn improvement(old: Option<f64>, new: f64, goal_max: bool) -> f64 {
    match old {
        None => 0.5,
        Some(o) => {
            let gain = if goal_max { new - o } else { o - new };
            (gain / o.abs().max(1e-9)).clamp(0.0, 1.0)
        }
    }
}

// ───────────────────────────── brainstorm and tournament ─────────────────────────────

/// One generator's prompt: the charter and the topic only, never another
/// generator's ideas or the ledger's hypotheses.
pub fn generator_prompt(goal: &str, topic: &str, metric: &str, n: usize, total: usize) -> String {
    let metric = if metric.is_empty() { String::new() } else { format!("The charter's metric (measured by Meccha): `{metric}`.\n") };
    format!(
        "You are generator {n} of {total} in a blind brainstorm. Generators work independently and never see each other's ideas.\n\nMission goal: {goal}\n{metric}Topic: {topic}\n\nLook at the real workspace as far as it helps, briefly. Change nothing. Propose up to 3 distinct ideas worth testing, each with the cheapest experiment that would show whether it works.\n\nReply with one line per idea, nothing else:\nIDEA: <the idea, one sentence> | TEST: <cheapest experiment> | NICHE: <one or two tags>"
    )
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Idea {
    pub text: String,
    pub test: String,
    pub niche: Vec<String>,
    /// Which generator proposed it (1-based).
    pub from: usize,
}

pub fn parse_ideas(reply: &str, from: usize) -> Vec<Idea> {
    let mut out = Vec::new();
    for line in reply.lines() {
        let line = line.trim().trim_start_matches(['-', '*', ' ']).trim();
        let Some(rest) = line.strip_prefix("IDEA:").or_else(|| line.strip_prefix("Idea:")) else { continue };
        let mut idea = Idea { from, ..Default::default() };
        for (i, part) in rest.split('|').enumerate() {
            let part = part.trim();
            if i == 0 {
                idea.text = part.to_string();
            } else if let Some(t) = part.strip_prefix("TEST:").or_else(|| part.strip_prefix("Test:")) {
                idea.test = t.trim().to_string();
            } else if let Some(n) = part.strip_prefix("NICHE:").or_else(|| part.strip_prefix("Niche:")) {
                idea.niche = n.split([',', '/']).map(|x| x.trim().to_lowercase()).filter(|x| !x.is_empty()).collect();
            }
        }
        if !idea.text.is_empty() {
            out.push(idea);
        }
    }
    out.truncate(3);
    out
}

/// Pool ideas: drop near-duplicates of each other (the first kept) and of
/// the graveyard. Returns (kept, dropped with why).
pub fn pool(ideas: Vec<Idea>, graves: &[Grave], threshold: f64) -> (Vec<Idea>, Vec<String>) {
    let mut kept: Vec<(Idea, Vec<u64>)> = Vec::new();
    let mut dropped = Vec::new();
    for idea in ideas {
        let text = format!("{} {}", idea.text, idea.test);
        if let Some((g, s)) = near_grave(graves, &text, threshold) {
            dropped.push(format!("\"{}\" is too close to dead line \"{}\" ({:.0}% similar; killed: {})", idea.text, g.name, s * 100.0, g.reason));
            continue;
        }
        let sig = signature(&text);
        if let Some((k, _)) = kept.iter().find(|(_, other)| similarity(&sig, other) >= threshold) {
            dropped.push(format!("\"{}\" duplicates \"{}\"", idea.text, k.text));
            continue;
        }
        kept.push((idea, sig));
    }
    (kept.into_iter().map(|(i, _)| i).collect(), dropped)
}

/// The pairs a tournament compares: every pair for small pools, otherwise
/// each idea against its next two neighbours (a ring), capped at
/// `max_pairs`. Deterministic, so a run can be reproduced.
pub fn pairs(n: usize, max_pairs: usize) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    if n < 2 {
        return out;
    }
    if n * (n - 1) / 2 <= max_pairs {
        for i in 0..n {
            for j in i + 1..n {
                out.push((i, j));
            }
        }
        return out;
    }
    for step in 1..=2 {
        for i in 0..n {
            let j = (i + step) % n;
            let pair = (i.min(j), i.max(j));
            if i != j && !out.contains(&pair) {
                out.push(pair);
            }
        }
    }
    out.truncate(max_pairs.max(n.saturating_sub(1)));
    out
}

pub fn judge_prompt(goal: &str, metric: &str, a: &Idea, b: &Idea) -> String {
    let metric = if metric.is_empty() { String::new() } else { format!("Metric: `{metric}`.\n") };
    format!(
        "You judge one pair in a tournament of ideas for an autonomous mission. Judge against the charter only: which idea is more likely to advance the goal, per unit of effort, given what its cheapest test would show?\n\nMission goal: {goal}\n{metric}\nA: {} (test: {})\nB: {} (test: {})\n\nReply in exactly this form:\nWINNER: A or B\nWHY: <one sentence>",
        a.text, a.test, b.text, b.test
    )
}

/// `Some(true)` when the judge picked A.
pub fn parse_winner(reply: &str) -> Option<bool> {
    for line in reply.lines() {
        let up = line.trim().trim_start_matches(['*', '#', ' ']).to_ascii_uppercase();
        if let Some(rest) = up.strip_prefix("WINNER") {
            let v = rest.trim_start_matches([':', ' ', '*']).trim();
            if v.starts_with('A') {
                return Some(true);
            }
            if v.starts_with('B') {
                return Some(false);
            }
        }
    }
    None
}

/// Rank by smoothed win rate `(wins + 1) / (games + 2)` (an idea that was
/// never judged sits at one half), then wins, then pool order. `results`
/// are `(i, j, i_won)`; undecided games are simply not counted. Returns
/// (index, wins, games, score), best first.
pub fn rank(n: usize, results: &[(usize, usize, Option<bool>)]) -> Vec<(usize, usize, usize, f64)> {
    let mut wins = vec![0usize; n];
    let mut games = vec![0usize; n];
    for (i, j, won) in results {
        let Some(i_won) = won else { continue };
        if *i >= n || *j >= n {
            continue;
        }
        games[*i] += 1;
        games[*j] += 1;
        if *i_won {
            wins[*i] += 1;
        } else {
            wins[*j] += 1;
        }
    }
    let mut out: Vec<(usize, usize, usize, f64)> = (0..n).map(|k| (k, wins[k], games[k], (wins[k] as f64 + 1.0) / (games[k] as f64 + 2.0))).collect();
    out.sort_by(|a, b| b.3.partial_cmp(&a.3).unwrap_or(std::cmp::Ordering::Equal).then(b.1.cmp(&a.1)).then(a.0.cmp(&b.0)));
    out
}

/// One investigator's prompt: evidence for and against one hypothesis.
pub fn investigator_prompt(goal: &str, hypothesis: &str, others: usize) -> String {
    format!(
        "You investigate one hypothesis for an autonomous mission, read-only, from a fresh context. {others} other investigators each test a competing hypothesis; you do not see their work.\n\nMission goal: {goal}\nHypothesis: {hypothesis}\n\nFind the strongest evidence FOR and the strongest evidence AGAINST it in the real workspace (files, git history, command output). Cite paths and line numbers. Change nothing.\n\nReply in this form:\nFOR: <evidence, with paths>\nAGAINST: <evidence, with paths>\nVERDICT: supported, refuted or unclear\nCHEAPEST TEST: <the experiment that would settle it>"
    )
}

pub fn parse_verdict(reply: &str) -> String {
    for line in reply.lines() {
        let up = line.trim().trim_start_matches(['*', '#', ' ']).to_ascii_uppercase();
        if let Some(rest) = up.strip_prefix("VERDICT") {
            let v = rest.trim_start_matches([':', ' ', '*']).trim();
            for word in ["SUPPORTED", "REFUTED", "UNCLEAR"] {
                if v.starts_with(word) {
                    return word.to_lowercase();
                }
            }
        }
    }
    "unclear".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(name: &str, prediction: &str, reason: &str) -> LineOfWork {
        LineOfWork { name: name.into(), prediction: prediction.into(), reason: reason.into(), status: "killed".into(), ..Default::default() }
    }

    #[test]
    fn the_graveyard_blocks_near_duplicates_but_not_new_ideas() {
        let dir = tempfile::tempdir().unwrap();
        let org = dir.path().join("abc");
        bury(&org, &line("Cache parsed ASTs between runs", "cuts parse time by half", "no gain: parse is 3% of runtime"), "abc").unwrap();
        let graves = graveyard(dir.path());
        assert_eq!(graves.len(), 1);
        let near = idea_text("Cache the parsed AST between runs", "halves the parse time", "");
        let (g, s) = near_grave(&graves, &near, 0.5).expect("a near-duplicate is caught");
        assert_eq!(g.name, "Cache parsed ASTs between runs");
        assert!(s >= 0.5, "{s}");
        for fresh in ["Rewrite the lexer with SIMD byte scanning", "Parallelize type checking across modules"] {
            assert!(near_grave(&graves, &idea_text(fresh, "2x faster", ""), 0.5).is_none(), "{fresh}");
        }
        // Identical text is (estimated) identical.
        let sig = signature("alpha beta gamma");
        assert_eq!(similarity(&sig, &signature("Alpha, beta; gamma!")), 1.0);
        assert_eq!(similarity(&signature(""), &signature("x")), 0.0);
    }

    #[test]
    fn the_control_arm_gains_budget_when_the_loop_is_not_beating_it() {
        let mut arms = Arms::default();
        assert!(!arms.control_due(), "the loop goes first");
        // Runs split at ~15%: the seventh run is the first control run.
        let mut schedule = Vec::new();
        for _ in 0..20 {
            let control = arms.control_due();
            schedule.push(control);
            if control { arms.control_runs += 1 } else { arms.loop_runs += 1 }
        }
        let share = schedule.iter().filter(|c| **c).count() as f64 / 20.0;
        assert!((0.1..=0.2).contains(&share), "{share}");
        // Too few samples: no shift.
        arms.loop_scores = vec![1.0];
        arms.control_scores = vec![1.1];
        assert!(arms.rebalance(true, 0.15, 2, 1).is_none());
        // The loop is not beating plain resampling: the share moves to it.
        arms.loop_scores = vec![1.0, 1.05];
        arms.control_scores = vec![1.1, 0.9];
        let shift = arms.rebalance(true, 0.15, 2, 2).expect("shift");
        assert!((arms.share - 0.30).abs() < 1e-9, "{}", arms.share);
        assert!(shift.contains("15% → 30%") && shift.contains("not beating"), "{shift}");
        arms.rebalance(true, 0.15, 2, 3);
        assert!((arms.share - 0.45).abs() < 1e-9);
        // Once the loop leads, the share decays back to the base, not below.
        arms.loop_scores.push(2.0);
        for c in 4..20 {
            arms.rebalance(true, 0.15, 2, c);
        }
        assert!((arms.share - 0.15).abs() < 1e-9, "{}", arms.share);
        // Lower-is-better metrics compare the other way.
        let mut min = Arms { loop_scores: vec![5.0, 6.0], control_scores: vec![4.0, 7.0], ..Default::default() };
        assert!(min.rebalance(false, 0.15, 2, 1).is_some() && min.share > 0.15);
        assert_eq!(parse_metric("time: 1.25s\nscore = 42.5\n"), Some(42.5));
        assert_eq!(parse_metric("no numbers"), None);
    }

    #[test]
    fn tournament_ranking_aggregates_pairwise_wins() {
        assert_eq!(pairs(3, 6), vec![(0, 1), (0, 2), (1, 2)]);
        let ring = pairs(6, 8);
        assert!(ring.len() <= 8 && ring.len() >= 5, "{ring:?}");
        // Every idea plays at least once in the ring.
        for k in 0..6 {
            assert!(ring.iter().any(|(a, b)| *a == k || *b == k));
        }
        // C beats both, A beats B; one undecided game is not counted.
        let results = vec![(0, 1, Some(true)), (0, 2, Some(false)), (1, 2, Some(false)), (0, 1, None)];
        let ranked = rank(3, &results);
        assert_eq!(ranked.iter().map(|r| r.0).collect::<Vec<_>>(), [2, 0, 1]);
        assert_eq!((ranked[0].1, ranked[0].2), (2, 2));
        // Ties keep pool order.
        assert_eq!(rank(2, &[]).iter().map(|r| r.0).collect::<Vec<_>>(), [0, 1]);
        assert_eq!(parse_winner("**WINNER:** B\nWHY: cheaper"), Some(false));
        assert_eq!(parse_winner("Winner: A"), Some(true));
        assert_eq!(parse_winner("no idea"), None);
    }

    #[test]
    fn ideas_are_parsed_pooled_and_deduplicated() {
        let reply = "IDEA: Cache parsed ASTs between runs | TEST: time two runs | NICHE: caching\n- IDEA: SIMD lexer | TEST: bench lexer | NICHE: simd, lexing\nnoise";
        let ideas = parse_ideas(reply, 1);
        assert_eq!(ideas.len(), 2);
        assert_eq!(ideas[1].niche, ["simd", "lexing"]);
        let mut more = ideas.clone();
        more.extend(parse_ideas("IDEA: Cache the parsed AST between runs | TEST: time two runs", 2));
        let (kept, dropped) = pool(more, &[], 0.5);
        assert_eq!(kept.len(), 2, "{dropped:?}");
        assert!(dropped[0].contains("duplicates"));
        let mut lines = vec![
            LineOfWork { name: "a".into(), verified: true, score: Some(3.0), niche: vec!["simd".into()], ..Default::default() },
            LineOfWork { name: "b".into(), verified: true, score: Some(5.0), niche: vec!["simd".into()], ..Default::default() },
            LineOfWork { name: "c".into(), verified: false, score: Some(9.0), niche: vec!["cache".into()], ..Default::default() },
        ];
        let e = elites(&lines, true);
        assert_eq!(e.get("simd").unwrap().0, "b");
        assert!(!e.contains_key("cache"), "unverified ideas never enter the archive");
        lines[2].verified = true;
        assert_eq!(elites(&lines, false).get("simd").unwrap().0, "a");
    }

    #[test]
    fn good_lines_with_few_children_are_extended_and_models_are_tried_by_ucb() {
        let line = |name: &str, score: Option<f64>, parent: &str| LineOfWork { name: name.into(), status: "active".into(), score, parent: parent.into(), ..Default::default() };
        let lines = vec![line("fast", Some(10.0), ""), line("slow", Some(2.0), ""), line("mid", Some(6.0), ""), line("new", None, ""), line("fast-2", None, "fast"), line("fast-3", None, "fast")];
        let w: BTreeMap<String, f64> = parent_weights(&lines, true).into_iter().collect();
        assert!(w["mid"] > w["slow"], "{w:?}");
        assert!(w["fast"] < w["mid"] * 1.5, "two children damp the best line: {w:?}");
        let alone = parent_weights(&lines[..4], true).into_iter().collect::<BTreeMap<_, _>>();
        assert!(alone["fast"] > alone["mid"] && alone["mid"] > alone["slow"]);
        assert!((alone["new"] - 0.5).abs() < 0.2, "unscored lines sit near the median: {alone:?}");
        let mut rng = super::super::track::Rng::seeded(7);
        let mut hits = BTreeMap::new();
        for _ in 0..400 {
            *hits.entry(sample_parent(&lines[..4], true, &mut rng).unwrap()).or_insert(0) += 1;
        }
        assert!(hits["fast"] > hits["slow"], "{hits:?}");
        assert!(hits.get("slow").copied().unwrap_or(0) > 0, "nothing is starved: {hits:?}");
        // Lower is better: the order flips.
        let low = parent_weights(&lines[..3], false).into_iter().collect::<BTreeMap<_, _>>();
        assert!(low["slow"] > low["fast"]);
        // The bandit tries each model once, then follows the reward.
        let models = vec!["a".to_string(), "b".to_string()];
        let mut b = ModelBandit::default();
        assert_eq!(b.choose(&models).as_deref(), Some("a"));
        b.reward("a", 0.0);
        assert_eq!(b.choose(&models).as_deref(), Some("b"));
        b.reward("b", 0.9);
        for _ in 0..5 {
            b.reward("b", 0.8);
            b.reward("a", 0.0);
        }
        assert_eq!(b.choose(&models).as_deref(), Some("b"));
        assert!((improvement(Some(2.0), 3.0, true) - 0.5).abs() < 1e-9);
        assert_eq!(improvement(Some(2.0), 1.0, true), 0.0);
        assert!((improvement(Some(2.0), 1.0, false) - 0.5).abs() < 1e-9);
    }

}
