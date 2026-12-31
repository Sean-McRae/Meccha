//! Advice on a question nobody answered: evidence first, independent
//! evidence per adviser, a divergence audit, measured weights.
//!
//! It never decides. When a question's deadline passes with no answer, this
//! gathers what can be said for each option, and the agent that asked decides
//! with it ([`super::decide`]):
//!
//! 1. **Evidence first.** When the options were prepared in their own
//!    worktrees (the never-idle order), the shared probe matrix
//!    (`org::readout::select`) runs the charter's oracles, sealed checks,
//!    the checks of the criteria the question blocks and the metric in each
//!    option's worktree, and asks blind distinguishers for a command when
//!    those cannot tell the options apart. An option nothing beat is
//!    the advice, and no adviser runs.
//! 2. **Lens-partitioned advisers.** Otherwise 3–5 read-only advisers each
//!    read the real state mainly through a different *lens* (the code the
//!    question touches, the tests, the history, the docs, the charter), so
//!    their diversity comes from information rather than personas. Each
//!    answers `CHOICE`, `WHY` and up to three `CLAIM … | EVIDENCE …` lines;
//!    Meccha checks every claim's evidence itself, and an unconfirmed claim
//!    carries no weight.
//! 3. **Divergence audit.** If the advisers agree, that is the advice.
//!    Otherwise the confirmed claims on which the groups differ (no
//!    near-duplicate in another group) go to one fresh auditor with no
//!    labels and no counts: it sees the claims, never who made them, what
//!    they argue for or how many advisers chose what, and finds each true
//!    or false with evidence Meccha then re-checks. The choice whose
//!    contested claims survive leads.
//! 4. **Measured weights.** If the audit does not separate them, votes are
//!    weighted by each adviser model's track record against later ground
//!    truth (the human confirming or overruling decisions), shrunk toward
//!    equal while there is little history; a weighted strict majority leads.
//! 5. **Residue.** A tie left after that is recombined by recursive
//!    self-aggregation over the advisers' answers (`missions.aggregateTies`).
//!    A tie that stays is said as one, with the option easiest to undo.

use super::{most_reversible, parse_vote, DecisionRecord, PendingQuestion, Vote};
use crate::org::readout::{self, Candidate, ProbeBudget};
use crate::org::track::{self, Outcome, OutcomeKind};
use crate::tools::ToolContext;
use futures_util::future::BoxFuture;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

// ───────────────────────────── lenses ─────────────────────────────

/// The part of the evidence one adviser reads mainly.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Lens {
    Code(Vec<String>),
    Tests,
    History,
    Docs,
    Charter,
    /// What the user asked for (an ordinary session has no charter).
    Request,
}

impl Lens {
    pub fn name(&self) -> String {
        match self {
            Lens::Code(_) => "code".into(),
            Lens::Tests => "tests".into(),
            Lens::History => "history".into(),
            Lens::Docs => "docs".into(),
            Lens::Charter => "charter".into(),
            Lens::Request => "request".into(),
        }
    }
    pub fn instructions(&self) -> String {
        match self {
            Lens::Code(paths) => format!("the code the question touches ({}). Read mainly that code; cite path:line with a short quote.", paths.join(", ")),
            Lens::Tests => "the tests and what they check. Read mainly the test files (and quick read-only test runs); cite test files or commands.".into(),
            Lens::History => "the git history of what the question touches. Read mainly `git log`, `git log -p` and `git blame`; cite the commands.".into(),
            Lens::Docs => "the project's documentation (README, docs, comments). Read mainly those; cite path:line with a quote.".into(),
            Lens::Charter => "the mission's charter, criteria and decision log in your turn context, and the files they name. Read mainly those; cite what you checked.".into(),
            Lens::Request => "what the user asked for, below, and the files it is about. Judge which option serves it best; cite what you checked.".into(),
        }
    }
}

