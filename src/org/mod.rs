//! Layer 5: the organization, and discovery mode.
//!
//! A mission the person wants run by many agents (`/org start`, or a time
//! budget that reaches the `org.autoOrganizeMinutes` they set) runs as an
//! organization: the root agent is the **steward**. Each cycle it reads the
//! board, the ledger and the last cycle journal; plans and posts tasks; the
//! swarm's slot pool runs them as workers (fresh context each, specialists
//! with their own memory and file scope, one git worktree per writer);
//! it collects their handoffs; decides success, continue or pivot (success
//! only when the harness sees no gap, budget-aware); writes a cycle
//! journal; and the next cycle starts as a shift with a fresh context.
//!
//! Everything lives on disk under `<repo>/.meccha/org/<id>/` (the main
//! worktree's `.meccha`, so worktrees and later sessions share it, and it
//! is git-excluded like the rest of `.meccha`): `board.jsonl` and
//! `claims/` ([`board`]), `ledger.jsonl` ([`ledger`]; proposals arrive on
//! Talk),
//! `handoffs/`, `journal/cycle-NNNN.md`, `worktrees/`, `graveyard.jsonl`
//! ([`discovery`]). A board kept in a session directory would be lost when
//! the daemon restarts a crashed mission in a fresh session; a project
//! directory outlives sessions, missions and the daemon.
//!
//! None of it exists, adds prompt text, tools or calls for a normal turn or
//! an ordinary mission: the `Board` tool is offered only while an
//! organization is active, and the turn context gains its lines only then.

pub mod aggregate;
pub mod board;
pub mod consult;
pub mod discovery;
pub mod dispatch;
pub mod findings;
pub mod falsify;
pub mod ledger;
pub mod lessons;
pub mod progress;
pub mod ratings;
pub mod readout;
pub mod review;
pub mod shape;
mod tool;
pub mod track;
pub mod worktree;

pub use tool::{board_tool, promote_proposal, resolve_proof, tool_def, waits_on_agents};

use crate::harness::Mission;
use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

pub const MODES: &[&str] = &["organized", "discovery"];

pub fn parse_mode(raw: &str) -> Result<String> {
    let m = raw.trim().to_ascii_lowercase();
    match m.as_str() {
        "organized" | "organised" | "org" | "organization" => Ok("organized".into()),
        "discovery" | "discover" | "open-ended" => Ok("discovery".into()),
        _ => bail!("charter mode '{raw}' (use organized or discovery)"),
    }
}

// ───────────────────────────── settings ─────────────────────────────

/// `"org": {…}` in settings.json. Every field optional.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgSettings {
    /// Workers one planner runs at once (default 4; span of control 3–5).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workers_per_planner: Option<usize>,
    /// A claim's lease in seconds (default 900); renewed while the worker runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lease_secs: Option<u64>,
    /// Base share of discovery runs for the control arm (default 0.15).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control_share: Option<f64>,
    /// Scores per arm before the control share may move (default 2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_arm_samples: Option<usize>,
    /// Similarity (0–1) at which an idea counts as a near-duplicate of a
    /// dead line (default 0.5).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub similarity: Option<f64>,
    /// A charter time budget at least this long organizes the mission
    /// without being asked (off unless the person sets it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_organize_minutes: Option<u64>,
    /// Maintenance roles run when slots would otherwise idle (default on).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub maintenance: Option<bool>,
    /// Blind generators per brainstorm (default 3, 2–5).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brainstorm_size: Option<usize>,
    /// Most pairwise judgements per tournament (default 6).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tournament_pairs: Option<usize>,
    /// Turn cap per worker (default: the session's).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_max_turns: Option<usize>,
    /// Write a validation contract before the first plan (default on).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contract: Option<bool>,
    /// A clean-context reviewer in each merge gate (default on).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<bool>,
    /// How many judged games one measured comparison of two ideas counts
    /// for in their ratings (default 5).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub experiment_weight: Option<f64>,
    /// Cycles a lesson stays in worker prompts without being seen again
    /// (default 3).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lesson_cycles: Option<u64>,
    /// Investigations get one falsification round (default on).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub falsify: Option<bool>,
    /// Brainstorms recombine their ideas before the tournament (default on).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recombine: Option<bool>,
}

