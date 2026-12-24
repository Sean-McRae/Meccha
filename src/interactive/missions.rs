//! `/mission` (alias `/goal`) and `/answer`: the mission's charter and
//! status, steering controls, questions waiting for the user, decisions
//! made in their absence, and actions held for them.

use super::*;
use crate::mission::{self as m, Control};

/// A section heading after a blank line.
fn section(title: &str, detail: &str, color: bool) {
    write_out("\n");
    if detail.is_empty() {
        out_heading(title, color);
    } else {
        out_heading_with(title, detail, color);
    }
}

fn dot_row(text: &str, color: bool) {
    let width = out_width().saturating_sub(8);
    for (index, part) in theme::wrap_plain(text, width).iter().enumerate() {
        let bullet = if index == 0 { theme::paint_hex(theme::MUTED, theme::glyph::DOT, color) } else { " ".to_string() };
        write_out(&format!("    {bullet} {part}\n"));
    }
}

pub(crate) fn print_mission(agent: &Agent, color: bool) {
    let state = agent.harness_state();
    let Some(mission) = &state.mission else {
        out_note("No mission · /mission <goal> starts one", color);
        return;
    };
    let total = mission.criteria.len();
    let done = mission.done_criteria();
    let mut detail = Vec::new();
    if total > 0 {
        detail.push(format!("{done} of {total} met"));
    }
    if mission.status != "active" {
        detail.push(mission.status.clone());
    }
    if mission.ext.tighten && mission.is_live() {
        detail.push("tightening".to_string());
    }
    let facts = mission.facts.len() + mission.artifacts.len();
    if facts > 0 {
        detail.push(format!("{facts} finding{} recorded", if facts == 1 { "" } else { "s" }));
    }
    out_heading_with("Mission", &detail.join(" · "), color);
    let width = out_width().saturating_sub(8);
    for part in theme::wrap_plain(mission.goal.trim(), width + 2) {
        write_out(&format!("    {}\n", theme::paint_hex(theme::TEXT, &part, color)));
    }
    if mission.status == "impossible" && !mission.outcome.is_empty() {
        for part in theme::wrap_plain(&format!("Judged impossible: {}", mission.outcome.trim()), width + 2) {
            write_out(&format!("    {}\n", theme::paint_hex(theme::WARNING, &part, color)));
        }
    }
    if let Some(charter) = &mission.ext.charter {
        write_out("\n");
        let mut rows: Vec<(&str, String)> = Vec::new();
        let by = if charter.promoted { "sized by Meccha" } else { "set by you" };
        rows.push(("charter", format!("v{} · {by}", charter.version)));
        if !charter.estimate.is_empty() {
            rows.push(("estimate", charter.estimate.clone()));
        }
        if let Some(pace) = m::pace_line(mission) {
            rows.push(("budget", pace));
        }
        if !charter.stop_rule.is_empty() {
            rows.push(("stop rule", charter.stop_rule.clone()));
        }
        if !charter.non_goals.is_empty() {
            rows.push(("non-goals", charter.non_goals.join(" · ")));
        }
        if mission.ext.unattended {
            rows.push(("unattended", "on · questions are decided at once".to_string()));
        }
        if !charter.mode.is_empty() {
            let cycle = mission.ext.org.as_ref().map(|o| format!(" · cycle {}", o.cycle)).unwrap_or_default();
            rows.push(("mode", format!("{}{cycle} · /org", charter.mode)));
        }
        if !charter.oracles.is_empty() {
            rows.push(("oracles", charter.oracles.join(" · ")));
        }
        if !charter.metric.is_empty() {
            rows.push(("metric", format!("{} ({})", charter.metric, if charter.metric_goal == "min" { "lower is better" } else { "higher is better" })));
        }
        out_kv(&rows, color);
    }
    if !mission.criteria.is_empty() {
        write_out("\n");
        for criterion in mission.criteria.iter().take(12) {
            let (status, note) = if criterion.is_met() {
                ("done", String::new())
            } else if criterion.status == "done" {
                ("in_progress", format!("  {}", criterion.state_label().trim_start_matches("done · ")))
            } else {
                (criterion.status.as_str(), String::new())
            };
            let text = theme::truncate_visible(&criterion.text, width.saturating_sub(theme::str_width(&note)));
            write_out(&format!(
                "    {}{}\n",
                crate::render::checklist_row(status, &text, color),
                theme::paint_hex(theme::MUTED, &note, color)
            ));
        }
        if mission.criteria.len() > 12 {
            write_out(&theme::status_note(&format!("  … +{} more", mission.criteria.len() - 12), color));
        }
    }
    // What Meccha measured itself, beside the agent's claims above.
    if mission.measured.tool_calls > 0 || !mission.measured.checks.is_empty() || mission.sealed_checks > 0 {
        section("Measured", "by Meccha, not claimed", color);
        for line in mission.measured.detail_lines(mission).iter().take(8) {
            dot_row(line, color);
        }
        if mission.sealed_checks > 0 {
            dot_row(&format!("{} sealed check{} · run by Meccha at the audit", mission.sealed_checks, if mission.sealed_checks == 1 { "" } else { "s" }), color);
        }
        // The last harness-observed progress (accounting, never a stop rule).
        if let Some(progress) = mission.measured.last_progress.as_ref() {
            if let Some(age) = crate::harness::progress_age(progress, chrono::Utc::now()) {
                dot_row(&format!("Last progress  {age} · {}", progress.what), color);
            }
        }
    }
    // What stands between the criteria above and done.
    if let Some(audit) = mission.autonomy.audits.last().filter(|a| a.verdict != "met" && mission.is_live()) {
        use crate::autonomy::audit::AssertionResult;
        section("Last audit", &format!("round {} · not confirmed", audit.round), color);
        let failed = audit.assertions.iter().filter(|a| a.result != AssertionResult::Passed).map(|a| {
            let what = if a.expect.is_empty() { &a.evidence } else { &a.expect };
            format!("{} {}{}", a.id, if a.result == AssertionResult::Failed { "failed" } else { "untested" }, if what.is_empty() { String::new() } else { format!(" · {what}") })
        });
        let gaps: Vec<String> = failed.chain(audit.omitted.iter().map(|o| format!("Omitted · {o}"))).collect();
        for gap in gaps.iter().take(5) {
            dot_row(gap, color);
        }
        if gaps.is_empty() {
            dot_row(&pluralize(audit.gaps, "gap"), color);
        } else if gaps.len() > 5 {
            write_out(&theme::status_note(&format!("  … +{} more", gaps.len() - 5), color));
        }
    }
    let pending = mission.ext.pending_questions();
    if !pending.is_empty() {
        section("Needs you", "/answer", color);
        let store = crate::talk::store_for(&agent.runtime.cwd);
        for q in pending {
            let when = if let Some(answer) = store.exists().then(|| crate::talk::human_answer(&store, &q.id, &q.asked_at)).flatten() {
                format!("answered: {answer} · Meccha reads it at its next step")
            } else if q.status == "awaiting_human" {
                "critical, stays with you".to_string()
            } else {
                let left = q.remaining_secs();
                if left > 0 { format!("default {} in {}", q.default, m::short_duration(left)) } else { format!("deciding · default {}", q.default) }
            };
            dot_row(&format!("{} {}: {} · {when}", q.id, q.header, q.question), color);
        }
    }
    if !mission.ext.decisions.is_empty() {
        let unseen = mission.ext.unseen_decisions().len();
        section("Decided without you", &if unseen > 0 { format!("{unseen} new · /mission decisions") } else { "/mission decisions".to_string() }, color);
        for d in mission.ext.decisions.iter().rev().take(4) {
            let state = if d.overruled.is_empty() { String::new() } else { format!(" · overruled: {}", d.overruled) };
            dot_row(&format!("{} {} → {}{state}", d.id, d.question, d.decision), color);
        }
    }
    let held = mission.ext.pending_held();
    if !held.is_empty() {
        section("Held for you", "/mission held", color);
        for h in held {
            dot_row(&format!("{} {} · {}", h.id, h.summary, h.reason), color);
        }
    }
    let lines: Vec<&m::LineOfWork> = mission.ext.lines.iter().filter(|l| l.status == "active").collect();
    if !lines.is_empty() {
        section("Lines of work", "", color);
        for l in lines {
            let kill = if l.kill.is_empty() { String::new() } else { format!(" · kill if {}", l.kill) };
            dot_row(&format!("{}{kill}", l.name), color);
        }
    }
    let steers: Vec<&m::LogEntry> = mission.ext.log.iter().filter(|e| e.kind == "steer").collect();
    if !steers.is_empty() {
        section("Steering", "in the decision log for every agent", color);
        for e in steers.iter().rev().take(3).collect::<Vec<_>>().into_iter().rev() {
            dot_row(&format!("{} {}", m::clock(&e.at), e.text), color);
        }
    }
    if !mission.ext.best.is_empty() {
        section("Best so far", "", color);
        dot_row(&mission.ext.best, color);
    }
    for (label, items) in [("Next", &mission.next_steps), ("Blocked by", &mission.blockers)] {
        if items.is_empty() || mission.status == "done" {
            continue;
        }
        section(label, "", color);
        for item in items.iter().take(5) {
            dot_row(item, color);
        }
        if items.len() > 5 {
            write_out(&theme::status_note(&format!("  … +{} more", items.len() - 5), color));
        }
    }
    write_out("\n");
    if mission.is_live() {
        out_note("/mission edit · pause · tighten · stop · decisions · held", color);
    } else if mission.status == "paused" {
        out_note("/mission resume continues it · /mission stop ends it with a report", color);
    } else {
        out_note("/mission <goal> starts a new one · /mission clear removes this one", color);
    }
}