/// Paths the question names that exist in the workspace.
fn named_paths(q: &PendingQuestion, cwd: &Path) -> Vec<String> {
    let mut text = format!("{} {}", q.header, q.question);
    for o in &q.options {
        text.push_str(&format!(" {} {}", o.label, o.description));
    }
    let mut out: Vec<String> = Vec::new();
    for raw in text.split(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | '(' | ')' | '`' | '"' | '\'')) {
        let token = raw.trim_end_matches(['.', ':', '?', '!']);
        if token.len() < 3 || !(token.contains('/') || token.contains('.')) || token.starts_with("http") {
            continue;
        }
        if cwd.join(token).exists() && !out.iter().any(|p| p == token) {
            out.push(token.to_string());
        }
    }
    out.truncate(6);
    out
}

fn has_tests(cwd: &Path) -> bool {
    ["tests", "test", "spec", "__tests__"].iter().any(|d| cwd.join(d).is_dir())
        || std::fs::read_dir(cwd)
            .map(|rd| {
                rd.flatten().any(|e| {
                    let name = e.file_name().to_string_lossy().to_ascii_lowercase();
                    !name.starts_with('.') && name.contains("test")
                })
            })
            .unwrap_or(false)
}

fn has_history(cwd: &Path) -> bool {
    crate::security::gitcfg::command(cwd).args(["rev-parse", "--verify", "-q", "HEAD"]).output().map(|o| o.status.success()).unwrap_or(false)
}

fn has_docs(cwd: &Path) -> bool {
    cwd.join("docs").is_dir() || std::fs::read_dir(cwd).map(|rd| rd.flatten().any(|e| e.file_name().to_string_lossy().to_ascii_lowercase().starts_with("readme"))).unwrap_or(false)
}

/// The lenses this question supports, in assignment order (adviser i gets
/// lens i modulo their count). The charter is always one, or
/// in an ordinary session the request.
pub fn lenses(q: &PendingQuestion, cwd: &Path) -> Vec<Lens> {
    let mut out = Vec::new();
    let paths = named_paths(q, cwd);
    if !paths.is_empty() {
        out.push(Lens::Code(paths));
    }
    if has_tests(cwd) {
        out.push(Lens::Tests);
    }
    if has_history(cwd) {
        out.push(Lens::History);
    }
    if has_docs(cwd) {
        out.push(Lens::Docs);
    }
    out.push(if q.about.is_empty() { Lens::Charter } else { Lens::Request });
    out
}

// ───────────────────────────── the audit ─────────────────────────────

