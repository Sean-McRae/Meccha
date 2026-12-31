//! The agent's side of `crate::autonomy`: what the root agent does between
//! requests and at the mission gate (rubrics, oracle validation, milestone
//! re-validation, pacing, the stronger audit, attempts and attempt teams,
//! calibration). Everything here runs only for the root agent of a live
//! mission; a turn without a mission never reaches it.

use super::*;
use std::sync::Mutex;
use std::time::Duration;
use crate::autonomy::{self as auto, attempts, audit, calibration, milestones, oracles, pacing, proof, rubric, Knobs};

type CalibrationCache = Mutex<std::collections::HashMap<(PathBuf, String), (Option<String>, Option<u64>)>>;

fn calibration_store() -> &'static CalibrationCache {
    static CACHE: std::sync::OnceLock<CalibrationCache> = std::sync::OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

/// The measured calibration line and median audit time per (config dir,
/// model), read once per process until a mission ends and adds a record.
fn calibration_cache(config_dir: &Path, model: &str) -> (Option<String>, Option<u64>) {
    let key = (config_dir.to_path_buf(), model.to_string());
    if let Some(hit) = calibration_store().lock().unwrap().get(&key) {
        return hit.clone();
    }
    let records = calibration::load(config_dir);
    let value = (calibration::summary(&records, model), calibration::audit_secs(&records, model));
    calibration_store().lock().unwrap().insert(key, value.clone());
    value
}

fn forget_calibration_cache(config_dir: &Path, model: &str) {
    calibration_store().lock().unwrap().remove(&(config_dir.to_path_buf(), model.to_string()));
}

pub(super) fn verdict_label(verdict: &harness::AuditVerdict) -> &'static str {
    match verdict {
        harness::AuditVerdict::Met => "met",
        harness::AuditVerdict::NotMet => "not_met",
        harness::AuditVerdict::Impossible(_) => "impossible",
        harness::AuditVerdict::Unknown => "unknown",
    }
}

/// Other approaches tried at once, one after the other, when the work stands
/// still. After that a run that ends by itself (`-p`) hands over; a mission
/// in a session goes on, with a growing pause before each further one (see
/// [`pause_after`]), as one in the daemon does.
pub(super) const FRESH_STARTS: usize = 2;
const FIRST_PAUSE: Duration = if cfg!(test) { Duration::from_millis(20) } else { Duration::from_secs(600) };

/// The pause before another approach when `more` were tried beyond
/// [`FRESH_STARTS`]: ten minutes, doubling up to about five hours, so that
/// standing still costs little however long it lasts.
fn pause_after(more: usize) -> Duration {
    FIRST_PAUSE * (1 << more.min(5))
}

/// The audits of one turn, judged by what they find: whether the gaps get
/// fewer, not how many audits there were.
#[derive(Debug, Default)]
pub(super) struct Audits {
    pub round: usize,
    /// Audits in a row that found no fewer gaps than one before them.
    pub still: usize,
    /// What the last one found, and the fewest any did.
    pub last: Option<usize>,
    fewest: Option<usize>,
}

impl Audits {
    /// Take in what an audit found; whether that is fewer than ever before.
    pub fn fewer(&mut self, gaps: usize) -> bool {
        self.last = Some(gaps);
        let fewer = self.fewest.is_some_and(|n| gaps < n);
        self.fewest = Some(self.fewest.map_or(gaps, |n| n.min(gaps)));
        self.still = if fewer { 0 } else { self.still + 1 };
        fewer
    }

    /// Another way begins: the next audit says whether it gets further.
    pub fn another_way(&mut self, rounds: usize) {
        self.still = rounds.saturating_sub(1);
    }
}

/// The first pause of a mission whose model gives no answer; each further
/// one in a row is twice as long, up to about half an hour.
const NO_ANSWER_PAUSE: Duration = if cfg!(test) { Duration::from_millis(20) } else { Duration::from_secs(30) };

/// Whether a request that failed for good may still go through later: a key
/// that is renewed, a model that is loaded again, a server that is mended.
/// One the server cannot read is the same the next time, and tries the
/// person has limited end where they said.
pub(super) fn may_pass(err: &anyhow::Error, limited: bool) -> bool {
    use crate::provider::{ProviderError, RetryClass};
    err.downcast_ref::<ProviderError>().is_some_and(|e| match (e, e.retry_class()) {
        (ProviderError::Http { status: 400 | 413 | 422, .. }, _) | (_, RetryClass::Overflow) => false,
        (_, RetryClass::Transient) => !limited,
        _ => true,
    })
}

/// The server read the request and will not have it: the same one is refused
/// again.
pub(super) fn is_refused(err: &anyhow::Error) -> bool {
    use crate::provider::ProviderError;
    matches!(err.downcast_ref::<ProviderError>(), Some(ProviderError::Http { status: 400 | 413 | 422, .. }))
}