/// `/mission` subcommands (name and arguments, description): the usage line
/// and the composer's argument menu both come from here.
pub(crate) const SUBCOMMANDS: &[(&str, &str)] = &[
    ("status", "Show the mission, its lines, and what it waits on"),
    ("edit [field value]", "Change the charter: goal, budget, done-when, mode"),
    ("pause", "Pause the running mission"),
    ("resume", "Continue a paused mission"),
    ("tighten", "Finish what is in flight, then write the final report"),
    ("stop", "Stop the mission and print its report"),
    ("decisions", "Decisions the mission made on its own"),
    ("overrule <D1> <answer>", "Overrule a decision and redo the work after it"),
    ("held", "Actions held for your approval"),
    ("approve <id>", "Approve a held action"),
    ("deny <id>", "Deny a held action"),
    ("unattended on|off", "Let the mission run without asking"),
    ("config", "Show the mission settings"),
    ("seal <command>", "Add a check Meccha runs at the audit, hidden from agents"),
    ("unseal", "Remove the sealed checks"),
    ("clear", "Remove the mission (todos and tasks remain)"),
];

fn usage() -> String {
    let subs: Vec<&str> = SUBCOMMANDS.iter().map(|(name, _)| *name).collect();
    format!("/mission <goal> · {}", subs.join(" · "))
}