/// A confirmed claim on which the advisers' groups differ.
#[derive(Clone, Debug, PartialEq)]
pub struct ContestedClaim {
    pub id: String,
    pub text: String,
    /// The evidence as cited, and what Meccha found checking it.
    pub cite: String,
    pub check: String,
    /// (vote index, claim index) it came from: never shown to the auditor.
    pub from: (usize, usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClaimVerdict {
    Upheld,
    Rejected,
    Unclear,
}

impl ClaimVerdict {
    pub fn as_str(self) -> &'static str {
        match self {
            ClaimVerdict::Upheld => "upheld",
            ClaimVerdict::Rejected => "rejected",
            ClaimVerdict::Unclear => "unclear",
        }
    }
}

/// Finds which contested claims are true. The divergence audit calls it
/// with the claims alone (no labels, no counts). [`FreshAuditor`] is the
/// built-in one; a stronger auditor can implement this and be passed to
/// [`decide`] instead.
pub trait Auditor: Send + Sync {
    /// One verdict per claim, in order, and the model that judged.
    fn audit<'a>(&'a self, ctx: &'a ToolContext, question: &'a str, claims: &'a [ContestedClaim]) -> BoxFuture<'a, (Vec<ClaimVerdict>, String)>;
}

/// One fresh read-only agent (the consult model when one is configured,
/// else an auditor drawn by track record) checks each claim against the
/// workspace; a verdict counts only when the evidence it cites holds when
/// Meccha re-checks it.
pub struct FreshAuditor;

pub fn audit_prompt(question: &str, claims: &[ContestedClaim]) -> String {
    let mut out = format!(
        "You audit claims made while deciding a question for an autonomous mission. Who made each claim and what it argues for are withheld on purpose: judge each claim on its own, against the real workspace, read-only. Change nothing.\n\nThe question: {question}\n\nClaims:\n"
    );
    for c in claims {
        out.push_str(&format!("{}: {} (cited: {})\n", c.id, c.text, if c.cite.is_empty() { "nothing" } else { &c.cite }));
    }
    out.push_str("\nCheck each one yourself. Reply with one line per claim, nothing else:\nC1: TRUE | EVIDENCE: <path:line \"quote\", `command` or url \"quote\" that shows it>\nC2: FALSE | EVIDENCE: <what shows it is false>\nUse UNCLEAR when you cannot tell. A verdict without evidence Meccha can re-check does not count.");
    out
}

/// (verdict word, cited evidence) per claim id from the auditor's reply.
pub fn parse_audit(reply: &str) -> BTreeMap<String, (ClaimVerdict, String)> {
    let mut out = BTreeMap::new();
    for line in reply.lines() {
        let t = line.trim().trim_start_matches(['*', '-', ' ']);
        let Some((id, rest)) = t.split_once(':') else { continue };
        let id = id.trim().trim_matches('*').to_ascii_uppercase();
        if !(id.starts_with('C') && id[1..].chars().all(|c| c.is_ascii_digit()) && id.len() > 1) {
            continue;
        }
        let (word, cite) = match rest.split_once('|') {
            Some((w, c)) => (w.trim().trim_matches('*').trim().to_ascii_uppercase(), c.trim()),
            None => (rest.trim().trim_matches('*').trim().to_ascii_uppercase(), ""),
        };
        let cite = cite.split_once(':').filter(|(k, _)| k.trim().eq_ignore_ascii_case("evidence")).map(|(_, v)| v.trim()).unwrap_or(cite);
        let verdict = if word.starts_with("TRUE") {
            ClaimVerdict::Upheld
        } else if word.starts_with("FALSE") {
            ClaimVerdict::Rejected
        } else {
            ClaimVerdict::Unclear
        };
        out.insert(id, (verdict, cite.to_string()));
    }
    out
}

impl Auditor for FreshAuditor {
    fn audit<'a>(&'a self, ctx: &'a ToolContext, question: &'a str, claims: &'a [ContestedClaim]) -> BoxFuture<'a, (Vec<ClaimVerdict>, String)> {
        Box::pin(async move {
            let model = crate::org::dispatch::model_for_role(ctx, track::role::AUDITOR, &[]);
            let reply = crate::org::dispatch::run_one_in(ctx, &ctx.cwd, "Auditor of contested claims", audit_prompt(question, claims), 12, &model).await.0;
            let parsed = parse_audit(&reply);
            let mut out = Vec::new();
            for c in claims {
                let verdict = match parsed.get(&c.id) {
                    Some((v, cite)) if *v != ClaimVerdict::Unclear => match crate::evidence::parse_cited(cite) {
                        Some(cited) if readout::verify(ctx, &ctx.cwd, &cited).await.is_ok() => *v,
                        _ => ClaimVerdict::Unclear,
                    },
                    _ => ClaimVerdict::Unclear,
                };
                out.push(verdict);
            }
            (out, crate::org::dispatch::resolved_model(ctx, &model))
        })
    }
}

/// Confirmed claims of each choice group with no near-duplicate among the
/// other groups' confirmed claims, numbered C1… in a shuffled order (so
/// position says nothing about who made them).
pub fn contested(votes: &[Vote]) -> Vec<ContestedClaim> {
    let sig = |t: &str| crate::org::discovery::signature(t);
    let mut all: Vec<(usize, usize, Vec<u64>)> = Vec::new();
    for (vi, v) in votes.iter().enumerate() {
        if v.choice.is_empty() {
            continue;
        }
        for (ci, c) in v.claims.iter().enumerate() {
            if c.verified {
                all.push((vi, ci, sig(&c.text)));
            }
        }
    }
    let mut out = Vec::new();
    for (vi, ci, s) in &all {
        let shared = all.iter().any(|(vj, _, t)| votes[*vj].choice != votes[*vi].choice && crate::org::discovery::similarity(s, t) >= 0.5);
        if !shared {
            let c = &votes[*vi].claims[*ci];
            out.push(ContestedClaim { id: String::new(), text: c.text.clone(), cite: c.cite.clone(), check: c.check.clone(), from: (*vi, *ci) });
        }
    }
    // A fixed shuffle keyed on the claims' text: reproducible, and blind to
    // which adviser or choice came first.
    out.sort_by_key(|c| crate::org::discovery::signature(&c.text).first().copied().unwrap_or(0));
    for (i, c) in out.iter_mut().enumerate() {
        c.id = format!("C{}", i + 1);
    }
    out
}

/// How the advisers' answers settle, before any residue step.
#[derive(Clone, Debug, PartialEq)]
pub struct Settled {
    pub choice: Option<String>,
    pub note: String,
    /// Choices left tied (for the residue step).
    pub tied: Vec<String>,
}

/// Settle from the votes (each with its claims' audit verdicts and its
/// weight): unanimity, then the audit (upheld minus rejected contested
/// claims per choice), then a weighted strict majority; otherwise tied.
pub fn settle(votes: &[Vote]) -> Settled {
    let valid: Vec<&Vote> = votes.iter().filter(|v| !v.choice.is_empty()).collect();
    if valid.is_empty() {
        return Settled { choice: None, note: "no adviser gave a valid choice".into(), tied: Vec::new() };
    }
    let mut choices: Vec<String> = Vec::new();
    for v in &valid {
        if !choices.contains(&v.choice) {
            choices.push(v.choice.clone());
        }
    }
    if choices.len() == 1 {
        return Settled { choice: Some(choices[0].clone()), note: format!("all {} advisers chose it", valid.len()), tied: Vec::new() };
    }
    // The audit.
    let score = |c: &str| -> (i64, usize, usize) {
        let mut up = 0;
        let mut down = 0;
        for v in valid.iter().filter(|v| v.choice == c) {
            up += v.claims.iter().filter(|k| k.verdict == "upheld").count();
            down += v.claims.iter().filter(|k| k.verdict == "rejected").count();
        }
        (up as i64 - down as i64, up, down)
    };
    let audited = valid.iter().any(|v| v.claims.iter().any(|k| k.verdict == "upheld" || k.verdict == "rejected"));
    if audited {
        let mut ranked: Vec<(String, (i64, usize, usize))> = choices.iter().map(|c| (c.clone(), score(c))).collect();
        ranked.sort_by_key(|r| std::cmp::Reverse(r.1 .0));
        if ranked[0].1 .0 > ranked[1].1 .0 {
            let rows: Vec<String> = ranked.iter().map(|(c, (_, up, down))| format!("{c} {up} upheld/{down} rejected")).collect();
            return Settled { choice: Some(ranked[0].0.clone()), note: format!("the divergence audit settled it: contested claims {}", rows.join(", ")), tied: Vec::new() };
        }
    }
    // Measured weights.
    let total: f64 = valid.iter().map(|v| v.weight.max(0.0)).sum();
    let mut mass: Vec<(String, f64)> = choices.iter().map(|c| (c.clone(), valid.iter().filter(|v| &v.choice == c).map(|v| v.weight.max(0.0)).sum())).collect();
    mass.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    if total > 0.0 && mass[0].1 * 2.0 > total + 1e-9 {
        return Settled {
            choice: Some(mass[0].0.clone()),
            note: format!("a weighted majority chose it ({:.2} of {:.2}, weights from the advisers' track records)", mass[0].1, total),
            tied: Vec::new(),
        };
    }
    let top = mass[0].1;
    let tied: Vec<String> = mass.iter().filter(|(_, m)| (top - m).abs() < 1e-9 || top <= 0.0).map(|(c, _)| c.clone()).collect();
    let spread: Vec<String> = choices.iter().map(|c| format!("{c} {}", valid.iter().filter(|v| &v.choice == c).count())).collect();
    Settled { choice: None, note: format!("the advisers split ({})", spread.join(", ")), tied: if tied.len() >= 2 { tied } else { choices } }
}

// ───────────────────────────── the advice ─────────────────────────────

/// Gather what can be said on `q` (see the module docs): the record's `pick`
/// and `advice`, with the checks, votes and audit behind them. The decision
/// is left empty: it is the agent's.
pub fn weigh<'a>(ctx: &'a ToolContext, q: &'a PendingQuestion, auditor: &'a dyn Auditor) -> BoxFuture<'a, DecisionRecord> {
    Box::pin(weigh_unboxed(ctx, q, auditor))
}