impl OrgSettings {
    pub fn merge(&mut self, other: OrgSettings) {
        macro_rules! take {
            ($($f:ident),*) => { $( if other.$f.is_some() { self.$f = other.$f; } )* };
        }
        take!(workers_per_planner, lease_secs, control_share, min_arm_samples, similarity, auto_organize_minutes, maintenance, brainstorm_size, tournament_pairs, worker_max_turns, contract, review, experiment_weight, lesson_cycles, falsify, recombine);
    }
    pub fn workers(&self) -> usize {
        self.workers_per_planner.unwrap_or(4).clamp(1, 8)
    }
    pub fn lease(&self) -> u64 {
        self.lease_secs.unwrap_or(900).max(10)
    }
    pub fn control_base(&self) -> f64 {
        self.control_share.unwrap_or(0.15).clamp(0.0, 0.85)
    }
    pub fn arm_samples(&self) -> usize {
        self.min_arm_samples.unwrap_or(2).max(1)
    }
    pub fn threshold(&self) -> f64 {
        self.similarity.unwrap_or(0.5).clamp(0.05, 1.0)
    }
    pub fn auto_minutes(&self) -> u64 {
        self.auto_organize_minutes.unwrap_or(0)
    }
    pub fn maintenance_on(&self) -> bool {
        self.maintenance.unwrap_or(true)
    }
    pub fn brainstorm(&self) -> usize {
        self.brainstorm_size.unwrap_or(3).clamp(2, 5)
    }
    pub fn pairs(&self) -> usize {
        self.tournament_pairs.unwrap_or(6).max(1)
    }
    pub fn contract_on(&self) -> bool {
        self.contract.unwrap_or(true)
    }
    pub fn review_on(&self) -> bool {
        self.review.unwrap_or(true)
    }
    pub fn experiment_games(&self) -> f64 {
        self.experiment_weight.unwrap_or(5.0).clamp(1.0, 100.0)
    }
    pub fn lesson_life(&self) -> u64 {
        self.lesson_cycles.unwrap_or(3).max(1)
    }
    pub fn falsify_on(&self) -> bool {
        self.falsify.unwrap_or(true)
    }
    pub fn recombine_on(&self) -> bool {
        self.recombine.unwrap_or(true)
    }
}

// ───────────────────────────── state in the mission ledger ─────────────────────────────

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Verdict {
    pub cycle: u64,
    /// success, continue, pivot (or wrap-up when the budget ran out).
    pub verdict: String,
    pub at: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub journal: String,
}

/// The organization's part of the mission ledger (`mission::Extras::org`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct OrgState {
    pub id: String,
    /// organized or discovery.
    pub mode: String,
    /// The organization's directory (absolute).
    pub dir: String,
    /// The main worktree root ("" outside git).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub repo: String,
    /// The mission branch merges land on ("" outside git or when detached:
    /// writers then take turns in the main checkout).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub branch: String,
    /// The cycle in progress (from 1).
    pub cycle: u64,
    pub started_at: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub verdicts: Vec<Verdict>,
    #[serde(default)]
    pub arms: discovery::Arms,
    /// Maintenance role → the cycle it last ran in.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub maintenance: BTreeMap<String, u64>,
    /// Merge gates run so far and how many passed their oracles.
    #[serde(default)]
    pub gates: progress::Gates,
    /// Meccha's records at the start of this cycle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mark: Option<progress::Mark>,
    /// What the last cycle measurably changed (information for the steward).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub progress: String,
    /// Tokens per merge with one worker against several.
    #[serde(default)]
    pub compute: shape::Compute,
    /// Which configured model extends discovery lines best (UCB1).
    #[serde(default)]
    pub bandit: discovery::ModelBandit,
}

impl OrgState {
    pub fn path(&self) -> PathBuf {
        PathBuf::from(&self.dir)
    }
    /// The project the organization works in (its Talk store's home).
    pub fn repo_or(&self, fallback: &Path) -> PathBuf {
        if !self.repo.is_empty() {
            return PathBuf::from(&self.repo);
        }
        // `<project>/.meccha/org/<id>`.
        fallback.ancestors().nth(3).map(Path::to_path_buf).unwrap_or_else(|| fallback.to_path_buf())
    }
    pub fn discovery(&self) -> bool {
        self.mode == "discovery"
    }
}