/// `/mission …` (and `/goal …`).
pub(crate) async fn mission_command(agent: &mut Agent, args: &str, verbose: bool, color: bool) -> Result<()> {
    let trimmed = args.trim();
    let (head, rest) = trimmed.split_once(char::is_whitespace).map(|(h, r)| (h, r.trim())).unwrap_or((trimmed, ""));
    let has_mission = agent.state.mission.lock().unwrap().is_some();
    let needs_mission = |color: bool| {
        out_note("No mission · /mission <goal> starts one", color);
    };
    match head.to_ascii_lowercase().as_str() {
        "" | "status" | "show" => print_mission(agent, color),
        "help" => out_usage(&usage(), color),
        "clear" | "off" | "reset" => {
            if !has_mission {
                needs_mission(color);
            } else {
                agent.clear_mission()?;
                out_ok("Mission cleared · todos and tasks remain", color);
            }
        }
        "config" | "settings" => print_mission_settings(agent, color),
        "pause" | "resume" | "stop" | "tighten" if !has_mission => needs_mission(color),
        "pause" => match agent.apply_control(&None, Control::Pause) {
            Some(_) => out_ok_hint("Mission paused", "/mission resume continues it", color),
            None => out_note("The mission is not running", color),
        },
        "resume" => match agent.apply_control(&None, Control::Resume) {
            None if agent.state.mission.lock().unwrap().as_ref().is_some_and(|m| m.status == "active") => {
                out_ok("Mission resumed", color);
                run_one_interactive_turn(agent, "<mission_resume>\nThe user resumed the mission. Continue from the ledger: re-read it, check the workspace, then take the next step.\n</mission_resume>", verbose, color).await;
            }
            _ => out_note("The mission is not paused", color),
        },
        "tighten" => {
            agent.apply_control(&None, Control::Tighten);
            out_ok_hint("Tightening", "Meccha finishes what is in flight, then writes the final report", color);
            run_one_interactive_turn(agent, "<mission_tighten>\nThe user asked to tighten the mission: finish what is in flight, start nothing new, record the evidence you have, then end your turn. Meccha writes the final report.\n</mission_tighten>", verbose, color).await;
        }
        "stop" => match agent.apply_control(&None, Control::Stop) {
            Some(report) => {
                out_ok("Mission stopped", color);
                write_out("\n");
                for line in report.lines() {
                    write_out(&format!("  {}\n", theme::paint_hex(theme::TEXT, line, color)));
                }
            }
            None => out_note("The mission is not running", color),
        },
        "edit" => edit_command(agent, rest, color)?,
        "unattended" => {
            if !has_mission {
                needs_mission(color);
            } else {
                let value = if rest.is_empty() { "on" } else { rest };
                let change = agent.state.mission.lock().unwrap().as_mut().map(|mission| m::edit_charter(mission, "unattended", value)).transpose()?;
                agent.persist_harness_state()?;
                out_ok(&format!("Charter updated · {}", change.unwrap_or_default()), color);
            }
        }
        "decisions" => decisions_command(agent, verbose, color).await?,
        "overrule" => {
            let (id, answer) = rest.split_once(char::is_whitespace).map(|(a, b)| (a.trim(), b.trim())).unwrap_or((rest, ""));
            if id.is_empty() || answer.is_empty() {
                out_usage("/mission overrule <D1> <your answer>", color);
            } else {
                overrule_and_redo(agent, id, answer, verbose, color).await?;
            }
        }
        "held" => held_command(agent, color).await?,
        "approve" | "deny" => {
            if rest.is_empty() {
                out_usage("/mission approve <id> · /mission deny <id>", color);
            } else {
                resolve_held(agent, rest, head.eq_ignore_ascii_case("approve"), color).await?;
            }
        }
        "seal" if rest.is_empty() => out_usage("/mission seal <command> · a check Meccha runs itself at the audit, hidden from agents", color),
        "seal" => {
            let count = agent.add_sealed_check(rest)?;
            out_ok_hint(&format!("Sealed check added · {count} in this session"), "Meccha runs it at the audit · agents cannot read or change it", color);
        }
        "unseal" => {
            agent.clear_sealed_checks()?;
            out_ok("Sealed checks removed", color);
        }
        _ => {
            agent.set_mission_goal(trimmed)?;
            out_ok_hint("Mission started", "Meccha works until an audit confirms the goal is met", color);
            run_one_interactive_turn(agent, trimmed, verbose, color).await;
        }
    }
    Ok(())
}

