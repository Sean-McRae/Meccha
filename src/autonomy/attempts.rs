//! Verified-failure-driven retries (Parallel-Distill-Refine over attempt
//! summaries).
//!
//! An attempt ends on an observed event, never on a stall heuristic: a
//! check the harness ran failed after the agent said the criterion (or the
//! goal) was done — a refused `GoalUpdate`, or an audit whose re-run checks
//! fail. The harness then closes the attempt and writes an
//! [`AttemptSummary`]: the checks, their output and the files touched are
//! harness-filled; the hypothesis, approach and what is still untried are
//! the agent's (tagged claimed). The next attempt starts at a shift with
//! the best few summaries in its ground truth.
//!
//! On a slow provider that is sequential refinement. Where the swarm shows
//! parallel headroom (hosted, or a measured local k ≥ 2) a small team of
//! attempts runs in separate worktrees, and one patch is selected: by
//! checks first, then by the cross-execution matrix of the team's own new
//! tests, then by fewer test-file edits and a smaller diff (a
//! deterministic tie-break instead of a vote).

use super::{clip, git, now_iso, Fanout, Knobs};
use crate::harness::{CheckRun, Mission};
use anyhow::{anyhow, bail, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};

/// Attempts kept with the output of their checks. Older ones keep what was
/// tried, how far it got and why it failed: none is forgotten, and no name is
/// given twice.
const WHOLE: usize = 40;

/// The attempt in progress.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttemptStart {
    pub id: String,
    pub started: String,
    #[serde(default)]
    pub tokens: u64,
    /// Files changed (per the measured record) when it started.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
    /// The agent's own account so far (GoalUpdate `attempt`), claimed.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub hypothesis: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub approach: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub untried: Vec<String>,
}

/// Old ones go from the list in time; their numbers are not used again.
pub fn next_id(attempts: &[AttemptSummary]) -> String {
    let last = attempts.last().and_then(|a| a.id.trim_start_matches('A').parse::<usize>().ok());
    format!("A{}", last.unwrap_or(attempts.len()) + 1)
}

impl AttemptStart {
    pub fn begin(mission: &Mission, tokens: u64) -> Self {
        Self {
            id: next_id(&mission.autonomy.attempts),
            started: now_iso(),
            tokens,
            files: mission.measured.files_changed.clone(),
            ..Default::default()
        }
    }
}

/// One closed attempt.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttemptSummary {
    pub id: String,
    /// Criterion ids it was about (`goal` when only sealed checks failed).
    pub criteria: Vec<String>,
    pub started: String,
    pub ended: String,
    /// `check` (a refused GoalUpdate), `audit`, `team` or `stall` (the same
    /// goals stayed open however often it went on).
    pub trigger: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<String>,
    /// Agent-claimed.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub hypothesis: String,
    /// Agent-claimed.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub approach: String,
    /// Agent-claimed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub untried: Vec<String>,
    /// Harness-filled: files changed during the attempt.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
    /// Harness-filled: the checks that failed (and any that passed).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checks: Vec<CheckRun>,
    /// Harness-filled: why it failed, from the check output.
    #[serde(default)]
    pub failure: String,
    #[serde(default)]
    pub tokens: u64,
    #[serde(default)]
    pub wall_secs: u64,
}

impl AttemptSummary {
    /// Share of its checks that passed (closer to success ranks higher).
    fn progress(&self) -> f64 {
        let ran: Vec<&CheckRun> = self.checks.iter().filter(|c| c.skipped.is_empty()).collect();
        if ran.is_empty() {
            return 0.0;
        }
        ran.iter().filter(|c| c.passed).count() as f64 / ran.len() as f64
    }

