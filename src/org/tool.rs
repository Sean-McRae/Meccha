//! The `Board` tool: the one tool the organization adds, offered only while
//! an organization is running (steward, sub-stewards and workers alike).

use super::{board, discovery, dispatch, ledger, OrgState};
use crate::provider::ToolDef;
use crate::tools::{ToolContext, ToolOutcome};
use anyhow::{anyhow, bail, Result};
use serde_json::{json, Value};
use std::path::Path;

pub fn tool_def() -> ToolDef {
    ToolDef::new(
        "Board",
        "The organization's board, ledger and discovery lines (only while a mission runs as an organization). Steward (root agent) and sub-stewards: view, post tasks (title, detail, deps, scope, specialist, writes, kind work|steward|hypothesis|contract: a contract task commits shared interfaces first and overlapping writers wait for it), run the ready ones (workers get fresh contexts, writers their own worktree; writers whose scopes overlap take turns; the charter's oracles and a reviewer gate each merge), retry/cancel, promote/dismiss ledger proposals, cycle to end a cycle (verdict success|continue|pivot, summary, next; the next cycle starts fresh), aggregate (question: independent drafts recombined, for questions no command can settle). Workers: handoff when done (did, concerns, deviations, findings, proof), propose ledger entries (kind fact|hypothesis|rejected|decision|question, text, proof). Discovery: open_line (name, prediction, budget, kill, experiment, prior 0-1, niche, parent line, idea id), record (name, result, posterior 0-1, proof), kill (name, reason), brainstorm (topic), investigate (hypotheses).",
        json!({
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["view", "post", "run", "retry", "cancel", "handoff", "propose", "promote", "dismiss", "cycle", "open_line", "record", "kill", "brainstorm", "investigate", "aggregate"]},
                "tasks": {"type": "array", "items": {"type": "object"}, "description": "post: [{\"title\", \"detail\", \"deps\": [ids, titles or #n of this post], \"scope\": [globs], \"specialist\", \"writes\": bool, \"kind\"}]"},
                "task": {"type": "string"},
                "did": {"type": "string"},
                "concerns": {"type": "string"},
                "deviations": {"type": "string"},
                "findings": {"type": "string"},
                "kind": {"type": "string"},
                "text": {"type": "string"},
                "proof": {"type": "array", "items": {"type": "object"}, "description": "Evidence: {\"call\": id}, {\"command\": text}, {\"file\": path} or {\"url\", \"quote\"}"},
                "entry": {"type": "string", "description": "A proposal id (P-…)"},
                "verdict": {"type": "string", "enum": ["success", "continue", "pivot"]},
                "summary": {"type": "string"},
                "next": {"type": "string"},
                "reason": {"type": "string"},
                "name": {"type": "string"},
                "prediction": {"type": "string"},
                "budget": {"type": "string"},
                "kill": {"type": "string"},
                "experiment": {"type": "string"},
                "prior": {"type": "number"},
                "posterior": {"type": "number"},
                "result": {"type": "string"},
                "niche": {"type": "array", "items": {"type": "string"}},
                "topic": {"type": "string"},
                "n": {"type": "integer"},
                "hypotheses": {"type": "array", "items": {"type": "string"}},
                "question": {"type": "string"},
                "parent": {"type": "string", "description": "open_line: the line this one extends"},
                "idea": {"type": "string", "description": "open_line: the brainstorm idea id it tests"},
                "limit": {"type": "integer"}
            },
            "required": ["action"]
        }),
    )
}

fn s(input: &Value, key: &str) -> String {
    input.get(key).and_then(Value::as_str).map(str::trim).unwrap_or("").to_string()
}

fn caller(ctx: &ToolContext) -> String {
    if ctx.depth == 0 {
        "steward".to_string()
    } else {
        ctx.session_id.clone()
    }
}

fn steward_only(ctx: &ToolContext, action: &str) -> Result<()> {
    if ctx.depth != 0 {
        bail!("only the steward (the root agent) can {action}: propose it instead (Board propose), and say so in your handoff");
    }
    Ok(())
}