async fn weigh_unboxed(ctx: &ToolContext, q: &PendingQuestion, auditor: &dyn Auditor) -> DecisionRecord {
    let settings = ctx.runtime.loaded.settings.missions.clone();
    let question = format!("{} ({}): {}", q.id, q.header, q.question);
    let mut record = DecisionRecord { question_id: q.id.clone(), question: question.clone(), options: q.labels(), ..Default::default() };

    // 1. Evidence first, over the prepared option worktrees.
    let cands: Vec<Candidate> = q
        .worktrees
        .iter()
        .filter(|(_, p)| Path::new(p).is_dir())
        .map(|(label, path)| Candidate { id: label.clone(), label: label.clone(), workdir: Some(PathBuf::from(path)) })
        .collect();
    if cands.len() >= 2 {
        let probes = readout::standard_probes(ctx, &q.blocks);
        let distinguish = if readout::differ(&cands) { settings.distinguisher_count() } else { 0 };
        if !probes.is_empty() || distinguish > 0 {
            let sel = readout::select(ctx, &question, &cands, probes, &ProbeBudget::default(), distinguish).await;
            record.readout = sel.lines.clone();
            if let Some(winner) = sel.readout.winner.clone() {
                let beat: Vec<String> = sel.readout.ranking.iter().find(|(id, _)| *id == winner).map(|(_, s)| s.dominates.clone()).unwrap_or_default();
                record.advice = format!("{winner} beat {} on checks Meccha ran in each option's worktree", beat.join(", "));
                record.pick = winner;
                return record;
            }
        }
    }

    // 2. Lens-partitioned advisers.
    let n = settings.collective();
    let lenses = lenses(q, &ctx.cwd);
    let models = crate::org::dispatch::models_for(ctx, track::role::ADVISER, n, &[]);
    let prompts: Vec<String> = (0..n).map(|i| super::adviser_prompt(q, i + 1, n, &lenses[i % lenses.len()].instructions())).collect();
    let replies = crate::org::dispatch::run_many(ctx, "Adviser", prompts, 12, &models, false).await;
    let outcomes = track::load(&ctx.cwd);
    let mut votes: Vec<Vote> = Vec::new();
    for (i, reply) in replies.iter().enumerate() {
        let model = crate::org::dispatch::resolved_model(ctx, models.get(i).map(String::as_str).unwrap_or(""));
        let mut vote = if reply.starts_with("could not run:") {
            Vote { model: model.clone(), why: reply.clone(), ..Default::default() }
        } else {
            parse_vote(q, &model, reply)
        };
        vote.lens = lenses[i % lenses.len()].name();
        vote.weight = track::weight(&outcomes, &model, track::role::ADVISER);
        for claim in vote.claims.iter_mut() {
            match crate::evidence::parse_cited(&claim.cite) {
                Some(cited) => match readout::verify(ctx, &ctx.cwd, &cited).await {
                    Ok(evidence) => {
                        claim.verified = true;
                        claim.check = evidence.label();
                    }
                    Err(why) => claim.check = why,
                },
                None => claim.check = "no evidence Meccha could check".into(),
            }
        }
        votes.push(vote);
    }

    // 3. The divergence audit, on contested claims only.
    let groups: Vec<&String> = {
        let mut g: Vec<&String> = votes.iter().filter(|v| !v.choice.is_empty()).map(|v| &v.choice).collect();
        g.sort();
        g.dedup();
        g
    };
    if groups.len() >= 2 {
        let claims = contested(&votes);
        if !claims.is_empty() {
            let (verdicts, model) = auditor.audit(ctx, &question, &claims).await;
            record.auditor = model;
            for (c, v) in claims.iter().zip(verdicts.iter()) {
                votes[c.from.0].claims[c.from.1].verdict = v.as_str().to_string();
                record.audit.push(format!("{}: {} — {}", c.id, crate::tools::truncate_text(&c.text, 160), v.as_str()));
            }
        }
    }

    // 4. Measured weights, then 5. the residue.
    let settled = settle(&votes);
    record.votes = votes;
    match settled.choice {
        Some(choice) => {
            record.pick = choice;
            record.advice = settled.note;
        }
        None => {
            let mut pick = None;
            if settings.aggregate_on() && !settled.tied.is_empty() {
                pick = recombine(ctx, q, &record.votes, &settled.tied).await;
            }
            match pick {
                Some(choice) => {
                    record.advice = format!("{}: recombining the advisers' answers settled it", settled.note);
                    record.pick = choice;
                }
                None => {
                    let easiest = most_reversible(q, &settled.tied).map(|o| format!("; of these \"{o}\" is the easiest to undo")).unwrap_or_default();
                    record.advice = format!("{}{easiest}", settled.note);
                }
            }
        }
    }
    record
}

