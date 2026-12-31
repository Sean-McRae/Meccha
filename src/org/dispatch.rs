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
use futures_util::future::BoxFuture;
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
            "You are the organization's memory librarian. Review the project memory (MemorySearch), the org ledger and its waiting proposals. Find duplicates, contradictions, entries whose evidence no longer holds and notes that should merge. Change no project files. Propose each fix to the steward with Talk post proposal={kind, text, proof}, and finish with Talk post handoff={did, findings}.",
            &["Read", "Glob", "Grep", "MemorySearch", "Memory", "Board", "Talk"],
        ),
        role(
            "deduplicator",
            "Finds duplicated code and duplicated work",
            "You are the organization's deduplicator. Look for duplicated code introduced by the mission's merges (git log, git diff against the mission's start) and for board tasks that repeat each other. Change no files. Propose each finding to the steward with Talk post proposal={kind, text, proof} (file paths as proof) and finish with Talk post handoff={did, findings}.",
            &["Read", "Glob", "Grep", "Bash", "Board", "Talk"],
        ),
        role(
            "test-gardener",
            "Keeps the tests trustworthy",
            "You are the organization's test gardener. Run the project's tests (read-only commands), find flaky, slow, skipped or missing tests for what the mission changed. Change no files. Propose fixes to the steward with Talk post proposal={kind, text, proof} (the command output as proof) and finish with Talk post handoff={did, findings}.",
            &["Read", "Glob", "Grep", "Bash", "Board", "Talk"],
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

#[allow(clippy::too_many_arguments)]
fn worker_prompt(task: &board::Task, org: &OrgState, handoff: &Path, cwd: &Path, writes_in_worktree: bool, scope: &[String], goal: &str, guidance: &[String], talk: Option<(&str, &str, crate::talk::ThreadId)>) -> String {
    let mut out = format!("You are a worker of an autonomous organization. Your task is {} on its board.\n\nMission goal (context, not your assignment): {goal}\n\nTask {}: {}\n", task.id, task.id, task.title);
    if !task.detail.is_empty() {
        out.push_str(&format!("{}\n", task.detail));
    }
    if task.kind == "contract" {
        out.push_str("\nThis is a contract task: commit only the shared interfaces other tasks will build on (types, signatures, stubs that compile, with doc comments saying what each must do), not their implementations. Later writers on these files start from your commit.\n");
    }
    if !task.findings.is_empty() {
        out.push_str("\nThe merge gate's reviewer found these in the previous attempt, and Meccha confirmed each one's evidence. Fix them, or say in your handoff (concerns) why one is wrong:\n");
        for f in &task.findings {
            out.push_str(&format!("- {f}\n"));
        }
    }
    for g in guidance {
        out.push_str(&format!("\n{g}\n"));
    }
    if task.kind == "steward" {
        out.push_str(&format!(
            "\nYou are a sub-steward: you own this subtree of the work. Plan it, do not code it: post its subtasks with Board post (they belong to {}), run them with Board run, read their handoffs as needed, answer your workers on Talk, and finish with your own handoff (Talk post handoff) summarizing the subtree.\n",
            task.id
        ));
    }
    if task.kind == "control" {
        out.push_str("\nThis is the control arm: attempt the goal directly, the plain way, in one attempt. Do not look for or build on other lines of work.\n");
    }
    out.push_str(&format!("\nWorking directory: {}\n", meccha_sys::path::shown(&cwd)));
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
    match talk {
        Some((me, steward, thread)) => out.push_str(&format!(
            "\nYou are @{me} on Talk; your task thread is t{thread}. If the task needs an answer you cannot find yourself (search first), ask @{steward} or the worker who owns it there with one concrete question (Talk post) and keep working on what it does not block; replies arrive in your inbox. Facts about files other workers touch go out as Talk finding (paths, proof). Finish with Talk post reply_to={thread} handoff={{did, concerns, deviations (from the task as posted), findings, proof (tool call ids, commands, files), commits}}. Meccha writes it to {} and closes the thread; point to your commits and files instead of pasting them, and keep your final reply to a short summary. Findings others should rely on: Talk post proposal={{kind, text, proof}} for @{steward} to promote.",
            meccha_sys::path::shown(&handoff)
        )),
        None => out.push_str(&format!(
            "\nFinish with a handoff in your final reply: did, concerns, deviations and findings, citing evidence. Meccha writes it to {}.",
            meccha_sys::path::shown(&handoff)
        )),
    }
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

fn mission_tokens(ctx: &ToolContext) -> u64 {
    ctx.state.mission.lock().unwrap().as_ref().map(|m| m.ext.tokens_used).unwrap_or(0)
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

/// The planner's identity on Talk (the steward, or a sub-steward's own).
fn talk_planner(ctx: &ToolContext) -> String {
    crate::talk::tool::me(ctx).map(|b| b.name).unwrap_or_else(|| crate::talk::STEWARD.to_string())
}

/// Join the worker's identity (`w-T12`, brought in by its planner, with
/// the task's scope) and open the task's thread. Returns the store, the
/// worker's name, the thread and the planner's name.
/// Whether the task's worker gets an identity and a task thread on Talk:
/// when its planner is on Talk, except the control arm (it runs blind).
fn on_talk(ctx: &ToolContext, task: &board::Task) -> bool {
    task.kind != "control" && crate::talk::tool::me(ctx).is_some()
}

fn open_task_thread(ctx: &ToolContext, task: &board::Task, def: &Option<AgentDef>, scope: &[String]) -> Option<(crate::talk::Store, String, crate::talk::ThreadId, String)> {
    let planner = crate::talk::tool::me(ctx)?;
    let store = planner.store.clone();
    let name = crate::talk::worker_name(&task.id);
    let mut ident = crate::talk::Identity::agent(&name, &task.title, &planner.name);
    ident.specialist = def.as_ref().map(|d| d.name.clone()).unwrap_or_default();
    ident.roles = vec!["worker".to_string()];
    ident.scope = scope.to_vec();
    ident.task = task.id.clone();
    store.join(ident).ok()?;
    let channel = format!("task:{}", task.id);
    let existing = crate::talk::task_thread(&store, &task.id);
    let thread = match existing {
        Some(t) => {
            let _ = store.post(crate::talk::Post { author: planner.name.clone(), text: format!("{} runs again (attempt {}).", task.id, task.attempts + 1), to: vec![name.clone()], reply_to: Some(t), ..Default::default() });
            t
        }
        None => {
            let detail = if task.detail.is_empty() { String::new() } else { format!("\n{}", crate::tools::truncate_text(&task.detail, 400)) };
            store
                .post(crate::talk::Post {
                    author: planner.name.clone(),
                    channel,
                    text: format!("{} {}{detail}", task.id, task.title),
                    to: vec![name.clone()],
                    title: Some(format!("{} {}", task.id, task.title)),
                    ..Default::default()
                })
                .ok()?
                .msg
                .thread
        }
    };
    // The brief is in the worker's prompt.
    let _ = store.ack_thread(&name, thread);
    Some((store, name, thread, planner.name))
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
    let def = role.clone().or_else(|| (!task.specialist.is_empty()).then(|| ctx.runtime.kinds().remove(&task.specialist)).flatten());
    let agent_type = def.as_ref().map(|d| d.name.clone()).unwrap_or_else(|| "general-purpose".to_string());
    let scope_globs: Vec<String> = if !task.scope.is_empty() { task.scope.clone() } else { def.as_ref().map(|d| d.scope.clone()).unwrap_or_default() };
    let handoffs = super::handoff_dir(&dir);
    let _ = std::fs::create_dir_all(&handoffs);
    let handoff = handoffs.join(if task.attempts > 0 { format!("{}-{}.md", task.id, task.attempts + 1) } else { format!("{}.md", task.id) });
    let guidance = guidance_for(ctx, org, &task, &scope_globs, settings);
    let mut input = json!({
        "description": format!("{} {}", task.id, task.title),
        "prompt": worker_prompt(&task, org, &handoff, &cwd, in_worktree, &scope_globs, &goal, &guidance, None),
        "subagent_type": agent_type,
    });
    if let Some(turns) = settings.worker_max_turns {
        input["max_turns"] = json!(turns);
    }
    // Work on a discovery line: the configured model the bandit expects to
    // improve the line most.
    let mut line_model = String::new();
    if !task.line.is_empty() && def.as_ref().and_then(|d| d.model.clone()).is_none() {
        let models = configured_models(ctx);
        if models.len() >= 2 {
            if let Some(m) = org.bandit.choose(&models) {
                input["model"] = json!(m);
                line_model = m;
            }
        }
    }
    let scope = (!scope_globs.is_empty()).then(|| Scope { root: cwd.clone(), globs: scope_globs.clone(), owner: format!("{} ({agent_type})", task.id) });
    let assignment = Assignment { task: task.id.clone(), kind: task.kind.clone(), blind: task.kind == "control", handoff: handoff.clone() };
    // The worker's identity and task thread on Talk (blind runs get none).
    let talk = if on_talk(ctx, &task) { open_task_thread(ctx, &task, &def, &scope_globs) } else { None };
    if let Some((store, name, thread, _)) = &talk {
        input["prompt"] = json!(worker_prompt(&task, org, &handoff, &cwd, in_worktree, &scope_globs, &goal, &guidance, Some((name, &talk_planner(ctx), *thread))));
        crate::talk::bind(&worker, store, name);
        let _ = store.claim(name, &worker, true);
    }
    let (report, failed) = run_assigned(ctx, &cwd, input, &worker, assignment, scope, Some((dir.clone(), task.id.clone(), settings.lease()))).await;
    let mut thread_note = String::new();
    if let Some((store, name, thread, planner)) = &talk {
        crate::talk::unbind(&worker);
        // The handoff is summarized in this run's result: acked for the
        // planner so its inbox does not repeat it.
        let handoffs: Vec<crate::talk::MsgId> = store.read(|f| {
            f.threads.get(thread).map(|t| t.messages.iter().filter_map(|m| f.messages.get(m)).filter(|m| m.author == *name && matches!(m.data, Some(crate::talk::Data::Handoff { .. }))).map(|m| m.id).collect()).unwrap_or_default()
        });
        for id in handoffs {
            let _ = store.ack(planner, id);
        }
        thread_note = format!(" · t{thread}");
    }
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
        let g = gate(ctx, org, &task, &cwd, &scope_globs, &oracles, &metric, goal_max, &line_model).await;
        fields.push(("findings", json!(g.findings)));
        if !g.advisory.is_empty() {
            let mut text = std::fs::read_to_string(&handoff).unwrap_or_default();
            text.push_str(&format!("## Review (advisory, from the merge gate's reviewer)\n{}\n\n", g.advisory.iter().map(|a| format!("- {a}")).collect::<Vec<_>>().join("\n")));
            let _ = std::fs::write(&handoff, text);
            super::findings::publish(ctx, &g.advisory.iter().map(|a| super::findings::Finding { by: "reviewer".into(), task: task.id.clone(), text: a.clone(), paths: scope_globs.clone(), evidence: Vec::new() }).collect::<Vec<_>>());
        }
        fields.push(("status", g.status.into()));
        fields.push(("note", g.note.into()));
        if !g.merged.is_empty() {
            fields.push(("merged", g.merged.into()));
            worktree::remove(&repo, &cwd);
        }
        line = g.line;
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
    line.push_str(&format!("{thread_note} · handoff {}", meccha_sys::path::shown(&handoff)));
    if !summary.is_empty() {
        line.push_str(&format!(" · {summary}"));
    }
    Outcome { id: task.id, line }
}

/// What a merge gate decided.
#[derive(Default)]
struct Gate {
    status: String,
    note: String,
    merged: String,
    line: String,
    /// Blocking review findings (the task is re-queued with them).
    findings: Vec<String>,
    advisory: Vec<String>,
}

fn gate_result(status: &str, note: String, line: String) -> Gate {
    Gate { status: status.into(), note, line, ..Default::default() }
}

/// The merge gate for a writer's worktree: commit, scope, rebase, the
/// charter's oracles, the metric (discovery), the reviewer, then a
/// fast-forward merge.
#[allow(clippy::too_many_arguments)]
async fn gate(ctx: &ToolContext, org: &OrgState, task: &board::Task, wt: &Path, scope: &[String], oracles: &[String], metric: &str, goal_max: bool, line_model: &str) -> Gate {
    let repo = PathBuf::from(&org.repo);
    let base = org.branch.as_str();
    let changed = match worktree::commit_all(wt, base, &format!("{}: {}", task.id, task.title)) {
        Ok(changed) => changed,
        Err(err) => return gate_result("failed", format!("merge refused: could not commit the worktree: {err:#}"), format!("{} failed · could not commit: {err:#}", task.id)),
    };
    if !changed {
        return gate_result("done", "no changes to merge".into(), format!("{} done · no file changes", task.id));
    }
    let files = worktree::changed_files(wt, base).unwrap_or_default();
    let outside = worktree::outside_scope(&files, scope);
    if !outside.is_empty() {
        let note = format!("merge refused: files outside the task's scope ({}): {}", scope.join(", "), outside.join(", "));
        return gate_result("failed", note.clone(), format!("{} failed · {note}", task.id));
    }
    if let Err(conflicts) = worktree::rebase(wt, base) {
        let note = format!("rebase onto {base} conflicts in {}; re-queued: the next worker resolves it in the same worktree", if conflicts.is_empty() { "some files".to_string() } else { conflicts.join(", ") });
        return gate_result("open", note.clone(), format!("{} re-queued · {note}", task.id));
    }
    // The charter's oracles, run by Meccha in the worktree.
    for (i, oracle) in oracles.iter().enumerate() {
        if let Err(why) = super::readout::safe_to_run(ctx, wt, oracle).await {
            let note = format!("merge refused: oracle `{oracle}` was not run: {why}");
            return gate_result("failed", note.clone(), format!("{} failed · {note}", task.id));
        }
        let id = format!("oracle:{}:{}:{i}", task.id, uuid::Uuid::new_v4().simple());
        let obs = crate::harness::run_check_command(wt, oracle, crate::harness::check_timeout_secs(), &id).await;
        let run = crate::harness::CheckRun::from_observation(&format!("oracle {} for {}", i + 1, task.id), &obs, false);
        if let Some(m) = ctx.state.mission.lock().unwrap().as_mut() {
            m.measured.record_check(run.clone());
        }
        if !run.passed {
            update_org(ctx, |o| o.gates.record(false));
            record_first_try(ctx, org, task, false, line_model);
            let output = crate::tools::truncate_text(run.excerpt.trim(), 300);
            let note = format!(
                "merge refused: oracle `{oracle}` failed in the worktree (exit {}){}",
                obs.exit_code.map(|c| c.to_string()).unwrap_or_else(|| "?".into()),
                if output.is_empty() { String::new() } else { format!(": {output}") }
            );
            return gate_result("failed", note.clone(), format!("{} failed · {note}", task.id));
        }
    }
    if !oracles.is_empty() {
        update_org(ctx, |o| o.gates.record(true));
    }
    // Discovery: Meccha measures the metric itself, per arm.
    let mut measured = String::new();
    if org.discovery() && !metric.is_empty() && super::readout::safe_to_run(ctx, wt, metric).await.is_ok() {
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
                let mut previous = None;
                if !line_name.is_empty() && !control {
                    if let Some(l) = m.ext.lines.iter_mut().find(|l| l.name.eq_ignore_ascii_case(&line_name)) {
                        previous = l.score;
                        let better = l.score.map(|s| if goal_max { value > s } else { value < s }).unwrap_or(true);
                        if better {
                            l.score = Some(value);
                        }
                    }
                }
                if let Some(o) = m.ext.org.as_mut() {
                    if control { o.arms.control_scores.push(value) } else { o.arms.loop_scores.push(value) }
                    shift = o.arms.rebalance(goal_max, base_share, samples, o.cycle);
                    if !line_model.is_empty() {
                        o.bandit.reward(line_model, discovery::improvement(previous, value, goal_max));
                    }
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
    // A clean-context reviewer: findings only, and only confirmed ones
    // block.
    let mut advisory = Vec::new();
    if ctx.runtime.loaded.settings.org.review_on() {
        let verdict = super::review::review(ctx, org, task, wt, &files).await;
        advisory = verdict.advisory;
        if !verdict.blocking.is_empty() {
            record_first_try(ctx, org, task, false, line_model);
            let note = format!("review: {} finding{} with evidence Meccha confirmed; re-queued in the same worktree", verdict.blocking.len(), if verdict.blocking.len() == 1 { "" } else { "s" });
            let line = format!("{} re-queued · {note}: {}", task.id, verdict.blocking.iter().map(|b| crate::tools::truncate_text(b, 160)).collect::<Vec<_>>().join("; "));
            return Gate { status: "open".into(), note, line, findings: verdict.blocking, advisory, ..Default::default() };
        }
    }
    match worktree::merge(&repo, &format!("meccha/org/{}/{}", org.id, task.id), base) {
        Ok(head) => {
            record_first_try(ctx, org, task, true, line_model);
            let review = if advisory.is_empty() { String::new() } else { format!(" · {} advisory review note{} in the handoff", advisory.len(), if advisory.len() == 1 { "" } else { "s" }) };
            Gate {
                status: "done".into(),
                note: format!("merged into {base} at {head}"),
                merged: head.clone(),
                line: format!("{} done · checks passed · merged into {base} at {head}{measured}{review}", task.id),
                advisory,
                ..Default::default()
            }
        }
        Err(err) => {
            let note = format!("merge refused: {err:#}; re-queued to rebase");
            Gate { status: "open".into(), note: note.clone(), line: format!("{} re-queued · {note}", task.id), advisory, ..Default::default() }
        }
    }
}

/// The worker's model passed or failed a merge gate (its first attempt
/// only counts toward first-try pass).
fn record_first_try(ctx: &ToolContext, org: &OrgState, task: &board::Task, passed: bool, model: &str) {
    let model = resolved_model(ctx, model);
    let kind = if passed { super::track::OutcomeKind::OraclePass } else { super::track::OutcomeKind::OracleFail };
    super::track::record(&ctx.cwd, super::track::Outcome::new(&model, super::track::role::WORKER, kind).task(&org.id, &task.id, task.attempts));
}

/// Lines a worker's prompt gains beyond its task: the validation
/// contract's assertions on its scope, the organization's live lessons on
/// it, and shared findings.
fn guidance_for(ctx: &ToolContext, org: &OrgState, task: &board::Task, scope: &[String], settings: &super::OrgSettings) -> Vec<String> {
    let dir = org.path();
    let mut out = Vec::new();
    if task.kind != "control" {
        let contract = super::review::for_scope(&dir, scope);
        if !contract.is_empty() {
            let rows: Vec<String> = contract.iter().map(|a| format!("- {} {}", a.id, a.text)).collect();
            out.push(format!("The mission's validation contract (what must hold when done; Meccha checks some of it with hidden commands, the merge gate's reviewer the rest):\n{}", rows.join("\n")));
        }
        let lessons = super::lessons::for_scope(&dir, org.cycle, settings.lesson_life(), scope);
        if !lessons.is_empty() {
            let rows: Vec<String> = lessons.iter().map(|l| format!("- {}", l.text)).collect();
            out.push(format!("Lessons from earlier cycles here (each drawn from at least two things that went wrong):\n{}", rows.join("\n")));
        }
    }
    // A worker on Talk gets them in its inbox at its first step (acked,
    // with the ones posted while it works); others get them here, except
    // the control arm, which runs blind to the loop.
    let shared = if on_talk(ctx, task) || task.kind == "control" { Vec::new() } else { super::findings::for_scope(ctx, scope) };
    if !shared.is_empty() {
        out.push(format!("Findings other agents shared about these files:\n{}", shared.iter().map(|f| format!("- {f}")).collect::<Vec<_>>().join("\n")));
    }
    out
}

/// `Board action=run`: run the planner's ready tasks, round after round,
/// until none is ready (or `limit` tasks ran).
pub fn run<'a>(ctx: &'a ToolContext, org: &'a OrgState, input: &'a Value) -> BoxFuture<'a, Result<String>> {
    Box::pin(run_unboxed(ctx, org, input))
}

async fn run_unboxed(ctx: &ToolContext, org: &OrgState, input: &Value) -> Result<String> {
    let settings = ctx.runtime.loaded.settings.org.clone();
    let dir = org.path();
    let parent = planner_task(ctx)?;
    let limit = input.get("limit").and_then(Value::as_u64).map(|n| n as usize).unwrap_or(usize::MAX);
    let reaped = board::reap_expired(&dir);
    let mut out: Vec<String> = Vec::new();
    if !reaped.is_empty() {
        out.push(format!("Re-queued after an expired lease: {}", reaped.join(", ")));
    }
    // What done means, written before the first plan runs.
    if let Some(line) = super::review::ensure_contract(ctx, org).await {
        out.push(line);
    }
    let mut roles: Vec<AgentDef> = maintenance_roles();
    roles.extend(ctx.runtime.agents.values().filter(|d| d.role == "maintenance").cloned());
    let files = if org.repo.is_empty() { Vec::new() } else { worktree::tracked_files(Path::new(&org.repo)) };
    let mut ran = 0usize;
    // Runs still going from an earlier Board run that returned early.
    let mut flight: Vec<Flight> = IN_FLIGHT.lock().unwrap_or_else(|p| p.into_inner()).get_or_insert_with(Default::default).remove(&org.id).unwrap_or_default();
    let mut addressed = false;
    // Tasks a reviewer sent back wait for the steward's next run.
    let mut held: Vec<String> = Vec::new();
    let mut waits_noted: Vec<String> = Vec::new();
    for _round in 0..50 {
        if ran >= limit || stop_requested(ctx) {
            break;
        }
        let org_now = super::active(&ctx.state).unwrap_or_else(|| org.clone());
        let tasks = board::load(&dir);
        let mut ready = board::ready(&tasks, &parent);
        ready.retain(|t| !held.contains(&t.id));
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
        // The width comes from the board: what can run together (writers
        // whose scopes overlap take turns), capped by the slots and the
        // planner's span of control.
        let stats = crate::swarm::pool().stats();
        let running: Vec<board::Task> = tasks.iter().filter(|t| t.status == "claimed").cloned().collect();
        // Runs still in flight count against the planner's span; against
        // the slots only while they hold one (a run waiting on Talk lends
        // its slot, so a peer it waits for can start). With nothing in
        // flight one run always starts (it queues for a slot if it must).
        let free_slots = stats.capacity.max(1).saturating_sub(stats.in_use + stats.queued).max(usize::from(flight.is_empty()));
        let span = settings.workers().max(1).saturating_sub(flight.len());
        let width = free_slots.min(span).min(limit - ran);
        let (candidates, waits) = board::runnable(&ready, &running, &files, usize::MAX);
        for (id, why) in waits {
            if !waits_noted.contains(&id) {
                out.push(format!("{id} waits: {why}"));
                waits_noted.push(id);
            }
        }
        let mut batch: Vec<board::Task> = Vec::new();
        let mut writer_in_place = false;
        for task in candidates.iter() {
            if batch.len() >= width {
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
        let idle = idle_slots(stats.capacity, stats.in_use, stats.queued, batch.len());
        let mut maintenance: Option<AgentDef> = None;
        if parent.is_empty() && maintenance_runs(idle, ready_left, settings.maintenance_on(), roles.len()) > 0 {
            maintenance = next_role(&roles, &org_now);
        }
        if batch.is_empty() && maintenance.is_none() && flight.is_empty() {
            break;
        }
        let real_work = !batch.is_empty();
        let had_flight = !flight.is_empty();
        let mut ran_now = batch.len();
        for task in batch {
            flight.push(spawn_task(ctx, &org_now, task, &settings, None));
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
            flight.push(spawn_task(ctx, &org_now, task, &settings, Some(role)));
            ran_now += 1;
        }
        ran += ran_now.min(limit.saturating_sub(ran));
        let workers = flight.len();
        let tokens_before = mission_tokens(ctx);
        let mut finished = Vec::new();
        let has_ready = || board::ready(&board::load(&dir), &parent).iter().any(|t| !held.contains(&t.id));
        // Look again for a freed slot only after starting something (a
        // round that could start nothing waits for a run to finish).
        let woke = wait_flight(ctx, &mut flight, &mut finished, &has_ready, ran_now > 0).await;
        let mut merges = 0u64;
        for r in finished {
            if r.line.contains(" · merged into ") {
                merges += 1;
            }
            if r.line.contains(" re-queued · review:") {
                held.push(r.id.clone());
            }
            out.push(r.line);
        }
        let spent = mission_tokens(ctx).saturating_sub(tokens_before);
        if real_work || had_flight {
            update_org(ctx, |o| o.compute.add(workers, spent, merges));
        }
        if woke == Woke::Addressed {
            addressed = true;
            break;
        }
        if !real_work && !had_flight {
            break;
        }
    }
    if !flight.is_empty() {
        let still: Vec<String> = flight.iter().map(|(id, _)| id.clone()).collect();
        IN_FLIGHT.lock().unwrap_or_else(|p| p.into_inner()).get_or_insert_with(Default::default).entry(org.id.clone()).or_default().extend(flight);
        let why = if addressed { "Returned early: someone addressed you on Talk (it is in your inbox at your next step). Answer it" } else { "Returned early" };
        out.push(format!(
            "{why}; {} still running ({}): they keep working, and their handoffs arrive in their task threads. Board run again collects them (and runs what becomes ready).",
            still.len(),
            still.join(", ")
        ));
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
    out.push(format!("Board: {done} done · {claimed} running · {open} open ({ready} ready) · {failed} failed. Read a handoff (Talk read thread=<t>) only when you need its detail. Next: post more tasks, promote proposals (Talk press), or end the cycle with Board cycle."));
    Ok(out.join("\n"))
}

/// One task's run, by task id.
type Flight = (String, tokio::task::JoinHandle<Outcome>);

/// Runs a `Board run` left going when it returned early, by organization.
static IN_FLIGHT: std::sync::Mutex<Option<std::collections::HashMap<String, Vec<Flight>>>> = std::sync::Mutex::new(None);

/// Start one task's run on its own task (it outlives an early return).
fn spawn_task(ctx: &ToolContext, org: &OrgState, task: board::Task, settings: &super::OrgSettings, role: Option<AgentDef>) -> Flight {
    let id = task.id.clone();
    let (ctx, org, settings) = (ctx.clone(), org.clone(), settings.clone());
    (id, tokio::spawn(async move { run_task(&ctx, &org, task, &settings, role).await }))
}

/// Is the steward addressed on Talk by something its run has not got
/// (an ask, a steer, an answer; not the handoffs and proposals this run
/// collects itself)?
fn steward_addressed(ctx: &ToolContext) -> bool {
    if ctx.depth != 0 {
        return false;
    }
    let Some(me) = crate::talk::tool::me(ctx) else { return false };
    let run = crate::talk::deliver::run_id(&ctx.session_id);
    me.store.deliverable(&me.name, &run).iter().any(|i| {
        !matches!(i.msg.data, Some(crate::talk::Data::Handoff { .. } | crate::talk::Data::Proposal { .. } | crate::talk::Data::Finding { .. } | crate::talk::Data::Failure { .. }))
            && (i.for_you() || matches!(i.msg.data, Some(crate::talk::Data::Steer | crate::talk::Data::Answer { .. })))
    })
}

/// Why `wait_flight` returned.
#[derive(Debug, PartialEq)]
enum Woke {
    /// Every run in flight finished.
    Done,
    /// The steward was addressed on Talk (the rest keep running).
    Addressed,
    /// A slot is free (a run waits on Talk) while ready tasks wait.
    Slot,
}

/// Wait for the runs in flight, collecting their outcomes, while starting
/// the identities messages wait on. A free slot with ready tasks waiting
/// ends the wait when `slot_wake` (the round started something) or once a
/// run finished during it, so a round that can start nothing never spins.
async fn wait_flight(ctx: &ToolContext, flight: &mut Vec<Flight>, out: &mut Vec<Outcome>, has_ready: &(dyn Fn() -> bool + Sync), slot_wake: bool) -> Woke {
    let store = crate::talk::tool::me(ctx).map(|b| b.store);
    let free = || {
        let stats = crate::swarm::pool().stats();
        stats.capacity.max(1).saturating_sub(stats.in_use + stats.queued)
    };
    let ended = |id: String, run: Result<Outcome, tokio::task::JoinError>| match run {
        Ok(outcome) => outcome,
        Err(err) => Outcome { line: format!("{id} ended abnormally: {err}"), id },
    };
    let mut progressed = false;
    // Runs just started take their slots before the first look for a free
    // one.
    const SETTLE: std::time::Duration = std::time::Duration::from_millis(150);
    let started = std::time::Instant::now();
    loop {
        let changes = store.as_ref().map(crate::talk::Changes::since_now);
        let mut i = 0;
        while i < flight.len() {
            if flight[i].1.is_finished() {
                let (id, handle) = flight.remove(i);
                out.push(ended(id, handle.await));
                progressed = true;
            } else {
                i += 1;
            }
        }
        if flight.is_empty() {
            return Woke::Done;
        }
        if steward_addressed(ctx) {
            return Woke::Addressed;
        }
        let unsettled = SETTLE.saturating_sub(started.elapsed());
        if unsettled.is_zero() && (slot_wake || progressed) && free() > 0 && has_ready() {
            return Woke::Slot;
        }
        if let Some(store) = &store {
            crate::talk::deliver::spawn_wanted(ctx, store);
        }
        // Until a run ends, Talk changes, or it is time to look at the
        // slots again.
        let look_again = if unsettled.is_zero() { std::time::Duration::from_secs(1) } else { unsettled };
        let changed = async {
            match changes {
                Some(changes) => changes.wait(look_again).await,
                None => tokio::time::sleep(look_again).await,
            }
        };
        let finished = tokio::select! {
            (run, at, _) = futures_util::future::select_all(flight.iter_mut().map(|(_, handle)| handle)) => Some((at, run)),
            _ = changed => None,
        };
        if let Some((at, run)) = finished {
            let (id, _) = flight.remove(at);
            out.push(ended(id, run));
            progressed = true;
        }
    }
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
        Some(a) => bail!("only the steward and sub-stewards plan; you are working on {} (finish it with your handoff in its task thread: Talk post handoff=…)", a.task),
        None => bail!("only the steward (the root agent) and sub-stewards plan the board"),
    }
}

// ───────────────────────────── brainstorm and hypotheses ─────────────────────────────

/// The models independent runs may use: `missions.collectiveModels`, or
/// the session's model ("") when none are configured.
pub fn configured_models(ctx: &ToolContext) -> Vec<String> {
    let m = &ctx.runtime.loaded.settings.missions.collective_models;
    if m.is_empty() { vec![String::new()] } else { m.clone() }
}

/// The model name a run used ("" is the session's).
pub fn resolved_model(ctx: &ToolContext, model: &str) -> String {
    if model.is_empty() { ctx.runtime.model.clone() } else { model.to_string() }
}

/// `n` models for `role`, drawn from the configured ones by track record
/// (Thompson sampling; with one configured model, always that one).
pub fn models_for(ctx: &ToolContext, role: &str, n: usize, exclude: &[String]) -> Vec<String> {
    let models = configured_models(ctx);
    if models.len() < 2 {
        return vec![models[0].clone(); n];
    }
    let outcomes = super::track::load(&ctx.cwd);
    let mut rng = super::track::Rng::fresh();
    let mut out = Vec::new();
    for _ in 0..n {
        let mut ex: Vec<String> = exclude.to_vec();
        ex.extend(out.last().cloned());
        out.push(super::track::pick_model(&outcomes, role, &models, &ex, &mut rng));
    }
    out
}

/// One model for a harness-offered role (reviewer, auditor, judge): the
/// configured consult model when there is one, else drawn by track record.
pub fn model_for_role(ctx: &ToolContext, role: &str, exclude: &[String]) -> String {
    if let Some(consult) = super::consult::model(&ctx.runtime, &ctx.runtime.model) {
        return consult;
    }
    models_for(ctx, role, 1, exclude).remove(0)
}

/// Whether fan-outs run one after another: the pool has one or two slots
/// (a slow shared server), so extra concurrent agents would only split
/// the same throughput.
pub fn sequential() -> bool {
    crate::swarm::pool().stats().capacity <= 2
}

/// Run independent read-only subagents (`Explore`), one per prompt, never
/// seeing each other; `blind` ones also never see the ledger's lines,
/// hypotheses or organization. `models[i % len]` runs prompt i ("" is the
/// session's model). One after another when the pool has one or two
/// slots. Returns their replies in order.
pub(crate) async fn run_many(ctx: &ToolContext, label: &str, prompts: Vec<String>, max_turns: u64, models: &[String], blind: bool) -> Vec<String> {
    let models: Vec<String> = if models.is_empty() { vec![String::new()] } else { models.to_vec() };
    let total = prompts.len();
    let jobs: Vec<(String, Value)> = prompts
        .into_iter()
        .enumerate()
        .map(|(i, prompt)| {
            let id = new_worker_id(ctx, &format!("{}{}", label.to_ascii_lowercase().replace(' ', "-"), i + 1));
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
    let assignment = |task: String| Assignment { task, kind: if blind { "blind".into() } else { "independent".into() }, blind, handoff: PathBuf::new() };
    if sequential() {
        let mut out = Vec::new();
        for (id, input) in jobs {
            out.push(run_assigned(ctx, &cwd, input, &id, assignment(label.to_string()), None, None).await.0);
        }
        out
    } else {
        let runs = jobs.into_iter().map(|(id, input)| {
            let cwd = cwd.clone();
            async move { run_assigned(ctx, &cwd, input, &id, assignment(label.to_string()), None, None).await.0 }
        });
        futures_util::future::join_all(runs).await
    }
}

/// [`run_many`] for blind runs (generators, investigators, distinguishers).
pub(crate) async fn run_blind(ctx: &ToolContext, label: &str, prompts: Vec<String>, max_turns: u64, models: &[String]) -> Vec<String> {
    run_many(ctx, label, prompts, max_turns, models, true).await
}

/// One read-only subagent in `cwd` (a reviewer in a worktree), with a
/// clean context: only `prompt`.
pub(crate) async fn run_one_in(ctx: &ToolContext, cwd: &Path, description: &str, prompt: String, max_turns: u64, model: &str) -> (String, bool) {
    let id = new_worker_id(ctx, description.to_ascii_lowercase().split_whitespace().next().unwrap_or("agent"));
    let mut input = json!({"description": description, "prompt": prompt, "subagent_type": "Explore", "max_turns": max_turns});
    if !model.is_empty() {
        input["model"] = json!(model);
    }
    let assignment = Assignment { task: description.to_string(), kind: "blind".into(), blind: true, handoff: PathBuf::new() };
    run_assigned(ctx, cwd, input, &id, assignment, None, None).await
}

/// `Board action=brainstorm`: blind generation, pooled (near-duplicates of
/// each other and of the graveyard dropped), ranked by a pairwise
/// tournament judged against the charter.
pub fn brainstorm<'a>(ctx: &'a ToolContext, org: &'a OrgState, input: &'a Value) -> BoxFuture<'a, Result<String>> {
    Box::pin(brainstorm_unboxed(ctx, org, input))
}

async fn brainstorm_unboxed(ctx: &ToolContext, org: &OrgState, input: &Value) -> Result<String> {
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
    let gen_models = models_for(ctx, super::track::role::GENERATOR, n, &[]);
    let prompts: Vec<String> = (1..=n).map(|i| discovery::generator_prompt(&goal, &topic, &metric, i, n)).collect();
    let replies = run_blind(ctx, "Generator", prompts, 8, &gen_models).await;
    let mut ideas = Vec::new();
    for (i, reply) in replies.iter().enumerate() {
        ideas.extend(discovery::parse_ideas(reply, i + 1));
    }
    // Recombination: one aggregation step over the pool proposes ideas
    // that keep what is right in several (same model, Self-MoA).
    let mut recombined = 0usize;
    if settings.recombine_on() && ideas.len() >= 2 {
        let task = format!("Mission goal: {goal}\nTopic: {topic}\nAnswer with up to 2 ideas, one line each: IDEA: <the idea> | TEST: <cheapest experiment> | NICHE: <tags>");
        let drafts: Vec<String> = replies.iter().filter(|r| !discovery::parse_ideas(r, 0).is_empty()).cloned().collect();
        let plan = super::aggregate::PopulationPlan { n: 1, k: drafts.len().clamp(2, 3), steps: 1 };
        let mut rng = super::track::Rng::from_text(&format!("{}{topic}{}", org.id, org.cycle));
        let model = gen_models.first().cloned().unwrap_or_default();
        if drafts.len() >= 2 {
            for answer in super::aggregate::refine(ctx, &task, drafts, plan, &model, &mut rng).await {
                let extra = discovery::parse_ideas(&answer, n + 1);
                recombined += extra.len();
                ideas.extend(extra);
            }
        }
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
    // Ratings persist across brainstorms: register the ideas, then judge
    // Swiss-paired games, each in both orders.
    let dir = org.path();
    let mut by: Vec<String> = gen_models.iter().map(|m| resolved_model(ctx, m)).collect();
    by.push(resolved_model(ctx, gen_models.first().map(String::as_str).unwrap_or("")));
    let keys = super::ratings::add_ideas(&dir, &kept, &by, org.cycle);
    let book = super::ratings::Book::from_records(&super::ratings::load(&dir));
    let among: Vec<usize> = keys.iter().filter_map(|k| book.index(k)).collect();
    let budget = settings.pairs().div_ceil(2).max(1);
    let pairs = super::ratings::next_pairs(&book, &among, budget);
    let generators = super::ratings::generators(&dir);
    let mut prompts = Vec::new();
    let mut judges = Vec::new();
    for (a, b) in &pairs {
        let (ia, ib) = (&book.ideas[*a], &book.ideas[*b]);
        let idea = |i: &(String, String, String, String)| discovery::Idea { text: i.1.clone(), test: i.2.clone(), ..Default::default() };
        let exclude: Vec<String> = [generators.get(&ia.0), generators.get(&ib.0)].into_iter().flatten().cloned().collect();
        let judge = model_for_role(ctx, super::track::role::JUDGE, &exclude);
        prompts.push(discovery::judge_prompt(&goal, &metric, &idea(ia), &idea(ib)));
        prompts.push(discovery::judge_prompt(&goal, &metric, &idea(ib), &idea(ia)));
        judges.push(judge.clone());
        judges.push(judge);
    }
    let verdicts = if prompts.is_empty() { Vec::new() } else { run_many(ctx, "Judge", prompts, 4, &judges, true).await };
    let mut games = Vec::new();
    for (k, (a, b)) in pairs.iter().enumerate() {
        let ab = verdicts.get(2 * k).and_then(|v| discovery::parse_winner(v));
        let ba = verdicts.get(2 * k + 1).and_then(|v| discovery::parse_winner(v));
        if let Some(score) = super::ratings::both_orders(ab, ba) {
            games.push(super::ratings::Record::Game { a: book.ideas[*a].0.clone(), b: book.ideas[*b].0.clone(), score, weight: 1.0, source: "judged".into(), judge: resolved_model(ctx, &judges[2 * k]), cycle: org.cycle });
        }
    }
    super::ratings::append(&dir, &games);
    let ranked = super::ratings::ranked(&dir, &keys);
    let mut report = format!(
        "# Brainstorm · {}\n\nTopic: {topic}\nGenerators: {n} (blind){} · ideas pooled: {} · pairs judged in both orders: {}\n\n",
        crate::daemon::now_iso(),
        if recombined > 0 { format!(" + {recombined} recombined") } else { String::new() },
        kept.len(),
        pairs.len()
    );
    let mut out = format!(
        "Brainstorm on \"{topic}\": {n} blind generators{}, {} distinct ideas, {} pairs judged in both orders. Ranked by rating (every comparison so far; measured ones count {}×):\n",
        if recombined > 0 { format!(" and {recombined} recombined ideas") } else { String::new() },
        kept.len(),
        pairs.len(),
        settings.experiment_games()
    );
    for (rank, (key, text, rating, played)) in ranked.iter().enumerate() {
        let idea = kept.iter().find(|i| super::ratings::key(&format!("{} {}", i.text, i.test)) == *key);
        let test = idea.map(|i| i.test.clone()).filter(|t| !t.is_empty()).unwrap_or_else(|| "?".into());
        let niche = idea.filter(|i| !i.niche.is_empty()).map(|i| format!(" · niche {}", i.niche.join(", "))).unwrap_or_default();
        let row = format!("{}. {text} · test: {test}{niche} · rating {rating:.2} over {played} games · idea {key}", rank + 1);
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
    out.push_str(&format!("Saved to {}. Next: test the leaders as competing hypotheses (Board investigate), then open lines for what survives (Board open_line with idea=<its id>, so measured results update the ratings).", path.display()));
    Ok(out)
}

/// `Board action=investigate`: one read-only investigator per hypothesis,
/// each looking for evidence for and against its own.
pub fn investigate<'a>(ctx: &'a ToolContext, org: &'a OrgState, input: &'a Value) -> BoxFuture<'a, Result<String>> {
    Box::pin(investigate_unboxed(ctx, org, input))
}

async fn investigate_unboxed(ctx: &ToolContext, org: &OrgState, input: &Value) -> Result<String> {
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
    let falsify = ctx.runtime.loaded.settings.org.falsify_on();
    let (items, replies) = super::falsify::investigate(ctx, &goal, &hypotheses, falsify).await;
    let ranking = super::falsify::rank(&items);
    let hdir = super::handoff_dir(&org.path());
    let _ = std::fs::create_dir_all(&hdir);
    let stamp = chrono::Utc::now().format("%Y%m%dT%H%M%S");
    let mut out = format!(
        "Competing hypotheses, each investigated by its own read-only agent{}; Meccha ran every cited check itself. Ranked by predictions that survived:\n",
        if falsify { ", then attacked once by a fresh falsifier" } else { "" }
    );
    let mut dead = Vec::new();
    for (rank, (id, _)) in ranking.ranking.iter().enumerate() {
        let i: usize = id.trim_start_matches('H').parse::<usize>().unwrap_or(1) - 1;
        let (a, reply) = (&items[i], &replies[i]);
        let path = hdir.join(format!("H{stamp}-{}.md", i + 1));
        let mut file = format!("# Hypothesis {}\n\n{}\n\n{reply}\n\n## Checked by Meccha\n", i + 1, a.hypothesis);
        for (k, p) in a.predictions.iter().enumerate() {
            let (cell, refuted) = a.held.get(k).cloned().unwrap_or((super::readout::Cell::Skipped, false));
            let state = if refuted { "refuted".to_string() } else if cell == super::readout::Cell::Pass { "held".to_string() } else { format!("did not hold ({cell:?})") };
            file.push_str(&format!("- P{}: {} · {} · {state}\n", k + 1, p.text, p.check.as_ref().map(|c| c.label()).unwrap_or_else(|| "no check".into())));
        }
        for r in &a.refutations {
            file.push_str(&format!("- refutation of P{}: {}\n", r.target + 1, r.check.label()));
        }
        let _ = std::fs::write(&path, file);
        let tally = if a.predictions.is_empty() { "no checkable prediction".to_string() } else { format!("{} of {} predictions held, {} refuted", a.survived(), a.predictions.len(), a.refuted()) };
        out.push_str(&format!("{}. {} → advocate says {} · {tally}{} · {}\n", rank + 1, crate::tools::truncate_text(&a.hypothesis, 120), a.verdict, if a.dead() { " · dead end" } else { "" }, path.display()));
        if a.dead() {
            dead.push(a.clone());
        }
    }
    let root = crate::memory::project_root(&ctx.cwd);
    for a in &dead {
        let why = a.refutations.iter().map(|r| r.check.label()).collect::<Vec<_>>().join("; ");
        let failed = format!("every prediction failed or was refuted (checks Meccha ran: {why})");
        if crate::brain::tool::note(ctx, "hypothesis", &a.hypothesis, "refuted", &failed, Vec::new(), crate::evidence::Trust::Trusted).is_none() {
            if let Ok(dead) = crate::memory::registers::dead_end(&root, &a.hypothesis, &failed, &[], "falsification", crate::evidence::Trust::Trusted) {
                let ran: Vec<String> = a.refutations.iter().map(|r| format!("cmd:{}", r.check.label())).collect();
                crate::memory::works::put(ctx, "dead_end", format!("{}: {}; {failed}", dead.id, a.hypothesis), &ran, crate::evidence::Trust::Trusted, json!({"kind": "dead_end", "id": dead.id}));
            }
        }
        let _ = crate::daemon::append_jsonl_synced(&org.path().join("refuted.jsonl"), &json!({"hypothesis": a.hypothesis, "cycle": org.cycle, "at": crate::daemon::now_iso(), "refutations": why}));
    }
    out.push_str("Read the files for the evidence. Open lines for hypotheses whose predictions held (Board open_line); refuted ones are recorded as dead ends.");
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

    #[test]
    fn workers_get_the_contract_and_live_lessons_for_their_scope() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = crate::tools::tests::test_context(dir.path());
        let org = OrgState { id: "o1".into(), dir: dir.path().to_string_lossy().to_string(), cycle: 4, ..Default::default() };
        let contract = [super::super::review::Assertion { id: "A1".into(), text: "CONTRACT-PARSER errors name the file".into(), scope: vec!["src/parser/**".into()], ..Default::default() }, super::super::review::Assertion { id: "A2".into(), text: "CONTRACT-DOCS docs build".into(), scope: vec!["docs/".into()], ..Default::default() }];
        let text: String = contract.iter().map(|a| serde_json::to_string(a).unwrap() + "\n").collect();
        std::fs::write(dir.path().join(super::super::review::CONTRACT), text).unwrap();
        super::super::lessons::add(dir.path(), 3, vec![("LESSON-LIVE run the parser tests first".into(), vec!["a".into(), "b".into()], vec!["src/parser/**".into()])]);
        super::super::lessons::add(dir.path(), 1, vec![("LESSON-DORMANT an old pattern nobody saw again".into(), vec!["a".into(), "b".into()], vec![])]);
        let task = board::Task { id: "T1".into(), title: "Fix the parser".into(), kind: "work".into(), ..Default::default() };
        let settings = super::super::OrgSettings::default();
        let g = guidance_for(&ctx, &org, &task, &["src/parser/lex.rs".into()], &settings).join("\n");
        assert!(g.contains("CONTRACT-PARSER") && !g.contains("CONTRACT-DOCS"), "{g}");
        assert!(g.contains("LESSON-LIVE") && !g.contains("LESSON-DORMANT"), "{g}");
        // The control arm attempts the goal plainly: no lessons or contract.
        let control = board::Task { kind: "control".into(), ..task.clone() };
        assert!(guidance_for(&ctx, &org, &control, &[], &settings).is_empty());
        let prompt = worker_prompt(&board::Task { findings: vec!["FINDING-X off by one".into()], kind: "contract".into(), ..task }, &org, Path::new("/h.md"), dir.path(), true, &[], "goal", &[g], None);
        assert!(prompt.contains("FINDING-X") && prompt.contains("contract task") && prompt.contains("LESSON-LIVE"), "{prompt}");
    }

}