pub async fn board_tool(ctx: &ToolContext, input: &Value) -> ToolOutcome {
    let Some(org) = super::active(&ctx.state) else {
        return ToolOutcome::err("No organization is running: the Board exists only while a mission runs as one (its charter's mode is organized or discovery).");
    };
    let action = s(input, "action");
    let result = match action.as_str() {
        "" | "view" => Ok(view(&org)),
        "post" => post(ctx, &org, input),
        "run" => dispatch::run(ctx, &org, input).await,
        "retry" | "cancel" => retry_or_cancel(ctx, &org, input, &action),
        "handoff" => handoff(ctx, &org, input),
        "propose" => propose(ctx, &org, input),
        "promote" => promote(ctx, &org, input),
        "dismiss" => dismiss(ctx, &org, input),
        "cycle" => cycle(ctx, &org, input).await,
        "open_line" => open_line(ctx, &org, input),
        "record" => record(ctx, &org, input).await,
        "kill" => kill(ctx, &org, input),
        "brainstorm" => {
            if !org.discovery() {
                Err(anyhow!("brainstorm is part of discovery mode (/mission edit mode discovery)"))
            } else {
                dispatch::brainstorm(ctx, &org, input).await
            }
        }
        "investigate" => dispatch::investigate(ctx, &org, input).await,
        "aggregate" => super::aggregate::board_aggregate(ctx, &org, input).await,
        other => Err(anyhow!("unknown Board action '{other}'")),
    };
    let _ = crate::tools::persist_state(ctx);
    match result {
        Ok(text) => ToolOutcome::ok(text),
        Err(err) => ToolOutcome::err(format!("Board {action}: {err:#}")),
    }
}

/// Whether a Board call waits on other agents (its slot is lent meanwhile).
pub fn waits_on_agents(input: &Value) -> bool {
    matches!(input.get("action").and_then(Value::as_str), Some("run" | "brainstorm" | "investigate" | "aggregate"))
}

fn view(org: &OrgState) -> String {
    let dir = org.path();
    let tasks = board::load(&dir);
    let (open, ready, claimed, done, failed) = board::counts(&tasks);
    let mut out = format!("Organization {} ({}) · cycle {} · {done} done · {claimed} running · {open} open ({ready} ready) · {failed} failed\n", org.id, org.mode, org.cycle);
    for t in &tasks {
        if t.status == "cancelled" {
            continue;
        }
        let deps = if t.deps.is_empty() { String::new() } else { format!(" · after {}", t.deps.join(", ")) };
        let parent = if t.parent.is_empty() { String::new() } else { format!(" · under {}", t.parent) };
        let who = if t.specialist.is_empty() { String::new() } else { format!(" · {}", t.specialist) };
        let mut row = format!("- {} [{}] {} ({}{}{deps}{parent}{who})", t.id, t.status, t.title, t.kind, if t.writes { ", writes" } else { "" });
        if !t.summary.is_empty() {
            row.push_str(&format!("\n  {}", t.summary));
        }
        if !t.note.is_empty() && t.status != "done" {
            row.push_str(&format!("\n  note: {}", crate::tools::truncate_text(&t.note, 200)));
        }
        if !t.handoff.is_empty() {
            row.push_str(&format!("\n  handoff: {}", t.handoff));
        }
        out.push_str(&row);
        out.push('\n');
    }
    let pending = ledger::pending(&dir);
    if !pending.is_empty() {
        out.push_str("Proposals waiting for the steward (Board promote/dismiss):\n");
        for p in pending.iter().take(20) {
            out.push_str(&format!("- {} {} by {}{}: {}\n", p.id, p.kind, p.by, if p.task.is_empty() { String::new() } else { format!(" ({})", p.task) }, crate::tools::truncate_text(&p.text, 160)));
        }
    }
    let entries = ledger::entries(&dir);
    if !entries.is_empty() {
        out.push_str("Ledger:\n");
        for e in entries.iter().rev().take(20).collect::<Vec<_>>().into_iter().rev() {
            out.push_str(&format!("- {}\n", ledger::entry_line(e)));
        }
    }
    out
}

fn post(ctx: &ToolContext, org: &OrgState, input: &Value) -> Result<String> {
    let parent = dispatch::planner_task(ctx)?;
    let items = input.get("tasks").and_then(Value::as_array).ok_or_else(|| anyhow!("post needs 'tasks': [{{\"title\", \"detail\", \"deps\", \"scope\", \"writes\"}}]"))?;
    if items.is_empty() {
        bail!("post needs at least one task");
    }
    let mut batch = Vec::new();
    for item in items {
        let task = board::NewTask::from_value(item)?;
        if !task.specialist.is_empty() && !ctx.runtime.agents.contains_key(&task.specialist) && !dispatch::maintenance_roles().iter().any(|r| r.name == task.specialist) {
            let names: Vec<String> = ctx.runtime.agents.keys().cloned().collect();
            bail!("task \"{}\" names specialist '{}', which is not defined (available: {})", task.title, task.specialist, names.join(", "));
        }
        batch.push(task);
    }
    let posted = board::post(&org.path(), batch, &parent, &caller(ctx), org.cycle)?;
    let workers = ctx.runtime.loaded.settings.org.workers();
    let tasks = board::load(&org.path());
    let ready = board::ready(&tasks, &parent).len();
    let mut out = format!("Posted {}: {}.", posted.len(), posted.iter().map(|t| format!("{} {}", t.id, t.title)).collect::<Vec<_>>().join("; "));
    if ready > workers {
        out.push_str(&format!(" {ready} tasks are ready and a planner runs {workers} at once: group related ones under a sub-steward task (kind steward) if they form a subtree."));
    }
    out.push_str(" Next: Board run.");
    Ok(out)
}