/// Recursive self-aggregation over the advisers' answers, among the tied
/// choices: the recombined answer most consistent with the others names
/// the choice.
async fn recombine(ctx: &ToolContext, q: &PendingQuestion, votes: &[Vote], tied: &[String]) -> Option<String> {
    let drafts: Vec<String> = votes
        .iter()
        .filter(|v| tied.contains(&v.choice))
        .map(|v| {
            let claims: Vec<String> = v.claims.iter().filter(|c| c.verified).map(|c| format!("CLAIM: {} | EVIDENCE: {}", c.text, c.cite)).collect();
            format!("CHOICE: {}\nWHY: {}\n{}", v.choice, v.why, claims.join("\n"))
        })
        .collect();
    if drafts.len() < 2 {
        return None;
    }
    let options = tied.join(", ");
    let task = format!("Question ({}): {}\nThe choice must be one of: {options}.\nAnswer in the form: CHOICE: <option>, WHY: <reason>.", q.header, q.question);
    let model = crate::org::dispatch::models_for(ctx, track::role::AGGREGATOR, 1, &[]).remove(0);
    let plan = crate::org::aggregate::PopulationPlan { n: drafts.len().min(3), k: 2, steps: 1 };
    let mut rng = track::Rng::from_text(&format!("{}{}", q.id, q.asked_at));
    let population = crate::org::aggregate::refine(ctx, &task, drafts, plan, &model, &mut rng).await;
    let (_, answer) = crate::org::aggregate::pick_consistent(ctx, &task, &population, &model).await?;
    let choice = parse_vote(q, "", &answer).choice;
    tied.contains(&choice).then_some(choice)
}

