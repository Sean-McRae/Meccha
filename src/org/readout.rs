//! One grounded readout for every selection: the probe matrix.
//!
//! Meccha chooses among candidates in several places: the options of a
//! collective decision (each prepared in its own worktree), competing
//! hypotheses, discovery lines, a reviewer's findings. Each of them runs
//! things first and asks for opinion only where nothing ran:
//!
//! - **Probes** are commands that can tell candidates apart, preferred in
//!   this order: the charter's oracles, sealed checks, criterion check
//!   commands, the metric, re-checks of cited claims, then commands that
//!   blind *distinguisher* agents propose ("one command whose outcome would
//!   differ between these candidates, and which outcome is better").
//! - Meccha runs each probe in each candidate's working directory itself
//!   (`Evidence::Command { by_harness: true }`), cheap probes first, and
//!   only across the candidates nothing has beaten yet; it stops as soon as
//!   one candidate is the only one left unbeaten (early stop), or when the
//!   probe budget is spent.
//! - A probe with the same outcome for every candidate says nothing about
//!   this choice: it is dropped from the readout and recorded as such.
//! - Ranking is Pareto dominance over the probes that discriminated (a
//!   candidate beats another on something that ran and loses on nothing),
//!   then passes. There is no threshold: what remains tied is `undecided`
//!   and goes to opinion (the collective's advisers, a tournament).
//!
//! Probes are commands, not tokens, so the readout costs a slow server
//! nothing; commands run one at a time.

use crate::evidence::{Cited, Evidence, Observation};
use crate::tools::ToolContext;
use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Anything being chosen among: an option's worktree, a hypothesis, a line.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Candidate {
    pub id: String,
    pub label: String,
    /// Where its probes run (None: it cannot be probed by command).
    pub workdir: Option<PathBuf>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ProbeOrigin {
    Oracle,
    Sealed,
    Criterion,
    Metric,
    ClaimRecheck,
    Distinguisher { agent: String },
}

impl ProbeOrigin {
    fn rank(&self) -> u8 {
        match self {
            ProbeOrigin::Oracle => 0,
            ProbeOrigin::Sealed => 1,
            ProbeOrigin::Criterion => 2,
            ProbeOrigin::Metric => 3,
            ProbeOrigin::ClaimRecheck => 4,
            ProbeOrigin::Distinguisher { .. } => 5,
        }
    }
    pub fn name(&self) -> &'static str {
        match self {
            ProbeOrigin::Oracle => "oracle",
            ProbeOrigin::Sealed => "sealed check",
            ProbeOrigin::Criterion => "criterion check",
            ProbeOrigin::Metric => "metric",
            ProbeOrigin::ClaimRecheck => "claim re-check",
            ProbeOrigin::Distinguisher { .. } => "distinguishing command",
        }
    }
}

/// What outcome of a probe is the good one.
#[derive(Clone, Debug, PartialEq)]
pub enum Expect {
    ExitZero,
    ExitNonZero,
    Contains(String),
    /// The output's last number; higher is better.
    Higher,
    /// The output's last number; lower is better.
    Lower,
}

