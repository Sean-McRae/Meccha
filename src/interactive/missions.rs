//! `/mission` (alias `/goal`) and `/answer`: the mission's charter and
//! status, steering controls, questions waiting for the user, decisions
//! made in their absence, and actions held for them.

use super::*;
use crate::mission::{self as m, Control};

fn dot_row(text: &str, color: bool) {
    if live::on() {
        return page::items(&[(String::new(), String::new(), text.to_string())]);
    }
    let width = out_width().saturating_sub(8);
    for (index, part) in theme::wrap_plain(text, width).iter().enumerate() {
        let bullet = if index == 0 { theme::paint_hex(theme::MUTED, theme::glyph::DOT, color) } else { " ".to_string() };
        write_out(&format!("    {bullet} {part}\n"));
    }
}

/// No mission of this session's own: the background ones in this folder.
fn print_background(agent: &Agent, color: bool) {
    let here: Vec<crate::trail::Face> = crate::attention::faces().into_iter().filter(|f| std::path::Path::new(&f.cwd) == agent.runtime.cwd).collect();
    if here.is_empty() {
        out_note("No mission · /mission <goal> starts one", color);
        return;
    }
    let now = chrono::Utc::now();
    let items = crate::attention::items();
    out_heading_with("Missions", "in the background", color);
    if live::on() {
        let waits = |face: &crate::trail::Face| items.iter().filter(|i| i.needs_you() && i.mission == face.mission).count();
        page::table(
            &["Mission", "Goals", "Time", "State", "Needs you"],
            &here.iter().map(|f| vec![f.goal.clone(), f.count().unwrap_or_default(), f.time(now), f.stage.word().to_string(), waits(f).to_string()]).collect::<Vec<_>>(),
        );
        page::note("/inbox shows what waits for you.");
        return page::data("missions", json!({"missions": here.iter().map(|f| json!({"id": f.mission, "goal": f.goal, "state": f.stage, "started_at": f.started_at, "needs_you": waits(f)})).collect::<Vec<_>>()}));
    }
    for face in &here {
        let waiting = items.iter().filter(|i| i.needs_you() && i.mission == face.mission).count();
        let mut facts: Vec<String> = [face.count(), Some(face.time(now))].into_iter().flatten().collect();
        facts.push(face.stage.word().to_string());
        let facts = facts.join(" · ");
        let room = out_width().saturating_sub(4 + theme::str_width(&facts) + 3).max(16);
        let waits = if waiting > 0 { theme::paint_hex(theme::WARNING, &format!(" · {waiting} need{} you", if waiting == 1 { "s" } else { "" }), color) } else { String::new() };
        write_out(&format!("    {}   {}{waits}\n", theme::paint_hex(theme::TEXT, &theme::truncate_visible(&face.goal, room), color), theme::paint_hex(theme::MUTED, &facts, color)));
    }
    write_out("\n");
    out_note("↓ opens one · /inbox shows what waits for you", color);
}

/// `/mission`: full screen and live, or as lines where there is no screen.
async fn show_mission(agent: &mut Agent, verbose: bool, color: bool) -> Result<()> {
    if agent.state.mission.lock().unwrap().is_none() {
        print_background(agent, color);
        return Ok(());
    }
    crate::attention::set_session_dir(&agent.session_dir);
    let mut page = super::mission_page::MissionPage::new(false, &agent.runtime.cwd, color);
    if !crate::page::show(&mut page, color) {
        print_mission(agent, color);
        return Ok(());
    }
    if let Some(item) = page.left.open {
        Box::pin(super::supervise::attend_item(agent, item, verbose, color)).await?;
    }
    for command in page.left.commands {
        Box::pin(handle_slash(agent, &command, color, verbose)).await?;
    }
    Ok(())
}

