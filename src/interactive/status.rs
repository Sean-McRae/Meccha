//! `/status`, `/context` and `/cost`: where the session stands, on one
//! sheet. A row is there only when a person can act on it.

use super::*;

/// What the next request holds, by what put it there, in tokens.
struct Filling {
    total: usize,
    window: usize,
    conversation: usize,
    memory: usize,
    tools: usize,
    own: usize,
}

impl Filling {
    fn of(agent: &Agent) -> Self {
        let tools = serde_json::to_string(&agent.tool_definitions()).map(|s| s.len() / 4).unwrap_or(0);
        let system = agent.effective_system_prompt().len() / 4;
        let memory = (agent.runtime.loaded.memory.len() / 4).min(system);
        let total = live::beside::told().map_or_else(|| agent.estimate_request_tokens(), |(used, _)| used);
        Self { total, window: agent.window().max(1), conversation: total.saturating_sub(tools + system), memory, tools, own: system - memory }
    }

    fn percent(&self) -> usize {
        (self.total as f64 / self.window as f64 * 100.0).round() as usize
    }

    fn facts(&self) -> Value {
        json!({"used": self.total, "window": self.window, "conversation": self.conversation, "memory": self.memory, "tools": self.tools, "own": self.own})
    }

    fn of_window(&self) -> String {
        format!("{} of {}", theme::format_tokens(self.total), theme::format_tokens(self.window))
    }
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
    let filling = Filling::of(agent);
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
        ("", muted(&format!("conversation {} · memory {} · tools {} · Meccha {}", theme::format_tokens(filling.conversation), theme::format_tokens(filling.memory), theme::format_tokens(filling.tools), theme::format_tokens(filling.own)))),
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
    let filling = Filling::of(agent);
    out_sheet("Context", &format!("{} tokens · {}%", filling.of_window(), filling.percent()), color);
    if !live::on() {
        write_out(&format!("    {}\n\n", context_bar(filling.total, filling.window, color)));
    }
    let tokens = theme::format_tokens;
    let about = |n: usize, what: String| match live::on() {
        true => format!("{} · {what}", tokens(n)),
        false => format!("{:<7}{}", tokens(n), theme::paint_hex(theme::MUTED, &what, color)),
    };
    let mcp = agent.runtime.mcp.tool_defs().len();
    let tools = pluralize(agent.tool_definitions().len(), "tool");
    out_kv(
        &[
            ("conversation", about(filling.conversation, pluralize(messages(agent), "message"))),
            ("memory", about(filling.memory, format!("{} · /memory", pluralize(agent.runtime.loaded.memory_files.len(), "file")))),
            ("tools", about(filling.tools, if mcp > 0 { format!("{tools}, {mcp} from connected servers · /mcp") } else { tools })),
            ("Meccha", about(filling.own, "how it works".to_string())),
        ],
        color,
    );
    next_steps("Summarized by itself at 80% · /compact does it now", color);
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