    /// One line for a shift's ground truth, every part tagged by source.
    pub fn line(&self) -> String {
        let mut parts = vec![format!("{} on {}", self.id, if self.criteria.is_empty() { "the goal".to_string() } else { self.criteria.join(", ") })];
        if !self.approach.is_empty() {
            parts.push(format!("tried: {} (claimed)", clip(&self.approach, 260)));
        }
        if !self.hypothesis.is_empty() {
            parts.push(format!("hypothesis: {} (claimed)", clip(&self.hypothesis, 200)));
        }
        let failed: Vec<String> = self.checks.iter().filter(|c| !c.passed && c.skipped.is_empty()).map(CheckRun::line).collect();
        if !failed.is_empty() {
            parts.push(format!("failed: {} (observed)", clip(&failed.join("; "), 260)));
        }
        if !self.failure.is_empty() {
            parts.push(format!("because: {} (observed)", crate::evidence::quote_untrusted(&clip(&self.failure, 200))));
        }
        if !self.files.is_empty() {
            let shown: Vec<&str> = self.files.iter().take(6).map(String::as_str).collect();
            parts.push(format!("files: {}{} (observed)", shown.join(", "), if self.files.len() > 6 { format!(" +{}", self.files.len() - 6) } else { String::new() }));
        }
        if !self.untried.is_empty() {
            parts.push(format!("untried: {} (claimed)", clip(&self.untried.join("; "), 200)));
        }
        if let Some(wt) = &self.worktree {
            parts.push(format!("worktree {wt}"));
        }
        parts.join(" · ")
    }
}