impl Expect {
    /// `exit 0`, `passes`, `exit nonzero`, `fails`, `contains "x"`,
    /// `higher`, `lower` (anything else: exit 0).
    pub fn parse(text: &str) -> Expect {
        let t = text.trim().trim_matches(['*', '.', ' ']);
        let lower = t.to_ascii_lowercase();
        if let Some(rest) = lower.strip_prefix("contains") {
            let original = &t[t.len() - rest.len()..];
            let needle = original.trim().trim_matches(['"', '\'', '`', '“', '”']).trim();
            if !needle.is_empty() {
                return Expect::Contains(needle.to_string());
            }
        }
        if lower.contains("nonzero") || lower.contains("non-zero") || lower.starts_with("fail") || lower.contains("exit 1") || lower == "error" {
            Expect::ExitNonZero
        } else if lower.starts_with("higher") || lower.contains("larger") || lower.contains("more is better") {
            Expect::Higher
        } else if lower.starts_with("lower") || lower.contains("smaller") || lower.contains("less is better") {
            Expect::Lower
        } else {
            Expect::ExitZero
        }
    }
    pub fn label(&self) -> String {
        match self {
            Expect::ExitZero => "exit 0".into(),
            Expect::ExitNonZero => "exit nonzero".into(),
            Expect::Contains(t) => format!("contains {}", crate::evidence::quote_untrusted(t)),
            Expect::Higher => "higher".into(),
            Expect::Lower => "lower".into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Probe {
    pub id: String,
    pub command: String,
    pub origin: ProbeOrigin,
    pub expect: Expect,
    /// Cheaper probes run first within an origin.
    pub cost_hint: Option<Duration>,
    /// A probe about one candidate only (a claim it made).
    pub only: Option<String>,
    /// Hidden command (a sealed check): never shown, only its outcome.
    pub sealed: bool,
}

impl Probe {
    pub fn new(id: &str, command: &str, origin: ProbeOrigin, expect: Expect) -> Self {
        Probe { id: id.to_string(), command: command.trim().to_string(), origin, expect, cost_hint: None, only: None, sealed: false }
    }
    pub fn label(&self) -> String {
        if self.sealed {
            format!("{} {}", self.origin.name(), self.id)
        } else {
            format!("{} `{}`", self.origin.name(), crate::tools::truncate_text(&self.command, 80))
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Cell {
    Pass,
    Fail { excerpt: String },
    Score(f64),
    /// It could not run there (not found, timed out, refused).
    Error(String),
    Skipped,
}

impl Cell {
    fn short(&self) -> String {
        match self {
            Cell::Pass => "pass".into(),
            Cell::Fail { .. } => "FAIL".into(),
            Cell::Score(v) => format!("{v}"),
            Cell::Error(e) => format!("error ({})", crate::tools::truncate_text(e, 40)),
            Cell::Skipped => "not run".into(),
        }
    }
}

/// Outcome per (candidate, probe), all run by Meccha.
#[derive(Clone, Debug, Default)]
pub struct Matrix {
    pub cells: BTreeMap<(String, String), Cell>,
    /// (candidate, probe, evidence) for every run.
    pub evidence: Vec<(String, String, Evidence)>,
    pub took: BTreeMap<String, Duration>,
}

impl Matrix {
    pub fn cell(&self, cand: &str, probe: &str) -> &Cell {
        self.cells.get(&(cand.to_string(), probe.to_string())).unwrap_or(&Cell::Skipped)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Standing {
    pub passes: usize,
    pub fails: usize,
    pub dominates: Vec<String>,
    pub dominated_by: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Readout {
    /// Best first.
    pub ranking: Vec<(String, Standing)>,
    /// Probes whose outcome differed between candidates.
    pub discriminating: Vec<String>,
    /// Probes that ran with the same outcome everywhere.
    pub dropped: Vec<String>,
    /// Candidates nothing separated (left to opinion); empty with a winner.
    pub undecided: Vec<String>,
    /// The one candidate nothing beat, when there is exactly one.
    pub winner: Option<String>,
    pub ran: usize,
    pub stopped_early: bool,
}

#[derive(Clone, Debug)]
pub struct ProbeBudget {
    pub max_probes: usize,
    pub early_stop: bool,
    pub timeout_secs: u64,
}

impl Default for ProbeBudget {
    fn default() -> Self {
        ProbeBudget { max_probes: 12, early_stop: true, timeout_secs: crate::harness::check_timeout_secs() }
    }
}

/// Runs a probe command somewhere. The harness's runner in production; a
/// scripted one in tests.
pub trait Runner: Send + Sync {
    fn run<'a>(&'a self, dir: &'a Path, command: &'a str, id: &'a str, timeout_secs: u64) -> BoxFuture<'a, Observation>;
}

/// `harness::run_check_command`: `bash -lc` in the directory, bounded.
pub struct HarnessRunner;

impl Runner for HarnessRunner {
    fn run<'a>(&'a self, dir: &'a Path, command: &'a str, id: &'a str, timeout_secs: u64) -> BoxFuture<'a, Observation> {
        Box::pin(crate::harness::run_check_command(dir, command, timeout_secs, id))
    }
}

/// The cell an observation gives under an expectation.
pub fn cell_for(obs: &Observation, expect: &Expect) -> Cell {
    let Some(code) = obs.exit_code else {
        return Cell::Error(crate::tools::truncate_text(obs.excerpt.trim(), 120));
    };
    if code == 126 || code == 127 {
        return Cell::Error(format!("exit {code}: could not run"));
    }
    let fail = || Cell::Fail { excerpt: crate::evidence::tail_excerpt(&obs.excerpt, 200) };
    match expect {
        Expect::ExitZero => if code == 0 { Cell::Pass } else { fail() },
        Expect::ExitNonZero => if code != 0 { Cell::Pass } else { fail() },
        Expect::Contains(t) => if obs.excerpt.contains(t.as_str()) { Cell::Pass } else { fail() },
        Expect::Higher | Expect::Lower => match (code == 0).then(|| super::discovery::parse_metric(&obs.excerpt)).flatten() {
            Some(v) => Cell::Score(v),
            None => Cell::Error(format!("exit {code}, no number in the output")),
        },
    }
}

/// Which of two cells is better under `expect`: Some(true) for `a`,
/// Some(false) for `b`, None when they tie or either did not run.
fn compare(a: &Cell, b: &Cell, expect: &Expect) -> Option<bool> {
    fn quality(c: &Cell) -> Option<i8> {
        match c {
            Cell::Pass => Some(2),
            Cell::Fail { .. } => Some(1),
            Cell::Error(_) => Some(0),
            _ => None,
        }
    }
    match (a, b) {
        (Cell::Skipped, _) | (_, Cell::Skipped) => None,
        (Cell::Score(x), Cell::Score(y)) => {
            if (x - y).abs() < 1e-12 {
                None
            } else {
                Some(if *expect == Expect::Lower { x < y } else { x > y })
            }
        }
        (Cell::Score(_), Cell::Error(_)) => Some(true),
        (Cell::Error(_), Cell::Score(_)) => Some(false),
        _ => {
            let (qa, qb) = (quality(a)?, quality(b)?);
            (qa != qb).then_some(qa > qb)
        }
    }
}

/// The readout of a matrix (pure): see the module docs.
pub fn readout(cands: &[Candidate], probes: &[Probe], m: &Matrix) -> Readout {
    let mut out = Readout::default();
    let mut wins: BTreeMap<(usize, usize), usize> = BTreeMap::new();
    for p in probes {
        let cells: Vec<&Cell> = cands.iter().map(|c| m.cell(&c.id, &p.id)).collect();
        if cells.iter().all(|c| **c == Cell::Skipped) {
            continue;
        }
        let mut split = false;
        for i in 0..cands.len() {
            for j in 0..cands.len() {
                if i != j && compare(cells[i], cells[j], &p.expect) == Some(true) {
                    *wins.entry((i, j)).or_default() += 1;
                    split = true;
                }
            }
        }
        if split {
            out.discriminating.push(p.id.clone());
        } else {
            out.dropped.push(p.id.clone());
        }
    }
    let mut standings: Vec<Standing> = cands
        .iter()
        .map(|c| {
            let mut s = Standing::default();
            for p in probes {
                match m.cell(&c.id, &p.id) {
                    Cell::Pass => s.passes += 1,
                    Cell::Fail { .. } | Cell::Error(_) => s.fails += 1,
                    _ => {}
                }
            }
            s
        })
        .collect();
    for i in 0..cands.len() {
        for j in 0..cands.len() {
            if i == j {
                continue;
            }
            let a = wins.get(&(i, j)).copied().unwrap_or(0);
            let b = wins.get(&(j, i)).copied().unwrap_or(0);
            if a > 0 && b == 0 {
                let (ci, cj) = (cands[i].id.clone(), cands[j].id.clone());
                standings[i].dominates.push(cj);
                standings[j].dominated_by.push(ci);
            }
        }
    }
    let mut order: Vec<usize> = (0..cands.len()).collect();
    order.sort_by(|&a, &b| {
        let (sa, sb) = (&standings[a], &standings[b]);
        sa.dominated_by
            .len()
            .cmp(&sb.dominated_by.len())
            .then(sb.dominates.len().cmp(&sa.dominates.len()))
            .then(sb.passes.cmp(&sa.passes))
            .then(sa.fails.cmp(&sb.fails))
            .then(a.cmp(&b))
    });
    let front: Vec<String> = order.iter().filter(|&&i| standings[i].dominated_by.is_empty()).map(|&i| cands[i].id.clone()).collect();
    if cands.len() >= 2 && front.len() == 1 && !out.discriminating.is_empty() {
        out.winner = Some(front[0].clone());
    } else if cands.len() >= 2 {
        out.undecided = front;
    }
    out.ranking = order.into_iter().map(|i| (cands[i].id.clone(), standings[i].clone())).collect();
    out
}

/// Run probes into `m` (cheap and preferred first, only across the
/// candidates nothing has beaten yet), stopping early once one candidate
/// is the only one unbeaten. Returns the readout.
pub async fn run_into(runner: &dyn Runner, cands: &[Candidate], probes: &[Probe], budget: &ProbeBudget, m: &mut Matrix, all_probes: &[Probe]) -> Readout {
    let mut order: Vec<&Probe> = probes.iter().collect();
    order.sort_by_key(|p| (p.origin.rank(), p.cost_hint.unwrap_or(Duration::MAX)));
    let mut ran = 0usize;
    let mut stopped_early = false;
    for p in order {
        if ran >= budget.max_probes {
            break;
        }
        let current = readout(cands, all_probes, m);
        let targets: Vec<&Candidate> = match &p.only {
            Some(id) => cands.iter().filter(|c| &c.id == id).collect(),
            None => cands.iter().filter(|c| c.workdir.is_some() && !current.ranking.iter().any(|(id, s)| id == &c.id && !s.dominated_by.is_empty())).collect(),
        };
        if targets.is_empty() {
            continue;
        }
        let started = Instant::now();
        for c in targets {
            let Some(dir) = &c.workdir else { continue };
            let id = format!("probe:{}:{}:{}", p.id, c.id, &uuid::Uuid::new_v4().simple().to_string()[..6]);
            let obs = runner.run(dir, &p.command, &id, budget.timeout_secs).await;
            let cell = cell_for(&obs, &p.expect);
            m.evidence.push((c.id.clone(), p.id.clone(), crate::evidence::harness_command(&obs)));
            m.cells.insert((c.id.clone(), p.id.clone()), cell);
        }
        m.took.insert(p.id.clone(), started.elapsed());
        ran += 1;
        if budget.early_stop && p.only.is_none() && readout(cands, all_probes, m).winner.is_some() {
            stopped_early = true;
            break;
        }
    }
    let mut r = readout(cands, all_probes, m);
    r.ran = ran;
    r.stopped_early = stopped_early;
    r
}

/// [`run_into`] on a fresh matrix.
pub async fn run(runner: &dyn Runner, cands: &[Candidate], probes: &[Probe], budget: &ProbeBudget) -> (Matrix, Readout) {
    let mut m = Matrix::default();
    let r = run_into(runner, cands, probes, budget, &mut m, probes).await;
    (m, r)
}

/// A readout from scores Meccha already measured (discovery lines on the
/// charter's metric): one metric probe, nothing re-run.
pub fn from_scores(items: &[(String, Option<f64>)], goal_max: bool) -> Readout {
    let cands: Vec<Candidate> = items.iter().map(|(id, _)| Candidate { id: id.clone(), label: id.clone(), workdir: None }).collect();
    let probe = Probe::new("metric", "", ProbeOrigin::Metric, if goal_max { Expect::Higher } else { Expect::Lower });
    let mut m = Matrix::default();
    for (id, score) in items {
        if let Some(v) = score {
            m.cells.insert((id.clone(), "metric".into()), Cell::Score(*v));
        }
    }
    readout(&cands, &[probe], &m)
}

/// One row per probe that ran: `oracle `cargo test`: A pass · B FAIL`.
pub fn matrix_lines(cands: &[Candidate], probes: &[Probe], m: &Matrix, r: &Readout) -> Vec<String> {
    let mut out = Vec::new();
    for p in probes {
        if cands.iter().all(|c| *m.cell(&c.id, &p.id) == Cell::Skipped) {
            continue;
        }
        let row: Vec<String> = cands.iter().map(|c| format!("{} {}", c.label, m.cell(&c.id, &p.id).short())).collect();
        let tag = if r.discriminating.contains(&p.id) { "" } else { " (same everywhere: dropped)" };
        out.push(format!("{}: {}{tag}", p.label(), row.join(" · ")));
    }
    out
}

// ───────────────────────────── agent-proposed commands ─────────────────────────────

/// Whether Meccha may run a command an agent proposed, without asking:
/// the permission layer allows it outright and it has no external effect.
pub fn safe_to_run(ctx: &ToolContext, dir: &Path, command: &str) -> Result<(), String> {
    let input = json!({"command": command});
    if !matches!(ctx.permissions.check("Bash", &input), crate::permissions::Decision::Allow) {
        return Err("it would need approval to run".into());
    }
    let permissions = ctx.permissions.clone();
    let inside = move |p: &Path| permissions.within_workspace(p);
    if let Some(why) = crate::permissions::external_effect("Bash", &input, dir, &inside) {
        return Err(format!("it has an external effect ({why})"));
    }
    Ok(())
}

/// Confirm one citation in `dir`: a file (and line and quote), a command
/// Meccha re-runs (it must exit 0), a quote on a page fetched this session,
/// or a recorded tool call. Returns the evidence, or why it does not hold.
pub async fn verify(ctx: &ToolContext, dir: &Path, cited: &Cited) -> Result<Evidence, String> {
    match cited {
        Cited::File { path, line, quote } => crate::evidence::check_file_cite(dir, path, *line, quote.as_deref()),
        Cited::Command(command) => {
            safe_to_run(ctx, dir, command).map_err(|why| format!("`{}` was not re-run: {why}", crate::tools::truncate_text(command, 80)))?;
            let id = format!("verify:{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
            let obs = crate::harness::run_check_command(dir, command, crate::harness::check_timeout_secs().min(300), &id).await;
            if obs.exit_code == Some(0) {
                Ok(crate::evidence::harness_command(&obs))
            } else {
                Err(format!("`{}` exited {} when Meccha re-ran it", crate::tools::truncate_text(command, 80), obs.exit_code.map(|c| c.to_string()).unwrap_or_else(|| "?".into())))
            }
        }
        Cited::Url { url, quote } => {
            let seen = ctx.state.observations.lock().unwrap().page_has_quote(url, quote);
            let cache_root = crate::research::cache::cache_root(&ctx.cwd, &ctx.session_dir);
            match seen.or_else(|| crate::research::citations::quote_status(&ctx.session_id, url, quote, &cache_root)) {
                Some(true) => Ok(Evidence::Url { url: url.clone(), quote: crate::tools::truncate_text(quote, 300) }),
                Some(false) => Err(format!("the quote is not on {url}")),
                None => Err(format!("{url} was not fetched this session")),
            }
        }
        Cited::Call(id) => match ctx.state.observations.lock().unwrap().get(id) {
            Some(o) => Ok(Evidence::ToolResult { call_id: o.call_id.clone(), tool: o.tool.clone(), is_error: o.is_error, excerpt: o.excerpt.clone() }),
            None => Err(format!("no tool call {id} was recorded")),
        },
    }
}

/// Run an agent-proposed check (with its expectation) in `dir`, if it is
/// safe to: the cell and the evidence of the run.
pub async fn check(ctx: &ToolContext, dir: &Path, command: &str, expect: &Expect) -> (Cell, Option<Evidence>) {
    if let Err(why) = safe_to_run(ctx, dir, command) {
        return (Cell::Error(why), None);
    }
    let id = format!("check:{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
    let obs = crate::harness::run_check_command(dir, command, crate::harness::check_timeout_secs().min(300), &id).await;
    (cell_for(&obs, expect), Some(crate::evidence::harness_command(&obs)))
}

pub fn distinguisher_prompt(question: &str, cands: &[Candidate], n: usize, total: usize) -> String {
    let mut out = format!(
        "You are distinguisher {n} of {total}. Meccha must choose between candidates that its existing checks could not tell apart. Each candidate is a working directory; distinguishers work independently.\n\nWhat is being chosen: {question}\n\nCandidates:\n"
    );
    for c in cands {
        if let Some(dir) = &c.workdir {
            out.push_str(&format!("- {}: {}\n", c.label, dir.display()));
        }
    }
    out.push_str(
        "\nLook at how they differ (git diff, the files), read-only, briefly. Change nothing. Propose ONE shell command that Meccha will run in every candidate's directory, whose outcome would differ between them, and say which outcome is better for the goal.\n\nReply in exactly this form:\nCOMMAND: `<one command, run from the candidate's directory>`\nBETTER: exit 0 | exit nonzero | contains \"<text>\" | higher | lower\nWHY: <one sentence>",
    );
    out
}

pub fn parse_distinguisher(reply: &str) -> Option<(String, Expect)> {
    let mut command = None;
    let mut expect = Expect::ExitZero;
    for line in reply.lines() {
        let t = line.trim().trim_start_matches(['*', '-', ' ']);
        let lower = t.to_ascii_lowercase();
        if lower.starts_with("command") && command.is_none() {
            let rest = t.split_once(':').map(|(_, v)| v.trim()).unwrap_or("");
            let cmd = rest.trim_matches('`').trim();
            if !cmd.is_empty() {
                command = Some(cmd.to_string());
            }
        } else if lower.starts_with("better") {
            expect = Expect::parse(t.split_once(':').map(|(_, v)| v).unwrap_or(""));
        }
    }
    command.map(|c| (c, expect))
}

/// Ask `k` blind distinguishers for commands that would split `cands`,
/// keeping only the ones Meccha may run without asking. Their models are
/// drawn from the configured ones by track record.
pub async fn distinguishers(ctx: &ToolContext, question: &str, cands: &[Candidate], k: usize) -> Vec<Probe> {
    if k == 0 || cands.len() < 2 {
        return Vec::new();
    }
    let models = super::dispatch::models_for(ctx, super::track::role::DISTINGUISHER, k, &[]);
    let prompts: Vec<String> = (1..=k).map(|i| distinguisher_prompt(question, cands, i, k)).collect();
    let replies = super::dispatch::run_blind(ctx, "Distinguisher", prompts, 8, &models).await;
    let dir = cands.iter().find_map(|c| c.workdir.clone()).unwrap_or_else(|| ctx.cwd.clone());
    let mut out = Vec::new();
    for (i, reply) in replies.iter().enumerate() {
        let Some((command, expect)) = parse_distinguisher(reply) else { continue };
        if safe_to_run(ctx, &dir, &command).is_err() || out.iter().any(|p: &Probe| p.command == command) {
            continue;
        }
        let agent = super::dispatch::resolved_model(ctx, models.get(i).map(String::as_str).unwrap_or(""));
        out.push(Probe::new(&format!("D{}", i + 1), &command, ProbeOrigin::Distinguisher { agent }, expect));
    }
    out
}

/// What [`select`] decided and why.
#[derive(Clone, Debug, Default)]
pub struct Selection {
    pub matrix: Matrix,
    pub readout: Readout,
    pub probes: Vec<Probe>,
    pub lines: Vec<String>,
}

/// The shared selection primitive: run the given probes across the
/// candidates (cheap first, early stop); when they leave the candidates
/// undecided and the candidates have working directories, ask up to
/// `distinguish` blind agents for distinguishing commands and run those
/// too. Distinguishers' track records note whether their command split
/// the candidates.
pub async fn select(ctx: &ToolContext, question: &str, cands: &[Candidate], probes: Vec<Probe>, budget: &ProbeBudget, distinguish: usize) -> Selection {
    // A command the permission layer denies is never run, as at the audit.
    let probes: Vec<Probe> = probes.into_iter().filter(|p| !matches!(ctx.permissions.check("Bash", &json!({"command": p.command})), crate::permissions::Decision::Deny(_))).collect();
    let mut all = probes.clone();
    let mut m = Matrix::default();
    let mut r = run_into(&HarnessRunner, cands, &probes, budget, &mut m, &all).await;
    let probeable = cands.iter().filter(|c| c.workdir.is_some()).count() >= 2;
    if r.winner.is_none() && distinguish > 0 && probeable && differ(cands) {
        let front: Vec<Candidate> = cands.iter().filter(|c| r.undecided.contains(&c.id) || r.undecided.is_empty()).cloned().collect();
        let extra = distinguishers(ctx, question, &front, distinguish).await;
        if !extra.is_empty() {
            all.extend(extra.iter().cloned());
            let ran = r.ran;
            r = run_into(&HarnessRunner, cands, &extra, budget, &mut m, &all).await;
            r.ran += ran;
            let mut outcomes = Vec::new();
            for p in &extra {
                if let ProbeOrigin::Distinguisher { agent } = &p.origin {
                    if cands.iter().any(|c| *m.cell(&c.id, &p.id) != Cell::Skipped) {
                        let kind = if r.discriminating.contains(&p.id) { super::track::OutcomeKind::ProbeDiscriminated } else { super::track::OutcomeKind::ProbeIdle };
                        outcomes.push(super::track::Outcome::new(agent, super::track::role::DISTINGUISHER, kind));
                    }
                }
            }
            super::track::record_all(&ctx.cwd, outcomes);
        }
    }
    let lines = matrix_lines(cands, &all, &m, &r);
    Selection { matrix: m, readout: r, probes: all, lines }
}

/// Whether the candidates' directories differ at all (identical copies
/// cannot be told apart by any command, so no distinguisher is asked).
pub fn differ(cands: &[Candidate]) -> bool {
    let states: Vec<String> = cands.iter().filter_map(|c| c.workdir.as_ref()).map(|d| tree_state(d)).collect();
    states.windows(2).any(|w| w[0] != w[1])
}

/// HEAD, the uncommitted diff and the untracked files' contents of a
/// directory, as one digest (read-only: nothing is staged).
pub fn tree_state(dir: &Path) -> String {
    let run = |args: &[&str]| -> String {
        std::process::Command::new("git").args(args).current_dir(dir).output().ok().filter(|o| o.status.success()).map(|o| String::from_utf8_lossy(&o.stdout).to_string()).unwrap_or_default()
    };
    let head = run(&["rev-parse", "HEAD"]);
    if head.is_empty() {
        return files_digest(dir);
    }
    let mut state = run(&["diff", "HEAD"]);
    for file in run(&["ls-files", "--others", "--exclude-standard"]).lines() {
        let bytes = std::fs::read(dir.join(file)).unwrap_or_default();
        state.push_str(&format!("\n{file} {}", crate::evidence::sha256_hex(&bytes)));
    }
    format!("{head}\n{}", crate::evidence::sha256_hex(state.as_bytes()))
}

/// Outside git: the paths and contents of the directory's files (bounded,
/// dot-directories skipped).
fn files_digest(dir: &Path) -> String {
    let mut stack = vec![dir.to_path_buf()];
    let mut rows: Vec<String> = Vec::new();
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            if e.file_name().to_string_lossy().starts_with('.') {
                continue;
            }
            if p.is_dir() {
                stack.push(p);
            } else if rows.len() < 5000 {
                let rel = p.strip_prefix(dir).unwrap_or(&p).to_string_lossy().to_string();
                rows.push(format!("{rel} {}", crate::evidence::sha256_hex(&std::fs::read(&p).unwrap_or_default())));
            }
        }
    }
    rows.sort();
    crate::evidence::sha256_hex(rows.join("\n").as_bytes())
}

/// The charter's oracles, sealed checks and criterion checks as probes.
pub fn standard_probes(ctx: &ToolContext, blocks: &[String]) -> Vec<Probe> {
    let mut out = Vec::new();
    let (oracles, metric, goal_max, criteria) = {
        let guard = ctx.state.mission.lock().unwrap();
        match guard.as_ref() {
            Some(m) => {
                let charter = m.ext.charter.clone().unwrap_or_default();
                let criteria: Vec<(String, String)> = m
                    .criteria
                    .iter()
                    .filter(|c| blocks.is_empty() || blocks.iter().any(|b| b.eq_ignore_ascii_case(&c.id)))
                    .filter_map(|c| c.check.clone().filter(|k| !k.trim().is_empty()).map(|k| (c.id.clone(), k)))
                    .collect();
                (charter.oracles, charter.metric, charter.metric_goal != "min", criteria)
            }
            None => (Vec::new(), String::new(), true, Vec::new()),
        }
    };
    for (i, o) in oracles.iter().enumerate() {
        out.push(Probe::new(&format!("O{}", i + 1), o, ProbeOrigin::Oracle, Expect::ExitZero));
    }
    for (i, s) in crate::harness::load_sealed(&ctx.session_dir).iter().enumerate() {
        let mut p = Probe::new(&format!("S{}", i + 1), &s.command, ProbeOrigin::Sealed, Expect::ExitZero);
        p.sealed = true;
        out.push(p);
    }
    for (id, command) in criteria {
        out.push(Probe::new(&id, &command, ProbeOrigin::Criterion, Expect::ExitZero));
    }
    if !metric.is_empty() {
        out.push(Probe::new("M", &metric, ProbeOrigin::Metric, if goal_max { Expect::Higher } else { Expect::Lower }));
    }
    out
}

/// Reply text for a structured log (`decision record`, a handoff).
pub fn evidence_value(m: &Matrix) -> Value {
    Value::Array(m.evidence.iter().map(|(c, p, e)| json!({"candidate": c, "probe": p, "evidence": e.label()})).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// Outcomes by (directory name, command): exit code and output.
    struct Scripted {
        table: BTreeMap<(String, String), (i32, String)>,
        runs: Mutex<Vec<(String, String)>>,
    }

    impl Runner for Scripted {
        fn run<'a>(&'a self, dir: &'a Path, command: &'a str, id: &'a str, _t: u64) -> BoxFuture<'a, Observation> {
            let name = dir.file_name().unwrap().to_string_lossy().to_string();
            self.runs.lock().unwrap().push((name.clone(), command.to_string()));
            let (code, out) = self.table.get(&(name, command.to_string())).cloned().unwrap_or((0, String::new()));
            Box::pin(async move {
                Observation { call_id: id.to_string(), tool: "harness".into(), command: Some(command.to_string()), exit_code: Some(code), excerpt: out, ..Default::default() }
            })
        }
    }

    fn cand(id: &str) -> Candidate {
        Candidate { id: id.into(), label: id.into(), workdir: Some(PathBuf::from(format!("/w/{id}"))) }
    }

    fn scripted(rows: &[(&str, &str, i32, &str)]) -> Scripted {
        Scripted { table: rows.iter().map(|(d, c, code, out)| ((d.to_string(), c.to_string()), (*code, out.to_string()))).collect(), runs: Mutex::new(Vec::new()) }
    }

    #[tokio::test]
    async fn a_candidate_that_passes_what_others_fail_wins_and_the_cascade_stops_early() {
        let runner = scripted(&[("A", "cargo test", 0, "ok"), ("B", "cargo test", 101, "1 failed"), ("A", "bench", 0, "time 3"), ("B", "bench", 0, "time 9")]);
        let cands = vec![cand("A"), cand("B")];
        let mut bench = Probe::new("M", "bench", ProbeOrigin::Metric, Expect::Lower);
        bench.cost_hint = Some(Duration::from_secs(1));
        // Listed metric-first: the oracle still runs first (preferred origin).
        let probes = vec![bench, Probe::new("O1", "cargo test", ProbeOrigin::Oracle, Expect::ExitZero)];
        let (m, r) = run(&runner, &cands, &probes, &ProbeBudget::default()).await;
        assert_eq!(r.winner.as_deref(), Some("A"));
        assert!(r.stopped_early, "the metric never had to run");
        assert_eq!(runner.runs.lock().unwrap().len(), 2);
        assert_eq!(*m.cell("B", "O1"), Cell::Fail { excerpt: "1 failed".into() });
        assert_eq!(m.evidence.len(), 2);
        assert!(matches!(&m.evidence[0].2, Evidence::Command { by_harness: true, .. }));
        let lines = matrix_lines(&cands, &probes, &m, &r);
        assert_eq!(lines, vec!["oracle `cargo test`: A pass · B FAIL".to_string()]);
    }

    #[tokio::test]
    async fn probes_with_the_same_outcome_everywhere_are_dropped_and_ties_stay_undecided() {
        let runner = scripted(&[("A", "lint", 0, ""), ("B", "lint", 0, ""), ("C", "lint", 0, ""), ("A", "bench", 0, "5"), ("B", "bench", 0, "5"), ("C", "bench", 0, "7")]);
        let cands = vec![cand("A"), cand("B"), cand("C")];
        let probes = vec![Probe::new("O1", "lint", ProbeOrigin::Oracle, Expect::ExitZero), Probe::new("M", "bench", ProbeOrigin::Metric, Expect::Higher)];
        let (_, r) = run(&runner, &cands, &probes, &ProbeBudget::default()).await;
        assert_eq!(r.dropped, vec!["O1".to_string()]);
        assert_eq!(r.discriminating, vec!["M".to_string()]);
        assert_eq!(r.winner.as_deref(), Some("C"));
        // Two candidates the bench cannot split stay undecided for opinion.
        let runner = scripted(&[("A", "bench", 0, "5"), ("B", "bench", 0, "5")]);
        let (_, r) = run(&runner, &cands[..2], &probes[1..], &ProbeBudget::default()).await;
        assert!(r.winner.is_none());
        assert_eq!(r.undecided, vec!["A".to_string(), "B".to_string()]);
        assert_eq!(r.dropped, vec!["M".to_string()]);
    }

    #[tokio::test]
    async fn beaten_candidates_are_not_probed_further_and_the_budget_caps_probes() {
        let runner = scripted(&[("A", "t1", 0, ""), ("B", "t1", 1, ""), ("C", "t1", 0, ""), ("A", "t2", 0, ""), ("C", "t2", 0, ""), ("A", "t3", 1, ""), ("C", "t3", 0, "")]);
        let cands = vec![cand("A"), cand("B"), cand("C")];
        let probes: Vec<Probe> = ["t1", "t2", "t3"].iter().map(|c| Probe::new(c, c, ProbeOrigin::Criterion, Expect::ExitZero)).collect();
        let (m, r) = run(&runner, &cands, &probes, &ProbeBudget { max_probes: 2, ..Default::default() }).await;
        assert_eq!(r.ran, 2);
        assert_eq!(*m.cell("B", "t2"), Cell::Skipped, "B lost t1, so t2 never ran there");
        assert_eq!(r.undecided, vec!["A".to_string(), "C".to_string()]);
        let (_, r) = run(&runner, &cands, &probes, &ProbeBudget::default()).await;
        assert_eq!(r.winner.as_deref(), Some("C"));
        assert_eq!(r.ranking[0].1.dominates, vec!["A".to_string(), "B".to_string()]);
    }

    #[tokio::test]
    async fn per_candidate_claim_probes_rank_by_what_survived() {
        let runner = scripted(&[("H1", "p1", 0, ""), ("H1", "p2", 0, ""), ("H2", "p3", 1, "")]);
        let cands = vec![cand("H1"), cand("H2")];
        let mut probes = Vec::new();
        for (id, only) in [("p1", "H1"), ("p2", "H1"), ("p3", "H2")] {
            let mut p = Probe::new(id, id, ProbeOrigin::ClaimRecheck, Expect::ExitZero);
            p.only = Some(only.into());
            probes.push(p);
        }
        let (_, r) = run(&runner, &cands, &probes, &ProbeBudget { early_stop: false, ..Default::default() }).await;
        assert_eq!(r.ranking.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(), ["H1", "H2"]);
        assert_eq!((r.ranking[0].1.passes, r.ranking[1].1.fails), (2, 1));
    }

    #[test]
    fn expectations_cells_and_scores_read_the_way_a_model_writes_them() {
        assert_eq!(Expect::parse("exit 0"), Expect::ExitZero);
        assert_eq!(Expect::parse("exit nonzero"), Expect::ExitNonZero);
        assert_eq!(Expect::parse("fails"), Expect::ExitNonZero);
        assert_eq!(Expect::parse("contains \"3 passed\""), Expect::Contains("3 passed".into()));
        assert_eq!(Expect::parse("lower"), Expect::Lower);
        let obs = |code: Option<i32>, out: &str| Observation { exit_code: code, excerpt: out.into(), ..Default::default() };
        assert_eq!(cell_for(&obs(Some(127), ""), &Expect::ExitZero), Cell::Error("exit 127: could not run".into()));
        assert_eq!(cell_for(&obs(Some(0), "t = 4.5"), &Expect::Higher), Cell::Score(4.5));
        assert_eq!(cell_for(&obs(Some(1), "x"), &Expect::ExitNonZero), Cell::Pass);
        assert!(matches!(cell_for(&obs(None, "timed out"), &Expect::ExitZero), Cell::Error(_)));
        let r = from_scores(&[("a".into(), Some(2.0)), ("b".into(), Some(5.0)), ("c".into(), None)], true);
        assert_eq!(r.ranking[0].0, "b");
        let r = from_scores(&[("a".into(), Some(2.0)), ("b".into(), Some(5.0))], false);
        assert_eq!(r.winner.as_deref(), Some("a"));
        assert_eq!(parse_distinguisher("COMMAND: `grep -c fast src/lib.rs`\nBETTER: higher\nWHY: x"), Some(("grep -c fast src/lib.rs".into(), Expect::Higher)));
        assert_eq!(parse_distinguisher("no idea"), None);
    }
}