/// `/mission status`: the page's lines, in the transcript.
pub(crate) fn print_mission(agent: &Agent, color: bool) {
    use super::mission_page as shows;
    let state = agent.harness_state();
    let Some(mission) = &state.mission else {
        print_background(agent, color);
        return;
    };
    crate::attention::set_session_dir(&agent.session_dir);
    let shown = shows::Shown { mission, face: crate::trail::Face::of(mission, "", &agent.runtime.cwd.display().to_string()).at_rest(true), items: shows::own_items(), now: None, at: chrono::Utc::now() };
    if live::on() {
        shows::say(&shown);
        let mut facts = mission_facts(mission);
        facts["phase"] = json!(shown.face.stage);
        facts["sends"] = json!(m::grants::sends_facts(mission, &agent.session_dir));
        facts["held"] = json!(crate::daemon::held::pending(&agent.session_dir).iter().map(held_facts).collect::<Vec<_>>());
        return page::data("mission", facts);
    }
    let width = out_width();
    let mut lines = shows::head(&shown, None, width, color);
    lines.push(String::new());
    lines.extend(shows::body(&shown, width, color));
    for line in lines {
        write_out(&format!("{line}\n"));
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

/// A mission, with what can be done about it now.
fn mission_facts(mission: &crate::harness::Mission) -> Value {
    let mut actions = Vec::new();
    if mission.is_live() {
        actions.extend([page::action("Pause", "/mission pause"), page::action("Tighten", "/mission tighten")]);
    }
    if mission.status == "paused" {
        actions.push(page::action("Resume", "/mission resume"));
    }
    if mission.is_live() || mission.status == "paused" {
        actions.push(page::action("Stop", "/mission stop"));
    } else {
        actions.push(page::action("Clear", "/mission clear"));
    }
    if !mission.base_commit.is_empty() {
        actions.push(page::action("Changes", "/diff mission"));
    }
    json!({
        "goal": mission.goal, "status": mission.status, "started_at": mission.created_at, "criteria": mission.criteria,
        "next": mission.next_steps, "blockers": mission.blockers, "outcome": mission.outcome, "charter": mission.ext.charter,
        "decisions": mission.ext.decisions.iter().map(decision_facts).collect::<Vec<_>>(),
        "questions": mission.ext.pending_questions(),
        "actions": actions,
    })
}

fn held_facts(h: &crate::daemon::held::HeldAction) -> Value {
    let mut actions = vec![page::action("Approve", format!("/mission approve {}", h.id))];
    if !h.reach.is_once() {
        actions.push(page::action("Approve calls like it for this mission", format!("/mission always {}", h.id)));
    }
    actions.push(page::action("Deny", format!("/mission deny {}", h.id)));
    json!({"id": h.id, "tool": h.tool, "target": theme::reveal_controls(&h.whole_target()), "reason": h.reason, "at": h.at, "sources": h.sources, "actions": actions})
}

fn decision_facts(d: &m::DecisionRecord) -> Value {
    let others = d.options.iter().filter(|o| d.overruled.is_empty() && **o != d.decision);
    let actions: Vec<Value> = others.map(|o| page::action(&format!("Overrule: {o}"), format!("/mission overrule {} {o}", d.id))).collect();
    let mut facts = serde_json::to_value(d).unwrap_or_default();
    facts["actions"] = json!(actions);
    facts
}

/// `/mission` subcommands (name and arguments, description): the usage line
/// and the composer's argument menu both come from here.
pub(crate) const SUBCOMMANDS: &[(&str, &str)] = &[
    ("status", "Print the mission here (/mission alone opens it full screen)"),
    ("edit [field value]", "Change the charter: goal, budget, done-when, mode"),
    ("pause", "Pause the running mission"),
    ("resume", "Continue a paused mission"),
    ("tighten", "Finish what is in flight, then write the final report"),
    ("stop", "Stop the mission and print its report"),
    ("decisions", "Decisions the mission made on its own"),
    ("overrule <D1> <answer>", "Overrule a decision and redo the work after it"),
    ("held", "Actions held for your approval"),
    ("approve <id>", "Approve a held action"),
    ("always <id>", "Approve it, and calls like it for this mission"),
    ("deny <id>", "Deny a held action"),
    ("commands on|off", "Run commands in this project without asking while you are away"),
    ("sending off", "Ask before everything it sends again"),
    ("unattended on|off", "Decide questions without waiting for you"),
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
        "" => show_mission(agent, verbose, color).await?,
        "status" | "show" => print_mission(agent, color),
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
                run_command_turn(agent, "", "<mission_resume>\nThe user resumed the mission. Continue from the ledger: re-read it, check the workspace, then take the next step.\n</mission_resume>", verbose, color).await;
            }
            _ => out_note("The mission is not paused", color),
        },
        "tighten" => {
            agent.apply_control(&None, Control::Tighten);
            out_ok_hint("Tightening", "Meccha finishes what is in flight, then writes the final report", color);
            run_command_turn(agent, "", "<mission_tighten>\nThe user asked to tighten the mission: finish what is in flight, start nothing new, record the evidence you have, then end your turn. Meccha writes the final report.\n</mission_tighten>", verbose, color).await;
        }
        "stop" => match agent.apply_control(&None, Control::Stop) {
            Some(report) => {
                out_ok("Mission stopped", color);
                write_out("\n");
                if live::on() {
                    page::prose(&report, false);
                } else {
                    for line in report.lines() {
                        write_out(&format!("  {}\n", theme::paint_hex(theme::TEXT, line, color)));
                    }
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
        "commands" if !has_mission => needs_mission(color),
        "commands" => {
            let on = !matches!(rest.to_ascii_lowercase().as_str(), "off" | "no" | "false");
            agent.allow_commands(on);
            if on {
                out_ok_hint("Commands in this project run while you are away", "pushes, deploys and messages still wait for you", color);
            } else {
                out_ok("Commands wait for you while you are away", color);
            }
        }
        "sending" if !has_mission => needs_mission(color),
        "sending" if matches!(rest.to_ascii_lowercase().as_str(), "off" | "no" | "false") => {
            agent.withdraw_sends();
            out_ok("Everything this mission sends waits for you again", color);
        }
        // Only for what it asked for by name: a yes to all of it is a rule.
        "sending" => out_usage("/mission sending off", color),
        "decisions" => decisions_command(agent, verbose, color).await?,
        "overrule" => {
            let (id, answer) = rest.split_once(char::is_whitespace).map(|(a, b)| (a.trim(), b.trim())).unwrap_or((rest, ""));
            if id.is_empty() || answer.is_empty() {
                out_usage("/mission overrule <D1> <your answer>", color);
            } else {
                overrule_and_redo(agent, id, answer, verbose, color).await?;
            }
        }
        "held" => held_command(agent, verbose, color).await?,
        "approve" | "deny" | m::ALWAYS => {
            if head.eq_ignore_ascii_case(m::ALWAYS) {
                agent.allow_like_held(rest);
            }
            if rest.is_empty() {
                out_usage("/mission approve <id> · /mission deny <id>", color);
            } else {
                resolve_held(agent, rest, !head.eq_ignore_ascii_case("deny"), verbose, color).await?;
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
            let allowed = allow::worth_asking(agent.permissions.current_mode()) && allow::ask_commands(color).unwrap_or(false);
            agent.set_mission_goal(trimmed)?;
            if allowed {
                agent.allow_commands(true);
            }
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
            out_note(&notice, color);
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
            ("questions", if attended == 0 { "not waited for · Meccha decides, you can overrule it".to_string() } else { format!("wait {} for you", m::short_duration(attended as i64)) }),
            ("unattended", if unattended == 0 { "decided at once".to_string() } else { format!("wait {}", m::short_duration(unattended as i64)) }),
            ("away after", format!("{} without focus or a key · then unattended", m::short_duration(s.away_after() as i64))),
            ("advisers", format!("{} heard, each on its own; Meccha decides", s.collective())),
            ("models", models),
            ("this run", if agent.runtime.unattended { "unattended".to_string() } else { "attended".to_string() }),
        ],
        color,
    );
    write_out("\n");
    out_note("settings.json \"missions\": questionDeadlineSecs, unattendedDeadlineSecs, awayAfterSecs, collectiveSize (3–5), collectiveModels", color);
    page::data("mission_settings", json!({
        "questions_wait_secs": attended, "unattended_wait_secs": unattended, "away_after_secs": s.away_after(), "advisers": s.collective(),
        "models": if s.collective_models.is_empty() { vec![agent.model.clone()] } else { s.collective_models.clone() },
        "unattended": agent.runtime.unattended,
        "actions": [page::action("Change how long questions wait", "/config questions"), page::action("Change the advisers", "/config advisers")],
    }));
}

/// The settings row `/config` shows.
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
    match browse("Decided without you", Some("Overrule one?"), &rows, None, color) {
        Picked::Chosen(index) => {
            let d = open[index].clone();
            if !d.overruled.is_empty() {
                out_note(&format!("{} was already overruled", d.id), color);
                return Ok(());
            }
            let mut options: Vec<(String, String)> = d.options.iter().filter(|o| **o != d.decision).map(|o| (o.clone(), String::new())).collect();
            options.push(("Keep it".to_string(), format!("{} stays", d.decision)));
            match pick_or_leave(&format!("Overrule {}", d.id), &format!("{} · rolls back to its checkpoint and redoes the work", d.question), &options, color) {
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
                if !d.undo.is_empty() {
                    dot_row(&format!("  undo: {}", d.undo), color);
                }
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
            page::data("decisions", json!({"decisions": decisions.iter().map(decision_facts).collect::<Vec<_>>()}));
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

async fn held_command(agent: &mut Agent, verbose: bool, color: bool) -> Result<()> {
    let pending = crate::daemon::held::pending(&agent.session_dir);
    if pending.is_empty() {
        out_note("No actions are held for you", color);
        return Ok(());
    }
    let rows: Vec<(String, String)> = pending
        .iter()
        .map(|h| (format!("{} {}", h.id, if h.target.is_empty() { h.tool.clone() } else { h.target.clone() }), format!("{} · {}", h.reason, m::clock(&h.at))))
        .collect();
    match browse("Held for you", Some("Which action?"), &rows, None, color) {
        Picked::Chosen(index) => {
            let h = pending[index].clone();
            let choices = vec![("Approve".to_string(), "Meccha looks again and does it".to_string()), ("Deny".to_string(), String::new()), ("Decide later".to_string(), String::new())];
            // The whole command, not the list's shortened line (V10), and
            // what the session had read when it was held.
            let mut question = h.whole_target();
            if !h.sources.is_empty() {
                question.push_str(&format!("\n(held after reading {})", h.sources.join(", ")));
            }
            match pick_or_leave(&format!("{} {}", h.id, h.tool), &question, &choices, color) {
                Picked::Chosen(0) => resolve_held(agent, &h.id, true, verbose, color).await?,
                Picked::Chosen(1) => resolve_held(agent, &h.id, false, verbose, color).await?,
                _ => {}
            }
        }
        Picked::Cancelled => {}
        Picked::Unavailable if live::on() => {
            page::heading("Held for you", &pluralize(pending.len(), "action"));
            for h in &pending {
                page::say(&format!("### {} · {}\n\n{}\n\n{}", page::line(&h.id), page::line(&h.tool), page::code("", &theme::reveal_controls(&h.whole_target())), page::line(&h.reason)));
                if !h.sources.is_empty() {
                    page::note(&format!("Held after reading {}", h.sources.join(", ")));
                }
            }
            page::note("/mission approve <id> lets Meccha do it · /mission deny <id> drops it");
            page::data("held", json!({"held": pending.iter().map(held_facts).collect::<Vec<_>>()}));
        }
        Picked::Unavailable => {
            out_heading("Held for you", color);
            for h in &pending {
                dot_row(&format!("{} {}({}) · {}", h.id, h.tool, h.target, h.reason), color);
            }
            write_out("\n");
            out_note("/mission approve <id> lets Meccha do it · /mission deny <id> drops it", color);
        }
    }
    Ok(())
}

/// Approve or deny a held action; the agent is told either way, and after a
/// yes looks again and does it. The same as pressing it in `/inbox`.
async fn resolve_held(agent: &mut Agent, id: &str, approve: bool, verbose: bool, color: bool) -> Result<()> {
    // Named by what it does; its id is for the shell.
    let what = agent.state.mission.lock().unwrap().as_ref().and_then(|mi| mi.ext.held.iter().find(|h| h.id.starts_with(id)).map(|h| h.summary.trim_matches('`').to_string()));
    let what = theme::truncate_visible(&what.unwrap_or_else(|| id.to_string()), out_width().saturating_sub(24).max(20));
    let Some(answered) = agent.resolve_held_action(id, approve) else {
        out_note(&format!("No held action {id} · /inbox lists them"), color);
        return Ok(());
    };
    match (answered.refused, approve) {
        (Some(refused), _) => {
            agent.add_context_message(answered.note);
            out_err(&format!("Not run · {what} · {refused}"), color);
        }
        (None, true) => {
            out_ok_hint(&format!("Approved · {what}"), "Meccha looks again and does it", color);
            run_command_turn(agent, "", &answered.note, verbose, color).await;
        }
        (None, false) => {
            agent.add_context_message(answered.note);
            out_ok(&format!("Denied · {what}"), color);
        }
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
/// decisions made without you, else agents' reports.
/// What needs you is the footer's.
pub(crate) fn mission_review(agent: &Agent) -> Option<String> {
    let unseen = agent.state.mission.lock().unwrap().as_ref().map_or(0, |m| m.ext.unseen_decisions().len());
    if unseen > 0 {
        return Some(format!("{unseen} decided without you · /mission decisions"));
    }
    let n = super::inbox::to_review(agent);
    (n > 0).then(|| format!("{n} to read · /inbox history"))
}