/// The same failure this often in a row, with nothing new between, is
/// standing still even where the agent never stops by itself.
pub(super) const STANDING: u64 = 12;

impl Agent {
    pub(super) fn knobs(&self) -> Knobs {
        Knobs::for_runtime(&self.runtime, &self.model)
    }

    fn config_dir(&self) -> PathBuf {
        self.runtime.config_dir.clone()
    }

    /// Between requests (root agent, live mission): bookkeeping, the hidden
    /// rubric, oracle validation, milestone re-validation and a pending
    /// attempt shift.
    pub(super) async fn autonomy_tick(&mut self, tx: &Option<UnboundedSender<AgentEvent>>) {
        if self.depth != 0 {
            return;
        }
        let knobs = self.knobs();
        let (calibration_line, history_audit) = calibration_cache(&self.config_dir(), &self.model);
        let newly_met = {
            let mut guard = self.state.mission.lock().unwrap();
            let Some(m) = guard.as_mut().filter(|m| m.is_live() && !m.goal.trim().is_empty()) else { return };
            let before = m.autonomy.met_at.len();
            let tokens = m.ext.tokens_used;
            auto::note_progress(m, tokens);
            if knobs.calibration_line && m.autonomy.calibration_note.is_empty() {
                if let Some(line) = &calibration_line {
                    m.autonomy.calibration_note = line.clone();
                }
            }
            m.autonomy.carry = Some(knobs.attempt_summaries);
            m.autonomy.reserve_secs = if knobs.audit_reserve { pacing::compute_reserve(m, history_audit, knobs.audit_rounds) } else { 0 };
            m.autonomy.met_at.len() > before
        };
        if newly_met && knobs.revalidate_milestones {
            self.revalidate_milestones(tx).await;
        }
        // Once something is said to be done: before that there is nothing to
        // ground the rubric in, and the work would stand still for it.
        if knobs.rubrics && self.state.mission.lock().unwrap().as_ref().is_some_and(|m| !m.autonomy.met_at.is_empty()) {
            self.write_rubric_if_needed(tx).await;
        }
        self.validate_new_oracles(tx).await;
        if self.take_retry_pending() {
            self.attempt_shift(tx).await;
        }
        let _ = self.persist_harness_state();
    }

    fn take_retry_pending(&self) -> bool {
        let mut guard = self.state.mission.lock().unwrap();
        match guard.as_mut() {
            Some(m) if m.autonomy.retry_pending => {
                m.autonomy.retry_pending = false;
                true
            }
            _ => false,
        }
    }

    /// A new criterion became met: re-run the checks of met milestones and
    /// of criteria others depend on; a failing one is reopened.
    async fn revalidate_milestones(&self, tx: &Option<UnboundedSender<AgentEvent>>) {
        let targets = self.state.mission.lock().unwrap().as_ref().map(milestones::revalidation_targets).unwrap_or_default();
        if targets.is_empty() {
            return;
        }
        let cwd = self.runtime.cwd.clone();
        let timeout = harness::check_timeout_secs();
        let mut runs = Vec::new();
        for (i, (label, command)) in targets.iter().enumerate() {
            if self.may_check(command).await.is_err() {
                continue;
            }
            let obs = harness::run_check_command(&cwd, command, timeout, &format!("revalidate:{i}")).await;
            runs.push(harness::CheckRun::from_observation(label, &obs, false));
        }
        for run in &runs {
            self.note_check(run);
        }
        let mut reopened = Vec::new();
        if let Some(m) = self.state.mission.lock().unwrap().as_mut() {
            for run in runs {
                if milestones::reopen(m, &run) {
                    reopened.push(run.label.split_whitespace().next().unwrap_or("").to_string());
                }
                m.measured.record_check(run);
            }
        }
        if !reopened.is_empty() {
            self.emit_tx(tx, AgentEvent::Notice(format!("Milestone validation failed · reopened {} · its dependents wait until it passes again", reopened.join(", "))));
        }
    }

    /// Write the hidden rubric when the uncheckable criteria changed.
    async fn write_rubric_if_needed(&self, tx: &Option<UnboundedSender<AgentEvent>>) {
        let need = self.state.mission.lock().unwrap().as_ref().and_then(|m| rubric::needed(m).map(|(sig, crit)| {
            let prompt = rubric::prompt(m, &crit);
            (sig, crit, prompt)
        }));
        let Some((sig, criteria, prompt)) = need else { return };
        let input = json!({
            "description": "Audit rubric",
            "prompt": prompt,
            "subagent_type": "Explore",
            "judges": true,
            "max_turns": 16,
        });
        let (items, note) = match Box::pin(run_subagent_from_agent(self, &input)).await {
            Ok(text) => (rubric::parse(&text, &criteria), String::new()),
            Err(err) => (Vec::new(), format!("the rubric writer could not run: {err:#}")),
        };
        let stored = {
            let mut guard = self.state.mission.lock().unwrap();
            match guard.as_mut() {
                Some(m) => rubric::store(m, &self.session_dir, sig, &items, &note).is_ok(),
                None => false,
            }
        };
        if stored && !items.is_empty() {
            let ids: Vec<String> = criteria.iter().map(|(id, _)| id.clone()).collect();
            self.emit_tx(tx, AgentEvent::Notice(format!("Hidden rubric written for {} · {} item{} the auditor checks, sealed from agents", ids.join(", "), items.len(), if items.len() == 1 { "" } else { "s" })));
        }
    }

