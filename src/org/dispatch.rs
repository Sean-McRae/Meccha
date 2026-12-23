//! Running the board: workers through the swarm's slot pool, handoffs,
//! merge gates, maintenance in idle slots, blind brainstorms and competing
//! hypotheses.
//!
//! Workers are ordinary subagents (they appear in the agent panel,
//! `/subagents` and the daemon's views like any other), started with a
//! fresh context, a claim on their task with a lease that is renewed while
//! they run, a handoff file to write, and, when they write, their own
//! worktree. How many generate at once is the swarm's business: the pool
//! is sized by its throughput probe (one or two on a slow local server,
//! the daemon's `maxAgents`), and a planner runs at most
//! `org.workersPerPlanner` of its own tasks at a time.

use super::{board, discovery, worktree, Assignment, OrgState, Scope};
use crate::context::AgentDef;
use crate::tools::ToolContext;
use anyhow::{bail, Result};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;

// ───────────────────────────── maintenance ─────────────────────────────

/// Maintenance roles every organization has (in addition to agent
/// definitions with `role: maintenance`). They never write project files:
/// what they find becomes proposals and handoffs for the steward.
pub fn maintenance_roles() -> Vec<AgentDef> {
    let role = |name: &str, description: &str, prompt: &str, tools: &[&str]| AgentDef {
        name: name.to_string(),
        description: description.to_string(),
        prompt: prompt.to_string(),
        tools: Some(tools.iter().map(|t| t.to_string()).collect()),
        disallowed_tools: vec!["Write".into(), "Edit".into(), "MultiEdit".into(), "NotebookEdit".into()],
        model: None,
        permission_mode: None,
        max_turns: Some(20),
        skills: Vec::new(),
        memory: true,
        scope: Vec::new(),
        role: "maintenance".to_string(),
        builtin: true,
    };
    vec![
        role(
            "memory-librarian",
            "Keeps the organization's memory small and true",
            "You are the organization's memory librarian. Review the project memory (MemorySearch), the org ledger and its waiting proposals. Find duplicates, contradictions, entries whose evidence no longer holds and notes that should merge. Change no project files. Propose each fix with Board propose (kind and text, with proof), and finish with Board handoff.",
            &["Read", "Glob", "Grep", "MemorySearch", "Memory", "Board"],
        ),
        role(
            "deduplicator",
            "Finds duplicated code and duplicated work",
            "You are the organization's deduplicator. Look for duplicated code introduced by the mission's merges (git log, git diff against the mission's start) and for board tasks that repeat each other. Change no files. Propose each finding with Board propose (with file paths as proof) and finish with Board handoff.",
            &["Read", "Glob", "Grep", "Bash", "Board"],
        ),
        role(
            "test-gardener",
            "Keeps the tests trustworthy",
            "You are the organization's test gardener. Run the project's tests (read-only commands), find flaky, slow, skipped or missing tests for what the mission changed. Change no files. Propose fixes as Board propose entries (with the command output as proof) and finish with Board handoff.",
            &["Read", "Glob", "Grep", "Bash", "Board"],
        ),
    ]
}

/// Free slots a maintenance role may use: none while anyone queues for a
/// slot, otherwise the pool's capacity minus what is busy (the planner has
/// lent its own slot to its workers) and the batch about to run.
pub fn idle_slots(capacity: usize, in_use: usize, queued: usize, batch: usize) -> usize {
    if queued > 0 {
        return 0;
    }
    capacity.saturating_sub(in_use + batch)
}

/// How many maintenance runs to add: only into idle slots, only when no
/// real task is ready and left out of the batch, at most one at a time.
pub fn maintenance_runs(idle: usize, ready_left: usize, enabled: bool, roles: usize) -> usize {
    if !enabled || ready_left > 0 || roles == 0 {
        0
    } else {
        idle.min(1)
    }
}

/// The role that ran longest ago and not yet in this cycle.
fn next_role(roles: &[AgentDef], org: &OrgState) -> Option<AgentDef> {
    roles
        .iter()
        .filter(|r| org.maintenance.get(&r.name).copied().unwrap_or(0) < org.cycle)
        .min_by_key(|r| org.maintenance.get(&r.name).copied().unwrap_or(0))
        .cloned()
}

// ───────────────────────────── workers ─────────────────────────────

