//! `/status`, `/context` and `/cost`: where the session stands, on one
//! sheet. A row is there only when a person can act on it.

use super::*;
use crate::filling::{Filling, Part};

/// What fills the context: of the turn that runs, where the agent at hand is
/// only its copy.
fn filling(agent: &Agent) -> Filling {
    live::beside::told().map_or_else(|| Filling::of(agent), |(filling, _)| filling)
}

/// `224k in · 315 out · 180k cache read · $0.42`, or nothing used yet.
fn used(agent: &Agent) -> Option<String> {
    let usage = agent.state.total_usage();
    if usage.total() == 0 {
        return None;
    }
    let tokens = |n: u64| theme::format_tokens(n as usize);
    let mut parts = vec![format!("{} in", tokens(usage.input_tokens as u64)), format!("{} out", tokens(usage.output_tokens as u64))];
    if usage.cache_read_input_tokens > 0 {
        parts.push(format!("{} from cache", tokens(usage.cache_read_input_tokens as u64)));
    }
    if let Some(pricing) = agent.runtime.provider.config.pricing.as_ref().filter(|p| p.configured()) {
        parts.push(commands::format_cost(usage.cost_usd(pricing)));
    }
    if was_resumed() {
        parts.push("since you resumed it".to_string());
    }
    Some(parts.join(" · "))
}

fn messages(agent: &Agent) -> usize {
    live::beside::told().map_or(agent.messages.len(), |(_, messages)| messages)
}

fn next_steps(text: &str, color: bool) {
    write_out("\n");
    out_note(text, color);
}

pub(crate) fn print_status(agent: &Agent, color: bool) {
    let filling = filling(agent);
    let mode = agent.permissions.current_mode();
    let short: String = agent.session_id.chars().take(8).collect();
    let name = agent.session_meta().and_then(|m| m.title.clone()).unwrap_or_else(|| "new session".to_string());
    let muted = |text: &str| theme::paint_hex(theme::MUTED, text, color);
    out_sheet("Status", &meccha_stage::clean::clean(&name), color);

    let model = crate::setup::shown_model(&agent.model).unwrap_or("not set");
    let host = provider_host(agent);
    let mut rows: Vec<(&str, String)> = vec![(
        "model",
        match crate::setup::provider_problem(&agent.runtime.provider.config, &agent.runtime.provider_source) {
            Some(problem) => format!("{} {}", theme::paint_hex(theme::WARNING, &format!("{} {}", theme::glyph::WARN, problem.summary()), color), muted(&format!("→ {}", problem.repl_step()))),
            None => format!("{model} · {host}"),
        },
    )];
    let asks = commands::mode_about(mode);
    rows.push(("permissions", match mode_indicator(mode, true) {
        Some((_, hex)) => format!("{} {}", theme::paint_hex(hex, mode_name(mode), color), muted(&format!("· {asks}"))),
        None => asks.to_string(),
    }));
    if agent.permissions.full_autonomy() {
        rows.push(("computer", format!("{} {}", theme::paint_hex(theme::MODE_BYPASS, "full autonomy", color), muted("· programs, the browser and listening ask nothing"))));
    }
    let mut folder = theme::short_path(&agent.runtime.cwd);
    if let Some(branch) = git_branch(&agent.runtime.cwd) {
        folder.push_str(&format!(" · {branch}"));
        if let Some(changed) = changed_files(&agent.runtime.cwd).filter(|n| *n > 0) {
            folder.push_str(&format!(" · {} changed", pluralize(changed, "file")));
        }
    }
    rows.push(("folder", folder));
    rows.push(("session", format!("{short} · {}", pluralize(messages(agent), "message"))));
    if let Some(mission) = agent.state.mission.lock().unwrap().clone() {
        rows.push(("mission", format!("{} · {}", mission.status, meccha_stage::clean::clean(mission.goal.trim()))));
    }
    let agents = agent.state.subagents.lock().unwrap().len();
    if agents > 0 {
        rows.push(("agents", format!("{agents} so far · /subagents shows their work")));
    }
    // Two groups in one column: who and where, then how much.
    let bar = if live::on() { String::new() } else { format!("{}  ", context_bar(filling.total, filling.window, color)) };
    let more = vec![
        ("context", format!("{bar}{}% · {} tokens", filling.percent(), filling.of_window())),
        ("", muted(&format!("conversation {} · memory {} · tools {} · Meccha {}", theme::format_tokens(filling.conversation()), theme::format_tokens(filling.memory.tokens), theme::format_tokens(filling.tools.tokens + filling.servers.tokens), theme::format_tokens(filling.own)))),
        ("used", used(agent).unwrap_or_else(|| "nothing yet".to_string())),
    ];
    if live::on() {
        rows.extend(more);
        page::facts(&rows);
        page::note("/model, /permissions, /config for every setting, /compact to free context.");
        return page::data("status", json!({
            "session_id": agent.session_id, "title": name, "model": agent.model, "server": host, "mode": mode.to_string(),
            "folder": agent.runtime.cwd, "messages": messages(agent), "agents": agents, "context": filling.facts(),
            "usage": agent.state.total_usage(),
            "actions": [page::action("Free context", "/compact"), page::action("Settings", "/config")],
        }));
    }
    let width = rows.iter().chain(&more).map(|(k, _)| k.len()).max().unwrap_or(0);
    let aligned = |rows: Vec<(&str, String)>| rows.into_iter().map(|(k, v)| (format!("{k:<width$}"), v)).collect::<Vec<_>>();
    for (at, group) in [aligned(rows), aligned(more)].iter().enumerate() {
        if at > 0 {
            write_out("\n");
        }
        out_kv(&group.iter().map(|(k, v)| (k.as_str(), v.clone())).collect::<Vec<_>>(), color);
    }
    next_steps("/model · /permissions · /config for every setting · /compact frees context", color);
}