/// `.meccha/org` of the project `cwd` belongs to (the main worktree's,
/// from inside a linked worktree too).
pub fn orgs_root(cwd: &Path) -> PathBuf {
    if crate::incognito::on() {
        return crate::memory::own::dir(cwd).join("org");
    }
    let base = worktree::main_root(cwd).unwrap_or_else(|| cwd.to_path_buf());
    base.join(".meccha").join("org")
}

/// Start the organization when the charter asks for one (its mode, or a
/// time budget of at least `autoOrganizeMinutes`). Returns the one-line
/// notice the first time.
pub fn ensure(mission: &mut Mission, cwd: &Path, settings: &OrgSettings) -> Option<String> {
    if !mission.is_live() {
        return None;
    }
    let charter = mission.ext.charter.as_ref()?;
    let auto = settings.auto_minutes();
    let mode = if !charter.mode.is_empty() {
        charter.mode.clone()
    } else if auto > 0 && charter.person_budget().is_some_and(|m| m >= auto) {
        "organized".to_string()
    } else {
        return None;
    };
    if let Some(org) = mission.ext.org.as_mut() {
        if org.mode != mode {
            org.mode = mode.clone();
            return Some(format!("Organization now runs in {mode} mode"));
        }
        return None;
    }
    let id = uuid::Uuid::new_v4().simple().to_string()[..8].to_string();
    let dir = orgs_root(cwd).join(&id);
    let _ = std::fs::create_dir_all(&dir);
    let repo = worktree::main_root(cwd);
    let branch = repo.as_deref().and_then(worktree::current_branch).unwrap_or_default();
    let mut arms = discovery::Arms::default();
    arms.share = settings.control_base();
    mission.ext.org = Some(OrgState {
        id: id.clone(),
        mode: mode.clone(),
        dir: dir.to_string_lossy().to_string(),
        repo: repo.map(|r| r.to_string_lossy().to_string()).unwrap_or_default(),
        branch,
        cycle: 1,
        started_at: crate::daemon::now_iso(),
        arms,
        ..Default::default()
    });
    mission.ext.record("org", "harness", &format!("organization {id} started ({mode})"));
    let mark = progress::mark(mission, 0, 0);
    if let Some(org) = mission.ext.org.as_mut() {
        org.mark = Some(mark);
    }
    Some(format!("Running this mission as an organization ({mode}) · /org to see the board"))
}

/// Ledger proposals on Talk still waiting for the steward (the message
/// id is the proposal's id).
pub fn pending_proposals(project: &Path) -> Vec<ledger::Proposal> {
    let store = crate::talk::store_for(project);
    if !store.exists() {
        return Vec::new();
    }
    store.read(|f| {
        f.messages
            .values()
            .filter(|m| !f.pressed.contains_key(&m.id))
            .filter_map(|m| match &m.data {
                Some(crate::talk::Data::Proposal { kind, text, proof, task }) => Some(ledger::Proposal { id: format!("m{}", m.id), kind: kind.clone(), text: text.clone(), proof: proof.clone(), by: m.author.clone(), task: task.clone(), at: m.at.clone() }),
                _ => None,
            })
            .collect()
    })
}

/// The live organization of the session's mission.
pub fn active(state: &crate::tools::AppState) -> Option<OrgState> {
    state.mission.lock().unwrap().as_ref().filter(|m| m.is_live()).and_then(|m| m.ext.org.clone())
}

// ───────────────────────────── per-agent hooks ─────────────────────────────

/// What a worker was given: its task and how it runs.
#[derive(Clone, Debug, Default)]
pub struct Assignment {
    pub task: String,
    pub kind: String,
    /// Brainstorm generators and control-arm runs see the charter only, not
    /// the ledger's lines and hypotheses.
    pub blind: bool,
    pub handoff: PathBuf,
}

/// A file scope an agent may write in.
#[derive(Clone, Debug, Default)]
pub struct Scope {
    pub root: PathBuf,
    pub globs: Vec<String>,
    /// Whose scope (specialist or task), for the refusal message.
    pub owner: String,
}

/// Organization bookkeeping in `AppState` (empty outside an organization).
#[derive(Default)]
pub struct OrgHooks {
    assignments: Mutex<HashMap<String, Assignment>>,
    scopes: Mutex<HashMap<String, Scope>>,
    shift: AtomicBool,
    /// A caller's conversation at the moment it called Consult.
    forks: Mutex<HashMap<String, consult::Fork>>,
    /// Agents that judge what others made.
    alone: Mutex<std::collections::HashSet<String>>,
}