/// What independent read-only advisers would try next on a mission that
/// stopped short of its goal, each reading a different part of the evidence.
pub async fn other_ways(ctx: &ToolContext, goal: &str, open: &[String], why: &str) -> Vec<String> {
    let n = ctx.runtime.loaded.settings.missions.collective();
    let about = PendingQuestion { question: goal.to_string(), ..Default::default() };
    let lenses = lenses(&about, &ctx.cwd);
    let models = crate::org::dispatch::models_for(ctx, track::role::ADVISER, n, &[]);
    let open: String = open.iter().map(|l| format!("\n- {l}")).collect();
    let prompts = (0..n)
        .map(|i| {
            format!(
                "You are adviser {} of {n} for an autonomous mission that keeps stopping short of its goal. Advisers work independently and never see each other's answers.\n\nThe goal: {goal}\nStill open:{open}\nThe last try ended because {why}.\n\nLook at the real state yourself, briefly. Change nothing.\nYour lens: {}\n\nThen name one way to finish what is open that has not been tried here: what stands in the way, why this gets past it, and its first step. If a simpler reading of the goal already meets it, say that. At most 6 lines.",
                i + 1,
                lenses[i % lenses.len()].instructions()
            )
        })
        .collect();
    let replies = crate::org::dispatch::run_many(ctx, "Adviser", prompts, 12, &models, false).await;
    let said = replies.iter().map(|r| r.trim()).filter(|r| !r.is_empty() && !r.starts_with("could not run:"));
    said.enumerate().map(|(i, r)| format!("{}. {}", i + 1, crate::tools::truncate_text(r, 1_500))).collect()
}