fn retry_or_cancel(ctx: &ToolContext, org: &OrgState, input: &Value, action: &str) -> Result<String> {
    dispatch::planner_task(ctx)?;
    let id = s(input, "task");
    let task = board::get(&org.path(), &id).ok_or_else(|| anyhow!("no task '{id}' on the board"))?;
    if task.status == "claimed" {
        bail!("{} is running (claimed by {}); let it finish or its lease run out", task.id, task.holder);
    }
    if action == "retry" {
        board::update(&org.path(), &task.id, &caller(ctx), &[("status", "open".into()), ("note", s(input, "reason").into())])?;
        Ok(format!("{} is open again; Board run picks it up (a writer reuses its worktree).", task.id))
    } else {
        let reason = s(input, "reason");
        if reason.is_empty() {
            bail!("cancel needs a 'reason'");
        }
        board::update(&org.path(), &task.id, &caller(ctx), &[("status", "cancelled".into()), ("note", reason.into())])?;
        Ok(format!("{} cancelled.", task.id))
    }
}

/// Confirm proof references against what this agent tree observed.
fn resolve_proof(ctx: &ToolContext, proof: &Value) -> (Vec<crate::evidence::Evidence>, bool, Vec<String>) {
    let refs = match crate::evidence::parse_refs(proof) {
        Ok(refs) => refs,
        Err(problem) => return (Vec::new(), false, vec![problem]),
    };
    if refs.is_empty() {
        return (Vec::new(), false, Vec::new());
    }
    let log = ctx.state.observations.lock().unwrap();
    let permissions = ctx.permissions.clone();
    let outside = move |path: &Path| !permissions.within_workspace(path);
    let cache_root = crate::research::cache::cache_root(&ctx.cwd, &ctx.session_dir);
    let pages = |url: &str, quote: &str| crate::research::citations::quote_status(&ctx.session_id, url, quote, &cache_root);
    let r = crate::evidence::resolve(&refs, &log, &[], &ctx.cwd, &outside, &pages);
    (r.evidence, r.untrusted, r.problems)
}

fn handoff(ctx: &ToolContext, org: &OrgState, input: &Value) -> Result<String> {
    let assignment = ctx.state.org.assignment(&ctx.session_id);
    let id = match (s(input, "task"), &assignment) {
        (t, _) if !t.is_empty() => t,
        (_, Some(a)) => a.task.clone(),
        _ => bail!("handoff needs 'task' (the board task you worked on)"),
    };
    let task = board::get(&org.path(), &id).ok_or_else(|| anyhow!("no task '{id}' on the board"))?;
    let did = s(input, "did");
    if did.is_empty() {
        bail!("handoff needs 'did': what you did, with paths and commands");
    }
    let (evidence, _, problems) = resolve_proof(ctx, input.get("proof").unwrap_or(&Value::Null));
    let mut labels: Vec<String> = evidence.iter().map(|e| e.label()).collect();
    labels.extend(problems.iter().map(|p| format!("unconfirmed: {p}")));
    let path = match &assignment {
        Some(a) if a.task == task.id && !a.handoff.as_os_str().is_empty() => a.handoff.clone(),
        _ => super::handoff_dir(&org.path()).join(format!("{}.md", task.id)),
    };
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let text = dispatch::handoff_text(&task, &caller(ctx), &did, &s(input, "concerns"), &s(input, "deviations"), &s(input, "findings"), &labels, "written by the worker");
    std::fs::write(&path, text)?;
    Ok(format!("Handoff for {} written to {}. End with a short summary; the steward reads the file as needed.", task.id, path.display()))
}

fn propose(ctx: &ToolContext, org: &OrgState, input: &Value) -> Result<String> {
    let kind = ledger::parse_kind(&s(input, "kind"))?;
    let text = s(input, "text");
    if text.is_empty() {
        bail!("propose needs 'text'");
    }
    let task = ctx.state.org.assignment(&ctx.session_id).map(|a| a.task).unwrap_or_default();
    let p = ledger::propose(&org.path(), ledger::Proposal { kind, text, proof: input.get("proof").cloned().unwrap_or(Value::Null), by: caller(ctx), task, ..Default::default() })?;
    Ok(format!("Proposed as {} for the steward to promote or dismiss; it is not in the ledger yet, so others do not rely on it until then.", p.id))
}