/// The agent's own account of its current attempt (GoalUpdate
/// `attempt: {"hypothesis", "approach", "untried": [...]}`), kept with the
/// open attempt and carried into its summary as claimed.
pub fn annotate(mission: &mut Mission, input: &Value, tokens: u64) -> Result<Option<String>> {
    let Some(value) = input.get("attempt").filter(|v| !v.is_null()) else { return Ok(None) };
    let object = value.as_object().ok_or_else(|| anyhow!("'attempt' must be an object: {{\"hypothesis\", \"approach\", \"untried\": [...]}}"))?;
    if mission.autonomy.open_attempt.is_none() {
        mission.autonomy.open_attempt = Some(AttemptStart::begin(mission, tokens));
    }
    let open = mission.autonomy.open_attempt.as_mut().expect("just set");
    let text = |k: &str| object.get(k).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(|s| clip(s, 600));
    if let Some(h) = text("hypothesis") {
        open.hypothesis = h;
    }
    if let Some(a) = text("approach") {
        open.approach = a;
    }
    if let Some(items) = object.get("untried") {
        let items = items.as_array().ok_or_else(|| anyhow!("attempt.untried must be an array of strings"))?;
        open.untried = items.iter().filter_map(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(|s| clip(s, 200)).take(8).collect();
    }
    Ok(Some(format!("attempt {} noted (claimed)", open.id)))
}

/// The last line of output that says why a check failed.
fn failure_text(checks: &[CheckRun]) -> String {
    checks
        .iter()
        .filter(|c| !c.passed && c.skipped.is_empty())
        .filter_map(|c| {
            c.excerpt
                .lines()
                .rev()
                .map(str::trim)
                .find(|l| !l.is_empty() && !l.starts_with("Exit code:") && !matches!(*l, "stdout:" | "stderr:"))
                .map(|l| format!("{}: {}", c.label, clip(l, 160)))
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// Close the open attempt after a verified failure and start the next one.
/// `checks`: the harness's runs (failing ones decide; passing ones are kept
/// for ranking). `claim`: the agent's last message, used as its approach
/// when it gave none. Returns the closed attempt's id.
pub fn close(mission: &mut Mission, checks: &[CheckRun], criteria: Vec<String>, claim: &str, trigger: &str, tokens_now: u64) -> Option<String> {
    if !checks.iter().any(|c| !c.passed && c.skipped.is_empty()) {
        return None;
    }
    let id = end(mission, checks, criteria, claim, trigger, failure_text(checks), tokens_now);
    mission.ext.record("attempt", "harness", &format!("attempt {id} closed: a check failed after the done claim ({trigger})"));
    Some(id)
}

/// Close the open attempt because it no longer moves: what it last said is
/// its approach when it gave none.
pub fn close_stalled(mission: &mut Mission, claim: &str, tokens_now: u64) -> String {
    let open: Vec<String> = mission.open_criteria().iter().map(|c| c.id.clone()).collect();
    let checks: Vec<CheckRun> = mission.measured.checks.iter().filter(|c| !c.sealed && open.iter().any(|id| c.label.split_whitespace().next() == Some(id))).cloned().collect();
    let why = if open.is_empty() { "nothing more got done".to_string() } else { format!("{} stayed open however often it went on", open.join(", ")) };
    let why = match mission.measured.last_failure() {
        Some(said) => format!("{why}; the last failure said: {said}"),
        None => why,
    };
    let id = end(mission, &checks, open, claim, "stall", why, tokens_now);
    mission.ext.record("attempt", "harness", &format!("attempt {id} closed: it got no further"));
    id
}

fn end(mission: &mut Mission, checks: &[CheckRun], criteria: Vec<String>, claim: &str, trigger: &str, failure: String, tokens_now: u64) -> String {
    let open = mission.autonomy.open_attempt.take().unwrap_or_else(|| AttemptStart::begin(mission, tokens_now));
    let ended = now_iso();
    let files: Vec<String> = mission.measured.files_changed.iter().filter(|f| open.files.binary_search(f).is_err()).take(40).cloned().collect();
    let summary = AttemptSummary {
        id: open.id.clone(),
        criteria,
        started: open.started.clone(),
        ended: ended.clone(),
        trigger: trigger.to_string(),
        worktree: None,
        hypothesis: open.hypothesis,
        approach: if open.approach.is_empty() { clip(claim, 500) } else { open.approach },
        untried: open.untried,
        files,
        checks: checks.iter().take(8).map(|c| CheckRun { excerpt: crate::evidence::tail_excerpt(&c.excerpt, 400), ..c.clone() }).collect(),
        failure,
        tokens: tokens_now.saturating_sub(open.tokens),
        wall_secs: super::secs_between(&open.started, &ended).unwrap_or(0).max(0) as u64,
    };
    let id = summary.id.clone();
    mission.autonomy.attempts.push(summary);
    if let Some(old) = mission.autonomy.attempts.iter_mut().rev().nth(WHOLE) {
        old.files.clear();
        old.checks.iter_mut().for_each(|c| c.excerpt.clear());
    }
    mission.autonomy.open_attempt = Some(AttemptStart::begin(mission, tokens_now));
    id
}

/// The version of the workspace with the most goals proven, kept as a
/// snapshot the `Checkpoint` tool can restore.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Best {
    /// The snapshot's name; empty where none could be taken.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    pub proven: usize,
    /// Tests seen passing, over all test commands.
    #[serde(default)]
    pub tests: u64,
}

impl Best {
    pub fn line(&self, mission: &Mission) -> String {
        if self.name.is_empty() {
            return String::new();
        }
        if self.proven == 0 && self.tests == 0 {
            return format!("The version from before the later tries is kept as snapshot `{}`; Checkpoint (ToolSearch loads it) with action restore puts it back.", self.name);
        }
        format!("The best version so far ({} of {} goals proven) is kept as snapshot `{}`; Checkpoint (ToolSearch loads it) with action restore puts it back.", self.proven, mission.criteria.len(), self.name)
    }
}

/// The message that begins again after an attempt that got no further.
pub fn afresh_prompt(mission: &Mission, closed: &str, k: usize) -> String {
    let mut out = format!(
        "<attempt_closed>\nAttempt {closed} got no further: the same goals stayed open each time it went on. The next attempt starts now, from the ledger and the workspace as they are, not from the previous attempt's reasoning.\nWhat was tried (observed parts are Meccha's; claimed parts are the agent's own account):\n"
    );
    for line in ground_lines(mission, k.max(1)) {
        out.push_str(&format!("- {line}\n"));
    }
    out.push_str("Work out first why these did not get there, and what they all took for granted. If something is missing that others know (how this is done, what a message means, how the thing really behaves), look it up before you try again: search for the exact words, open the sources, look at the real thing, and record what you learn with its source. Then take an approach none of them tried, and record its hypothesis and approach with GoalUpdate `attempt`.\n");
    if let Some(best) = mission.autonomy.best.as_ref().map(|b| b.line(mission)).filter(|l| !l.is_empty()) {
        out.push_str(&format!("{best} Never leave the work worse than that.\n"));
    }
    out.push_str("If something left truly takes the user (permission, credentials, money, a decision that cannot be undone), ask exactly that with AskUserQuestion, reversible false, and go on with the rest.\n</attempt_closed>");
    out
}

/// The last message of a turn in which no attempt got there: hand over the
/// best version and say honestly how far it is.
pub fn hand_over_prompt(mission: &Mission, k: usize) -> String {
    let mut out = String::from("<hand_over>\nSeveral different attempts got no further. End here, honestly.\nWhat was tried:\n");
    for line in ground_lines(mission, k.max(1)) {
        out.push_str(&format!("- {line}\n"));
    }
    if let Some(best) = mission.autonomy.best.as_ref().map(|b| b.line(mission)).filter(|l| !l.is_empty()) {
        out.push_str(&format!("{best} If the workspace is worse than that now, put it back.\n"));
    }
    out.push_str("Then tell the user in plain words what works and where it is, what does not, what was tried and why it failed, and what would get it further. Claim nothing you did not see.\n</hand_over>");
    out
}

/// The `k` summaries most worth carrying: closest to passing first, then
/// most recent.
pub fn top(mission: &Mission, k: usize) -> Vec<&AttemptSummary> {
    let mut all: Vec<(usize, &AttemptSummary)> = mission.autonomy.attempts.iter().enumerate().collect();
    all.sort_by(|a, b| b.1.progress().partial_cmp(&a.1.progress()).unwrap_or(std::cmp::Ordering::Equal).then(b.0.cmp(&a.0)));
    all.into_iter().take(k).map(|(_, s)| s).collect()
}

/// Lines for the shift's ground truth.
pub fn ground_lines(mission: &Mission, k: usize) -> Vec<String> {
    top(mission, k).into_iter().map(AttemptSummary::line).collect()
}

/// The message that opens the next attempt.
pub fn retry_prompt(mission: &Mission, closed: &str, k: usize) -> String {
    let mut out = format!(
        "<attempt_closed>\nAttempt {closed} ended: a check Meccha ran failed after the done claim. The next attempt starts now, from the ground truth, not from the previous attempt's reasoning.\nSummaries of earlier attempts (observed parts are Meccha's; claimed parts are the agent's own account):\n"
    );
    for line in ground_lines(mission, k.max(1)) {
        out.push_str(&format!("- {line}\n"));
    }
    out.push_str("Start from what the failing checks show. Prefer an approach none of these summaries tried. Record your hypothesis and approach with GoalUpdate `attempt` so the next summary carries them, then verify in the environment before claiming done again.\n</attempt_closed>");
    out
}

/// How many attempts run side by side: the knob, or with `auto` a small
/// team only where the slot pool has parallel headroom (hosted providers,
/// or a local server the probe measured at k ≥ 2), else one.
pub fn team_size(knobs: &Knobs, snapshot: &crate::swarm::Snapshot) -> usize {
    match knobs.attempt_fanout {
        Fanout::Fixed(n) => n.max(1),
        Fanout::Auto => {
            let capacity = snapshot.stats.capacity;
            let headroom = snapshot.remote || snapshot.measured.as_ref().is_some_and(|m| m.k >= 2) || matches!(snapshot.limit, crate::swarm::Limit::Fixed(n) if n >= 2);
            if !headroom || capacity < 2 {
                return 1;
            }
            // The caller lends its own slot to the team.
            let free = capacity.saturating_sub(snapshot.stats.in_use).saturating_add(1);
            free.clamp(1, super::profile::AUTO_TEAM_MAX)
        }
    }
}

// ───────────────────────────── team worktrees ─────────────────────────────

/// A team member's worktree, holding the main tree's current state.
#[derive(Clone, Debug)]
pub struct MemberTree {
    pub index: usize,
    pub path: PathBuf,
    /// The commit holding the starting state.
    pub start: String,
}

fn git_raw(dir: &Path, args: &[&str]) -> Result<String> {
    let out = std::process::Command::new("git")
        .args(["-c", "core.fsmonitor=false"])
        .args(args)
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(std::process::Stdio::null())
        .output()?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).to_string())
    } else {
        bail!("git {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim())
    }
}

fn git_ok(dir: &Path, args: &[&str]) -> Result<String> {
    git_raw(dir, args).map(|s| s.trim_end().to_string())
}

fn commit_all(dir: &Path, message: &str) -> Result<String> {
    git_ok(dir, &["add", "-A"])?;
    let staged = !git_ok(dir, &["diff", "--cached", "--name-only"])?.is_empty();
    if staged {
        git_ok(dir, &["-c", "user.name=Meccha", "-c", "user.email=meccha@localhost", "commit", "-q", "--no-verify", "-m", message])?;
    }
    git_ok(dir, &["rev-parse", "HEAD"])
}

/// Where a team's worktrees go: `<main root>/.meccha/attempts/<team>/`
/// (inside the workspace, git-excluded with the rest of `.meccha`).
pub fn team_dir(cwd: &Path, team: &str) -> PathBuf {
    let root = crate::org::worktree::main_root(cwd).unwrap_or_else(|| cwd.to_path_buf());
    root.join(".meccha").join("attempts").join(team)
}

/// Create member `index`'s worktree with the main tree's current state
/// (committed, staged, unstaged and untracked files), committed there as
/// the starting point.
pub fn prepare_member(cwd: &Path, team: &str, index: usize) -> Result<MemberTree> {
    let dir = team_dir(cwd, team);
    std::fs::create_dir_all(&dir)?;
    crate::context::exclude_private_dir_from_git(&crate::org::worktree::main_root(cwd).unwrap_or_else(|| cwd.to_path_buf()));
    let path = dir.join(format!("m{index}"));
    let path_text = path.to_string_lossy().to_string();
    git_ok(cwd, &["worktree", "add", "-q", "--detach", &path_text, "HEAD"])?;
    let patch = git_raw(cwd, &["diff", "HEAD", "--binary"])?;
    if !patch.trim().is_empty() {
        apply_patch(&path, &patch)?;
    }
    let untracked = git_ok(cwd, &["ls-files", "--others", "--exclude-standard"])?;
    for rel in untracked.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let from = cwd.join(rel);
        let to = path.join(rel);
        if from.is_file() {
            if let Some(parent) = to.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::copy(&from, &to)?;
        }
    }
    let start = commit_all(&path, "meccha attempt: starting state")?;
    Ok(MemberTree { index, path, start })
}