/// The human answered a question the agent had decided with advice: confirm
/// or overrule. Advisers who chose the human's answer held up, the others did
/// not; so did the auditor when the audit settled what they came to.
pub fn learn(cwd: &Path, record: &DecisionRecord, answer: &str) {
    let mut outcomes = Vec::new();
    for v in &record.votes {
        if v.choice.is_empty() || v.model.is_empty() {
            continue;
        }
        let kind = if v.choice.eq_ignore_ascii_case(answer) { OutcomeKind::VoteMatchedOutcome } else { OutcomeKind::VoteOverruled };
        outcomes.push(Outcome::new(&v.model, track::role::ADVISER, kind).evidence(vec![format!("{} {}", record.id, record.question_id)]));
    }
    // Records from before the agent decided carry the advice as the decision.
    let (advice, pick) = if record.advice.is_empty() { (&record.judge, &record.decision) } else { (&record.advice, &record.pick) };
    if !record.auditor.is_empty() && advice.contains("divergence audit") {
        let kind = if pick.eq_ignore_ascii_case(answer) { OutcomeKind::VoteMatchedOutcome } else { OutcomeKind::VoteOverruled };
        outcomes.push(Outcome::new(&record.auditor, track::role::AUDITOR, kind).evidence(vec![record.id.clone()]));
    }
    track::record_all(cwd, outcomes);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mission::{QOption, VoteClaim};

    fn question() -> PendingQuestion {
        PendingQuestion {
            id: "Q1".into(),
            header: "Store".into(),
            question: "Which store should src/cache.rs use?".into(),
            options: vec![
                QOption { label: "Postgres".into(), description: "server".into(), reversible: Some(false) },
                QOption { label: "SQLite".into(), description: "file".into(), reversible: Some(true) },
                QOption { label: "Memory".into(), description: String::new(), reversible: None },
            ],
            default: "Postgres".into(),
            ..Default::default()
        }
    }

    fn vote(choice: &str, weight: f64, claims: &[(&str, bool, &str)]) -> Vote {
        Vote {
            model: "m".into(),
            choice: choice.into(),
            why: "w".into(),
            weight,
            claims: claims.iter().map(|(t, verified, verdict)| VoteClaim { text: t.to_string(), verified: *verified, verdict: verdict.to_string(), ..Default::default() }).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn evidence_in_the_audit_beats_a_plurality_and_weights_break_what_it_leaves() {
        let q = question();
        // Two advisers for Postgres without surviving claims, one for SQLite
        // whose contested claim the audit upheld: SQLite wins.
        let votes = vec![vote("Postgres", 0.5, &[("prod runs postgres", true, "rejected")]), vote("Postgres", 0.5, &[]), vote("SQLite", 0.5, &[("the cache is a local file", true, "upheld")])];
        let s = settle(&votes);
        assert_eq!(s.choice.as_deref(), Some("SQLite"), "{}", s.note);
        assert!(s.note.contains("divergence audit"), "{}", s.note);
        // No audit verdicts: the weighted majority.
        let votes = vec![vote("Postgres", 0.8, &[]), vote("SQLite", 0.3, &[]), vote("SQLite", 0.3, &[])];
        let s = settle(&votes);
        assert_eq!(s.choice.as_deref(), Some("Postgres"), "{}", s.note);
        assert!(s.note.contains("weighted majority"), "{}", s.note);
        // Equal weights split three ways: tied, for the residue step.
        let votes = vec![vote("Postgres", 0.5, &[]), vote("SQLite", 0.5, &[]), vote("Memory", 0.5, &[])];
        let s = settle(&votes);
        assert!(s.choice.is_none());
        assert_eq!(s.tied.len(), 3);
        assert!(s.note.contains("split"), "{}", s.note);
        assert_eq!(most_reversible(&q, &s.tied).as_deref(), Some("SQLite"));
        // Unanimity and no valid votes.
        assert_eq!(settle(&[vote("Memory", 0.5, &[]), vote("Memory", 0.5, &[])]).choice.as_deref(), Some("Memory"));
        let none = settle(&[vote("", 0.5, &[])]);
        assert!(none.choice.is_none() && none.tied.is_empty(), "nothing is chosen in the advisers' place: {none:?}");
    }

    #[test]
    fn only_confirmed_claims_the_groups_differ_on_are_contested_and_the_prompt_hides_who_said_what() {
        let votes = vec![
            vote("Postgres", 0.5, &[("production already runs postgres 15", true, ""), ("the team knows sql well", true, ""), ("unverified hunch about scale", false, "")]),
            vote("SQLite", 0.5, &[("the team knows SQL well", true, ""), ("the cache is rebuilt on every start", true, "")]),
        ];
        let claims = contested(&votes);
        let texts: Vec<&str> = claims.iter().map(|c| c.text.as_str()).collect();
        assert_eq!(claims.len(), 2, "{texts:?}");
        assert!(texts.contains(&"production already runs postgres 15") && texts.contains(&"the cache is rebuilt on every start"));
        assert!(!texts.iter().any(|t| t.contains("hunch")), "unverified claims carry no weight");
        let prompt = audit_prompt("Q1 (Store): which store?", &claims);
        for hidden in ["Postgres:", "SQLite:", "adviser", "CHOICE", "1 of", "voted"] {
            assert!(!prompt.contains(hidden), "{hidden} leaked into {prompt}");
        }
        assert!(prompt.contains("C1:") && prompt.contains("C2:"));
        let parsed = parse_audit("C1: TRUE | EVIDENCE: `cat x`\n**C2:** false | EVIDENCE: src/a.rs:3\nC3: maybe");
        assert_eq!(parsed["C1"], (ClaimVerdict::Upheld, "`cat x`".to_string()));
        assert_eq!(parsed["C2"].0, ClaimVerdict::Rejected);
        assert_eq!(parsed["C3"].0, ClaimVerdict::Unclear);
    }

    #[test]
    fn lenses_partition_the_evidence_by_what_the_question_touches() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src/cache.rs"), "x").unwrap();
        std::fs::create_dir_all(dir.path().join("tests")).unwrap();
        std::fs::write(dir.path().join("README.md"), "x").unwrap();
        let l = lenses(&question(), dir.path());
        assert_eq!(l[0], Lens::Code(vec!["src/cache.rs".into()]));
        assert!(l.contains(&Lens::Tests) && l.contains(&Lens::Docs) && l.last() == Some(&Lens::Charter));
        assert!(!l.contains(&Lens::History), "not a git repository");
        // Three advisers read through three different lenses.
        let names: Vec<String> = (0..3).map(|i| l[i % l.len()].name()).collect();
        assert_eq!(names, ["code", "tests", "docs"]);
    }

    #[test]
    fn the_human_answer_teaches_the_advisers_track_record() {
        let dir = tempfile::tempdir().unwrap();
        let mut record = DecisionRecord { id: "D1".into(), question_id: "Q1".into(), decision: "Memory".into(), judge: "it is only a cache".into(), pick: "SQLite".into(), advice: "the divergence audit settled it".into(), auditor: "aud".into(), ..Default::default() };
        record.votes = vec![Vote { model: "a".into(), choice: "SQLite".into(), ..Default::default() }, Vote { model: "b".into(), choice: "Postgres".into(), ..Default::default() }];
        learn(dir.path(), &record, "Postgres");
        let all = track::load(dir.path());
        assert_eq!(track::counts(&all, "a", track::role::ADVISER), (0, 1));
        assert_eq!(track::counts(&all, "b", track::role::ADVISER), (1, 0));
        assert_eq!(track::counts(&all, "aud", track::role::AUDITOR), (0, 1));
    }
}