fn promote(ctx: &ToolContext, org: &OrgState, input: &Value) -> Result<String> {
    steward_only(ctx, "promote ledger entries")?;
    let id = s(input, "entry");
    let dir = org.path();
    // The worker's proof and the steward's own, confirmed now.
    let mut proof = match ledger::proof_of(&dir, &id) {
        Value::Array(items) => items,
        Value::Null => Vec::new(),
        other => vec![other],
    };
    match input.get("proof") {
        Some(Value::Array(items)) => proof.extend(items.iter().cloned()),
        Some(v @ Value::Object(_)) => proof.push(v.clone()),
        _ => {}
    }
    let (evidence, untrusted, problems) = resolve_proof(ctx, &Value::Array(proof));
    let kind = s(input, "kind");
    let mut entry = ledger::promote(&dir, &id, Some(kind.as_str()), evidence, untrusted || ctx.state.memory.tainted())?;
    // Mirror where the rest of Meccha keeps such things.
    let root = crate::memory::project_root(&super::worktree::main_root(&ctx.cwd).unwrap_or_else(|| ctx.cwd.clone()));
    let trust = entry.belief.trust;
    let ev: Vec<String> = entry.belief.evidence.iter().map(|e| e.label()).collect();
    entry.mirror = match entry.kind.as_str() {
        "fact" => {
            let mut guard = ctx.state.mission.lock().unwrap();
            match guard.as_mut() {
                Some(m) => {
                    let fid = m.take_id("F");
                    let mut belief = entry.belief.clone();
                    belief.id = fid.clone();
                    m.facts.push(belief);
                    m.touch();
                    fid
                }
                None => String::new(),
            }
        }
        "question" | "hypothesis" => {
            let state = if entry.kind == "hypothesis" { Some("under_test") } else { None };
            crate::memory::registers::question(&root, None, &entry.belief.text, state, &ev, &format!("org {} {}", org.id, entry.id), "steward", trust).map(|q| q.id).unwrap_or_default()
        }
        "rejected" => crate::memory::registers::dead_end(&root, &entry.belief.text, &s(input, "reason"), &ev, "steward", trust).map(|d| d.id).unwrap_or_default(),
        "decision" => crate::memory::registers::decide(
            &root,
            crate::memory::registers::NewDecision {
                title: &crate::tools::truncate_text(&entry.belief.text, 60),
                context: &format!("Organization {} ledger {} (proposed by {})", org.id, entry.id, entry.by),
                decision: &entry.belief.text,
                consequences: &s(input, "reason"),
                supersedes: None,
                status: "accepted",
                by: "steward",
                trust,
            },
        )
        .map(|d| d.rel)
        .unwrap_or_default(),
        _ => String::new(),
    };
    ledger::commit(&dir, &id, &entry)?;
    let mut out = format!("Promoted {id} as {}{}", ledger::entry_line(&entry), if entry.mirror.is_empty() { String::new() } else { format!(" · mirrored as {}", entry.mirror) });
    if !problems.is_empty() {
        out.push_str(&format!("\nUnconfirmed proof (not counted): {}", problems.join("; ")));
    }
    Ok(out)
}

fn dismiss(ctx: &ToolContext, org: &OrgState, input: &Value) -> Result<String> {
    steward_only(ctx, "dismiss ledger proposals")?;
    let p = ledger::dismiss(&org.path(), &s(input, "entry"))?;
    Ok(format!("Dismissed {} ({}): {}", p.id, p.kind, crate::tools::truncate_text(&p.text, 120)))
}