impl OrgHooks {
    pub fn assign(&self, session: &str, a: Assignment) {
        self.assignments.lock().unwrap().insert(session.to_string(), a);
    }
    pub fn assignment(&self, session: &str) -> Option<Assignment> {
        self.assignments.lock().unwrap().get(session).cloned()
    }
    pub fn unassign(&self, session: &str) {
        self.assignments.lock().unwrap().remove(session);
        self.scopes.lock().unwrap().remove(session);
    }
    pub fn is_blind(&self, session: &str) -> bool {
        self.assignments.lock().unwrap().get(session).is_some_and(|a| a.blind)
    }
    /// `session` judges: it gets the claim, the place and the material, the
    /// person's rules and words, and nothing that anybody concluded.
    pub fn judge_alone(&self, session: &str) {
        self.alone.lock().unwrap().insert(session.to_string());
    }
    /// Whether it does, or is blind anyway.
    pub fn judges_alone(&self, session: &str) -> bool {
        self.is_blind(session) || self.alone.lock().unwrap().contains(session)
    }
    pub fn set_scope(&self, session: &str, scope: Scope) {
        self.scopes.lock().unwrap().insert(session.to_string(), scope);
    }
    pub fn clear_scope(&self, session: &str) {
        self.scopes.lock().unwrap().remove(session);
    }
    pub fn scope(&self, session: &str) -> Option<Scope> {
        self.scopes.lock().unwrap().get(session).cloned()
    }
    /// Keep the caller's conversation for a Consult call in its batch.
    pub fn set_fork(&self, session: &str, fork: consult::Fork) {
        self.forks.lock().unwrap().insert(session.to_string(), fork);
    }
    pub fn fork(&self, session: &str) -> Option<consult::Fork> {
        self.forks.lock().unwrap().remove(session)
    }
    /// The steward ended a cycle: the next cycle starts as a shift.
    pub fn request_shift(&self) {
        self.shift.store(true, Ordering::SeqCst);
    }
    pub fn take_shift(&self) -> bool {
        self.shift.swap(false, Ordering::SeqCst)
    }
}

pub fn scope_set(globs: &[String]) -> Option<globset::GlobSet> {
    let mut builder = globset::GlobSetBuilder::new();
    for g in globs {
        let g = g.trim().trim_start_matches("./");
        let pattern = if g.ends_with('/') { format!("{g}**") } else { g.to_string() };
        if let Ok(glob) = globset::GlobBuilder::new(&pattern).literal_separator(false).build() {
            builder.add(glob);
        }
        // A directory name alone covers everything under it.
        if !g.contains('*') && !g.ends_with('/') {
            if let Ok(glob) = globset::Glob::new(&format!("{g}/**")) {
                builder.add(glob);
            }
        }
    }
    builder.build().ok()
}

/// Why a write to `path` is refused for this agent, or None when it is
/// inside its scope (or it has none).
pub fn check_write(state: &crate::tools::AppState, session: &str, path: &Path) -> Option<String> {
    let scope = state.org.scope(session)?;
    if scope.globs.is_empty() {
        return None;
    }
    let path = crate::config::normalize_path(path);
    let root = crate::config::normalize_path(&scope.root);
    let allowed = scope.globs.join(", ");
    let Ok(rel) = path.strip_prefix(&root) else {
        return Some(format!(
            "Refused: {} is outside {}'s file scope ({allowed} under {}). Write only inside the scope; if the task truly needs this file, say so in your handoff (concerns) so the steward can re-scope it.",
            meccha_sys::path::shown(&path),
            scope.owner,
            meccha_sys::path::shown(&root)
        ));
    };
    let rel = rel.to_string_lossy().replace('\\', "/");
    if scope_set(&scope.globs).is_some_and(|s| s.is_match(&rel)) {
        return None;
    }
    Some(format!(
        "Refused: {rel} is outside {}'s file scope ({allowed}). Write only inside the scope; if the task truly needs this file, say so in your handoff (concerns) so the steward can re-scope it.",
        scope.owner
    ))
}

// ───────────────────────────── turn context ─────────────────────────────

pub fn journal_dir(dir: &Path) -> PathBuf {
    dir.join("journal")
}

pub fn handoff_dir(dir: &Path) -> PathBuf {
    dir.join("handoffs")
}