fn worker_prompt(task: &board::Task, org: &OrgState, handoff: &Path, cwd: &Path, writes_in_worktree: bool, scope: &[String], goal: &str) -> String {
    let mut out = format!("You are a worker of an autonomous organization. Your task is {} on its board.\n\nMission goal (context, not your assignment): {goal}\n\nTask {}: {}\n", task.id, task.id, task.title);
    if !task.detail.is_empty() {
        out.push_str(&format!("{}\n", task.detail));
    }
    if task.kind == "steward" {
        out.push_str(&format!(
            "\nYou are a sub-steward: you own this subtree of the work. Plan it, do not code it: post its subtasks with Board post (they belong to {}), run them with Board run, read their handoffs as needed, and finish with Board handoff summarizing the subtree.\n",
            task.id
        ));
    }
    if task.kind == "control" {
        out.push_str("\nThis is the control arm: attempt the goal directly, the plain way, in one attempt. Do not look for or build on other lines of work.\n");
    }
    out.push_str(&format!("\nWorking directory: {}\n", cwd.display()));
    if writes_in_worktree {
        out.push_str(&format!(
            "It is your own git worktree on branch meccha/org/{}/{} (from the mission branch {}); no one else writes here. Commit your work. Before you finish, run `git rebase {}` and resolve any conflicts yourself. Meccha merges your branch only if the charter's checks pass in this worktree.\n",
            org.id, task.id, org.branch, org.branch
        ));
    } else if task.writes {
        out.push_str("You are the only writer while you run.\n");
    } else {
        out.push_str("This task is read-only: change no files.\n");
    }
    if !scope.is_empty() {
        out.push_str(&format!("Your file scope: {} (writes elsewhere are refused).\n", scope.join(", ")));
    }
    out.push_str(&format!(
        "\nFinish with Board action=handoff task={} with did, concerns, deviations (from the task as posted) and findings, citing evidence (tool call ids, commands, files). Meccha writes it to {}; the steward reads it only as needed, so put the detail there and keep your final reply to a short summary. Findings other agents should rely on: Board propose. Do not message other agents.",
        task.id,
        handoff.display()
    ));
    out
}

/// The handoff file's text.
pub fn handoff_text(task: &board::Task, by: &str, did: &str, concerns: &str, deviations: &str, findings: &str, evidence: &[String], written_by: &str) -> String {
    let section = |title: &str, body: &str| format!("## {title}\n{}\n\n", if body.trim().is_empty() { "None." } else { body.trim() });
    let mut out = format!("# Handoff {} · {}\n\nBy {by} · {} · {written_by}\n\n", task.id, task.title, crate::daemon::now_iso());
    out.push_str(&section("Did", did));
    out.push_str(&section("Concerns", concerns));
    out.push_str(&section("Deviations", deviations));
    out.push_str(&section("Findings", findings));
    if !evidence.is_empty() {
        out.push_str(&section("Evidence", &evidence.iter().map(|e| format!("- {e}")).collect::<Vec<_>>().join("\n")));
    }
    out
}

fn first_sentence(text: &str) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let cut = flat.find(". ").map(|i| &flat[..=i]).unwrap_or(&flat);
    crate::tools::truncate_text(cut.trim(), 160)
}

fn strip_agent_id(report: &str) -> String {
    match report.rfind("\n\n[agent_id:") {
        Some(at) => report[..at].to_string(),
        None => report.to_string(),
    }
}

fn update_org(ctx: &ToolContext, f: impl FnOnce(&mut OrgState)) {
    if let Some(org) = ctx.state.mission.lock().unwrap().as_mut().and_then(|m| m.ext.org.as_mut()) {
        f(org);
    }
}

fn mission_goal(ctx: &ToolContext) -> (String, Vec<String>, String, bool) {
    let guard = ctx.state.mission.lock().unwrap();
    let Some(m) = guard.as_ref() else { return (String::new(), Vec::new(), String::new(), true) };
    let charter = m.ext.charter.clone().unwrap_or_default();
    (m.goal.clone(), charter.oracles, charter.metric, charter.metric_goal != "min")
}

/// A runtime for a worker: the worktree as its working directory, the
/// maintenance roles among its agent definitions.
fn worker_ctx(ctx: &ToolContext, cwd: &Path) -> ToolContext {
    let mut wctx = ctx.clone();
    wctx.runtime = Arc::new(ctx.runtime.with_cwd(cwd.to_path_buf(), maintenance_roles()));
    wctx.cwd = cwd.to_path_buf();
    wctx
}

fn new_worker_id(ctx: &ToolContext, task: &str) -> String {
    let base: String = ctx.session_id.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect();
    let base = if base.len() > 60 { base[base.len() - 60..].to_string() } else { base };
    format!("{base}-org-{task}-{}", &uuid::Uuid::new_v4().simple().to_string()[..6])
}

