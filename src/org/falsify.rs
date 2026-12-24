//! Competing hypotheses with one bounded falsification round.
//!
//! `Board investigate` runs one blind advocate per hypothesis. Each states
//! what should be observable if its hypothesis is true, as predictions
//! Meccha can check: `PREDICTION: … | CHECK: \`cmd\` | EXPECT: exit 0`
//! (or `| AT: path:line | QUOTE: "…"`). Then, once and in one direction
//! only, a fresh falsifier per hypothesis sees just the hypothesis and its
//! predictions and tries to break them: `REFUTE: P2 | CHECK: \`cmd\` |
//! EXPECT: …`, a check whose outcome would show the prediction false.
//! There is no reply, no second round and no debate: Meccha decides by
//! running every cited check itself. A prediction survives when its own
//! check holds and no refutation's check holds; hypotheses are ranked by
//! the probe matrix over their predictions (`org::readout`). A hypothesis
//! whose predictions all failed, with at least one verified refutation,
//! goes to the dead-end register so it is not re-tested blindly.
//!
//! (The charter excludes open-ended agent debate; this is the one bounded
//! exception: one direction, one round, decided by the harness.)

use super::readout::{self, Candidate, Cell, Expect, Matrix, Probe, ProbeOrigin};
use super::track::{self, Outcome, OutcomeKind};
use crate::tools::ToolContext;
use std::path::Path;

#[derive(Clone, Debug, PartialEq)]
pub enum Check {
    Command { command: String, expect: Expect },
    Quote { path: String, line: Option<usize>, quote: String },
}