pub fn last_journal(dir: &Path) -> Option<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(journal_dir(dir)).ok()?.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "md")).collect();
    files.sort();
    files.pop()
}

fn pct(x: f64) -> String {
    format!("{:.0}%", x * 100.0)
}

fn score(x: Option<f64>) -> String {
    x.map(|v| format!("{v}")).unwrap_or_else(|| "none yet".into())
}

/// The organization's lines in the turn context (every agent of the
/// mission sees them; blind agents never get here).
pub fn prompt_lines(mission: &Mission, org: &OrgState) -> String {
    let dir = org.path();
    let tasks = board::load(&dir);
    let (open, ready, claimed, done, failed) = board::counts(&tasks);
    let mut out = format!(
        "Organization {} ({}) · cycle {} · board: {open} open ({ready} ready), {claimed} running, {done} done, {failed} failed · {}\n",
        org.id,
        org.mode,
        org.cycle,
        meccha_sys::path::shown(&dir)
    );
    let entries = ledger::entries(&dir);
    let pending = pending_proposals(&org.repo_or(&dir));
    if !entries.is_empty() || !pending.is_empty() {
        out.push_str(&format!("Org ledger: {} entries · {} proposals waiting for the steward\n", entries.len(), pending.len()));
    }
    if let Some(v) = org.verdicts.last() {
        out.push_str(&format!("Last cycle c{}: {} — {} (journal: {})\n", v.cycle, v.verdict, crate::tools::truncate_text(&v.note, 200), v.journal));
    }
    // The board's shape and what the last cycle measurably changed:
    // information for the steward, not instructions.
    let first_try = project_root(org).map(|root| track::first_try_pass(&track::load_root(&root), &org.id)).unwrap_or(None);
    let shape = shape::shape(&tasks, "", &[], crate::swarm::pool().stats().capacity, first_try);
    if shape.independent + shape.serialized > 0 || shape.depth > 0 {
        out.push_str(&format!("{}\n", shape.line()));
    }
    if !org.progress.is_empty() {
        out.push_str(&format!("{} (recorded by Meccha)\n", org.progress));
    }
    if !org.compute.is_empty() {
        out.push_str(&format!("{}\n", org.compute.line()));
    }
    let stuck = board::stuck(&tasks);
    if !stuck.is_empty() {
        out.push_str(&format!(
            "Stuck (a dependency failed): {}\n",
            stuck.iter().map(|(t, d)| format!("{t} on {d}")).collect::<Vec<_>>().join(", ")
        ));
    }
    out.push_str("Organization conduct (Board for the work, Talk for asks, handoffs and proposals):\n");
    out.push_str("- The steward is the root agent: it plans and does not code. Each cycle: read the board, the org ledger and the last journal; post tasks with their dependencies, file scope and specialist (Board post; writers get their own worktree); run them (Board run; it returns early when someone asks you something on Talk: answer, then run again); read a handoff only when you need its detail; promote or dismiss proposals (Talk press); end the cycle with Board cycle (success, continue or pivot). The next cycle starts fresh from this ledger.\n");
    out.push_str("- A sub-steward (a task of kind steward) plans its own subtree the same way. Keep 3–5 workers per planner: group bigger plans under sub-steward tasks.\n");
    out.push_str("- A worker does only its assigned task, inside its file scope, asks the steward or another worker on Talk when the task needs an answer it cannot find (one concrete question; keep working meanwhile), posts findings about files siblings work on (Talk finding), and finishes with its handoff in its task thread (Talk post handoff), pointing to its commits. Findings others should rely on go to the steward as a proposal (Talk post proposal); the steward decides.\n");
    if org.discovery() {
        let goal_max = mission.ext.charter.as_ref().map(|c| c.metric_goal != "min").unwrap_or(true);
        out.push_str("Discovery: open each line with Board open_line (prediction, budget, kill condition, cheapest experiment, prior confidence, niche tags). An idea is unverified until its cheapest experiment ran (Board record with proof and the posterior confidence). Kill a line when its kill condition is met (Board kill, with the reason): dead lines block near-duplicates. Brainstorm with Board brainstorm (blind, pooled, ranked) and test the best as competing hypotheses with Board investigate.\n");
        out.push_str(&format!(
            "Control arm (plain resampling): {} of runs · loop best {} vs control best {}\n",
            pct(org.arms.share),
            score(org.arms.loop_best(goal_max)),
            score(org.arms.control_best(goal_max))
        ));
        let lines: Vec<String> = mission
            .ext
            .lines
            .iter()
            .filter(|l| l.status == "active")
            .map(|l| {
                format!(
                    "- {}{} · predicts: {} · kill if: {} · budget {}{}",
                    l.name,
                    if l.verified { " (verified)" } else { " (unverified)" },
                    crate::tools::truncate_text(&l.prediction, 120),
                    crate::tools::truncate_text(&l.kill, 120),
                    l.budget,
                    l.score.map(|s| format!(" · measured {s}")).unwrap_or_default()
                )
            })
            .collect();
        if !lines.is_empty() {
            out.push_str("Open lines:\n");
            for l in lines {
                out.push_str(&l);
                out.push('\n');
            }
        }
        let open = mission.ext.lines.iter().filter(|l| l.status == "active").count();
        if open >= 2 {
            let mut rng = track::Rng::from_text(&format!("{}:{}", org.id, org.cycle));
            if let Some(next) = discovery::sample_parent(&mission.ext.lines, goal_max, &mut rng) {
                out.push_str(&format!("Line to extend next (sampled by measured score and how few lines already extend it): {next} · open_line parent={next}\n"));
            }
        }
    }
    out
}