    /// Validate oracles named since the last tick by running them.
    async fn validate_new_oracles(&self, tx: &Option<UnboundedSender<AgentEvent>>) {
        let (pending, base) = match self.state.mission.lock().unwrap().as_ref() {
            Some(m) => (m.autonomy.oracles.iter().filter(|o| o.status == "unvalidated").cloned().collect::<Vec<_>>(), m.base_commit.clone()),
            None => return,
        };
        if pending.is_empty() {
            return;
        }
        let cwd = self.runtime.cwd.clone();
        let mut done = Vec::new();
        for mut o in pending {
            if let Err(why) = self.may_check(&o.command).await {
                o.status = "invalid".into();
                o.note = format!("not run: {why}");
            } else {
                oracles::validate(&cwd, &self.session_dir, &base, &mut o, harness::check_timeout_secs()).await;
            }
            done.push(o);
        }
        let summary: Vec<String> = done.iter().map(|o| format!("{} {}", o.id, o.status)).collect();
        if let Some(m) = self.state.mission.lock().unwrap().as_mut() {
            for o in done {
                if let Some(slot) = m.autonomy.oracles.iter_mut().find(|x| x.id == o.id && x.command == o.command) {
                    *slot = o;
                }
            }
        }
        self.emit_tx(tx, AgentEvent::Notice(format!("Oracles validated by running them · {}", summary.join(", "))));
    }

    /// Whether a mission that stands still goes on by itself: somebody can
    /// see it, stop it and write to it. In the daemon the turn ends, and the
    /// daemon does the pausing and the going on.
    pub(super) fn goes_on(&self) -> bool {
        self.interactive && !self.state.daemon.in_daemon()
    }

    /// The model gives no answer, for the time being. A mission somebody can
    /// stop pauses, says so, and tries again less and less often, or as soon
    /// as the person writes or changes the model; `true` when it goes on.
    pub(super) async fn outlast(&self, tx: &Option<UnboundedSender<AgentEvent>>, before: &mut usize, why: &str) -> bool {
        let live = self.state.mission.lock().unwrap().as_ref().is_some_and(|m| m.is_live());
        if !live || self.depth > 0 || !self.goes_on() || self.state.clock.work_left().is_some_and(|left| left.is_zero()) {
            return false;
        }
        let pause = NO_ANSWER_PAUSE * (1 << (*before).min(6));
        *before += 1;
        self.emit_tx(tx, AgentEvent::Notice(format!("{why} · the mission is kept and tries again in {} · write or change the /model to go on sooner, esc stops", crate::mission::short_duration(pause.as_secs() as i64))));
        let _ = self.persist_harness_state();
        self.wait_for_deadline(pause).await;
        true
    }