fn edit_command(agent: &mut Agent, rest: &str, color: bool) -> Result<()> {
    if agent.state.mission.lock().unwrap().is_none() {
        out_note("No mission · /mission <goal> starts one", color);
        return Ok(());
    }
    let (field, value) = rest.split_once(char::is_whitespace).map(|(a, b)| (a.trim(), b.trim())).unwrap_or((rest, ""));
    if field.is_empty() {
        out_heading("Edit the charter", color);
        out_list(
            &[
                (String::new(), "goal <text>".into(), "Replace the goal".into()),
                (String::new(), "budget <90m|3h|2d|none>".into(), "Wall-clock budget".into()),
                (String::new(), "tokens <500k|none>".into(), "Token budget".into()),
                (String::new(), "stop <rule|none>".into(), "When an open-ended goal stops".into()),
                (String::new(), "nongoal <text>".into(), "Add a non-goal".into()),
                (String::new(), "nongoals <a; b|none>".into(), "Replace the non-goals".into()),
                (String::new(), "unattended <on|off>".into(), "Decide questions at once".into()),
                (String::new(), "mode <organized|discovery|none>".into(), "Run it as an organization (/org)".into()),
                (String::new(), "oracle <command>".into(), "Add a check that gates merges".into()),
                (String::new(), "metric <command|none>".into(), "The number discovery optimizes".into()),
            ],
            color,
        );
        write_out("\n");
        out_note("Every edit is a new charter version in the decision log · agents see it on their next request and at the next shift", color);
        return Ok(());
    }
    let change = {
        let mut guard = agent.state.mission.lock().unwrap();
        let mission = guard.as_mut().expect("checked above");
        let change = m::edit_charter(mission, field, value)?;
        if let Some(notice) = crate::org::ensure(mission, &agent.runtime.cwd, &agent.runtime.loaded.settings.org) {
            write_out(&theme::status_note(&notice, color));
        }
        change
    };
    agent.persist_harness_state()?;
    let version = agent.state.mission.lock().unwrap().as_ref().and_then(|m| m.ext.charter.as_ref().map(|c| c.version)).unwrap_or(1);
    out_ok_hint(&format!("Charter v{version} · {change}"), "every agent sees it from its next request", color);
    Ok(())
}