/// The project root an organization belongs to (its directory is
/// `<root>/.meccha/org/<id>`).
pub fn project_root(org: &OrgState) -> Option<PathBuf> {
    Some(org.path().parent()?.parent()?.parent()?.to_path_buf())
}

/// What a blind agent may see of the mission: the goal and charter, not
/// the lines of work, hypotheses, best result or organization.
pub fn blind_view(mission: &mut Mission) {
    mission.ext.lines.clear();
    mission.ext.best.clear();
    mission.ext.org = None;
    mission.facts.clear();
    mission.ext.log.retain(|e| matches!(e.kind.as_str(), "steer" | "message"));
}

// ───────────────────────────── journal and views ─────────────────────────────

/// Rows for `/org` and the digest.
pub struct Summary {
    pub org: OrgState,
    pub tasks: Vec<board::Task>,
    pub entries: Vec<ledger::Entry>,
    pub pending: usize,
    pub graves: Vec<discovery::Grave>,
    pub lines: Vec<crate::mission::LineOfWork>,
    pub elites: BTreeMap<String, (String, f64)>,
    pub goal_max: bool,
    pub has_metric: bool,
    pub last_journal: Option<PathBuf>,
}

pub fn summary(mission: &Mission) -> Option<Summary> {
    let org = mission.ext.org.clone()?;
    let dir = org.path();
    let goal_max = mission.ext.charter.as_ref().map(|c| c.metric_goal != "min").unwrap_or(true);
    Some(Summary {
        tasks: board::load(&dir),
        entries: ledger::entries(&dir),
        pending: pending_proposals(&org.repo_or(&dir)).len(),
        graves: crate::daemon::read_jsonl(&dir.join(discovery::GRAVEYARD)),
        lines: mission.ext.lines.clone(),
        elites: discovery::elites(&mission.ext.lines, goal_max),
        goal_max,
        has_metric: mission.ext.charter.as_ref().is_some_and(|c| !c.metric.is_empty()),
        last_journal: last_journal(&dir),
        org,
    })
}