/// End a cycle: decide, write the journal, and start the next as a shift.
async fn cycle(ctx: &ToolContext, org: &OrgState, input: &Value) -> Result<String> {
    steward_only(ctx, "end a cycle")?;
    let verdict = s(input, "verdict").to_ascii_lowercase();
    if !matches!(verdict.as_str(), "success" | "continue" | "pivot") {
        bail!("cycle needs 'verdict': success, continue or pivot");
    }
    let summary = s(input, "summary");
    if summary.is_empty() {
        bail!("cycle needs 'summary': what this cycle did and showed, citing task ids");
    }
    let next = s(input, "next");
    if verdict == "pivot" && next.is_empty() {
        bail!("a pivot needs 'next': the new direction and why the old one is dropped");
    }
    let dir = org.path();
    // Success only when the harness sees no gap: every criterion met with
    // current evidence, every oracle passing (run by Meccha now).
    let mut gaps = Vec::new();
    let mut checks = Vec::new();
    if verdict == "success" {
        let oracles = ctx.state.mission.lock().unwrap().as_ref().and_then(|m| m.ext.charter.clone()).map(|c| c.oracles).unwrap_or_default();
        for (i, oracle) in oracles.iter().enumerate() {
            let probe = json!({"command": oracle});
            if !matches!(ctx.permissions.check("Bash", &probe), crate::permissions::Decision::Allow) {
                gaps.push(format!("oracle `{oracle}` needs approval to run, so it was not checked"));
                continue;
            }
            let obs = crate::harness::run_check_command(&ctx.cwd, oracle, crate::harness::check_timeout_secs(), &format!("oracle:cycle:{i}")).await;
            checks.push(crate::harness::CheckRun::from_observation(&format!("oracle {}", i + 1), &obs, false));
        }
        if let Some(m) = ctx.state.mission.lock().unwrap().as_mut() {
            for run in &checks {
                m.measured.record_check(run.clone());
            }
            let inputs = crate::harness::AuditInputs { checks: checks.clone(), ..Default::default() };
            gaps.extend(inputs.gaps(m));
        }
    }
    let (over, tighten, measured) = {
        let guard = ctx.state.mission.lock().unwrap();
        let m = guard.as_ref();
        (
            m.is_some_and(crate::mission::over_budget),
            m.is_some_and(|m| m.ext.tighten),
            m.map(|m| m.measured.summary_line(m)).unwrap_or_default(),
        )
    };
    let mut final_verdict = verdict.clone();
    if verdict == "success" && !gaps.is_empty() {
        final_verdict = "continue".into();
    }
    if (over || tighten) && final_verdict != "success" {
        final_verdict = "wrap-up".into();
    }
    // The journal, from the board and ledger (Meccha's record), then the
    // steward's own account (agent-claimed).
    let n = org.cycle;
    let jdir = super::journal_dir(&dir);
    std::fs::create_dir_all(&jdir)?;
    let path = jdir.join(format!("cycle-{n:04}.md"));
    let since = org.verdicts.last().map(|v| v.at.clone()).unwrap_or_else(|| org.started_at.clone());
    let tasks = board::load(&dir);
    let mut j = format!("# Cycle {n} · {final_verdict}\n\nOrganization {} ({}) · ended {}\n\n## Board (recorded by Meccha)\n", org.id, org.mode, crate::daemon::now_iso());
    for t in tasks.iter().filter(|t| t.cycle == n || t.updated_at >= since) {
        // Handoffs relative to the organization's directory, which the
        // journal lives in.
        let handoff = Path::new(&t.handoff).strip_prefix(&dir).map(|p| p.display().to_string()).unwrap_or_else(|_| t.handoff.clone());
        j.push_str(&format!("- {} [{}] {}{}{}\n", t.id, t.status, t.title, if t.summary.is_empty() { String::new() } else { format!(" — {}", t.summary) }, if handoff.is_empty() { String::new() } else { format!(" (handoff {handoff})") }));
        if !t.note.is_empty() {
            j.push_str(&format!("  - {}\n", t.note));
        }
    }
    let (open, ready, claimed, done, failed) = board::counts(&tasks);
    j.push_str(&format!("\nTotals: {done} done · {claimed} running · {open} open ({ready} ready) · {failed} failed\n"));
    let promoted: Vec<ledger::Entry> = ledger::entries(&dir).into_iter().filter(|e| e.promoted_at >= since).collect();
    if !promoted.is_empty() {
        j.push_str("\n## Ledger promoted this cycle\n");
        for e in &promoted {
            j.push_str(&format!("- {}\n", ledger::entry_line(e)));
        }
    }
    let waiting = ledger::pending(&dir).len();
    if waiting > 0 {
        j.push_str(&format!("\n{waiting} proposals still wait for the steward.\n"));
    }
    if org.discovery() {
        let guard = ctx.state.mission.lock().unwrap();
        if let Some(m) = guard.as_ref() {
            j.push_str("\n## Lines\n");
            for l in &m.ext.lines {
                j.push_str(&format!(
                    "- {} [{}{}] predicts: {}{}{}\n",
                    l.name,
                    l.status,
                    if l.verified { ", verified" } else { ", unverified" },
                    l.prediction,
                    l.surprise().map(|s| format!(" · surprise {s:.2}")).unwrap_or_default(),
                    l.score.map(|s| format!(" · measured {s}")).unwrap_or_default()
                ));
            }
            let goal_max = m.ext.charter.as_ref().map(|c| c.metric_goal != "min").unwrap_or(true);
            let best = |x: Option<f64>| x.map(|v| v.to_string()).unwrap_or_else(|| "none yet".into());
            j.push_str(&format!(
                "\nControl arm: {:.0}% of runs · loop best {} vs control best {}\n",
                org.arms.share * 100.0,
                best(org.arms.loop_best(goal_max)),
                best(org.arms.control_best(goal_max))
            ));
        }
    }
    if !measured.is_empty() {
        j.push_str(&format!("\nMeasured: {measured}\n"));
    }
    if !checks.is_empty() {
        j.push_str("\n## Oracles re-run by Meccha\n");
        for c in &checks {
            j.push_str(&format!("- {}\n", c.line()));
        }
    }
    if !gaps.is_empty() {
        j.push_str(&format!("\n## Success refused: gaps seen by Meccha\n{}\n", gaps.iter().map(|g| format!("- {g}")).collect::<Vec<_>>().join("\n")));
    }
    // What the cycle measurably changed (information, not a verdict).
    let mark = {
        let guard = ctx.state.mission.lock().unwrap();
        guard.as_ref().map(|m| super::progress::mark(m, merged_count(&tasks), dead_end_count(ctx, &dir)))
    };
    let progress = mark.as_ref().map(|to| super::progress::delta_line(org.mark.as_ref().unwrap_or(&super::progress::Mark::default()), to)).unwrap_or_default();
    if !progress.is_empty() {
        j.push_str(&format!("\n{progress}\n"));
    }
    if !org.compute.is_empty() {
        j.push_str(&format!("{}\n", org.compute.line()));
    }
    // Confirmed critiques become a few lessons for the next workers.
    let refuted: Vec<String> = crate::daemon::read_jsonl::<Value>(&dir.join("refuted.jsonl"))
        .into_iter()
        .filter(|v| v.get("cycle").and_then(Value::as_u64) == Some(n))
        .filter_map(|v| v.get("hypothesis").and_then(Value::as_str).map(str::to_string))
        .collect();
    let instances = super::lessons::instances(&tasks, n, &since, &refuted);
    let goal = ctx.state.mission.lock().unwrap().as_ref().map(|m| m.goal.clone()).unwrap_or_default();
    let lessons = super::lessons::review_cycle(ctx, &dir, n, &goal, &instances).await;
    if !lessons.is_empty() {
        j.push_str("\n## Lessons drawn by the meta-review (for the next workers)\n");
        for l in &lessons {
            j.push_str(&format!("- {} {} (from {} instances)\n", l.id, l.text, l.instances.len()));
        }
    }
    j.push_str(&format!("\n## Steward's account (agent-claimed)\nVerdict asked: {verdict}\n\n{summary}\n"));
    if !next.is_empty() {
        j.push_str(&format!("\nNext: {next}\n"));
    }
    std::fs::write(&path, j)?;
    let note = if next.is_empty() { crate::tools::truncate_text(&summary, 200) } else { crate::tools::truncate_text(&format!("{summary} · next: {next}"), 240) };
    let journal = path.to_string_lossy().to_string();
    if let Some(m) = ctx.state.mission.lock().unwrap().as_mut() {
        if let Some(o) = m.ext.org.as_mut() {
            o.verdicts.push(super::Verdict { cycle: n, verdict: final_verdict.clone(), at: crate::daemon::now_iso(), note: note.clone(), journal: journal.clone() });
            if o.verdicts.len() > 200 {
                o.verdicts.remove(0);
            }
            o.cycle = n + 1;
            o.progress = progress.clone();
            o.mark = mark.clone();
        }
        m.ext.record("cycle", "agent", &format!("cycle {n}: {final_verdict} — {note}"));
        if final_verdict == "pivot" {
            m.ext.record("pivot", "agent", &next);
        }
        m.touch();
    }
    crate::tools::persist_state(ctx)?;
    let progress = if progress.is_empty() { String::new() } else { format!(" {progress}.") };
    let lessons = if lessons.is_empty() { String::new() } else { format!(" {} new lesson{} for the workers.", lessons.len(), if lessons.len() == 1 { "" } else { "s" }) };
    Ok(match final_verdict.as_str() {
        "success" => format!("Cycle {n} ended: success. Meccha sees no gap (every criterion met, every oracle passing). Journal: {journal}. End your turn now; the independent audit runs before the mission is done."),
        "wrap-up" => format!("Cycle {n} ended: wrap-up ({}). Journal: {journal}. Start nothing new: finish what is in flight, record the evidence you have, then end your turn; Meccha writes the final report.", if tighten { "the user asked to tighten" } else { "the charter's budget is used up" }),
        _ => {
            ctx.state.org.request_shift();
            let refused = if gaps.is_empty() { String::new() } else { format!("Success refused, so this cycle continues: {}. ", gaps.join("; ")) };
            format!("{refused}Cycle {n} ended: {final_verdict}.{progress}{lessons} Journal: {journal}. Cycle {} starts now as a fresh shift: read the board, the ledger and that journal, then plan.", n + 1)
        }
    })
}