    /// The work stands still: close the attempt, keep the best version, and
    /// give the message that begins another one, or after [`FRESH_STARTS`]
    /// of them, where the run is to end by itself, the one that hands over.
    /// `None` once that was sent as well. Elsewhere it goes on after a pause,
    /// which a word from the person ends, until it is done, stopped, or a
    /// budget is used up.
    pub(super) async fn try_afresh(&self, tx: &Option<UnboundedSender<AgentEvent>>, final_text: &str) -> Option<String> {
        let k = self.knobs().attempt_summaries;
        self.state.calls.begin_again(&self.session_id);
        let (proven, tests, best, begun, next) = {
            let guard = self.state.mission.lock().unwrap();
            let a = &guard.as_ref()?.autonomy;
            (guard.as_ref()?.done_criteria(), guard.as_ref()?.measured.best_passed.values().sum::<u64>(), a.best.clone(), a.fresh_starts, format!("best-{}", attempts::next_id(&a.attempts)))
        };
        let further = best.as_ref().is_some_and(|b| proven > b.proven || tests > b.tests);
        let kept = if best.is_none() || further {
            let (session, cwd, name) = (self.session_dir.clone(), self.runtime.cwd.clone(), next);
            let taken = tokio::task::spawn_blocking(move || crate::code::checkpoint::save(&session, &cwd, &name).map(|_| name)).await;
            Some(attempts::Best { name: taken.ok().and_then(Result::ok).unwrap_or_default(), proven, tests })
        } else {
            best
        };
        let begun = if further { 0 } else { begun };
        let on = self.goes_on();
        let prompt = {
            let mut guard = self.state.mission.lock().unwrap();
            let m = guard.as_mut()?;
            m.autonomy.best = kept;
            m.autonomy.fresh_starts = begun + 1;
            m.measured.standing = 0;
            if begun > FRESH_STARTS && !on {
                return None;
            }
            let tokens = m.ext.tokens_used;
            let closed = attempts::close_stalled(m, final_text, tokens);
            if begun == FRESH_STARTS && !on {
                attempts::hand_over_prompt(m, k)
            } else {
                m.status = "active".into();
                m.autonomy.stalled = true;
                m.autonomy.retry_pending = true;
                attempts::afresh_prompt(m, &closed, k)
            }
        };
        if on && begun >= FRESH_STARTS {
            let pause = pause_after(begun - FRESH_STARTS);
            let secs = pause.as_secs();
            self.emit_tx(tx, AgentEvent::Notice(format!("{} approaches got no further · the best version is kept · trying another in {} · write to go on sooner, esc stops", begun + 1, crate::mission::short_duration(secs as i64))));
            let _ = self.persist_harness_state();
            self.wait_for_deadline(pause).await;
            return Some(prompt);
        }
        self.emit_tx(tx, AgentEvent::Notice(if begun == FRESH_STARTS { "Several attempts got no further · handing over the best version".to_string() } else { "No further this way · beginning again with another approach".to_string() }));
        let _ = self.persist_harness_state();
        Some(prompt)
    }

    /// What is still open, what was tried, and where the best version is.
    pub(super) fn stalled_note(&self, open: &[String]) -> String {
        let mut out = harness::finish_with_open_note(open);
        if let Some(m) = self.state.mission.lock().unwrap().as_ref() {
            if let Some(last) = m.autonomy.audits.last().filter(|a| !a.missing.is_empty()) {
                out.push_str(&format!("Not confirmed by an independent audit; the last one found missing:\n- {}\n", last.missing.join("\n- ")));
            }
            let tried = attempts::ground_lines(m, self.knobs().attempt_summaries);
            if !tried.is_empty() {
                out.push_str(&format!("What was tried:\n- {}\n", tried.join("\n- ")));
            }
            if let Some(best) = m.autonomy.best.as_ref().filter(|b| b.proven > m.done_criteria()) {
                out.push_str(&best.line(m));
                out.push('\n');
            }
        }
        out
    }

    /// A fresh shift for the next attempt (when the history is big enough
    /// for a fresh start to matter): the whole history becomes ground
    /// truth, with the attempt summaries in it.
    async fn attempt_shift(&mut self, tx: &Option<UnboundedSender<AgentEvent>>) {
        let history = estimate_tokens("", &self.messages);
        let floor = MILESTONE_SHIFT_MIN_TOKENS.max(self.window() / 20);
        if history < floor || self.messages.len() <= 2 {
            return;
        }
        self.emit_tx(tx, AgentEvent::Notice("Attempt closed · the next one starts as a fresh shift from ground truth".to_string()));
        self.emit_tx(tx, AgentEvent::Compacting);
        let outcome = self.compact_internal("attempt", tx, true).await;
        let summarized = outcome.as_deref().ok().and_then(compacted_count).unwrap_or(0);
        self.emit_tx(tx, AgentEvent::Compacted { summarized });
        if let Err(err) = outcome {
            self.emit_tx(tx, AgentEvent::Notice(format!("Shift warning: {err:#}")));
        }
    }

    /// Before a continuation goes in: a pending retry starts as a shift,
    /// and where the swarm has headroom a small team of attempts runs in
    /// worktrees first. Returns the message to send.
    pub(super) async fn before_continue(&mut self, tx: &Option<UnboundedSender<AgentEvent>>, feedback: String) -> String {
        if self.depth != 0 || !self.take_retry_pending() {
            return feedback;
        }
        let knobs = self.knobs();
        // Side by side only after a check failed: that is what tells the
        // members apart.
        let stalled = self.state.mission.lock().unwrap().as_mut().is_some_and(|m| std::mem::take(&mut m.autonomy.stalled));
        let k = if stalled { 1 } else { attempts::team_size(&knobs, &swarm::snapshot()) };
        let team = if k > 1 { self.run_attempt_team(tx, k, &knobs).await } else { None };
        self.attempt_shift(tx).await;
        match team {
            Some(result) => format!("{feedback}\n\n<attempt_team>\n{result}\n</attempt_team>"),
            None => feedback,
        }
    }