/// Run one subagent with a forced id, a lease to renew and an assignment.
async fn run_assigned(ctx: &ToolContext, cwd: &Path, input: Value, id: &str, assignment: Assignment, scope: Option<Scope>, lease: Option<(PathBuf, String, u64)>) -> (String, bool) {
    ctx.state.org.assign(id, assignment);
    if let Some(scope) = scope {
        ctx.state.org.set_scope(id, scope);
    }
    let renewer = lease.map(|(dir, task, secs)| {
        let holder = id.to_string();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_secs((secs / 3).max(1))).await;
                if board::renew(&dir, &task, &holder, secs).is_err() {
                    break;
                }
            }
        })
    });
    let wctx = worker_ctx(ctx, cwd);
    let result = crate::agent::run_worker_boxed(&wctx, &input, Some(id.to_string())).await;
    if let Some(r) = renewer {
        r.abort();
    }
    ctx.state.org.unassign(id);
    match result {
        Ok((text, is_error)) => (strip_agent_id(&text), is_error),
        Err(err) => (format!("could not run: {err:#}"), true),
    }
}

/// What one task's run came to, for the steward.
pub struct Outcome {
    pub id: String,
    pub line: String,
}

/// Run one claimed-or-claimable task to its handoff and merge gate.
async fn run_task(ctx: &ToolContext, org: &OrgState, task: board::Task, settings: &super::OrgSettings, role: Option<AgentDef>) -> Outcome {
    let dir = org.path();
    let worker = new_worker_id(ctx, &task.id);
    if let Err(err) = board::claim(&dir, &task.id, &worker, settings.lease()) {
        return Outcome { id: task.id.clone(), line: format!("{} not started: {err:#}", task.id) };
    }
    let (goal, oracles, metric, goal_max) = mission_goal(ctx);
    let repo = PathBuf::from(&org.repo);
    let git_ok = !org.repo.is_empty() && !org.branch.is_empty();
    // One worktree per writing task; never two writers in one worktree.
    let mut cwd = ctx.cwd.clone();
    let mut in_worktree = false;
    if task.writes && git_ok {
        match worktree::create(&repo, &dir, &org.id, &task.id, &org.branch) {
            Ok((path, branch)) => {
                crate::daemon::janitor::register_worktree(&ctx.runtime.config_dir.join("daemon"), &repo, &path, Some(&org.id));
                let _ = board::update(&dir, &task.id, &worker, &[("worktree", path.to_string_lossy().to_string().into()), ("branch", branch.into())]);
                cwd = path;
                in_worktree = true;
            }
            Err(err) => {
                board::release(&dir, &task.id, &worker);
                let _ = board::update(&dir, &task.id, &worker, &[("status", "open".into()), ("note", format!("worktree could not be created: {err:#}").into())]);
                return Outcome { id: task.id.clone(), line: format!("{} not started: worktree could not be created: {err:#}", task.id) };
            }
        }
    }
    let def = role.clone().or_else(|| (!task.specialist.is_empty()).then(|| ctx.runtime.agents.get(&task.specialist).cloned()).flatten());
    let agent_type = def.as_ref().map(|d| d.name.clone()).unwrap_or_else(|| "general-purpose".to_string());
    let scope_globs: Vec<String> = if !task.scope.is_empty() { task.scope.clone() } else { def.as_ref().map(|d| d.scope.clone()).unwrap_or_default() };
    let handoffs = super::handoff_dir(&dir);
    let _ = std::fs::create_dir_all(&handoffs);
    let handoff = handoffs.join(if task.attempts > 0 { format!("{}-{}.md", task.id, task.attempts + 1) } else { format!("{}.md", task.id) });
    let mut input = json!({
        "description": format!("{} {}", task.id, task.title),
        "prompt": worker_prompt(&task, org, &handoff, &cwd, in_worktree, &scope_globs, &goal),
        "subagent_type": agent_type,
    });
    if let Some(turns) = settings.worker_max_turns {
        input["max_turns"] = json!(turns);
    }
    let scope = (!scope_globs.is_empty()).then(|| Scope { root: cwd.clone(), globs: scope_globs.clone(), owner: format!("{} ({agent_type})", task.id) });
    let assignment = Assignment { task: task.id.clone(), kind: task.kind.clone(), blind: task.kind == "control", handoff: handoff.clone() };
    let (report, failed) = run_assigned(ctx, &cwd, input, &worker, assignment, scope, Some((dir.clone(), task.id.clone(), settings.lease()))).await;
    // The handoff: the worker's own, or Meccha's from its final report.
    if !handoff.exists() {
        let text = handoff_text(&task, &worker, &report, "", "", "", &[], "written by Meccha from the worker's final report (the worker wrote no handoff)");
        let _ = std::fs::write(&handoff, text);
    }
    let summary = first_sentence(&report);
    let mut fields: Vec<(&str, Value)> = vec![("handoff", handoff.to_string_lossy().to_string().into()), ("summary", summary.clone().into()), ("holder", "".into())];
    let mut line;
    if failed {
        fields.push(("status", "failed".into()));
        fields.push(("note", format!("the worker ended with an error: {}", crate::tools::truncate_text(&report, 300)).into()));
        line = format!("{} failed · {}", task.id, crate::tools::truncate_text(&report, 200));
    } else if in_worktree {
        let (status, note, merged, l) = gate(ctx, org, &task, &cwd, &scope_globs, &oracles, &metric, goal_max).await;
        fields.push(("status", status.into()));
        fields.push(("note", note.into()));
        if !merged.is_empty() {
            fields.push(("merged", merged.into()));
            worktree::remove(&repo, &cwd);
        }
        line = l;
    } else {
        fields.push(("status", "done".into()));
        line = format!("{} done", task.id);
    }
    board::release(&dir, &task.id, &worker);
    let _ = board::update(&dir, &task.id, &worker, &fields);
    if org.discovery() && task.kind != "maintenance" {
        update_org(ctx, |o| if task.kind == "control" { o.arms.control_runs += 1 } else { o.arms.loop_runs += 1 });
    }
    if let Some(role) = &role {
        let name = role.name.clone();
        update_org(ctx, |o| {
            o.maintenance.insert(name, o.cycle);
        });
    }
    line.push_str(&format!(" · handoff {}", handoff.display()));
    if !summary.is_empty() {
        line.push_str(&format!(" · {summary}"));
    }
    Outcome { id: task.id, line }
}

