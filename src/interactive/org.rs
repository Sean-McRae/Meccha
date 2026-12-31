//! `/org`: the organization running the mission — board, specialists,
//! cycle, discovery lines, graveyard, archive and the control arm.

use super::*;

fn section(title: &str, detail: &str, color: bool) {
    if live::on() {
        page::say(&format!("### {}", page::line(title)));
        return page::note(detail);
    }
    write_out("\n");
    if detail.is_empty() {
        out_heading(title, color);
    } else {
        out_heading_with(title, detail, color);
    }
}

fn small(text: &str, color: bool) {
    if live::on() {
        return page::note(text);
    }
    write_out(&format!("    {}\n", theme::paint_hex(theme::MUTED, text, color)));
}

fn gap() {
    if !live::on() {
        write_out("\n");
    }
}

fn status_marker(status: &str, color: bool) -> String {
    match status {
        "done" => theme::paint_hex(theme::SUCCESS, theme::glyph::CHECK, color),
        "failed" => theme::paint_hex(theme::ERROR, theme::glyph::CROSS, color),
        "claimed" => theme::paint_hex(theme::BRAND, theme::glyph::BULLET, color),
        "cancelled" => theme::paint_hex(theme::SUBTLE, theme::glyph::DOT, color),
        _ => theme::paint_hex(theme::MUTED, theme::glyph::RADIO_OFF, color),
    }
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// `/org` subcommands (name and arguments, description): the usage line and
/// the composer's argument menu both come from here.
pub(crate) const SUBCOMMANDS: &[(&str, &str)] = &[
    ("status", "Show the board, specialists, and cycle"),
    ("start [organized|discovery]", "Turn the running mission into an organization"),
    ("journal", "Read the steward's latest cycle journal"),
];

pub(crate) fn org_command(agent: &mut Agent, args: &str, color: bool) -> Result<()> {
    let args = args.trim();
    let (sub, rest) = args.split_once(char::is_whitespace).map(|(a, b)| (a, b.trim())).unwrap_or((args, ""));
    match sub {
        "" | "status" | "board" => print_org(agent, color),
        "start" => {
            let mode = if rest.is_empty() { "organized" } else { rest };
            let notice = {
                let mut guard = agent.state.mission.lock().unwrap();
                let Some(mission) = guard.as_mut().filter(|m| m.is_live()) else {
                    drop(guard);
                    out_note("No mission running · /mission <goal> starts one, then /org start", color);
                    return Ok(());
                };
                let change = crate::mission::edit_charter(mission, "mode", mode)?;
                let notice = crate::org::ensure(mission, &agent.runtime.cwd, &agent.runtime.loaded.settings.org);
                (change, notice)
            };
            agent.persist_harness_state()?;
            out_ok_hint(&notice.1.unwrap_or_else(|| format!("Charter · {}", notice.0)), "the steward plans the next cycle on its next request", color);
        }
        "journal" => {
            let Some(org) = agent.state.mission.lock().unwrap().as_ref().and_then(|m| m.ext.org.clone()) else {
                out_note("No organization · /org start turns the mission into one", color);
                return Ok(());
            };
            match crate::org::last_journal(&org.path()) {
                Some(path) if live::on() => {
                    let text = std::fs::read_to_string(&path).unwrap_or_default();
                    page::prose(&text, true);
                    page::data("journal", json!({"path": path, "text": text}));
                    out_note(&format!("Saved at {}", theme::display_path(&path.to_string_lossy(), &agent.runtime.cwd)), color);
                }
                Some(path) => {
                    let width = out_width().saturating_sub(8).max(20);
                    let mut out = String::new();
                    for line in std::fs::read_to_string(&path).unwrap_or_default().lines() {
                        if let Some(h) = line.strip_prefix("## ").or_else(|| line.strip_prefix("# ")) {
                            if !out.is_empty() && !out.ends_with("\n\n") {
                                out.push('\n');
                            }
                            out.push_str(&format!("{}{}\n", theme::INDENT, theme::paint_bold(theme::TEXT, h, color)));
                            continue;
                        }
                        if line.trim().is_empty() {
                            if !out.ends_with("\n\n") && !out.is_empty() {
                                out.push('\n');
                            }
                            continue;
                        }
                        // List items hang under their text.
                        let lead = line.len() - line.trim_start_matches([' ', '-']).len();
                        let (head, body) = line.split_at(lead);
                        for (i, part) in theme::wrap_plain(body, width.saturating_sub(lead)).into_iter().enumerate() {
                            let prefix = if i == 0 { head.to_string() } else { " ".repeat(lead) };
                            out.push_str(&format!("    {prefix}{}\n", theme::paint_hex(theme::TEXT, &part, color)));
                        }
                    }
                    write_out(out.trim_start_matches('\n'));
                    write_out("\n");
                    out_note(&format!("Saved at {}", theme::display_path(&path.to_string_lossy(), &agent.runtime.cwd)), color);
                }
                None => out_note("No cycle has ended yet · the journal is written when the steward ends a cycle", color),
            }
        }
        _ => out_usage(&super::complete::subcommand_usage("/org", SUBCOMMANDS), color),
    }
    Ok(())
}

fn print_org(agent: &Agent, color: bool) {
    let mission = agent.state.mission.lock().unwrap().clone();
    let Some(summary) = mission.as_ref().and_then(crate::org::summary) else {
        out_note("No organization · big missions organize themselves when their charter says so · /org start", color);
        return;
    };
    let org = &summary.org;
    page::data("org", json!({
        "org": org, "tasks": summary.tasks, "entries": summary.entries.len(), "pending": summary.pending, "lines": summary.lines,
        "actions": [page::action("Read the journal", "/org journal"), page::action("Agents", "/subagents")],
    }));
    let (open, ready, claimed, done, failed) = crate::org::board::counts(&summary.tasks);
    out_heading_with("Organization", &format!("{} · cycle {} · {}", org.mode, org.cycle, org.id), color);
    let mut rows: Vec<(&str, String)> = vec![("board", format!("{done} done · {claimed} running · {open} open ({ready} ready) · {failed} failed"))];
    rows.push(("ledger", format!("{} · {} waiting for the steward", plural(summary.entries.len(), "entry", "entries"), summary.pending)));
    if !org.branch.is_empty() {
        rows.push(("merges into", org.branch.clone()));
    } else {
        rows.push(("writers", "take turns in this checkout (no git branch)".to_string()));
    }
    rows.push(("directory", theme::display_path(&org.dir, &agent.runtime.cwd)));
    out_kv(&rows, color);

    // The cycle: the last verdict and what comes next.
    if let Some(v) = org.verdicts.last() {
        section("Cycle", &format!("c{} {}", v.cycle, v.verdict), color);
        if live::on() {
            page::note(&v.note);
            page::note("/org journal to read it");
        } else {
            let width = out_width().saturating_sub(6);
            for part in theme::wrap_plain(&v.note, width) {
                write_out(&format!("    {}\n", theme::paint_hex(theme::TEXT, &part, color)));
            }
            write_out(&format!("    {}\n", theme::paint_hex(theme::MUTED, "/org journal to read it", color)));
        }
    }

    // The board, newest last; finished work collapses to a count.
    let shown_rows = summary.tasks.iter().filter(|t| t.status != "cancelled").count();
    if !summary.tasks.is_empty() {
        section("Board", &if shown_rows > 12 { format!("newest 12 of {shown_rows} · Board view lists all") } else { String::new() }, color);
        let mut list: Vec<(String, String, String)> = Vec::new();
        for t in summary.tasks.iter().rev().filter(|t| t.status != "cancelled").take(12).collect::<Vec<_>>().into_iter().rev() {
            let mut detail = Vec::new();
            match t.status.as_str() {
                "open" if !t.deps.is_empty() => detail.push(format!("after {}", t.deps.join(", "))),
                "open" => detail.push("ready".to_string()),
                "claimed" => detail.push("running".to_string()),
                "failed" => detail.push(crate::tools::truncate_text(&t.note, 80)),
                _ => {}
            }
            if !t.summary.is_empty() && t.status == "done" {
                detail.push(t.summary.clone());
            }
            if !t.merged.is_empty() {
                detail.push(format!("merged {}", t.merged));
            }
            if !t.specialist.is_empty() {
                detail.push(t.specialist.clone());
            }
            list.push((status_marker(&t.status, color), format!("{} {}", t.id, t.title), detail.join(" · ")));
        }
        out_list(&list, color);
    }

    // Specialists: named definitions with a scope, a role or memory.
    let mut specialists: Vec<(String, String, String)> = agent
        .runtime
        .agents
        .values()
        .filter(|d| !d.builtin && (!d.scope.is_empty() || !d.role.is_empty() || d.model.is_some()))
        .map(|d| {
            let mut detail = Vec::new();
            if !d.scope.is_empty() {
                detail.push(format!("scope {}", d.scope.join(", ")));
            }
            if let Some(model) = &d.model {
                detail.push(model.clone());
            }
            if d.role == "maintenance" {
                detail.push("when slots idle".to_string());
            }
            (String::new(), d.name.clone(), detail.join(" · "))
        })
        .collect();
    for role in crate::org::dispatch::maintenance_roles() {
        let last = org.maintenance.get(&role.name).map(|c| format!("last ran in c{c}")).unwrap_or_else(|| "not run yet".to_string());
        specialists.push((String::new(), role.name.clone(), format!("maintenance · when slots idle · {last}")));
    }
    section("Specialists", "fresh context each run, own memory", color);
    out_list(&specialists, color);

    if org.discovery() {
        let active: Vec<&crate::mission::LineOfWork> = summary.lines.iter().filter(|l| l.status == "active").collect();
        let dead = summary.lines.iter().filter(|l| l.status != "active").count();
        section("Lines", &format!("{} open{}", active.len(), if dead > 0 { format!(" · {dead} closed") } else { String::new() }), color);
        if active.is_empty() {
            small("No open lines · the steward opens them with a prediction, budget and kill condition", color);
        } else {
            let list: Vec<(String, String, String)> = active
                .iter()
                .map(|l| {
                    let mut detail = vec![if l.verified { "verified".to_string() } else { "unverified".to_string() }];
                    if let (Some(p), Some(q)) = (l.prior, l.posterior) {
                        detail.push(format!("belief {p:.2} → {q:.2}"));
                    } else if let Some(p) = l.prior {
                        detail.push(format!("prior {p:.2}"));
                    }
                    if let Some(s) = l.score {
                        detail.push(format!("measured {s}"));
                    }
                    detail.push(format!("kill if {}", l.kill));
                    (theme::paint_hex(theme::BRAND, theme::glyph::BULLET, color), l.name.clone(), detail.join(" · "))
                })
                .collect();
            out_list(&list, color);
        }
        if !summary.graves.is_empty() {
            section("Graveyard", "blocks near-duplicates", color);
            let list: Vec<(String, String, String)> = summary.graves.iter().rev().take(8).map(|g| (theme::paint_hex(theme::MUTED, theme::glyph::CROSS, color), g.name.clone(), g.reason.clone())).collect();
            out_list(&list, color);
        }
        if !summary.elites.is_empty() {
            section("Archive", "the elite of each niche", color);
            let list: Vec<(String, String, String)> = summary.elites.iter().map(|(niche, (name, score))| (String::new(), niche.clone(), format!("{name} · {score}"))).collect();
            out_list(&list, color);
        }
        section("Control arm", "plain resampling, measured by Meccha", color);
        if !summary.has_metric {
            small("Needs a metric to compare the arms · /mission edit metric <command>", color);
            gap();
            out_note("Agents of the organization appear in the agent panel and /subagents · /org journal reads the last cycle", color);
            return;
        }
        let fmt = |x: Option<f64>| x.map(|v| v.to_string()).unwrap_or_else(|| "none yet".to_string());
        let mut rows = vec![
            ("share", format!("{:.0}% of runs", org.arms.share * 100.0)),
            ("loop", format!("best {} · {}", fmt(org.arms.loop_best(summary.goal_max)), plural(org.arms.loop_runs as usize, "run", "runs"))),
            ("control", format!("best {} · {}", fmt(org.arms.control_best(summary.goal_max)), plural(org.arms.control_runs as usize, "run", "runs"))),
        ];
        if let Some(shift) = org.arms.shifts.last() {
            rows.push(("last shift", shift.clone()));
        }
        out_kv(&rows, color);
    }
    gap();
    out_note("Agents of the organization appear in the agent panel and /subagents · /org journal reads the last cycle", color);
}
