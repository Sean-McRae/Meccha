//! The track record: what each configured model did in each role, recorded
//! by the harness from outcomes it observed itself, never from the model's
//! own account of its competence.
//!
//! `<project>/.meccha/track.jsonl` (the main worktree's, so every
//! organization, mission and session of the project adds to one record):
//! one [`Outcome`] per line, appended and synced. A model's reliability in
//! a role is a Beta posterior over its successes and failures there, used
//! as a posterior, never as a gate:
//!
//! - [`pick_model`] draws one model per role by Thompson sampling among the
//!   *configured* models (`missions.collectiveModels`), so a model that
//!   keeps holding up gets the role more often while the others still get
//!   tried. With one configured model it always returns that model, which
//!   is today's behaviour.
//! - [`weight`] is the posterior mean with a stronger prior, so votes from
//!   models with little history count about equally.
//!
//! Outcomes are structural: an oracle passed or failed in a worker's
//! worktree, a reviewer's reproducing command failed (confirmed) or passed
//! (refuted) when Meccha re-ran it, a decision the advisers made was
//! confirmed or overruled by the human, a distinguishing command split the
//! candidates or did not, a judge's pick agreed with a later experiment.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const TRACK: &str = "track.jsonl";

/// Roles a model's outcomes are counted in.
pub mod role {
    pub const WORKER: &str = "worker";
    pub const REVIEWER: &str = "reviewer";
    pub const ADVISER: &str = "adviser";
    pub const AUDITOR: &str = "auditor";
    pub const GENERATOR: &str = "generator";
    pub const JUDGE: &str = "judge";
    pub const DISTINGUISHER: &str = "distinguisher";
    pub const ADVOCATE: &str = "advocate";
    pub const FALSIFIER: &str = "falsifier";
    pub const AGGREGATOR: &str = "aggregator";
    pub const CONTRACT: &str = "contract";
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutcomeKind {
    OraclePass,
    OracleFail,
    Merged,
    ReviewFindingConfirmed,
    ReviewFindingRefuted,
    VoteMatchedOutcome,
    VoteOverruled,
    IdeaWonExperiment,
    IdeaLostExperiment,
    JudgeMatchedExperiment,
    JudgeContradictedExperiment,
    ProbeDiscriminated,
    ProbeIdle,
    PredictionSurvived,
    PredictionRefuted,
    RefutationConfirmed,
    RefutationFailed,
}

impl OutcomeKind {
    /// Whether this outcome counts for (true) or against (false) the model
    /// in its role.
    pub fn success(self) -> bool {
        use OutcomeKind::*;
        matches!(
            self,
            OraclePass | Merged | ReviewFindingConfirmed | VoteMatchedOutcome | IdeaWonExperiment | JudgeMatchedExperiment | ProbeDiscriminated | PredictionSurvived | RefutationConfirmed
        )
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Outcome {
    pub at: String,
    pub model: String,
    pub role: String,
    pub kind: OutcomeKind,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub task: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub org: String,
    /// 0 for a task's first attempt.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub attempt: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evidence: Vec<String>,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

impl Outcome {
    pub fn new(model: &str, role: &str, kind: OutcomeKind) -> Self {
        Outcome { at: crate::daemon::now_iso(), model: model.to_string(), role: role.to_string(), kind, task: String::new(), org: String::new(), attempt: 0, evidence: Vec::new() }
    }
    pub fn task(mut self, org: &str, task: &str, attempt: u32) -> Self {
        self.org = org.to_string();
        self.task = task.to_string();
        self.attempt = attempt;
        self
    }
    pub fn evidence(mut self, items: Vec<String>) -> Self {
        self.evidence = items;
        self
    }
}

/// The project's track file (one for all its worktrees).
pub fn path(cwd: &Path) -> PathBuf {
    let base = super::worktree::main_root(cwd).unwrap_or_else(|| cwd.to_path_buf());
    crate::memory::own::place(&base, TRACK)
}

pub fn record(cwd: &Path, outcome: Outcome) {
    if outcome.model.trim().is_empty() {
        return;
    }
    let _ = crate::daemon::append_jsonl_synced(&path(cwd), &outcome);
}

pub fn record_all(cwd: &Path, outcomes: Vec<Outcome>) {
    for o in outcomes {
        record(cwd, o);
    }
}

pub fn load(cwd: &Path) -> Vec<Outcome> {
    crate::daemon::read_jsonl(&path(cwd))
}

/// The track file of a known project root (no git call).
pub fn load_root(root: &Path) -> Vec<Outcome> {
    crate::daemon::read_jsonl(&crate::memory::own::place(root, TRACK))
}

/// A Beta posterior over a model's success rate in a role.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Beta {
    pub a: f64,
    pub b: f64,
}

impl Beta {
    pub fn mean(&self) -> f64 {
        self.a / (self.a + self.b)
    }
}

/// (successes, failures) of `model` in `role`.
pub fn counts(outcomes: &[Outcome], model: &str, role: &str) -> (u32, u32) {
    let mut s = 0;
    let mut f = 0;
    for o in outcomes.iter().filter(|o| o.model == model && o.role == role) {
        if o.kind.success() {
            s += 1;
        } else {
            f += 1;
        }
    }
    (s, f)
}

/// Beta(successes + 1, failures + 1).
pub fn reliability(outcomes: &[Outcome], model: &str, role: &str) -> Beta {
    let (s, f) = counts(outcomes, model, role);
    Beta { a: s as f64 + 1.0, b: f as f64 + 1.0 }
}

/// A vote weight: the posterior mean under a Beta(2, 2) prior, so a model
/// with no history weighs 0.5 and a few outcomes move it only a little.
pub fn weight(outcomes: &[Outcome], model: &str, role: &str) -> f64 {
    let (s, f) = counts(outcomes, model, role);
    (s as f64 + 2.0) / ((s + f) as f64 + 4.0)
}

/// One model for `role` among `candidates` (empty strings mean the session
/// model and are kept as they are), by Thompson sampling over each one's
/// reliability. `exclude` drops a model when another remains (a judge that
/// is not the generator's model, for instance).
pub fn pick_model(outcomes: &[Outcome], role: &str, candidates: &[String], exclude: &[String], rng: &mut Rng) -> String {
    let mut pool: Vec<&String> = candidates.iter().collect();
    pool.dedup();
    let kept: Vec<&String> = pool.iter().copied().filter(|m| !exclude.contains(m)).collect();
    let pool = if kept.is_empty() { pool } else { kept };
    match pool.len() {
        0 => String::new(),
        1 => pool[0].clone(),
        _ => {
            let mut best = (f64::MIN, pool[0]);
            for m in pool {
                let b = reliability(outcomes, m, role);
                let draw = rng.beta(b.a, b.b);
                if draw > best.0 {
                    best = (draw, m);
                }
            }
            best.1.clone()
        }
    }
}

/// `n` models for `role` (one per independent run), each drawn as in
/// [`pick_model`]; consecutive draws avoid repeating the previous model
/// when another is configured, so independent runs stay diverse.
pub fn pick_models(outcomes: &[Outcome], role: &str, candidates: &[String], n: usize, rng: &mut Rng) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for _ in 0..n {
        let exclude: Vec<String> = out.last().cloned().into_iter().collect();
        out.push(pick_model(outcomes, role, candidates, &exclude, rng));
    }
    out
}

/// `role model: 14 held up / 3 did not` rows for `/org` and the digest.
pub fn summary_lines(outcomes: &[Outcome]) -> Vec<String> {
    let mut by: BTreeMap<(String, String), (u32, u32)> = BTreeMap::new();
    for o in outcomes {
        let e = by.entry((o.role.clone(), o.model.clone())).or_default();
        if o.kind.success() {
            e.0 += 1;
        } else {
            e.1 += 1;
        }
    }
    by.into_iter().map(|((role, model), (s, f))| format!("{role} {model}: {s} held up / {f} did not")).collect()
}

/// This organization's first-attempt oracle pass rate (what `Shape` shows
/// as `first-try pass`), or None before any first attempt was gated.
pub fn first_try_pass(outcomes: &[Outcome], org: &str) -> Option<f64> {
    let first: Vec<&Outcome> = outcomes.iter().filter(|o| o.org == org && o.attempt == 0 && matches!(o.kind, OutcomeKind::OraclePass | OutcomeKind::OracleFail)).collect();
    // One verdict per task: a task passes its first attempt only when every
    // oracle passed.
    let mut tasks: BTreeMap<&str, bool> = BTreeMap::new();
    for o in first {
        let e = tasks.entry(o.task.as_str()).or_insert(true);
        *e &= o.kind == OutcomeKind::OraclePass;
    }
    if tasks.is_empty() {
        return None;
    }
    Some(tasks.values().filter(|p| **p).count() as f64 / tasks.len() as f64)
}

// ───────────────────────────── randomness ─────────────────────────────

/// A small deterministic generator (SplitMix64): Thompson sampling, parent
/// sampling and subset draws need randomness, tests need it reproducible,
/// and no crate is worth adding for it.
#[derive(Clone, Debug)]
pub struct Rng(u64);

impl Rng {
    pub fn seeded(seed: u64) -> Self {
        Rng(seed ^ 0x9e37_79b9_7f4a_7c15)
    }
    /// Seeded from the clock and a random id.
    pub fn fresh() -> Self {
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(1);
        let u = uuid::Uuid::new_v4().as_u128() as u64;
        Rng::seeded(t ^ u)
    }
    /// Seeded from text (an organization id and a cycle, say).
    pub fn from_text(text: &str) -> Self {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for b in text.bytes() {
            h ^= b as u64;
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        Rng::seeded(h)
    }
    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
    /// Uniform in [0, 1).
    pub fn f64(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }
    pub fn below(&mut self, n: usize) -> usize {
        if n == 0 {
            0
        } else {
            (self.next_u64() % n as u64) as usize
        }
    }
    fn normal(&mut self) -> f64 {
        // Box–Muller.
        let u1 = self.f64().max(1e-12);
        let u2 = self.f64();
        (-2.0 * u1.ln()).sqrt() * (2.0 * std::f64::consts::PI * u2).cos()
    }
    /// Gamma(shape, 1) by Marsaglia–Tsang.
    pub fn gamma(&mut self, shape: f64) -> f64 {
        if shape < 1.0 {
            let u = self.f64().max(1e-12);
            return self.gamma(shape + 1.0) * u.powf(1.0 / shape);
        }
        let d = shape - 1.0 / 3.0;
        let c = 1.0 / (9.0 * d).sqrt();
        loop {
            let x = self.normal();
            let v = (1.0 + c * x).powi(3);
            if v <= 0.0 {
                continue;
            }
            let u = self.f64().max(1e-12);
            if u.ln() < 0.5 * x * x + d - d * v + d * v.ln() {
                return d * v;
            }
        }
    }
    pub fn beta(&mut self, a: f64, b: f64) -> f64 {
        let x = self.gamma(a.max(1e-6));
        let y = self.gamma(b.max(1e-6));
        if x + y <= 0.0 {
            0.5
        } else {
            x / (x + y)
        }
    }
    /// A random subset of `k` distinct indices below `n` (all when k ≥ n).
    pub fn subset(&mut self, n: usize, k: usize) -> Vec<usize> {
        let mut all: Vec<usize> = (0..n).collect();
        for i in (1..all.len()).rev() {
            let j = self.below(i + 1);
            all.swap(i, j);
        }
        all.truncate(k.min(n));
        all.sort_unstable();
        all
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn o(model: &str, role: &str, kind: OutcomeKind) -> Outcome {
        Outcome::new(model, role, kind)
    }

    #[test]
    fn the_record_persists_and_reliability_is_a_beta_posterior() {
        let dir = tempfile::tempdir().unwrap();
        record(dir.path(), o("a", role::REVIEWER, OutcomeKind::ReviewFindingConfirmed));
        record(dir.path(), o("a", role::REVIEWER, OutcomeKind::ReviewFindingRefuted));
        record(dir.path(), o("a", role::REVIEWER, OutcomeKind::ReviewFindingConfirmed));
        record(dir.path(), o("", role::REVIEWER, OutcomeKind::ReviewFindingConfirmed));
        let all = load(dir.path());
        assert_eq!(all.len(), 3, "outcomes without a model are not kept");
        assert_eq!(counts(&all, "a", role::REVIEWER), (2, 1));
        let b = reliability(&all, "a", role::REVIEWER);
        assert_eq!((b.a, b.b), (3.0, 2.0));
        // Equal history weighs equally; no history weighs one half.
        assert_eq!(weight(&all, "nobody", role::ADVISER), 0.5);
        assert!((weight(&all, "a", role::REVIEWER) - 4.0 / 7.0).abs() < 1e-9);
        assert!(summary_lines(&all)[0].contains("reviewer a: 2 held up / 1 did not"));
    }

    #[test]
    fn thompson_sampling_prefers_the_model_that_holds_up_but_keeps_trying_others() {
        let mut outcomes = Vec::new();
        for _ in 0..20 {
            outcomes.push(o("good", role::JUDGE, OutcomeKind::JudgeMatchedExperiment));
            outcomes.push(o("bad", role::JUDGE, OutcomeKind::JudgeContradictedExperiment));
        }
        outcomes.push(o("bad", role::JUDGE, OutcomeKind::JudgeMatchedExperiment));
        let models = vec!["good".to_string(), "bad".to_string()];
        let mut rng = Rng::seeded(7);
        let picks: Vec<String> = (0..200).map(|_| pick_model(&outcomes, role::JUDGE, &models, &[], &mut rng)).collect();
        let good = picks.iter().filter(|p| *p == "good").count();
        assert!(good > 180, "{good}");
        // One configured model: always it (today's behaviour). None: empty.
        assert_eq!(pick_model(&outcomes, role::JUDGE, &["only".to_string()], &[], &mut rng), "only");
        assert_eq!(pick_model(&outcomes, role::JUDGE, &[], &[], &mut rng), "");
        // Exclusion holds while another model remains.
        for _ in 0..20 {
            assert_eq!(pick_model(&outcomes, role::JUDGE, &models, &["good".to_string()], &mut rng), "bad");
        }
        assert_eq!(pick_model(&outcomes, role::JUDGE, &["good".to_string()], &["good".to_string()], &mut rng), "good");
        // Several independent runs alternate when two models have no history.
        let runs = pick_models(&[], role::ADVISER, &models, 4, &mut Rng::seeded(1));
        assert!(runs.windows(2).all(|w| w[0] != w[1]), "{runs:?}");
    }

    #[test]
    fn first_try_pass_counts_tasks_whose_every_first_oracle_passed() {
        let t = |task: &str, kind, attempt| o("m", role::WORKER, kind).task("org1", task, attempt);
        let outcomes = vec![
            t("T1", OutcomeKind::OraclePass, 0),
            t("T1", OutcomeKind::OraclePass, 0),
            t("T2", OutcomeKind::OraclePass, 0),
            t("T2", OutcomeKind::OracleFail, 0),
            t("T2", OutcomeKind::OraclePass, 1),
            t("T3", OutcomeKind::OraclePass, 0),
        ];
        assert!((first_try_pass(&outcomes, "org1").unwrap() - 2.0 / 3.0).abs() < 1e-9);
        assert_eq!(first_try_pass(&outcomes, "other"), None);
    }

    #[test]
    fn the_generator_is_deterministic_and_its_draws_are_sane() {
        let mut a = Rng::seeded(42);
        let mut b = Rng::seeded(42);
        assert_eq!((0..5).map(|_| a.next_u64()).collect::<Vec<_>>(), (0..5).map(|_| b.next_u64()).collect::<Vec<_>>());
        let mut r = Rng::from_text("org:3");
        let mean: f64 = (0..4000).map(|_| r.beta(8.0, 2.0)).sum::<f64>() / 4000.0;
        assert!((mean - 0.8).abs() < 0.02, "{mean}");
        let s = r.subset(5, 2);
        assert_eq!(s.len(), 2);
        assert!(s[0] < s[1] && s[1] < 5);
        assert_eq!(r.subset(2, 5), vec![0, 1]);
    }
}