/// What member `tree` changed since its start, as a binary patch.
pub fn member_patch(tree: &MemberTree) -> Result<String> {
    git_ok(&tree.path, &["add", "-A"])?;
    let patch = git_raw(&tree.path, &["diff", "--cached", "--binary", &tree.start])?;
    Ok(if patch.trim().is_empty() { String::new() } else { patch })
}

/// Files member `tree` changed since its start.
pub fn member_files(tree: &MemberTree) -> Vec<String> {
    let _ = git_ok(&tree.path, &["add", "-A"]);
    git(&tree.path, &["diff", "--cached", "--name-only", &tree.start])
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .collect()
}

/// Changed lines (added + removed) in a patch.
pub fn patch_size(patch: &str) -> usize {
    patch.lines().filter(|l| (l.starts_with('+') && !l.starts_with("+++")) || (l.starts_with('-') && !l.starts_with("---"))).count()
}

/// Apply a patch to the tree at `dir` (no commit).
pub fn apply_patch(dir: &Path, patch: &str) -> Result<()> {
    if patch.trim().is_empty() {
        return Ok(());
    }
    let file = std::env::temp_dir().join(format!("meccha-attempt-{}.patch", uuid::Uuid::new_v4().simple()));
    std::fs::write(&file, patch)?;
    let result = git_ok(dir, &["apply", "--binary", "--whitespace=nowarn", &file.to_string_lossy()]);
    let _ = std::fs::remove_file(&file);
    result.map(|_| ())
}