/// Organization lines for the daemon's digest (from records only).
pub fn digest_lines(mission: &Mission) -> Vec<String> {
    let Some(s) = summary(mission) else { return Vec::new() };
    let (open, ready, claimed, done, failed) = board::counts(&s.tasks);
    let mut out = vec![format!(
        "Organization ({}): cycle {} · board {done} done, {claimed} running, {open} open ({ready} ready), {failed} failed · ledger {} entries, {} proposals waiting",
        s.org.mode,
        s.org.cycle,
        s.entries.len(),
        s.pending
    )];
    if let Some(v) = s.org.verdicts.last() {
        out.push(format!("Last cycle c{}: {} — {}", v.cycle, v.verdict, crate::tools::truncate_text(&v.note, 160)));
    }
    let merged = s.tasks.iter().filter(|t| !t.merged.is_empty()).count();
    let refused = s.tasks.iter().filter(|t| t.note.starts_with("merge refused")).count();
    if merged + refused > 0 {
        out.push(format!("Merges: {merged} through the checks · {refused} refused"));
    }
    if s.org.discovery() {
        let active = s.lines.iter().filter(|l| l.status == "active").count();
        let verified = s.lines.iter().filter(|l| l.verified).count();
        out.push(format!("Lines: {active} open · {verified} verified · {} in the graveyard · {} niches with an elite", s.graves.len(), s.elites.len()));
        out.push(format!(
            "Control arm: {} of runs · loop best {} vs control best {}",
            pct(s.org.arms.share),
            score(s.org.arms.loop_best(s.goal_max)),
            score(s.org.arms.control_best(s.goal_max))
        ));
        if let Some(shift) = s.org.arms.shifts.last() {
            out.push(format!("Budget shift: {shift}"));
        }
        let scored: Vec<(String, Option<f64>)> = s.lines.iter().filter(|l| l.verified && l.score.is_some()).map(|l| (l.name.clone(), l.score)).collect();
        if !scored.is_empty() {
            let r = readout::from_scores(&scored, s.goal_max);
            let top: Vec<String> = r.ranking.iter().take(3).filter_map(|(name, _)| scored.iter().find(|(n, _)| n == name).map(|(n, v)| format!("{n} {}", score(*v)))).collect();
            out.push(format!("Best verified lines: {}", top.join(" · ")));
        }
    }
    if !s.org.progress.is_empty() {
        out.push(s.org.progress.clone());
    }
    if !s.org.compute.is_empty() {
        out.push(s.org.compute.line());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_outside_a_scope_are_refused_with_the_scope_named() {
        let state = crate::tools::AppState::default();
        let root = PathBuf::from("/repo/wt");
        state.org.set_scope("w1", Scope { root: root.clone(), globs: vec!["src/parser/".into(), "tests/*.rs".into()], owner: "parser-specialist".into() });
        assert!(check_write(&state, "w1", &root.join("src/parser/lex.rs")).is_none());
        assert!(check_write(&state, "w1", &root.join("src/parser/deep/x.rs")).is_none());
        assert!(check_write(&state, "w1", &root.join("tests/parse.rs")).is_none());
        let refused = check_write(&state, "w1", &root.join("src/render.rs")).expect("refused");
        assert!(refused.contains("src/render.rs") && refused.contains("parser-specialist") && refused.contains("src/parser/"), "{refused}");
        assert!(check_write(&state, "w1", Path::new("/elsewhere/a.rs")).unwrap().contains("outside"));
        // Another agent, or one without a scope, is not limited.
        assert!(check_write(&state, "w2", &root.join("src/render.rs")).is_none());
        // A bare directory name covers what is under it.
        state.org.set_scope("w3", Scope { root: root.clone(), globs: vec!["docs".into()], owner: "docs".into() });
        assert!(check_write(&state, "w3", &root.join("docs/a/b.md")).is_none());
        assert!(check_write(&state, "w3", &root.join("src/a.rs")).is_some());
    }

    #[test]
    fn an_ordinary_mission_never_starts_an_organization() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = Mission::new("fix the bug");
        assert!(ensure(&mut m, dir.path(), &OrgSettings::default()).is_none());
        m.ext.charter = Some(crate::mission::Charter { budget_minutes: Some(120), budget_source: "person".into(), ..Default::default() });
        assert!(ensure(&mut m, dir.path(), &OrgSettings::default()).is_none());
        assert!(m.ext.org.is_none() && !dir.path().join(".meccha").exists());
        // Nor does a long one, unless the person set from what length on.
        m.ext.charter.as_mut().unwrap().budget_minutes = Some(600);
        m.ext.charter.as_mut().unwrap().budget_source = "person".into();
        assert!(ensure(&mut m, dir.path(), &OrgSettings::default()).is_none());
        let long = OrgSettings { auto_organize_minutes: Some(480), ..Default::default() };
        assert!(ensure(&mut m, dir.path(), &long).unwrap().contains("organization"));
        assert_eq!(m.ext.org.as_ref().unwrap().mode, "organized");
        assert!(ensure(&mut m, dir.path(), &long).is_none(), "announced once");
        let mut d = Mission::new("find a faster sort");
        d.ext.charter = Some(crate::mission::Charter { mode: "discovery".into(), ..Default::default() });
        ensure(&mut d, dir.path(), &OrgSettings { auto_organize_minutes: Some(0), ..Default::default() });
        assert!(d.ext.org.as_ref().unwrap().discovery());
    }
}