fn merged_count(tasks: &[board::Task]) -> usize {
    tasks.iter().filter(|t| !t.merged.is_empty()).count()
}

fn dead_end_count(ctx: &ToolContext, dir: &Path) -> usize {
    let _ = ctx;
    crate::daemon::read_jsonl::<Value>(&dir.join(discovery::GRAVEYARD)).len() + crate::daemon::read_jsonl::<Value>(&dir.join("refuted.jsonl")).len()
}

fn require_discovery(org: &OrgState) -> Result<()> {
    if !org.discovery() {
        bail!("lines with kill conditions are discovery mode (/mission edit mode discovery)");
    }
    Ok(())
}

fn confidence(input: &Value, key: &str) -> Result<f64> {
    let v = input
        .get(key)
        .and_then(|v| v.as_f64().or_else(|| v.as_str().and_then(|s| s.trim().trim_end_matches('%').parse::<f64>().ok())))
        .ok_or_else(|| anyhow!("'{key}' is required: your confidence (0–1) that the prediction holds"))?;
    let v = if v > 1.0 && v <= 100.0 { v / 100.0 } else { v };
    if !(0.0..=1.0).contains(&v) {
        bail!("'{key}' must be between 0 and 1");
    }
    Ok(v)
}

fn open_line(ctx: &ToolContext, org: &OrgState, input: &Value) -> Result<String> {
    require_discovery(org)?;
    dispatch::planner_task(ctx)?;
    let name = s(input, "name");
    let (prediction, budget, kill, experiment) = (s(input, "prediction"), s(input, "budget"), s(input, "kill"), s(input, "experiment"));
    let missing: Vec<&str> = [("name", &name), ("prediction", &prediction), ("budget", &budget), ("kill", &kill), ("experiment", &experiment)]
        .iter()
        .filter(|(_, v)| v.is_empty())
        .map(|(k, _)| *k)
        .collect();
    if !missing.is_empty() {
        bail!("a line opens with a written prediction, a budget, a kill condition and its cheapest experiment; missing: {}", missing.join(", "));
    }
    let prior = confidence(input, "prior")?;
    let niche: Vec<String> = crate::memory::registers::list_of(input, "niche").into_iter().map(|n| n.trim().to_lowercase()).filter(|n| !n.is_empty()).collect();
    let threshold = ctx.runtime.loaded.settings.org.threshold();
    let graves = discovery::graveyard(&super::orgs_root(&ctx.cwd));
    if let Some((g, sim)) = discovery::near_grave(&graves, &discovery::idea_text(&name, &prediction, &experiment), threshold) {
        bail!(
            "refused by the graveyard: \"{name}\" is {:.0}% similar to the dead line \"{}\" (killed: {}). Propose something substantively different; a near-duplicate of a dead idea is not re-tested",
            sim * 100.0,
            g.name,
            g.reason
        );
    }
    let parent = s(input, "parent");
    let idea = match s(input, "idea") {
        k if !k.is_empty() => k,
        _ => super::ratings::match_idea(&org.path(), &format!("{name} {prediction} {experiment}"), threshold).unwrap_or_default(),
    };
    let mut guard = ctx.state.mission.lock().unwrap();
    let m = guard.as_mut().ok_or_else(|| anyhow!("no mission"))?;
    if m.ext.lines.iter().any(|l| l.name.eq_ignore_ascii_case(&name) && l.status == "active") {
        bail!("a line named \"{name}\" is already open");
    }
    if !parent.is_empty() && !m.ext.lines.iter().any(|l| l.name.eq_ignore_ascii_case(&parent)) {
        bail!("'parent' names no line: \"{parent}\"");
    }
    m.ext.lines.push(crate::mission::LineOfWork {
        parent,
        idea,
        name: name.clone(),
        prediction,
        budget: budget.clone(),
        kill: kill.clone(),
        status: "active".into(),
        niche,
        experiment: experiment.clone(),
        prior: Some(prior),
        opened_at: crate::daemon::now_iso(),
        ..Default::default()
    });
    m.ext.record("line", "agent", &format!("line \"{name}\" opened · prior {prior:.2} · kill if: {kill} · budget {budget}"));
    m.touch();
    Ok(format!("Line \"{name}\" opened (unverified until its cheapest experiment runs: {experiment}). Record the result with Board record (result, posterior, proof); kill it with Board kill when \"{kill}\" holds."))
}