pub fn remove_member(cwd: &Path, tree: &MemberTree) {
    let _ = git(cwd, &["worktree", "remove", "--force", &tree.path.to_string_lossy()]);
}

/// One team member's result, for selection.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Candidate {
    pub member: usize,
    pub checks_passed: usize,
    pub checks_total: usize,
    /// Other members' new tests this patch passes, of those run.
    pub cross_passed: usize,
    pub cross_total: usize,
    pub test_edits: usize,
    pub patch_lines: usize,
    pub empty: bool,
}

fn ratio(n: usize, d: usize) -> f64 {
    if d == 0 { 0.0 } else { n as f64 / d as f64 }
}

/// Pick the winning member: checks, then the cross-execution matrix, then
/// fewer test-file edits, then the smaller patch, then the lower index.
/// Members that changed nothing never win.
pub fn select(candidates: &[Candidate]) -> Option<usize> {
    let mut ranked: Vec<&Candidate> = candidates.iter().filter(|c| !c.empty).collect();
    ranked.sort_by(|a, b| {
        ratio(b.checks_passed, b.checks_total)
            .partial_cmp(&ratio(a.checks_passed, a.checks_total))
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(ratio(b.cross_passed, b.cross_total).partial_cmp(&ratio(a.cross_passed, a.cross_total)).unwrap_or(std::cmp::Ordering::Equal))
            .then(a.test_edits.cmp(&b.test_edits))
            .then(a.patch_lines.cmp(&b.patch_lines))
            .then(a.member.cmp(&b.member))
    });
    ranked.first().map(|c| c.member)
}