/// `/context`: what fills the window, and what a person can do about each.
pub(crate) fn print_context(agent: &Agent, color: bool) {
    let filling = filling(agent);
    out_sheet("Context", &format!("{} tokens · {}%", filling.of_window(), filling.percent()), color);
    if !live::on() {
        write_out(&format!("    {}\n\n", context_bar(filling.total, filling.window, color)));
    }
    let tokens = theme::format_tokens;
    let about = |n: usize, what: String| match live::on() {
        true => format!("{} · {what}", tokens(n)),
        false => format!("{:<7}{}", tokens(n), theme::paint_hex(theme::MUTED, &what, color)),
    };
    let some = |part: &Part, what: &str, more: &str| (part.tokens > 0).then(|| about(part.tokens, format!("{}{more}", pluralize(part.count, what))));
    let rows = [
        ("messages", some(&filling.messages, "message", "")),
        ("tool results", some(&filling.results, "result", "")),
        ("pictures", some(&filling.pictures, "picture", "")),
        ("memory", some(&filling.memory, "file", " · /memory")),
        ("tools", some(&filling.tools, "tool", "")),
        ("servers", some(&filling.servers, "tool", " from connected servers · /mcp")),
        ("skills", some(&filling.skills, "skill", " to choose from · /skills")),
        ("Meccha", Some(about(filling.own, "how it works".to_string()))),
        ("free", Some(about(filling.window.saturating_sub(filling.total), format!("{} of it kept for the reply", tokens(filling.answer))))),
    ];
    let width = rows.iter().map(|(name, _)| name.len()).max().unwrap_or(0);
    let rows: Vec<(String, String)> = rows.into_iter().filter_map(|(name, text)| Some((format!("{name:<width$}"), text?))).collect();
    out_kv(&rows.iter().map(|(name, text)| (name.as_str(), text.clone())).collect::<Vec<_>>(), color);
    let before = if filling.compacted > 0 { format!(" · done {} so far", pluralize(filling.compacted, "time")) } else { String::new() };
    next_steps(&format!("Summed up by itself at about {} tokens{before} · /compact does it now", tokens(filling.compacts_at)), color);
    let mut facts = filling.facts();
    facts["actions"] = json!([page::action("Summarize now", "/compact")]);
    page::data("context", facts);
}

/// `/cost`: tokens used in this session.
pub(crate) fn print_usage(agent: &Agent, color: bool) {
    let Some(used) = used(agent) else {
        return out_note(if was_resumed() { "No tokens used since you resumed this session" } else { "No tokens used yet in this session" }, color);
    };
    if live::on() {
        page::heading("Tokens", &used);
        page::data("usage", json!({"usage": agent.state.total_usage()}));
    } else {
        write_out(&format!("{}\n", sheet_title("Tokens", &used, out_width(), color)));
    }
    if let Some(line) = agent.runtime.provider.models.call_totals().line() {
        out_note(&line, color);
    }
    if !agent.runtime.provider.config.pricing.as_ref().is_some_and(|p| p.configured()) {
        out_note("For costs, put your provider's prices under provider.pricing in config.json", color);
    }
}