    /// `k` attempts side by side in worktrees holding the current state;
    /// the patch selected by checks, then the cross-execution matrix, then
    /// fewer test edits and a smaller diff, is applied to the workspace.
    /// None when no team could run (outside git, nothing to select).
    async fn run_attempt_team(&self, tx: &Option<UnboundedSender<AgentEvent>>, k: usize, knobs: &Knobs) -> Option<String> {
        let cwd = self.runtime.cwd.clone();
        crate::shift::git(&cwd, &["rev-parse", "--is-inside-work-tree"]).filter(|o| o == "true")?;
        let mission = self.state.mission.lock().unwrap().clone()?;
        let team = format!("{}-{}", mission.autonomy.attempts.len(), &uuid::Uuid::new_v4().simple().to_string()[..6]);
        let mut trees = Vec::new();
        for i in 1..=k {
            match attempts::prepare_member(&cwd, &team, i) {
                Ok(tree) => trees.push(tree),
                Err(err) => {
                    for t in &trees {
                        attempts::remove_member(&cwd, t);
                    }
                    self.emit_tx(tx, AgentEvent::Notice(format!("Attempt team not started: {err:#} · continuing with one attempt")));
                    return None;
                }
            }
        }
        self.emit_tx(tx, AgentEvent::Notice(format!("Verified failure · {k} attempts in parallel worktrees (the swarm has headroom)")));
        let ctx = self.tool_context();
        let inputs: Vec<(PathBuf, Value)> = trees
            .iter()
            .map(|t| {
                (
                    t.path.clone(),
                    json!({
                        "description": format!("Attempt {} of {k}", t.index),
                        "prompt": attempts::member_prompt(&mission, t.index, k, knobs.attempt_summaries, &t.path),
                        "subagent_type": "general-purpose",
                    }),
                )
            })
            .collect();
        let contexts: Vec<crate::tools::ToolContext> = inputs
            .iter()
            .map(|(path, _)| {
                let mut wctx = ctx.clone();
                wctx.runtime = Arc::new(ctx.runtime.with_cwd(path.clone(), Vec::new()));
                wctx.cwd = path.clone();
                wctx
            })
            .collect();
        let runs = join_all(contexts.iter().zip(&inputs).map(|(wctx, (_, input))| crate::agent::run_worker_boxed(wctx, input, None)));
        let reports = match &self.slot {
            Some(slot) => slot.lend(runs).await,
            None => runs.await,
        };
        // Evaluate every member in its own tree.
        let checks: Vec<(String, String, bool)> = {
            let mut v: Vec<(String, String, bool)> = mission.open_criteria().iter().filter_map(|c| c.check.clone().map(|cmd| (format!("{} {}", c.id, crate::tools::truncate_text(&c.text, 60)), cmd, false))).collect();
            for s in harness::load_sealed(&self.session_dir) {
                v.push((s.name, s.command, true));
            }
            v
        };
        let timeout = harness::check_timeout_secs();
        let mut candidates = Vec::new();
        let mut member_checks: Vec<Vec<harness::CheckRun>> = Vec::new();
        let mut member_tests: Vec<(PathBuf, Vec<String>)> = Vec::new();
        let mut patches = Vec::new();
        for t in &trees {
            let mut runs = Vec::new();
            for (i, (label, command, sealed)) in checks.iter().enumerate() {
                // The user's sealed checks are their own; the rest are the
                // agent's.
                if !sealed {
                    if let Err(why) = self.may_check(command).await {
                        runs.push(harness::CheckRun::skipped(label, command, &why));
                        continue;
                    }
                }
                let obs = harness::run_check_command(&t.path, command, timeout, &format!("team:{}:{i}", t.index)).await;
                runs.push(harness::CheckRun::from_observation(label, &obs, *sealed));
            }
            let files = attempts::member_files(t);
            let tests: Vec<String> = files.iter().filter(|f| crate::evidence::protected_kind(Path::new(f)) == Some("test")).cloned().collect();
            let patch = attempts::member_patch(t).unwrap_or_default();
            candidates.push(attempts::Candidate {
                member: t.index,
                checks_passed: runs.iter().filter(|r| r.passed).count(),
                checks_total: runs.len(),
                test_edits: tests.len(),
                patch_lines: attempts::patch_size(&patch),
                empty: patch.trim().is_empty(),
                ..Default::default()
            });
            member_checks.push(runs);
            member_tests.push((t.path.clone(), tests));
            patches.push(patch);
        }
        // Each member's new tests against every other member's patch.
        if let Some((_, command, _)) = checks.iter().find(|(_, _, sealed)| !sealed) {
            let matrix = proof::cross_matrix(&member_tests, command, timeout).await;
            for (i, row) in matrix.iter().enumerate() {
                candidates[i].cross_passed = row.iter().filter(|c| **c == Some(true)).count();
                candidates[i].cross_total = row.iter().filter(|c| c.is_some()).count();
            }
        }
        let winner = attempts::select(&candidates);
        let mut lines = Vec::new();
        let mut applied = None;
        if let Some(w) = winner {
            let at = trees.iter().position(|t| t.index == w).unwrap_or(0);
            match attempts::apply_patch(&cwd, &patches[at]) {
                Ok(()) => applied = Some(w),
                Err(err) => lines.push(format!("member {w}'s patch did not apply to the workspace: {err:#}")),
            }
        }
        // Every member's run becomes an attempt summary; the losers' carry
        // their failing checks.
        {
            let mut guard = self.state.mission.lock().unwrap();
            if let Some(m) = guard.as_mut() {
                for ((t, report), runs) in trees.iter().zip(&reports).zip(&member_checks) {
                    let text = match report {
                        Ok((text, _)) => text.clone(),
                        Err(err) => format!("could not run: {err:#}"),
                    };
                    let (approach, hypothesis, untried) = attempts::parse_member_report(&text);
                    let c = &candidates[trees.iter().position(|x| x.index == t.index).unwrap_or(0)];
                    lines.push(format!(
                        "member {} of {k}: checks {}/{} in its worktree{} · {} changed line{}{}",
                        t.index,
                        c.checks_passed,
                        c.checks_total,
                        if c.cross_total > 0 { format!(" · passes {}/{} of the others' new tests", c.cross_passed, c.cross_total) } else { String::new() },
                        c.patch_lines,
                        if c.patch_lines == 1 { "" } else { "s" },
                        if applied == Some(t.index) { " · SELECTED and applied to the workspace" } else { "" }
                    ));
                    if applied != Some(t.index) {
                        m.autonomy.attempts.push(attempts::AttemptSummary {
                            id: format!("A{}", m.autonomy.attempts.len() + 1),
                            criteria: m.open_criteria().iter().map(|c| c.id.clone()).collect(),
                            started: auto::now_iso(),
                            ended: auto::now_iso(),
                            trigger: "team".into(),
                            worktree: Some(t.path.display().to_string()),
                            hypothesis,
                            approach,
                            untried,
                            files: attempts::member_files(t),
                            checks: runs.clone(),
                            failure: runs.iter().filter(|r| !r.passed).map(|r| r.line()).collect::<Vec<_>>().join("; "),
                            tokens: 0,
                            wall_secs: 0,
                        });
                    }
                }
                m.ext.record("attempt", "harness", &format!("team of {k}: {}", match applied { Some(w) => format!("member {w} selected by checks"), None => "no patch selected".to_string() }));
            }
        }
        for t in &trees {
            attempts::remove_member(&cwd, t);
        }
        let _ = self.persist_harness_state();
        self.emit_tx(tx, AgentEvent::Notice(match applied {
            Some(w) => format!("Attempt team done · member {w}'s patch selected by checks and applied"),
            None => "Attempt team done · no patch selected · continuing with one attempt".to_string(),
        }));
        let mut out = format!("A team of {k} attempts ran in separate worktrees after the verified failure. Meccha evaluated each by running the checks in its tree{}.\n", if checks.iter().any(|c| c.2) { " (including the sealed ones)" } else { "" });
        for l in lines {
            out.push_str(&format!("- {l}\n"));
        }
        out.push_str(match applied {
            Some(_) => "The selected patch is now in your workspace (uncommitted). Re-run the checks yourself, record the evidence with GoalUpdate, and continue from there.",
            None => "No patch was applied; continue with your own attempt, using what the team's summaries show.",
        });
        Some(out)
    }