fn print_mission_settings(agent: &Agent, color: bool) {
    let s = &agent.runtime.loaded.settings.missions;
    let attended = s.deadline_secs(false);
    let unattended = s.deadline_secs(true);
    out_heading("Missions", color);
    let models = if s.collective_models.is_empty() { format!("{} (the session's)", agent.model) } else { s.collective_models.join(", ") };
    out_kv(
        &[
            ("questions", if attended == 0 { "decided at once".to_string() } else { format!("wait {} for you", m::short_duration(attended as i64)) }),
            ("unattended", if unattended == 0 { "decided at once".to_string() } else { format!("wait {}", m::short_duration(unattended as i64)) }),
            ("away after", format!("{} without focus or a key · then unattended", m::short_duration(s.away_after() as i64))),
            ("advisers", format!("{} independent, then a judge", s.collective())),
            ("models", models),
            ("this run", if agent.runtime.unattended { "unattended".to_string() } else { "attended".to_string() }),
        ],
        color,
    );
    write_out("\n");
    out_note("settings.json \"missions\": questionDeadlineSecs, unattendedDeadlineSecs, awayAfterSecs, collectiveSize (3–5), collectiveModels", color);
}

/// The settings row `/config` shows.
pub(crate) fn mission_settings_line(agent: &Agent) -> String {
    let s = &agent.runtime.loaded.settings.missions;
    let attended = s.deadline_secs(false);
    let wait = if attended == 0 { "decided at once".to_string() } else { format!("wait {} while you're here", m::short_duration(attended as i64)) };
    format!("{wait}, then {} advisers decide", s.collective())
}