async fn record(ctx: &ToolContext, org: &OrgState, input: &Value) -> Result<String> {
    require_discovery(org)?;
    let name = s(input, "name");
    let result = s(input, "result");
    if result.is_empty() {
        bail!("record needs 'result': what the experiment showed");
    }
    let posterior = confidence(input, "posterior")?;
    let (evidence, _, problems) = resolve_proof(ctx, input.get("proof").unwrap_or(&Value::Null));
    let labels: Vec<String> = evidence.iter().map(|e| e.label()).collect();
    let verified = !evidence.is_empty();
    let metric = ctx.state.mission.lock().unwrap().as_ref().and_then(|m| m.ext.charter.clone()).map(|c| c.metric).unwrap_or_default();
    let mut score = None;
    if verified && !metric.is_empty() {
        let obs = crate::harness::run_check_command(&ctx.cwd, &metric, crate::harness::check_timeout_secs(), &format!("metric:record:{name}")).await;
        if obs.exit_code == Some(0) {
            score = discovery::parse_metric(&obs.excerpt);
        }
    }
    let mut guard = ctx.state.mission.lock().unwrap();
    let m = guard.as_mut().ok_or_else(|| anyhow!("no mission"))?;
    let line = m.ext.lines.iter_mut().find(|l| l.name.eq_ignore_ascii_case(&name) && l.status == "active").ok_or_else(|| anyhow!("no open line named \"{name}\""))?;
    line.result = result.clone();
    line.posterior = Some(posterior);
    line.verified = line.verified || verified;
    line.evidence.extend(labels);
    if let Some(v) = score {
        line.score = Some(v);
    }
    let surprise = line.surprise();
    let verified_now = line.verified;
    let kill = line.kill.clone();
    // A measured comparison between ideas: this line's score against every
    // other verified, scored line testing a rated idea.
    let (idea, own) = (line.idea.clone(), line.score);
    let goal_max = m.ext.charter.as_ref().map(|c| c.metric_goal != "min").unwrap_or(true);
    let rivals: Vec<(String, f64)> = if score.is_some() && !idea.is_empty() {
        m.ext.lines.iter().filter(|l| l.verified && !l.idea.is_empty() && l.idea != idea && !l.name.eq_ignore_ascii_case(&name)).filter_map(|l| l.score.map(|s| (l.idea.clone(), s))).collect()
    } else {
        Vec::new()
    };
    m.ext.record("line", "agent", &format!("line \"{name}\" result: {} · posterior {posterior:.2}{}", crate::tools::truncate_text(&result, 160), if verified_now { "" } else { " (unverified)" }));
    m.touch();
    drop(guard);
    let weight = ctx.runtime.loaded.settings.org.experiment_games();
    let mut games = 0;
    if let Some(own) = own {
        for (rival, theirs) in &rivals {
            let outcomes = super::ratings::record_experiment(&org.path(), &idea, rival, own, *theirs, goal_max, weight, org.cycle);
            super::track::record_all(&ctx.cwd, outcomes);
            games += 1;
        }
    }
    let mut out = format!(
        "Recorded for \"{name}\": prior → posterior {} ({}).",
        surprise.map(|s| format!("moved {s:.2}")).unwrap_or_default(),
        if verified_now { "verified: the experiment's evidence is observed" } else { "still unverified: no proof could be confirmed" }
    );
    if let Some(v) = score {
        out.push_str(&format!(" Meccha measured the metric: {v}."));
    }
    if games > 0 {
        out.push_str(&format!(" The idea's rating now includes {games} measured comparison{} (they override judged ones).", if games == 1 { "" } else { "s" }));
    }
    if !problems.is_empty() {
        out.push_str(&format!(" Unconfirmed proof: {}.", problems.join("; ")));
    }
    out.push_str(&format!(" If \"{kill}\" now holds, kill the line (Board kill)."));
    Ok(out)
}

fn kill(ctx: &ToolContext, org: &OrgState, input: &Value) -> Result<String> {
    require_discovery(org)?;
    dispatch::planner_task(ctx)?;
    let name = s(input, "name");
    let reason = s(input, "reason");
    if reason.is_empty() {
        bail!("kill needs 'reason': which kill condition held and what showed it");
    }
    let line = {
        let mut guard = ctx.state.mission.lock().unwrap();
        let m = guard.as_mut().ok_or_else(|| anyhow!("no mission"))?;
        let line = m.ext.lines.iter_mut().find(|l| l.name.eq_ignore_ascii_case(&name) && l.status == "active").ok_or_else(|| anyhow!("no open line named \"{name}\""))?;
        line.status = "killed".into();
        line.reason = reason.clone();
        let copy = line.clone();
        m.ext.record("line", "agent", &format!("line \"{name}\" killed: {reason}"));
        m.touch();
        copy
    };
    discovery::bury(&org.path(), &line, &org.id)?;
    Ok(format!("Line \"{name}\" is dead and in the graveyard; near-duplicates of it will be refused."))
}