    /// The gate's wrap-up when the working budget is spent (or the user
    /// tightened): with a reserve kept, the audit still runs once so the
    /// report says what is actually verified.
    pub(super) async fn wrap_up(&self, tx: &Option<UnboundedSender<AgentEvent>>, final_text: &str, why: &str, audits: &mut Audits) -> MissionGateAction {
        let state = self.harness_state();
        let Some(mission) = state.mission.as_ref() else { return MissionGateAction::Finish };
        let reserve_left = mission.autonomy.reserve_secs > 0 && !crate::mission::over_budget(mission);
        let (report, inputs) = if reserve_left && audits.round == 0 {
            audits.round += 1;
            let mut inputs = self.gather_audit_inputs(tx).await;
            self.emit_tx(tx, AgentEvent::Notice("Wrapping up · the reserved time goes to the independent audit".to_string()));
            let started = Instant::now();
            let report = match self.audited(tx, final_text, &mut inputs, 0).await {
                Some((report, model)) => {
                    let (gaps, assertions, omitted) = audit::report_gaps(&report, &inputs);
                    let current = self.harness_state().mission.unwrap_or_else(|| mission.clone());
                    let auditor = verdict_label(&harness::parse_audit_verdict(&report));
                    let mut all_gaps = inputs.gaps(&current);
                    all_gaps.extend(gaps);
                    if auditor == "not_met" {
                        all_gaps.extend(audit::named_gaps(&report));
                    }
                    let verdict = if auditor == "met" && !all_gaps.is_empty() { "not_met" } else { auditor };
                    self.record_audit(1, started, &model, auditor, verdict, &all_gaps, assertions, omitted);
                    Some(report)
                }
                None => None,
            };
            (report, inputs)
        } else {
            (None, harness::AuditInputs::default())
        };
        let current = self.harness_state().mission.unwrap_or_else(|| mission.clone());
        let summary = harness::final_report(&current, why, report.as_deref(), &inputs);
        self.settle_mission("stopped", Some(summary.clone()));
        self.emit_tx(tx, AgentEvent::Notice(format!("Mission finished · {why}")));
        MissionGateAction::FinishWithNote(summary)
    }