/// The merge gate for a writer's worktree. Returns (status, note, merged
/// commit, line for the steward).
#[allow(clippy::too_many_arguments)]
async fn gate(ctx: &ToolContext, org: &OrgState, task: &board::Task, wt: &Path, scope: &[String], oracles: &[String], metric: &str, goal_max: bool) -> (String, String, String, String) {
    let repo = PathBuf::from(&org.repo);
    let base = org.branch.as_str();
    let changed = match worktree::commit_all(wt, base, &format!("{}: {}", task.id, task.title)) {
        Ok(changed) => changed,
        Err(err) => return ("failed".into(), format!("merge refused: could not commit the worktree: {err:#}"), String::new(), format!("{} failed · could not commit: {err:#}", task.id)),
    };
    if !changed {
        return ("done".into(), "no changes to merge".into(), String::new(), format!("{} done · no file changes", task.id));
    }
    let files = worktree::changed_files(wt, base).unwrap_or_default();
    let outside = worktree::outside_scope(&files, scope);
    if !outside.is_empty() {
        let note = format!("merge refused: files outside the task's scope ({}): {}", scope.join(", "), outside.join(", "));
        return ("failed".into(), note.clone(), String::new(), format!("{} failed · {note}", task.id));
    }
    if let Err(conflicts) = worktree::rebase(wt, base) {
        let note = format!("rebase onto {base} conflicts in {}; re-queued: the next worker resolves it in the same worktree", if conflicts.is_empty() { "some files".to_string() } else { conflicts.join(", ") });
        return ("open".into(), note.clone(), String::new(), format!("{} re-queued · {note}", task.id));
    }
    // The charter's oracles, run by Meccha in the worktree.
    for (i, oracle) in oracles.iter().enumerate() {
        let id = format!("oracle:{}:{}:{i}", task.id, uuid::Uuid::new_v4().simple());
        let obs = crate::harness::run_check_command(wt, oracle, crate::harness::check_timeout_secs(), &id).await;
        let run = crate::harness::CheckRun::from_observation(&format!("oracle {} for {}", i + 1, task.id), &obs, false);
        if let Some(m) = ctx.state.mission.lock().unwrap().as_mut() {
            m.measured.record_check(run.clone());
        }
        if !run.passed {
            let output = crate::tools::truncate_text(run.excerpt.trim(), 300);
            let note = format!(
                "merge refused: oracle `{oracle}` failed in the worktree (exit {}){}",
                obs.exit_code.map(|c| c.to_string()).unwrap_or_else(|| "?".into()),
                if output.is_empty() { String::new() } else { format!(": {output}") }
            );
            return ("failed".into(), note.clone(), String::new(), format!("{} failed · {note}", task.id));
        }
    }
    // Discovery: Meccha measures the metric itself, per arm.
    let mut measured = String::new();
    if org.discovery() && !metric.is_empty() {
        let id = format!("metric:{}:{}", task.id, uuid::Uuid::new_v4().simple());
        let obs = crate::harness::run_check_command(wt, metric, crate::harness::check_timeout_secs(), &id).await;
        if let Some(value) = (obs.exit_code == Some(0)).then(|| discovery::parse_metric(&obs.excerpt)).flatten() {
            measured = format!(" · metric {value}");
            let line_name = task.line.clone();
            let control = task.kind == "control";
            let base_share = ctx.runtime.loaded.settings.org.control_base();
            let samples = ctx.runtime.loaded.settings.org.arm_samples();
            let mut shift = None;
            if let Some(m) = ctx.state.mission.lock().unwrap().as_mut() {
                if !line_name.is_empty() && !control {
                    if let Some(l) = m.ext.lines.iter_mut().find(|l| l.name.eq_ignore_ascii_case(&line_name)) {
                        let better = l.score.map(|s| if goal_max { value > s } else { value < s }).unwrap_or(true);
                        if better {
                            l.score = Some(value);
                        }
                    }
                }
                if let Some(o) = m.ext.org.as_mut() {
                    if control { o.arms.control_scores.push(value) } else { o.arms.loop_scores.push(value) }
                    shift = o.arms.rebalance(goal_max, base_share, samples, o.cycle);
                }
                if let Some(s) = &shift {
                    m.ext.record("org", "harness", s);
                }
            }
            if let Some(s) = shift {
                measured.push_str(&format!(" · {s}"));
            }
        }
    }
    match worktree::merge(&repo, &format!("meccha/org/{}/{}", org.id, task.id), base) {
        Ok(head) => ("done".into(), format!("merged into {base} at {head}"), head.clone(), format!("{} done · checks passed · merged into {base} at {head}{measured}", task.id)),
        Err(err) => {
            let note = format!("merge refused: {err:#}; re-queued to rebase");
            ("open".into(), note.clone(), String::new(), format!("{} re-queued · {note}", task.id))
        }
    }
}