async fn decisions_command(agent: &mut Agent, verbose: bool, color: bool) -> Result<()> {
    let decisions: Vec<m::DecisionRecord> = agent.state.mission.lock().unwrap().as_ref().map(|m| m.ext.decisions.clone()).unwrap_or_default();
    if decisions.is_empty() {
        out_note("No decisions were made without you", color);
        return Ok(());
    }
    // Seen now.
    if let Some(mission) = agent.state.mission.lock().unwrap().as_mut() {
        for d in mission.ext.decisions.iter_mut() {
            d.seen = true;
        }
    }
    agent.persist_harness_state()?;
    let rows: Vec<(String, String)> = decisions
        .iter()
        .rev()
        .map(|d| {
            let state = if d.overruled.is_empty() { d.method.clone() } else { format!("overruled → {}", d.overruled) };
            let votes: Vec<&str> = d.votes.iter().map(|v| if v.choice.is_empty() { "–" } else { v.choice.as_str() }).collect();
            let votes = if votes.is_empty() { String::new() } else { format!(" · advisers {}", votes.join(", ")) };
            (format!("{} {}", d.id, d.decision), format!("{} · {} · {state}{votes}", d.question, m::clock(&d.at)))
        })
        .collect();
    let open: Vec<&m::DecisionRecord> = decisions.iter().rev().collect();
    match pick_with("Decided without you", Some("Overrule one?"), &rows, None, color) {
        Picked::Chosen(index) => {
            let d = open[index].clone();
            if !d.overruled.is_empty() {
                out_note(&format!("{} was already overruled", d.id), color);
                return Ok(());
            }
            let mut options: Vec<(String, String)> = d.options.iter().filter(|o| **o != d.decision).map(|o| (o.clone(), String::new())).collect();
            options.push(("Keep it".to_string(), format!("{} stays", d.decision)));
            match pick_with(&format!("Overrule {}", d.id), Some(&format!("{} · rolls back to its checkpoint and redoes the work", d.question)), &options, None, color) {
                Picked::Chosen(i) if i + 1 < options.len() => {
                    let answer = options[i].0.clone();
                    overrule_and_redo(agent, &d.id, &answer, verbose, color).await?;
                }
                _ => {}
            }
        }
        Picked::Cancelled => {}
        Picked::Unavailable => {
            out_heading("Decided without you", color);
            for d in open {
                dot_row(&format!("{} {} → {} · {}", d.id, d.question, d.decision, d.judge), color);
                for row in &d.readout {
                    dot_row(&format!("  check: {row}"), color);
                }
                for (i, v) in d.votes.iter().enumerate() {
                    let lens = if v.lens.is_empty() { String::new() } else { format!(", {} lens", v.lens) };
                    let held = v.claims.iter().filter(|c| c.verified).count();
                    let claims = if v.claims.is_empty() { String::new() } else { format!(" · {held}/{} claims confirmed", v.claims.len()) };
                    dot_row(&format!("  adviser {} ({}{lens}): {} — {}{claims}", i + 1, v.model, v.choice, v.why), color);
                }
                for row in &d.audit {
                    dot_row(&format!("  audit: {row}"), color);
                }
                if !d.checkpoint.is_empty() {
                    dot_row(&format!("  checkpoint {}", &d.checkpoint[..d.checkpoint.len().min(10)]), color);
                }
            }
            write_out("\n");
            out_note("/mission overrule <D1> <answer> rolls back to its checkpoint and redoes the work", color);
        }
    }
    Ok(())
}

async fn overrule_and_redo(agent: &mut Agent, id: &str, answer: &str, verbose: bool, color: bool) -> Result<()> {
    let message = agent.overrule(id, answer)?;
    agent.overrule_on_talk(id, answer);
    out_ok_hint(&format!("Overruled {id} · {answer}"), "rolled back to its checkpoint · Meccha redoes the work", color);
    run_one_interactive_turn(agent, &message, verbose, color).await;
    Ok(())
}

async fn held_command(agent: &mut Agent, color: bool) -> Result<()> {
    let pending = crate::daemon::held::pending(&agent.session_dir);
    if pending.is_empty() {
        out_note("No actions are held for you", color);
        return Ok(());
    }
    let rows: Vec<(String, String)> = pending
        .iter()
        .map(|h| (format!("{} {}", h.id, if h.target.is_empty() { h.tool.clone() } else { h.target.clone() }), format!("{} · {}", h.reason, m::clock(&h.at))))
        .collect();
    match pick_with("Held for you", Some("Which action?"), &rows, None, color) {
        Picked::Chosen(index) => {
            let h = pending[index].clone();
            let choices = vec![("Approve and run it now".to_string(), String::new()), ("Deny".to_string(), String::new()), ("Decide later".to_string(), String::new())];
            // The whole command, not the list's shortened line (V10), and
            // what the session had read when it was held.
            let mut question = h.whole_target();
            if !h.sources.is_empty() {
                question.push_str(&format!("\n(held after reading {})", h.sources.join(", ")));
            }
            match pick_with(&format!("{} {}", h.id, h.tool), Some(&question), &choices, None, color) {
                Picked::Chosen(0) => resolve_held(agent, &h.id, true, color).await?,
                Picked::Chosen(1) => resolve_held(agent, &h.id, false, color).await?,
                _ => {}
            }
        }
        Picked::Cancelled => {}
        Picked::Unavailable => {
            out_heading("Held for you", color);
            for h in &pending {
                dot_row(&format!("{} {}({}) · {}", h.id, h.tool, h.target, h.reason), color);
            }
            write_out("\n");
            out_note("/mission approve <id> runs it · /mission deny <id> drops it", color);
        }
    }
    Ok(())
}