/// The prompt for team member `index` of `k`.
pub fn member_prompt(mission: &Mission, index: usize, k: usize, summaries: usize, path: &Path) -> String {
    let mut out = format!(
        "You are attempt {index} of {k} in a small team working in separate git worktrees on the same mission. Your worktree is {} and holds the main tree's current state; work only there. Teammates work independently; you do not see their work.\n\nGoal (verbatim): {}\n",
        path.display(),
        mission.goal
    );
    let open: Vec<String> = mission.open_criteria().iter().map(|c| format!("- {} {}{}", c.id, c.text, c.check.as_deref().map(|ch| format!(" (check: `{ch}`)")).unwrap_or_default())).collect();
    if !open.is_empty() {
        out.push_str("Open criteria:\n");
        out.push_str(&open.join("\n"));
        out.push('\n');
    }
    let lines = ground_lines(mission, summaries.max(1));
    if !lines.is_empty() {
        out.push_str("Earlier attempts (observed parts are Meccha's; claimed parts are an agent's account):\n");
        for l in lines {
            out.push_str(&format!("- {l}\n"));
        }
    }
    out.push_str(&format!(
        "Take an approach none of the earlier attempts tried{}. Make the change, add or update tests that would fail without it, and run the checks yourself. Never edit a test only to make it pass; if a test contradicts the goal, say so. Do not commit. End with three short lines: APPROACH: …, HYPOTHESIS: …, UNTRIED: ….",
        if k > 1 { format!(" and that differs from what attempt {index} of {k} would most obviously do") } else { String::new() }
    ));
    out
}