/// `Board action=run`: run the planner's ready tasks, round after round,
/// until none is ready (or `limit` tasks ran).
pub async fn run(ctx: &ToolContext, org: &OrgState, input: &Value) -> Result<String> {
    let settings = ctx.runtime.loaded.settings.org.clone();
    let dir = org.path();
    let parent = planner_task(ctx)?;
    let limit = input.get("limit").and_then(Value::as_u64).map(|n| n as usize).unwrap_or(usize::MAX);
    let reaped = board::reap_expired(&dir);
    let mut out: Vec<String> = Vec::new();
    if !reaped.is_empty() {
        out.push(format!("Re-queued after an expired lease: {}", reaped.join(", ")));
    }
    let mut roles: Vec<AgentDef> = maintenance_roles();
    roles.extend(ctx.runtime.agents.values().filter(|d| d.role == "maintenance").cloned());
    let mut ran = 0usize;
    for _round in 0..50 {
        if ran >= limit || stop_requested(ctx) {
            break;
        }
        let org_now = super::active(&ctx.state).unwrap_or_else(|| org.clone());
        let tasks = board::load(&dir);
        let mut ready = board::ready(&tasks, &parent);
        // Discovery: the control arm keeps its share of runs.
        if org_now.discovery() && parent.is_empty() && org_now.arms.control_due() && !mission_goal(ctx).2.is_empty() && !ready.is_empty() {
            let pending_control = tasks.iter().any(|t| t.kind == "control" && !t.is_finished());
            if !pending_control {
                let control = board::NewTask {
                    title: "Control arm: attempt the goal directly".into(),
                    detail: "Plain resampling: one direct attempt at the mission goal, without the loop's lines, hypotheses or ledger. Meccha measures it with the charter's metric and compares it with the loop.".into(),
                    kind: "control".into(),
                    writes: true,
                    ..Default::default()
                };
                if let Ok(mut posted) = board::post(&dir, vec![control], "", "harness", org_now.cycle) {
                    ready.insert(0, posted.remove(0));
                }
            }
        }
        let mut batch: Vec<board::Task> = Vec::new();
        let mut writer_in_place = false;
        for task in ready.iter() {
            if batch.len() >= settings.workers().min(limit - ran) {
                break;
            }
            // Outside git, writers take turns in the main checkout.
            if task.writes && (org_now.repo.is_empty() || org_now.branch.is_empty()) {
                if writer_in_place {
                    continue;
                }
                writer_in_place = true;
            }
            batch.push(task.clone());
        }
        let ready_left = ready.len() - batch.len();
        let stats = crate::swarm::pool().stats();
        let idle = idle_slots(stats.capacity, stats.in_use, stats.queued, batch.len());
        let mut maintenance: Option<AgentDef> = None;
        if parent.is_empty() && maintenance_runs(idle, ready_left, settings.maintenance_on(), roles.len()) > 0 {
            maintenance = next_role(&roles, &org_now);
        }
        if batch.is_empty() && maintenance.is_none() {
            break;
        }
        let real_work = !batch.is_empty();
        let mut runs = Vec::new();
        for task in batch {
            runs.push(run_task(ctx, &org_now, task, &settings, None));
        }
        let mut maintenance_task = None;
        if let Some(role) = maintenance.clone() {
            let new = board::NewTask {
                title: format!("Maintenance: {}", role.name),
                detail: role.description.clone(),
                kind: "maintenance".into(),
                specialist: role.name.clone(),
                ..Default::default()
            };
            if let Ok(mut posted) = board::post(&dir, vec![new], "", "harness", org_now.cycle) {
                maintenance_task = Some(posted.remove(0));
            }
        }
        if let (Some(task), Some(role)) = (maintenance_task, maintenance) {
            runs.push(run_task(ctx, &org_now, task, &settings, Some(role)));
        }
        ran += runs.len();
        let results = futures_util::future::join_all(runs).await;
        for r in results {
            out.push(r.line);
        }
        if !real_work {
            break;
        }
    }
    let _ = crate::tools::persist_state(ctx);
    let tasks = board::load(&dir);
    let (open, ready, claimed, done, failed) = board::counts(&tasks);
    if out.is_empty() {
        let stuck = board::stuck(&tasks);
        let why = if !stuck.is_empty() {
            format!("Nothing ready: {} wait on failed or cancelled tasks (retry or cancel them, or post replacements).", stuck.iter().map(|(t, d)| format!("{t} on {d}")).collect::<Vec<_>>().join(", "))
        } else if open > 0 {
            "Nothing ready: every open task waits on a dependency that is still running.".to_string()
        } else {
            "Nothing to run: the board has no open tasks. Post the next tasks, or end the cycle with Board cycle.".to_string()
        };
        return Ok(why);
    }
    out.push(format!("Board: {done} done · {claimed} running · {open} open ({ready} ready) · {failed} failed. Read a handoff file only when you need its detail. Next: post more tasks, promote proposals, or end the cycle with Board cycle."));
    Ok(out.join("\n"))
}