    /// Fill the audit inputs this layer owns: differential proof of the
    /// passing checks, the valid oracles (as checks), the hidden rubric, the
    /// calibration line, the consensus challenge. Reopens met milestones
    /// whose checks now fail.
    pub(super) async fn extend_audit_inputs(&self, inputs: &mut harness::AuditInputs) {
        let knobs = self.knobs();
        let Some(mission) = self.state.mission.lock().unwrap().clone() else { return };
        let cwd = self.runtime.cwd.clone();
        let timeout = harness::check_timeout_secs();
        let base = Some(mission.base_commit.clone()).filter(|b| !b.is_empty() && b != "none");
        let oracle_runs = match &base {
            Some(base) if !mission.autonomy.oracles.is_empty() => oracles::audit_runs(&cwd, &self.session_dir, base, &mission.autonomy.oracles, timeout).await,
            _ if !mission.autonomy.oracles.is_empty() => oracles::audit_runs(&cwd, &self.session_dir, "", &mission.autonomy.oracles, timeout).await,
            _ => Vec::new(),
        };
        let mut proofs = Vec::new();
        if knobs.differential_proof {
            if let Some(base) = &base {
                for run in inputs.checks.iter().filter(|c| c.skipped.is_empty() && c.passed) {
                    let record = proof::prove(&cwd, &self.session_dir, base, &run.label, &run.command, true, timeout, &mission.autonomy.proofs).await;
                    proofs.push(record);
                }
            }
        }
        inputs.checks.extend(oracle_runs.clone());
        inputs.proofs = proofs.clone();
        self.write_rubric_if_needed(&None).await;
        inputs.rubric = rubric::load(&self.session_dir);
        inputs.challenge = knobs.challenge_consensus;
        inputs.calibration = if knobs.calibration_line { mission.autonomy.calibration_note.clone() } else { String::new() };
        if let Some(m) = self.state.mission.lock().unwrap().as_mut() {
            for p in proofs {
                proof::record(&mut m.autonomy.proofs, p);
            }
            for run in oracle_runs {
                m.measured.record_check(run);
            }
            // Stop-and-fix: a met milestone whose check fails now reopens.
            if milestones::has_dag(m) {
                for run in &inputs.checks {
                    milestones::reopen(m, run);
                }
            }
        }
        let _ = self.persist_harness_state();
    }

    /// Run one audit round: pre-registered expectations (one call without
    /// tools), then the auditor on the chosen model. Returns the report and
    /// the model used. The expectations go into `inputs.plan`: the caller
    /// holds the report to them.
    pub(super) async fn audited(&self, tx: &Option<UnboundedSender<AgentEvent>>, final_text: &str, inputs: &mut harness::AuditInputs, round: usize) -> Option<(String, String)> {
        let knobs = self.knobs();
        let model = audit::choose_model(&self.runtime.loaded.settings.autonomy.audit_models, &self.model, round);
        if knobs.preregister {
            let state = self.harness_state();
            let asked = audit::plan_prompt(&state, &inputs.rubric);
            let from = crate::evidence::sha256_hex(asked.as_bytes());
            // The same is asked of every audit, so that two can be compared.
            inputs.plan = state.mission.as_ref().filter(|m| m.autonomy.plan_for == from).map(|m| m.autonomy.plan.clone()).unwrap_or_default();
            let request = ChatRequest {
                model: model.clone().unwrap_or_else(|| self.model.clone()),
                system: audit::PLAN_SYSTEM.to_string(),
                messages: vec![Message::user_text(asked)],
                tools: vec![],
                max_tokens: self.runtime.max_tokens.min(2_000),
                temperature: None,
            };
            if !inputs.plan.is_empty() {
                // Written before.
            } else if let Ok(reply) = self.runtime.provider.complete(&request).await {
                let plan = audit::parse_plan(&reply.text());
                if let Some(m) = self.state.mission.lock().unwrap().as_mut() {
                    (m.autonomy.plan, m.autonomy.plan_for) = (plan.clone(), from);
                }
                inputs.plan = plan;
            }
        }
        let used = model.clone().unwrap_or_else(|| self.model.clone());
        if model.is_some() {
            self.emit_tx(tx, AgentEvent::Notice(format!("The audit runs on {used} (a configured audit model)")));
        }
        self.run_mission_audit(tx, final_text, inputs, model).await.map(|r| (r, used))
    }