impl Check {
    pub fn label(&self) -> String {
        match self {
            Check::Command { command, expect } => format!("`{}` → {}", crate::tools::truncate_text(command, 100), expect.label()),
            Check::Quote { path, line, quote } => format!("{path}{} quotes \"{}\"", line.map(|l| format!(":{l}")).unwrap_or_default(), crate::tools::truncate_text(quote, 80)),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Prediction {
    pub text: String,
    pub check: Option<Check>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Refutation {
    /// 0-based prediction index.
    pub target: usize,
    pub check: Check,
}

fn field<'a>(parts: &'a [&'a str], key: &str) -> Option<&'a str> {
    parts.iter().find_map(|p| {
        let (k, v) = p.split_once(':')?;
        k.trim().eq_ignore_ascii_case(key).then(|| v.trim())
    })
}

fn read_check(parts: &[&str]) -> Option<Check> {
    if let Some(cmd) = field(parts, "CHECK") {
        let command = cmd.trim_matches('`').trim().to_string();
        if command.is_empty() {
            return None;
        }
        return Some(Check::Command { command, expect: Expect::parse(field(parts, "EXPECT").unwrap_or("exit 0")) });
    }
    let at = field(parts, "AT")?.trim_matches('`');
    let quote = field(parts, "QUOTE")?.trim().trim_matches(['"', '“', '”']).to_string();
    let (path, line) = match at.rsplit_once(':').and_then(|(p, l)| l.trim().parse::<usize>().ok().map(|l| (p, l))) {
        Some((p, l)) => (p.to_string(), Some(l)),
        None => (at.to_string(), None),
    };
    (!quote.is_empty()).then_some(Check::Quote { path, line, quote })
}

pub fn parse_predictions(reply: &str) -> Vec<Prediction> {
    let mut out = Vec::new();
    for line in reply.lines() {
        let t = line.trim().trim_start_matches(['*', '-', ' ']);
        let Some(rest) = t.strip_prefix("PREDICTION:").or_else(|| t.strip_prefix("Prediction:")) else { continue };
        let parts: Vec<&str> = rest.split(" | ").collect();
        let text = parts[0].trim().to_string();
        if !text.is_empty() && out.len() < 3 {
            out.push(Prediction { text, check: read_check(&parts[1..]) });
        }
    }
    out
}

pub fn parse_refutations(reply: &str, n: usize) -> Vec<Refutation> {
    let mut out = Vec::new();
    for line in reply.lines() {
        let t = line.trim().trim_start_matches(['*', '-', ' ']);
        let Some(rest) = t.strip_prefix("REFUTE:").or_else(|| t.strip_prefix("Refute:")) else { continue };
        let parts: Vec<&str> = rest.split(" | ").collect();
        let target = parts[0].trim().trim_start_matches(['P', 'p']).parse::<usize>().ok().filter(|k| (1..=n).contains(k));
        if let (Some(k), Some(check)) = (target, read_check(&parts[1..])) {
            if out.len() < 3 {
                out.push(Refutation { target: k - 1, check });
            }
        }
    }
    out
}

pub fn advocate_prompt(goal: &str, hypothesis: &str, others: usize) -> String {
    format!(
        "You investigate one hypothesis for an autonomous mission, read-only, from a fresh context. {others} other investigators each test a competing hypothesis; you do not see their work.\n\nMission goal: {goal}\nHypothesis: {hypothesis}\n\nFind the strongest evidence for and against it in the real workspace. Change nothing. Then say what must be observable if it is true, as up to 3 predictions Meccha can check itself, each with a shell command and its expected outcome, or a file line and the text it should contain.\n\nReply in this form:\nFOR: <evidence, with paths>\nAGAINST: <evidence, with paths>\nVERDICT: supported, refuted or unclear\nPREDICTION: <what is observable if true> | CHECK: `<command>` | EXPECT: exit 0 | exit nonzero | contains \"<text>\"\nPREDICTION: <what is observable if true> | AT: <path>:<line> | QUOTE: \"<text>\"\nCHEAPEST TEST: <the experiment that would settle it>"
    )
}

pub fn falsifier_prompt(goal: &str, hypothesis: &str, predictions: &[Prediction]) -> String {
    let mut out = format!(
        "You try to break one hypothesis for an autonomous mission, read-only, from a fresh context. Someone predicted what must be observable if it is true; find the observation that would show a prediction false. You get one round and no reply.\n\nMission goal: {goal}\nHypothesis: {hypothesis}\n\nPredictions:\n"
    );
    for (i, p) in predictions.iter().enumerate() {
        out.push_str(&format!("P{}: {}{}\n", i + 1, p.text, p.check.as_ref().map(|c| format!(" (checked by {})", c.label())).unwrap_or_default()));
    }
    out.push_str("\nChange nothing. For each prediction you can break, give one check whose outcome, if it holds, shows the prediction false.\n\nReply with one line per refutation, nothing else:\nREFUTE: P<n> | CHECK: `<command>` | EXPECT: exit 0 | exit nonzero | contains \"<text>\"\nREFUTE: P<n> | AT: <path>:<line> | QUOTE: \"<text>\"\nReply NONE when you cannot break any.");
    out
}

/// Whether a check holds in `dir`, run by Meccha (Pass), does not (Fail)
/// or could not be run (Error).
pub async fn run_check(ctx: &ToolContext, dir: &Path, check: &Check) -> Cell {
    match check {
        Check::Command { command, expect } => readout::check(ctx, dir, command, expect).await.0,
        Check::Quote { path, line, quote } => match crate::evidence::check_file_cite(dir, path, *line, Some(quote)) {
            Ok(_) => Cell::Pass,
            Err(why) => Cell::Fail { excerpt: why },
        },
    }
}

/// One hypothesis after the round.
#[derive(Clone, Debug, Default)]
pub struct Assessed {
    pub hypothesis: String,
    pub verdict: String,
    /// Per prediction: its own check's cell, and whether a refutation held.
    pub held: Vec<(Cell, bool)>,
    pub predictions: Vec<Prediction>,
    pub refutations: Vec<Refutation>,
}

impl Assessed {
    pub fn survived(&self) -> usize {
        self.held.iter().filter(|(c, refuted)| *c == Cell::Pass && !refuted).count()
    }
    pub fn refuted(&self) -> usize {
        self.held.iter().filter(|(_, r)| *r).count()
    }
    /// Every prediction failed or was refuted, and at least one refutation
    /// held.
    pub fn dead(&self) -> bool {
        !self.held.is_empty() && self.survived() == 0 && self.refuted() > 0
    }
}

/// Rank assessed hypotheses through the probe matrix: one per-hypothesis
/// probe per prediction (pass when it survived).
pub fn rank(items: &[Assessed]) -> readout::Readout {
    let cands: Vec<Candidate> = (0..items.len()).map(|i| Candidate { id: format!("H{}", i + 1), label: format!("H{}", i + 1), workdir: None }).collect();
    let mut probes = Vec::new();
    let mut m = Matrix::default();
    for (i, a) in items.iter().enumerate() {
        for (k, (cell, refuted)) in a.held.iter().enumerate() {
            let id = format!("H{}P{}", i + 1, k + 1);
            let mut p = Probe::new(&id, "", ProbeOrigin::ClaimRecheck, Expect::ExitZero);
            p.only = Some(format!("H{}", i + 1));
            probes.push(p);
            let c = if *cell == Cell::Pass && !refuted { Cell::Pass } else { Cell::Fail { excerpt: String::new() } };
            m.cells.insert((format!("H{}", i + 1), id), c);
        }
    }
    readout::readout(&cands, &probes, &m)
}

/// The whole round for `hypotheses`. Returns them assessed, and the
/// track-record outcomes.
pub async fn investigate(ctx: &ToolContext, goal: &str, hypotheses: &[String], falsify: bool) -> (Vec<Assessed>, Vec<String>) {
    let others = hypotheses.len().saturating_sub(1);
    let adv_models = super::dispatch::models_for(ctx, track::role::ADVOCATE, hypotheses.len(), &[]);
    let prompts = hypotheses.iter().map(|h| advocate_prompt(goal, h, others)).collect();
    let replies = super::dispatch::run_blind(ctx, "Investigator", prompts, 16, &adv_models).await;
    let mut items: Vec<Assessed> = hypotheses
        .iter()
        .zip(&replies)
        .map(|(h, r)| Assessed { hypothesis: h.clone(), verdict: super::discovery::parse_verdict(r), predictions: parse_predictions(r), ..Default::default() })
        .collect();
    // One round, one direction: fresh falsifiers, not the advocates' models
    // when another is configured.
    let targets: Vec<usize> = (0..items.len()).filter(|&i| falsify && !items[i].predictions.is_empty()).collect();
    if !targets.is_empty() {
        let fal_models: Vec<String> = targets.iter().map(|&i| super::dispatch::models_for(ctx, track::role::FALSIFIER, 1, &adv_models[i..=i]).remove(0)).collect();
        let prompts = targets.iter().map(|&i| falsifier_prompt(goal, &items[i].hypothesis, &items[i].predictions)).collect();
        let replies = super::dispatch::run_blind(ctx, "Falsifier", prompts, 12, &fal_models).await;
        for (&i, r) in targets.iter().zip(&replies) {
            items[i].refutations = parse_refutations(r, items[i].predictions.len());
        }
        let mut outcomes = Vec::new();
        for (t, &i) in targets.iter().enumerate() {
            let model = super::dispatch::resolved_model(ctx, &fal_models[t]);
            for r in items[i].refutations.clone() {
                let holds = run_check(ctx, &ctx.cwd, &r.check).await == Cell::Pass;
                outcomes.push(Outcome::new(&model, track::role::FALSIFIER, if holds { OutcomeKind::RefutationConfirmed } else { OutcomeKind::RefutationFailed }));
                if holds {
                    while items[i].held.len() <= r.target {
                        items[i].held.push((Cell::Skipped, false));
                    }
                    items[i].held[r.target].1 = true;
                }
            }
        }
        track::record_all(&ctx.cwd, outcomes);
    }
    let mut outcomes = Vec::new();
    for (i, a) in items.iter_mut().enumerate() {
        let model = super::dispatch::resolved_model(ctx, &adv_models[i]);
        for k in 0..a.predictions.len() {
            let cell = match &a.predictions[k].check {
                Some(c) => run_check(ctx, &ctx.cwd, c).await,
                None => Cell::Error("no check given".into()),
            };
            while a.held.len() <= k {
                a.held.push((Cell::Skipped, false));
            }
            let refuted = a.held[k].1;
            a.held[k].0 = cell.clone();
            if a.predictions[k].check.is_some() {
                let survived = cell == Cell::Pass && !refuted;
                outcomes.push(Outcome::new(&model, track::role::ADVOCATE, if survived { OutcomeKind::PredictionSurvived } else { OutcomeKind::PredictionRefuted }));
            }
        }
    }
    track::record_all(&ctx.cwd, outcomes);
    (items, replies)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn predictions_and_refutations_are_read_as_checks() {
        let r = "FOR: x\nVERDICT: supported\nPREDICTION: the cache is hit | CHECK: `grep -c hit log.txt` | EXPECT: contains \"3\"\nPREDICTION: lookups go through get | AT: src/cache.rs:12 | QUOTE: \"fn get(\"\nPREDICTION: vague, no check";
        let p = parse_predictions(r);
        assert_eq!(p.len(), 3);
        assert_eq!(p[0].check, Some(Check::Command { command: "grep -c hit log.txt".into(), expect: Expect::Contains("3".into()) }));
        assert_eq!(p[1].check, Some(Check::Quote { path: "src/cache.rs".into(), line: Some(12), quote: "fn get(".into() }));
        assert!(p[2].check.is_none());
        let f = parse_refutations("REFUTE: P1 | CHECK: `test -s log.txt` | EXPECT: exit nonzero\nREFUTE: P9 | CHECK: `x`\nREFUTE: p2 | AT: src/cache.rs | QUOTE: \"bypass\"", 2);
        assert_eq!(f.len(), 2);
        assert_eq!((f[0].target, f[1].target), (0, 1));
        let prompt = falsifier_prompt("g", "the cache is cold", &p[..2]);
        assert!(prompt.contains("P1: the cache is hit") && prompt.contains("one round and no reply"));
        assert!(!prompt.contains("FOR:"), "the falsifier sees predictions, not the advocate's case");
    }

    #[test]
    fn hypotheses_rank_by_predictions_that_survived_and_refuted_ones_die() {
        let a = Assessed { held: vec![(Cell::Pass, false), (Cell::Pass, false)], ..Default::default() };
        let b = Assessed { held: vec![(Cell::Pass, true), (Cell::Fail { excerpt: String::new() }, false)], ..Default::default() };
        let c = Assessed { held: vec![(Cell::Pass, false)], ..Default::default() };
        assert_eq!((a.survived(), b.survived(), b.refuted()), (2, 0, 1));
        assert!(b.dead() && !a.dead() && !c.dead());
        let r = rank(&[a, b, c]);
        let order: Vec<&str> = r.ranking.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(order, ["H1", "H3", "H2"]);
    }

    #[tokio::test]
    async fn meccha_runs_the_cited_checks_itself() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src/cache.rs"), "struct C;\nfn get() {}\n").unwrap();
        let ctx = crate::tools::tests::test_context(dir.path());
        assert_eq!(run_check(&ctx, dir.path(), &Check::Quote { path: "src/cache.rs".into(), line: Some(2), quote: "fn get(".into() }).await, Cell::Pass);
        assert!(matches!(run_check(&ctx, dir.path(), &Check::Quote { path: "src/cache.rs".into(), line: Some(2), quote: "bypass".into() }).await, Cell::Fail { .. }));
        assert_eq!(run_check(&ctx, dir.path(), &Check::Command { command: "grep -q get src/cache.rs".into(), expect: Expect::ExitZero }).await, Cell::Pass);
        assert!(matches!(run_check(&ctx, dir.path(), &Check::Command { command: "grep -q nope src/cache.rs".into(), expect: Expect::ExitZero }).await, Cell::Fail { .. }));
    }
}