/// The mission was paused, stopped or tightened, or its budget is used up:
/// start nothing new.
fn stop_requested(ctx: &ToolContext) -> bool {
    let guard = ctx.state.mission.lock().unwrap();
    guard.as_ref().map(|m| !m.is_live() || m.status == "paused" || m.ext.tighten || crate::mission::over_budget(m)).unwrap_or(true)
}

/// The task the calling planner owns: "" for the root steward, its task id
/// for a sub-steward; workers that are not stewards may not plan.
pub fn planner_task(ctx: &ToolContext) -> Result<String> {
    if ctx.depth == 0 {
        return Ok(String::new());
    }
    match ctx.state.org.assignment(&ctx.session_id) {
        Some(a) if a.kind == "steward" => Ok(a.task),
        Some(a) => bail!("only the steward and sub-stewards plan; you are working on {} (finish it with Board handoff)", a.task),
        None => bail!("only the steward (the root agent) and sub-stewards plan the board"),
    }
}

// ───────────────────────────── brainstorm and hypotheses ─────────────────────────────

/// Run independent read-only subagents (`Explore`), one per prompt, blind
/// to each other and to the ledger's hypotheses; one after another when
/// the pool has one or two slots. Returns their replies in order.
async fn run_blind(ctx: &ToolContext, label: &str, prompts: Vec<String>, max_turns: u64) -> Vec<String> {
    let models: Vec<String> = {
        let m = &ctx.runtime.loaded.settings.missions.collective_models;
        if m.is_empty() { vec![String::new()] } else { m.clone() }
    };
    let total = prompts.len();
    let jobs: Vec<(String, Value)> = prompts
        .into_iter()
        .enumerate()
        .map(|(i, prompt)| {
            let id = new_worker_id(ctx, &format!("{label}{}", i + 1));
            let mut input = json!({
                "description": format!("{label} {} of {total}", i + 1),
                "prompt": prompt,
                "subagent_type": "Explore",
                "max_turns": max_turns,
            });
            let model = &models[i % models.len()];
            if !model.is_empty() {
                input["model"] = json!(model);
            }
            (id, input)
        })
        .collect();
    let cwd = ctx.cwd.clone();
    let blind = |task: String| Assignment { task, kind: "blind".into(), blind: true, handoff: PathBuf::new() };
    if crate::swarm::pool().stats().capacity <= 2 {
        let mut out = Vec::new();
        for (id, input) in jobs {
            out.push(run_assigned(ctx, &cwd, input, &id, blind(label.to_string()), None, None).await.0);
        }
        out
    } else {
        let runs = jobs.into_iter().map(|(id, input)| {
            let cwd = cwd.clone();
            async move { run_assigned(ctx, &cwd, input, &id, blind(label.to_string()), None, None).await.0 }
        });
        futures_util::future::join_all(runs).await
    }
}