    /// Keep the audit round in the ledger.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn record_audit(&self, round: usize, started: Instant, model: &str, auditor: &str, verdict: &str, gaps: &[String], assertions: Vec<audit::AuditAssertion>, omitted: Vec<String>) {
        if let Some(m) = self.state.mission.lock().unwrap().as_mut() {
            let claimed = m.criteria.iter().filter(|c| c.status == "done").map(|c| c.id.clone()).collect();
            // The words of the last one only: what an earlier one missed is
            // done, or it is in the last one too.
            for earlier in &mut m.autonomy.audits {
                earlier.missing.clear();
            }
            m.autonomy.audits.push(audit::AuditRecord {
                round,
                at: auto::now_iso(),
                secs: started.elapsed().as_secs(),
                model: model.to_string(),
                verdict: verdict.to_string(),
                auditor_verdict: auditor.to_string(),
                claimed,
                gaps: gaps.len(),
                missing: gaps.iter().map(|g| crate::autonomy::clip(g, 400)).collect(),
                assertions,
                omitted,
            });
            if m.autonomy.audits.len() > 30 {
                m.autonomy.audits.remove(0);
            }
        }
    }

    /// An audit that did not confirm completion, with failing checks the
    /// harness ran: close the attempt; the next one starts as a shift.
    /// Returns the retry message, or None when nothing failed observably.
    pub(super) fn close_attempt_after_audit(&self, inputs: &harness::AuditInputs, final_text: &str) -> Option<String> {
        let knobs = self.knobs();
        let mut guard = self.state.mission.lock().unwrap();
        let m = guard.as_mut()?;
        let failing: Vec<harness::CheckRun> = inputs.checks.iter().chain(&inputs.sealed).cloned().collect();
        let criteria: Vec<String> = failing
            .iter()
            .filter(|c| !c.passed && c.skipped.is_empty() && !c.sealed)
            .filter_map(|c| c.label.split_whitespace().next().map(str::to_string))
            .filter(|id| m.criteria.iter().any(|c| c.id == *id))
            .collect();
        let tokens = m.ext.tokens_used;
        let id = attempts::close(m, &failing, criteria, final_text, "audit", tokens)?;
        m.autonomy.retry_pending = true;
        Some(attempts::retry_prompt(m, &id, knobs.attempt_summaries))
    }

    /// A mission ended (done, impossible, stopped): the calibration history
    /// gets its record and the baseline worktree goes.
    pub(super) fn on_mission_settled(&self) {
        if self.depth != 0 {
            return;
        }
        let config_dir = self.config_dir();
        let recorded = {
            let mut guard = self.state.mission.lock().unwrap();
            guard.as_mut().and_then(|m| calibration::record(&config_dir, m, &self.model))
        };
        if recorded.is_some() {
            forget_calibration_cache(&config_dir, &self.model);
        }
        proof::remove_baseline(&self.runtime.cwd, &self.session_dir);
    }
}

/// A root agent for one offline bench run: `runtime` (its working directory
/// is the task's scratch checkout) and a session directory of its own, so
/// nothing is written to the user's session store.
pub fn bench_agent(runtime: Arc<Runtime>, session_dir: PathBuf) -> Agent {
    let session_id = format!("bench-{}", uuid::Uuid::new_v4().simple());
    let mut agent = Agent::build(
        runtime.clone(),
        runtime.permissions.clone(),
        Arc::new(AppState::default()),
        None,
        session_id,
        session_dir,
        Vec::new(),
        Arc::new(crate::ui::DenyPrompter),
        false,
        0,
        runtime.max_turns,
        runtime.system_prompt.clone(),
        runtime.model.clone(),
        None,
        Vec::new(),
    );
    agent.slot = Some(swarm::AgentSlot::new(swarm::pool().clone(), swarm::Notifier::default()));
    agent
}

impl Agent {
    /// The conversation as JSON lines (bench transcripts).
    pub fn transcript_jsonl(&self) -> String {
        let mut out = String::new();
        for m in &self.messages {
            if let Ok(line) = serde_json::to_string(m) {
                out.push_str(&line);
                out.push('\n');
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pauses_double_and_stay_within_a_working_day() {
        let pauses: Vec<u32> = (0..8).map(|n| (pause_after(n).as_millis() / FIRST_PAUSE.as_millis()) as u32).collect();
        assert_eq!(pauses, [1, 2, 4, 8, 16, 32, 32, 32]);
    }
}