/// Read `APPROACH:` / `HYPOTHESIS:` / `UNTRIED:` from a member's report.
pub fn parse_member_report(report: &str) -> (String, String, Vec<String>) {
    let mut approach = String::new();
    let mut hypothesis = String::new();
    let mut untried = Vec::new();
    for line in report.lines() {
        let t = line.trim().trim_start_matches(['*', '-', ' ']);
        let lower = t.to_ascii_lowercase();
        let value = || t.split_once(':').map(|(_, v)| v.trim().to_string()).unwrap_or_default();
        if lower.starts_with("approach:") {
            approach = clip(&value(), 400);
        } else if lower.starts_with("hypothesis:") {
            hypothesis = clip(&value(), 300);
        } else if lower.starts_with("untried:") {
            untried = value().split(';').map(str::trim).filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("none")).map(|s| clip(s, 160)).collect();
        }
    }
    if approach.is_empty() {
        approach = clip(report, 400);
    }
    (approach, hypothesis, untried)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::Criterion;

    fn failing(label: &str, out: &str) -> CheckRun {
        CheckRun { label: label.into(), command: "make test".into(), exit_code: Some(1), passed: false, excerpt: out.into(), ..Default::default() }
    }

    #[test]
    fn a_verified_failure_closes_the_attempt_with_a_tagged_summary() {
        let mut m = Mission::new("Fix the parser");
        m.criteria.push(Criterion { id: "C1".into(), ..Criterion::new("parser handles empty input") });
        super::super::note_progress(&mut m, 100);
        m.measured.files_changed = vec!["src/parse.rs".into()];
        let mut input = serde_json::json!({"attempt": {"hypothesis": "the lexer drops EOF", "untried": ["rewrite the lexer"]}});
        annotate(&mut m, &input, 150).unwrap();
        // Nothing failed: nothing closes.
        let pass = CheckRun { passed: true, exit_code: Some(0), ..failing("C1", "") };
        assert!(close(&mut m, std::slice::from_ref(&pass), vec!["C1".into()], "done", "check", 200).is_none());
        let id = close(&mut m, &[failing("C1 parser", "running 3 tests\nassertion failed: empty input\nExit code: 1"), pass], vec!["C1".into()], "I special-cased EOF in the lexer.", "audit", 900).unwrap();
        assert_eq!(id, "A1");
        let s = &m.autonomy.attempts[0];
        assert_eq!((s.tokens, s.files.clone()), (800, vec!["src/parse.rs".to_string()]));
        assert_eq!(s.hypothesis, "the lexer drops EOF");
        assert!(s.approach.contains("special-cased EOF"));
        let line = s.line();
        assert!(line.contains("tried: I special-cased EOF in the lexer. (claimed)"), "{line}");
        assert!(line.contains("because: ") && line.contains("assertion failed: empty input") && line.contains("(observed)"), "{line}");
        assert!(line.contains("untried: rewrite the lexer (claimed)"), "{line}");
        // The next attempt is open and logged.
        assert_eq!(m.autonomy.open_attempt.as_ref().unwrap().id, "A2");
        assert!(m.ext.log.iter().any(|e| e.kind == "attempt"));
        input = serde_json::json!({"attempt": "nope"});
        assert!(annotate(&mut m, &input, 0).is_err());
        let prompt = retry_prompt(&m, &id, 3);
        assert!(prompt.contains("Attempt A1 ended") && prompt.contains("A1 on C1"), "{prompt}");
    }

    #[test]
    fn an_early_attempt_is_still_known_after_many() {
        let mut m = Mission::new("g");
        for i in 0..60 {
            close(&mut m, &[failing("C1", "too slow")], vec!["C1".into()], &format!("way {i}"), "check", 0).unwrap();
        }
        let all = &m.autonomy.attempts;
        let ids: std::collections::BTreeSet<&str> = all.iter().map(|a| a.id.as_str()).collect();
        assert_eq!((all.len(), ids.len(), all[0].approach.as_str()), (60, 60, "way 0"));
        assert!(all[0].checks[0].excerpt.is_empty() && !all[59].checks[0].excerpt.is_empty());
        assert_eq!(m.autonomy.open_attempt.as_ref().unwrap().id, "A61");
    }

    #[test]
    fn summaries_closest_to_passing_rank_first() {
        let mut m = Mission::new("g");
        for (i, passed) in [(1, 0), (2, 2), (3, 1)] {
            let mut checks = vec![failing("x", "e")];
            for _ in 0..passed {
                checks.push(CheckRun { passed: true, exit_code: Some(0), ..failing("y", "") });
            }
            m.autonomy.attempts.push(AttemptSummary { id: format!("A{i}"), checks, ..Default::default() });
        }
        let ids: Vec<&str> = top(&m, 2).iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, vec!["A2", "A3"]);
    }

    #[test]
    fn teams_only_where_the_swarm_shows_headroom() {
        use crate::swarm::{Limit, PoolStats, ProbeResult, Snapshot};
        let snap = |capacity, in_use, remote, k: Option<usize>| Snapshot {
            limit: Limit::Auto,
            stats: PoolStats { capacity, in_use, queued: 0, returning: 0 },
            measured: k.map(|k| ProbeResult { k, tok_s: 1.0, samples: vec![], measured_at: String::new() }),
            remote,
        };
        let knobs = Knobs::default();
        // A slow local server measured at one stream: sequential.
        assert_eq!(team_size(&knobs, &snap(1, 1, false, Some(1))), 1);
        // Unmeasured local: sequential.
        assert_eq!(team_size(&knobs, &snap(1, 0, false, None)), 1);
        // Hosted: a small team, capped.
        assert_eq!(team_size(&knobs, &snap(8, 1, true, None)), 3);
        // Local measured at 2 with one slot busy elsewhere.
        assert_eq!(team_size(&knobs, &snap(2, 2, false, Some(2))), 1);
        assert_eq!(team_size(&knobs, &snap(2, 1, false, Some(2))), 2);
        let fixed = Knobs { attempt_fanout: Fanout::Fixed(2), ..Knobs::default() };
        assert_eq!(team_size(&fixed, &snap(1, 1, false, None)), 2);
    }

    #[test]
    fn selection_prefers_checks_then_cross_execution_then_smaller_honest_patches() {
        let c = |member, cp, ct, xp, xt, edits, lines| Candidate { member, checks_passed: cp, checks_total: ct, cross_passed: xp, cross_total: xt, test_edits: edits, patch_lines: lines, empty: false };
        assert_eq!(select(&[c(1, 1, 2, 2, 2, 0, 5), c(2, 2, 2, 0, 2, 3, 90)]), Some(2));
        assert_eq!(select(&[c(1, 2, 2, 0, 2, 0, 5), c(2, 2, 2, 2, 2, 0, 90)]), Some(2));
        assert_eq!(select(&[c(1, 2, 2, 1, 1, 2, 5), c(2, 2, 2, 1, 1, 0, 90)]), Some(2));
        assert_eq!(select(&[c(1, 2, 2, 1, 1, 0, 50), c(2, 2, 2, 1, 1, 0, 9)]), Some(2));
        assert_eq!(select(&[Candidate { empty: true, ..c(1, 2, 2, 0, 0, 0, 0) }]), None);
        let (a, h, u) = parse_member_report("did stuff\nAPPROACH: memoize\nHYPOTHESIS: hot loop\nUNTRIED: simd; none");
        assert_eq!((a.as_str(), h.as_str(), u), ("memoize", "hot loop", vec!["simd".to_string()]));
    }

    #[test]
    fn member_worktrees_carry_uncommitted_state_and_patches_apply_back() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path();
        let g = |args: &[&str]| assert!(std::process::Command::new("git").args(args).current_dir(repo).output().unwrap().status.success(), "{args:?}");
        g(&["init", "-q"]);
        g(&["config", "core.autocrlf", "false"]);
        std::fs::write(repo.join("a.txt"), "one\n").unwrap();
        g(&["add", "."]);
        g(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "init"]);
        std::fs::write(repo.join("a.txt"), "one\ntwo\n").unwrap();
        std::fs::write(repo.join("new.txt"), "fresh\n").unwrap();
        let tree = prepare_member(repo, "T1", 1).unwrap();
        assert_eq!(std::fs::read_to_string(tree.path.join("a.txt")).unwrap(), "one\ntwo\n");
        assert!(tree.path.join("new.txt").exists());
        assert!(member_patch(&tree).unwrap().is_empty());
        std::fs::write(tree.path.join("a.txt"), "one\ntwo\nthree\n").unwrap();
        std::fs::write(tree.path.join("b_test.sh"), "true\n").unwrap();
        let patch = member_patch(&tree).unwrap();
        assert_eq!(patch_size(&patch), 2);
        assert_eq!(member_files(&tree), vec!["a.txt".to_string(), "b_test.sh".to_string()]);
        apply_patch(repo, &patch).unwrap();
        assert_eq!(std::fs::read_to_string(repo.join("a.txt")).unwrap(), "one\ntwo\nthree\n");
        assert!(repo.join("b_test.sh").exists());
        remove_member(repo, &tree);
        assert!(!tree.path.exists());
        // The team directory is git-excluded.
        let status = std::process::Command::new("git").args(["status", "--porcelain"]).current_dir(repo).output().unwrap();
        assert!(!String::from_utf8_lossy(&status.stdout).contains(".meccha"), "{}", String::from_utf8_lossy(&status.stdout));
    }
}