/// `Board action=brainstorm`: blind generation, pooled (near-duplicates of
/// each other and of the graveyard dropped), ranked by a pairwise
/// tournament judged against the charter.
pub async fn brainstorm(ctx: &ToolContext, org: &OrgState, input: &Value) -> Result<String> {
    if ctx.depth != 0 {
        bail!("only the steward brainstorms");
    }
    let settings = ctx.runtime.loaded.settings.org.clone();
    let topic = input.get("topic").or_else(|| input.get("text")).and_then(Value::as_str).map(str::trim).unwrap_or("").to_string();
    if topic.is_empty() {
        bail!("brainstorm needs a 'topic': the question the ideas should answer");
    }
    let n = input.get("n").and_then(Value::as_u64).map(|n| n as usize).unwrap_or(settings.brainstorm()).clamp(2, 5);
    let (goal, _, metric, _) = mission_goal(ctx);
    let prompts: Vec<String> = (1..=n).map(|i| discovery::generator_prompt(&goal, &topic, &metric, i, n)).collect();
    let replies = run_blind(ctx, "Generator", prompts, 8).await;
    let mut ideas = Vec::new();
    for (i, reply) in replies.iter().enumerate() {
        ideas.extend(discovery::parse_ideas(reply, i + 1));
    }
    let graves = discovery::graveyard(&super::orgs_root(&ctx.cwd));
    let (kept, dropped) = discovery::pool(ideas, &graves, settings.threshold());
    if kept.is_empty() {
        let mut out = format!("Brainstorm on \"{topic}\": {n} blind generators gave no usable idea.");
        for d in dropped {
            out.push_str(&format!("\n- dropped: {d}"));
        }
        return Ok(out);
    }
    let pairs = discovery::pairs(kept.len(), settings.pairs());
    // Alternate which idea is shown first, against position bias.
    let prompts: Vec<String> = pairs
        .iter()
        .enumerate()
        .map(|(k, (a, b))| if k % 2 == 0 { discovery::judge_prompt(&goal, &metric, &kept[*a], &kept[*b]) } else { discovery::judge_prompt(&goal, &metric, &kept[*b], &kept[*a]) })
        .collect();
    let verdicts = if prompts.is_empty() { Vec::new() } else { run_blind(ctx, "Judge", prompts, 4).await };
    let results: Vec<(usize, usize, Option<bool>)> = pairs
        .iter()
        .enumerate()
        .map(|(k, (a, b))| {
            let first_won = verdicts.get(k).and_then(|v| discovery::parse_winner(v));
            (*a, *b, if k % 2 == 0 { first_won } else { first_won.map(|w| !w) })
        })
        .collect();
    let ranked = discovery::rank(kept.len(), &results);
    let mut report = format!("# Brainstorm · {}\n\nTopic: {topic}\nGenerators: {n} (blind) · ideas pooled: {} · judged pairs: {}\n\n", crate::daemon::now_iso(), kept.len(), pairs.len());
    let mut out = format!("Brainstorm on \"{topic}\": {n} blind generators, {} distinct ideas, {} pairwise judgements. Ranked:\n", kept.len(), pairs.len());
    for (rank, (idx, wins, games, score)) in ranked.iter().enumerate() {
        let idea = &kept[*idx];
        let niche = if idea.niche.is_empty() { String::new() } else { format!(" · niche {}", idea.niche.join(", ")) };
        let row = format!("{}. {} · test: {}{niche} · won {wins} of {games} ({:.2})", rank + 1, idea.text, if idea.test.is_empty() { "?" } else { &idea.test }, score);
        out.push_str(&row);
        out.push('\n');
        report.push_str(&row);
        report.push('\n');
    }
    for d in &dropped {
        out.push_str(&format!("- dropped: {d}\n"));
        report.push_str(&format!("- dropped: {d}\n"));
    }
    let bdir = org.path().join("brainstorms");
    let _ = std::fs::create_dir_all(&bdir);
    let path = bdir.join(format!("{}.md", chrono::Utc::now().format("%Y%m%dT%H%M%S")));
    let _ = std::fs::write(&path, report);
    out.push_str(&format!("Saved to {}. Next: test the leaders as competing hypotheses (Board investigate), then open lines for what survives (Board open_line).", path.display()));
    Ok(out)
}