/// Approve (run it now, as the user) or deny a held action; the agent is
/// told either way. The same as pressing it in `/inbox`.
async fn resolve_held(agent: &mut Agent, id: &str, approve: bool, color: bool) -> Result<()> {
    let Some((note, result, ok)) = agent.resolve_held_action(id, approve).await else {
        out_note(&format!("No held action {id} · /inbox lists them"), color);
        return Ok(());
    };
    agent.add_context_message(note);
    if let Some(refused) = result.strip_prefix("Not run: ").filter(|_| approve && !ok) {
        out_err(&format!("{id} cannot run · {refused}"), color);
    } else if approve {
        if ok {
            out_ok(&format!("Approved {id} · ran it"), color);
        } else {
            out_err(&format!("Approved {id} · it failed"), color);
        }
        for line in crate::tools::truncate_text(&result, 800).lines().take(12) {
            write_out(&format!("    {}\n", theme::paint_hex(theme::MUTED, line, color)));
        }
    } else {
        out_ok(&format!("Denied {id}"), color);
    }
    Ok(())
}

/// `/answer`: answer the questions waiting for you (a dialog), or
/// `/answer Q1 <option or text>`.
pub(crate) async fn answer_command(agent: &mut Agent, args: &str, verbose: bool, color: bool) -> Result<()> {
    let pending: Vec<m::PendingQuestion> = agent
        .state
        .mission
        .lock()
        .unwrap()
        .as_ref()
        .map(|mi| mi.ext.questions.iter().filter(|q| q.is_pending() || q.status == "decided").cloned().collect())
        .unwrap_or_default();
    let args = args.trim();
    let mut answers: Vec<(String, String)> = Vec::new();
    if let Some((id, text)) = args.split_once(char::is_whitespace) {
        answers.push((id.trim().to_string(), text.trim().to_string()));
    } else if !args.is_empty() {
        out_usage("/answer · /answer <Q1> <option number, label or text>", color);
        return Ok(());
    } else {
        let waiting: Vec<&m::PendingQuestion> = pending.iter().filter(|q| q.is_pending()).collect();
        if waiting.is_empty() {
            out_note("No questions are waiting for you", color);
            return Ok(());
        }
        match agent.prompter.ask_question(&m::dialog_input(&waiting)) {
            Ok(text) => {
                let store = crate::talk::store_for(&agent.runtime.cwd);
                let mut settled = false;
                for (q, answer) in waiting.iter().zip(m::dialog_answers(&text)) {
                    // Answered elsewhere while this dialog was open: that
                    // answer was accepted, so it stands.
                    match store.exists().then(|| crate::talk::human_answer(&store, &q.id, &q.asked_at)).flatten() {
                        Some(given) => {
                            settled = true;
                            out_note(&format!("{} was already answered: {given} · from another terminal · /answer {} <answer> changes it", q.id, q.id), color);
                        }
                        None => answers.push((q.id.clone(), answer)),
                    }
                }
                if settled && answers.is_empty() {
                    supervise::continue_with_decisions(agent, verbose, color).await;
                    return Ok(());
                }
            }
            Err(_) => return Ok(()),
        }
    }
    let mut messages = Vec::new();
    for (id, answer) in answers {
        match agent.answer_from_user(&id, &answer) {
            Ok(text) => {
                out_ok(&format!("Answered {id} · {}", agent.answer_given(&id, &answer)), color);
                messages.push(text);
            }
            Err(err) => out_failure(&err, color),
        }
    }
    if !messages.is_empty() && agent.state.mission.lock().unwrap().as_ref().is_some_and(|mi| mi.is_live()) {
        run_one_interactive_turn(agent, &messages.join("\n\n"), verbose, color).await;
    } else {
        for message in messages {
            agent.add_context_message(message);
        }
    }
    Ok(())
}

/// One line under the open-work strip when something is there to look at:
/// `2 to review · /inbox` (decisions made without you, agents' reports).
/// What needs you is the footer's.
pub(crate) fn mission_review(agent: &Agent) -> Option<String> {
    let unseen = agent.state.mission.lock().unwrap().as_ref().map_or(0, |m| m.ext.unseen_decisions().len());
    // Before anything reached Talk (or outside git), the mission's own count.
    let n = super::inbox::to_review(agent).max(unseen);
    (n > 0).then(|| format!("{n} to review · /inbox"))
}