/// `Board action=investigate`: one read-only investigator per hypothesis,
/// each looking for evidence for and against its own.
pub async fn investigate(ctx: &ToolContext, org: &OrgState, input: &Value) -> Result<String> {
    if ctx.depth != 0 && super::dispatch::planner_task(ctx).is_err() {
        bail!("only the steward and sub-stewards start investigations");
    }
    let hypotheses: Vec<String> = crate::memory::registers::list_of(input, "hypotheses").into_iter().map(|h| h.trim().to_string()).filter(|h| !h.is_empty()).collect();
    if hypotheses.len() < 2 {
        bail!("investigate needs at least two competing 'hypotheses'");
    }
    if hypotheses.len() > 5 {
        bail!("at most 5 hypotheses at once (one investigator each)");
    }
    let (goal, _, _, _) = mission_goal(ctx);
    let others = hypotheses.len() - 1;
    let prompts = hypotheses.iter().map(|h| discovery::investigator_prompt(&goal, h, others)).collect();
    let replies = run_blind(ctx, "Investigator", prompts, 16).await;
    let hdir = super::handoff_dir(&org.path());
    let _ = std::fs::create_dir_all(&hdir);
    let stamp = chrono::Utc::now().format("%Y%m%dT%H%M%S");
    let mut out = String::from("Competing hypotheses, each investigated by its own read-only agent:\n");
    for (i, (h, reply)) in hypotheses.iter().zip(&replies).enumerate() {
        let path = hdir.join(format!("H{stamp}-{}.md", i + 1));
        let _ = std::fs::write(&path, format!("# Hypothesis {}\n\n{h}\n\n{reply}\n", i + 1));
        out.push_str(&format!("{}. {} → {} · {}\n", i + 1, crate::tools::truncate_text(h, 120), discovery::parse_verdict(reply), path.display()));
    }
    out.push_str("Read the files for the evidence. Open lines for supported hypotheses (Board open_line) and record refuted ones (Board propose kind rejected).");
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maintenance_runs_only_in_slots_that_would_idle() {
        // Two slots, one real task about to run, nothing else waiting: one
        // slot would idle, so one maintenance role may use it.
        assert_eq!(idle_slots(2, 0, 0, 1), 1);
        assert_eq!(maintenance_runs(idle_slots(2, 0, 0, 1), 0, true, 3), 1);
        // Real work left over (more ready tasks than the planner runs at
        // once) always comes first.
        assert_eq!(maintenance_runs(idle_slots(4, 0, 0, 1), 2, true, 3), 0);
        // Someone queues for a slot: nothing is idle.
        assert_eq!(idle_slots(4, 1, 1, 0), 0);
        // Every slot busy (other agents of the process, then the batch).
        assert_eq!(idle_slots(2, 1, 0, 1), 0);
        assert_eq!(maintenance_runs(0, 0, true, 3), 0);
        // Off, or no roles: never.
        assert_eq!(maintenance_runs(3, 0, false, 3), 0);
        assert_eq!(maintenance_runs(3, 0, true, 0), 0);
        // At most one at a time, however many slots idle.
        assert_eq!(maintenance_runs(5, 0, true, 3), 1);
        // Roles rotate: the one that ran longest ago, once per cycle.
        let roles = maintenance_roles();
        let mut org = OrgState { cycle: 3, ..Default::default() };
        org.maintenance.insert("memory-librarian".into(), 3);
        org.maintenance.insert("deduplicator".into(), 1);
        assert_eq!(next_role(&roles, &org).unwrap().name, "test-gardener");
        org.maintenance.insert("test-gardener".into(), 2);
        assert_eq!(next_role(&roles, &org).unwrap().name, "deduplicator");
        org.maintenance.insert("deduplicator".into(), 3);
        org.maintenance.insert("test-gardener".into(), 3);
        assert!(next_role(&roles, &org).is_none(), "each role at most once per cycle");
    }
}
