//! Read-only views printed by slash commands: banner, palette, status, doctor, diff, subagents.

use super::*;

pub(crate) fn shorten(text: &str, max: usize) -> String {
    let flat = text.replace(['\n', '\r', '\t'], " ");
    if flat.chars().count() > max {
        format!("{}…", flat.chars().take(max).collect::<String>())
    } else {
        flat
    }
}

pub(crate) fn subagent_short(id: &str) -> String {
    let tail = id
        .rsplit(['-', '_'])
        .find(|part| !part.is_empty())
        .unwrap_or(id);
    tail.chars().take(6).collect()
}

pub(crate) fn pick_subagent(records: &[SubagentRecord], raw: &str) -> Option<SubagentRecord> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(index) = trimmed.parse::<usize>() {
        if index >= 1 && index <= records.len() {
            return Some(records[index - 1].clone());
        }
    }
    records
        .iter()
        .find(|record| {
            record.id == trimmed
                || record.id.starts_with(trimmed)
                || subagent_short(&record.id).eq_ignore_ascii_case(trimmed)
                || record.agent_type.eq_ignore_ascii_case(trimmed)
        })
        .cloned()
}

pub(crate) fn git_branch(cwd: &Path) -> Option<String> {
    let mut dir: Option<&Path> = Some(cwd);
    while let Some(current) = dir {
        let git = current.join(".git");
        if git.is_dir() {
            let head = std::fs::read_to_string(git.join("HEAD")).ok()?;
            let head = head.trim();
            if let Some(rest) = head.strip_prefix("ref: refs/heads/") {
                return Some(rest.to_string());
            }
            if !head.is_empty() {
                return Some(head.chars().take(7).collect());
            }
        } else if git.is_file() {
            let text = std::fs::read_to_string(&git).ok()?;
            let gitdir = text.strip_prefix("gitdir:")?.trim();
            let gitdir_path = if Path::new(gitdir).is_absolute() {
                PathBuf::from(gitdir)
            } else {
                current.join(gitdir)
            };
            let head = std::fs::read_to_string(gitdir_path.join("HEAD")).ok()?;
            let head = head.trim();
            if let Some(rest) = head.strip_prefix("ref: refs/heads/") {
                return Some(rest.to_string());
            }
        }
        dir = current.parent();
    }
    None
}

/// Provider host without scheme or trailing slash: `api.example.com`.
fn provider_host(agent: &Agent) -> String {
    agent
        .runtime
        .provider
        .config
        .base_url
        .trim_start_matches("http://")
        .trim_start_matches("https://")
        .trim_end_matches('/')
        .split('/')
        .next()
        .unwrap_or("")
        .to_string()
}

/// `~/code/project · main`, shortened in the middle to fit `max` columns.
fn cwd_line(agent: &Agent, max: usize) -> String {
    let branch = git_branch(&agent.runtime.cwd);
    let reserve = branch.as_ref().map(|b| theme::str_width(b) + 3).unwrap_or(0);
    let path = middle_ellipsis(
        &theme::short_path(&agent.runtime.cwd),
        max.saturating_sub(reserve).max(12),
    );
    match branch {
        Some(branch) => format!("{path} · {branch}"),
        None => path,
    }
}

/// The welcome lines inside the box, as (plain text, styled text) pairs.
pub(crate) fn banner_lines(
    model: &str,
    host: &str,
    cwd: &str,
    color: bool,
) -> Vec<(String, String)> {
    let title_plain = format!("✻ Welcome to Meccha  v{VERSION}");
    let title = format!(
        "{} {}  {}",
        theme::paint_hex(theme::BRAND, "✻", color),
        theme::paint_bold(theme::TEXT, "Welcome to Meccha", color),
        theme::paint_hex(theme::MUTED, &format!("v{VERSION}"), color)
    );
    let model_line = if host.is_empty() {
        model.to_string()
    } else {
        format!("{model} · {host}")
    };
    vec![
        (title_plain, title),
        (String::new(), String::new()),
        (format!("  {model_line}"), format!("  {}", theme::paint_hex(theme::MUTED, &model_line, color))),
        (format!("  {cwd}"), format!("  {}", theme::paint_hex(theme::MUTED, cwd, color))),
    ]
}

/// A plain rounded box sized to its content, never wider than `max_width`.
pub(crate) fn content_box(lines: &[(String, String)], border: &str, max_width: usize, color: bool) -> String {
    let content_w = lines.iter().map(|(p, _)| theme::str_width(p)).max().unwrap_or(0);
    let width = (content_w + 4).max(44).min(max_width.max(20));
    let inner = width - 4;
    let mut out = String::new();
    out.push_str(&theme::paint_hex(border, &format!("╭{}╮", "─".repeat(width - 2)), color));
    out.push('\n');
    for (_, styled) in lines {
        let cut = theme::truncate_visible(styled, inner);
        out.push_str(&theme::paint_hex(border, "│ ", color));
        out.push_str(&theme::pad_visible(&cut, inner));
        out.push_str(&theme::paint_hex(border, " │", color));
        out.push('\n');
    }
    out.push_str(&theme::paint_hex(border, &format!("╰{}╯", "─".repeat(width - 2)), color));
    out.push('\n');
    out
}

pub(crate) fn print_banner(agent: &Agent, color: bool) {
    let max_width = theme::content_width();
    let cwd = cwd_line(agent, max_width.saturating_sub(8).min(56));
    let lines = banner_lines(&agent.model, &provider_host(agent), &cwd, color);
    write_out(&format!("\n{}", content_box(&lines, theme::BRAND, max_width, color)));
}

/// One-line header used after Ctrl+L and /clear.
pub(crate) fn print_banner_compact(agent: &Agent, color: bool) {
    let width = theme::content_width();
    let lead = format!("✻ Meccha v{VERSION} · {} · ", agent.model);
    let cwd = cwd_line(agent, width.saturating_sub(theme::str_width(&lead) + 2));
    write_out(&format!(
        "{} {}\n",
        theme::paint_hex(theme::BRAND, "✻", color),
        theme::paint_hex(
            theme::MUTED,
            &format!("Meccha v{VERSION} · {} · {cwd}", agent.model),
            color
        )
    ));
}

pub(crate) fn print_command_palette(agent: &Agent, color: bool) {
    let entries = all_slash_entries(agent);
    let mut groups: Vec<(&str, Vec<&SlashEntry>)> = Vec::new();
    for entry in &entries {
        match groups.iter_mut().find(|(g, _)| *g == entry.group) {
            Some((_, list)) => list.push(entry),
            None => groups.push((&entry.group, vec![entry])),
        }
    }
    let name_w = entries
        .iter()
        .map(|e| theme::str_width(&e.name))
        .max()
        .unwrap_or(0)
        .min(24);
    for (index, (group, list)) in groups.iter().enumerate() {
        if index > 0 {
            write_out("\n");
        }
        out_heading(group, color);
        let rows: Vec<(String, String, String)> = list
            .iter()
            .map(|e| {
                let name = format!(
                    "{}{}",
                    theme::paint_hex(theme::TEXT, e.command(), color),
                    if e.args().is_empty() {
                        String::new()
                    } else {
                        format!(" {}", theme::paint_hex(theme::MUTED, e.args(), color))
                    }
                );
                (String::new(), theme::pad_visible(&name, name_w), e.description.clone())
            })
            .collect();
        out_list(&rows, color);
    }
    write_out("\n");
    out_heading("Shortcuts", color);
    for row in shortcuts_panel(out_width().saturating_sub(2), color) {
        write_out(&format!("  {row}\n"));
    }
}

pub(crate) fn print_workflow_overview(color: bool) {
    out_heading("Workflow", color);
    let rows = [
        ("/goal <mission>", "Persist a mission; keep working and audit before finishing"),
        ("/spec <task>", "Write goal, constraints, and acceptance criteria"),
        ("/plan [task]", "Plan before editing"),
        ("/research <question>", "Gather and cross-check sources, cite them"),
        ("/review [focus]", "Independent review of the current diff"),
        ("/ux [focus]", "Interface audit with the ux-reviewer"),
        ("/verify [focus]", "Run focused checks and report evidence"),
        ("/ship [message]", "Verify, review, and commit"),
        ("/learn <lesson>", "Save a lesson for future sessions"),
        ("/evolve [name]", "Turn this session into a reusable skill"),
    ];
    let list: Vec<(String, String, String)> = rows
        .iter()
        .map(|(name, desc)| (String::new(), theme::paint_hex(theme::TEXT, name, color), desc.to_string()))
        .collect();
    out_list(&list, color);
    write_out("\n");
    out_note("Every station is optional. Use them in any order, or not at all.", color);
}

pub(crate) fn print_workflow_strip(agent: &Agent, color: bool) {
    let todos = agent.state.todos.lock().unwrap().clone();
    let mission = agent.state.mission.lock().unwrap().clone();
    let sub_count = agent.state.subagents.lock().unwrap().len();
    if todos.is_empty() && sub_count == 0 && mission.is_none() {
        return;
    }
    let mut parts: Vec<String> = Vec::new();
    if let Some(mission) = &mission {
        let total = mission.criteria.len();
        let done = mission.done_criteria();
        parts.push(if total > 0 {
            format!("goal {done}/{total} · {}", mission.status)
        } else {
            format!("goal · {}", mission.status)
        });
    }
    if !todos.is_empty() {
        let done = todos
            .iter()
            .filter(|t| t.get("status").and_then(|v| v.as_str()) == Some("completed"))
            .count();
        parts.push(format!("todos {done}/{}", todos.len()));
    }
    if sub_count > 0 {
        parts.push(format!("{sub_count} subagent{}", if sub_count == 1 { "" } else { "s" }));
    }
    write_out(&format!(
        "\n{}",
        theme::status_note(&parts.join(" · "), color)
    ));
}

pub(crate) fn print_mission(agent: &Agent, color: bool) {
    let state = agent.harness_state();
    let Some(mission) = &state.mission else {
        out_note("No active mission · /goal <goal> sets one", color);
        return;
    };
    let status_hex = match mission.status.as_str() {
        "blocked" => theme::ERROR,
        "done" => theme::SUCCESS,
        _ => theme::WARNING,
    };
    out_heading("Mission", color);
    let total = mission.criteria.len();
    let done = mission.done_criteria();
    let mut rows: Vec<(&str, String)> = vec![
        ("goal", mission.goal.trim().to_string()),
        ("status", theme::paint_hex(status_hex, &mission.status, color)),
    ];
    if total > 0 {
        rows.push(("criteria", format!("{done} of {total} done")));
    }
    if !mission.facts.is_empty() || !mission.artifacts.is_empty() {
        rows.push((
            "evidence",
            format!(
                "{} fact{} · {} artifact{}",
                mission.facts.len(),
                if mission.facts.len() == 1 { "" } else { "s" },
                mission.artifacts.len(),
                if mission.artifacts.len() == 1 { "" } else { "s" }
            ),
        ));
    }
    out_kv(&rows, color);
    let width = out_width().saturating_sub(8);
    if !mission.criteria.is_empty() {
        write_out("\n");
        for criterion in mission.criteria.iter().take(12) {
            let (mark, hex) = match criterion.status.as_str() {
                "done" => (theme::glyph::CHECK, theme::SUCCESS),
                "blocked" => (theme::glyph::CROSS, theme::ERROR),
                "in_progress" => (theme::glyph::TODO_ACTIVE, theme::WARNING),
                _ => (theme::glyph::TODO_OPEN, theme::MUTED),
            };
            let text_hex = if criterion.status == "done" { theme::MUTED } else { theme::TEXT };
            write_out(&format!(
                "    {} {}\n",
                theme::paint_hex(hex, mark, color),
                theme::paint_hex(text_hex, &theme::truncate_visible(&criterion.text, width), color)
            ));
        }
        if mission.criteria.len() > 12 {
            write_out(&theme::status_note(&format!("  … +{} more", mission.criteria.len() - 12), color));
        }
    }
    for (label, items) in [("Next", &mission.next_steps), ("Blocked by", &mission.blockers)] {
        if items.is_empty() {
            continue;
        }
        write_out("\n");
        out_heading(label, color);
        for item in items.iter().take(5) {
            write_out(&format!(
                "    {} {}\n",
                theme::paint_hex(theme::MUTED, theme::glyph::DOT, color),
                theme::truncate_visible(item, width)
            ));
        }
    }
    write_out("\n");
    out_note("/goal clear removes the mission", color);
}

pub(crate) fn print_subagent_list(records: &[SubagentRecord], color: bool) {
    write_out(&format!(
        "\n  {}\n",
        theme::paint_bold(theme::BRAND_BRIGHT, "Subagents in this session", color)
    ));
    write_out(&format!(
        "  {}  {}  {}  {}  {}  {}  {}\n",
        theme::paint_dim("#", color),
        theme::paint_dim(&format!("{:<12}", "TYPE"), color),
        theme::paint_dim(&format!("{:<8}", "STATUS"), color),
        theme::paint_dim(&format!("{:>5}", "TURNS"), color),
        theme::paint_dim(&format!("{:>5}", "TOOLS"), color),
        theme::paint_dim(&format!("{:>7}", "TIME"), color),
        theme::paint_dim("DESCRIPTION", color)
    ));
    let width = theme::terminal_width().min(112).max(48);
    let desc_width = width.saturating_sub(52).max(16);
    for (index, record) in records.iter().enumerate() {
        let status_hex = match record.status.as_str() {
            "running" => theme::AMBER,
            "done" => theme::SUCCESS,
            _ => theme::ERROR,
        };
        write_out(&format!(
            "  {}  {}  {}  {}  {}  {}  {}\n",
            theme::paint_hex(theme::BRAND, &format!("{}", index + 1), color),
            theme::paint_hex(theme::TEXT, &format!("{:<12}", shorten(&record.agent_type, 12)), color),
            theme::paint_hex(status_hex, &format!("{:<8}", record.status), color),
            theme::paint_dim(&format!("{:>5}", record.turns), color),
            theme::paint_dim(&format!("{:>5}", record.tool_calls), color),
            theme::paint_dim(&format!("{:>6.1}s", record.duration_ms as f64 / 1000.0), color),
            theme::paint_dim(&shorten(&record.description, desc_width), color)
        ));
    }
    let hint = "Use /subagents <number|id> to inspect cascading thinking, activity, and the final report.";
    write_out("\n");
    for part in theme::wrap_plain(hint, width.saturating_sub(4).max(24)) {
        write_out(&format!("  {}\n", theme::paint_dim(&part, color)));
    }
}

pub(crate) fn print_subagent_detail(record: &SubagentRecord, color: bool) {
    let width = theme::terminal_width().min(96).max(60);
    let status_hex = match record.status.as_str() {
        "running" => theme::AMBER,
        "done" => theme::SUCCESS,
        _ => theme::ERROR,
    };
    write_out(&format!(
        "\n  {} {} {}\n",
        theme::paint_hex(theme::LAVENDER, "◆", color),
        theme::paint_bold(theme::LAVENDER, &record.agent_type, color),
        theme::paint_dim(&format!("· {} · {}", record.description, subagent_short(&record.id)), color)
    ));
    write_out(&format!(
        "  {} {}  {} {}\n",
        theme::paint_hex(theme::MUTED, &format!("{:<9}", "status"), color),
        theme::paint_hex(status_hex, &record.status, color),
        theme::paint_hex(theme::MUTED, &format!("{:<9}", "model"), color),
        theme::paint_hex(theme::TEXT, &record.model, color)
    ));
    write_out(&format!(
        "  {} {} turns · {} tools · {:.1}s\n",
        theme::paint_hex(theme::MUTED, &format!("{:<9}", "stats"), color),
        record.turns,
        record.tool_calls,
        record.duration_ms as f64 / 1000.0
    ));
    write_out(&format!(
        "  {} {}\n",
        theme::paint_hex(theme::MUTED, &format!("{:<9}", "id"), color),
        theme::paint_dim(&record.id, color)
    ));
    write_out(&format!(
        "  {} {}\n",
        theme::paint_hex(theme::MUTED, &format!("{:<9}", "started"), color),
        theme::paint_dim(&record.started_at, color)
    ));

    write_out(&format!(
        "\n  {}\n",
        theme::paint_bold(theme::BRAND_BRIGHT, "Cascading thinking", color)
    ));
    let thinking_lines: Vec<&str> = record
        .thinking
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    if thinking_lines.is_empty() {
        write_out(&format!("  {}\n", theme::paint_dim("(no thinking recorded)", color)));
    } else {
        for line in thinking_lines {
            let trimmed = line.trim_end();
            let leading = trimmed.chars().take_while(|c| c.is_whitespace()).count();
            let mut content = trimmed.trim_start();
            let mut is_item = false;
            for marker in ["- ", "* ", "+ ", "• "] {
                if let Some(rest) = content.strip_prefix(marker) {
                    content = rest;
                    is_item = true;
                    break;
                }
            }
            let depth = (leading / 2 + if is_item { 1 } else { 0 }).min(4);
            let avail = width.saturating_sub(12 + depth * 2).max(24);
            for (idx, part) in theme::wrap_plain(content, avail).iter().enumerate() {
                let mut row = format!("  {} ", theme::paint_hex(theme::SUBTLE, "│", color));
                row.push_str(&"  ".repeat(depth));
                if is_item && idx == 0 {
                    row.push_str(&theme::paint_hex(theme::BRAND, "◆ ", color));
                } else if idx > 0 {
                    row.push_str("  ");
                }
                row.push_str(&theme::style_hex(
                    Some(theme::INACTIVE),
                    None,
                    "3",
                    part,
                    color,
                ));
                row.push('\n');
                write_out(&row);
            }
        }
    }

    write_out(&format!(
        "\n  {}\n",
        theme::paint_bold(theme::BRAND_BRIGHT, "Activity", color)
    ));
    if record.entries.is_empty() {
        write_out(&format!("  {}\n", theme::paint_dim("(no activity recorded)", color)));
    }
    for entry in &record.entries {
        match entry.kind.as_str() {
            "tool" => {
                let name = entry.name.as_deref().unwrap_or("Tool");
                write_out(&format!(
                    "  {} {} {}{}\n",
                    theme::paint_hex(theme::BRAND_BRIGHT, "⏺", color),
                    theme::paint_bold(theme::TEXT, name, color),
                    if entry.text.is_empty() { "".to_string() } else { format!("({})", shorten(&entry.text, width.saturating_sub(20))) },
                    ""
                ));
            }
            "tool_result" => {
                let lines: Vec<&str> = entry.text.lines().filter(|l| !l.trim().is_empty()).collect();
                let max = 4usize;
                for (i, line) in lines.iter().take(max).enumerate() {
                    let prefix = if i == 0 {
                        format!("    {}  ", theme::paint_hex(theme::SUBTLE, "⎿", color))
                    } else {
                        "       ".to_string()
                    };
                    let shown = shorten(line, width.saturating_sub(12));
                    let styled = if entry.is_error {
                        theme::paint_hex(theme::ERROR, &shown, color)
                    } else {
                        theme::paint_dim(&shown, color)
                    };
                    write_out(&format!("{prefix}{styled}\n"));
                }
                if lines.len() > max {
                    write_out(&format!(
                        "       {}\n",
                        theme::paint_dim(&format!("… +{} lines", lines.len() - max), color)
                    ));
                }
            }
            "text" => {
                let mut first_part = true;
                for line in entry.text.lines() {
                    if line.trim().is_empty() {
                        continue;
                    }
                    for part in theme::wrap_plain(line, width.saturating_sub(8)) {
                        let prefix = if first_part {
                            format!("  {} ", theme::paint_hex(theme::BRAND_BRIGHT, "⏺", color))
                        } else {
                            "    ".to_string()
                        };
                        first_part = false;
                        write_out(&format!(
                            "{prefix}{}\n",
                            theme::paint_hex(theme::TEXT, &part, color)
                        ));
                    }
                }
            }
            "notice" => {
                write_out(&format!(
                    "  {} {}\n",
                    theme::paint_hex(theme::SUBTLE, "·", color),
                    theme::paint_dim(&shorten(&entry.text, width.saturating_sub(6)), color)
                ));
            }
            _ => {}
        }
    }

    write_out(&format!(
        "\n  {}\n",
        theme::paint_bold(theme::BRAND_BRIGHT, "Final report", color)
    ));
    if record.report.trim().is_empty() {
        write_out(&format!("  {}\n", theme::paint_dim("(no report yet)", color)));
    } else {
        let mut in_code = false;
        for line in record.report.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with("```") {
                in_code = !in_code;
                continue;
            }
            if trimmed.is_empty() {
                write_out("\n");
                continue;
            }
            if in_code {
                for part in theme::wrap_plain(line, width.saturating_sub(8)) {
                    write_out(&format!(
                        "  {} {}\n",
                        theme::paint_hex(theme::SUBTLE, "│", color),
                        theme::style_hex(Some("e5e7eb"), None, "", &part, color)
                    ));
                }
                continue;
            }
            let leading = line.chars().take_while(|c| c.is_whitespace()).count();
            let depth = (leading / 2).min(3);
            let indent = "  ".repeat(depth);
            if let Some(rest) = trimmed.strip_prefix('#') {
                write_out(&format!(
                    "  {}{}\n",
                    indent,
                    theme::paint_bold(
                        theme::BRAND_BRIGHT,
                        rest.trim_start_matches('#').trim(),
                        color
                    )
                ));
            } else if let Some(rest) = trimmed
                .strip_prefix("- ")
                .or_else(|| trimmed.strip_prefix("* "))
                .or_else(|| trimmed.strip_prefix("+ "))
            {
                let avail = width.saturating_sub(10 + depth * 2).max(24);
                let parts = theme::wrap_plain(rest, avail);
                for (idx, part) in parts.iter().enumerate() {
                    if idx == 0 {
                        write_out(&format!(
                            "  {}{} {}\n",
                            indent,
                            theme::paint_hex(theme::AMBER, "•", color),
                            format_inline(part, color)
                        ));
                    } else {
                        write_out(&format!(
                            "  {}  {}\n",
                            indent,
                            format_inline(part, color)
                        ));
                    }
                }
            } else if let Some(rest) = trimmed.strip_prefix("> ") {
                let avail = width.saturating_sub(8 + depth * 2).max(24);
                for part in theme::wrap_plain(rest, avail) {
                    write_out(&format!(
                        "  {}{} {}\n",
                        indent,
                        theme::paint_dim("│", color),
                        theme::style_hex(Some(theme::INACTIVE), None, "3", &part, color)
                    ));
                }
            } else {
                let avail = width.saturating_sub(8 + depth * 2).max(24);
                for part in theme::wrap_plain(trimmed, avail) {
                    write_out(&format!("  {}{}\n", indent, format_inline(&part, color)));
                }
            }
        }
    }
    write_out("\n");
}

pub(crate) fn edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut cur = vec![0usize; b.len() + 1];
    for i in 1..=a.len() {
        cur[0] = i;
        for j in 1..=b.len() {
            let cost = if a[i - 1] == b[j - 1] { 0 } else { 1 };
            cur[j] = (prev[j] + 1).min(cur[j - 1] + 1).min(prev[j - 1] + cost);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[b.len()]
}

pub(crate) fn suggest_command(name: &str, entries: &[SlashEntry]) -> Option<String> {
    let mut best: Option<(usize, String)> = None;
    for entry in entries {
        let candidate = entry.command_plain();
        let distance = edit_distance(name, candidate);
        if distance <= 2 && best.as_ref().map(|(d, _)| distance < *d).unwrap_or(true) {
            best = Some((distance, entry.command().to_string()));
        }
    }
    best.map(|(_, name)| name)
}

pub(crate) fn context_bar(estimate: usize, window: usize, color: bool) -> String {
    let window = window.max(1);
    let ratio = (estimate as f64 / window as f64).clamp(0.0, 1.0);
    let cells = 20usize;
    let filled = ((ratio * cells as f64).round() as usize).min(cells);
    let hex = if ratio >= 0.7 {
        theme::ERROR
    } else if ratio >= 0.5 {
        theme::WARNING
    } else {
        theme::BRAND
    };
    format!(
        "{}{}",
        theme::paint_hex(hex, &"━".repeat(filled), color),
        theme::paint_hex(theme::SUBTLE, &"━".repeat(cells - filled), color)
    )
}

pub(crate) fn print_theme_palette(color: bool) {
    out_heading("Theme", color);
    let current = theme::active_theme_name();
    let rows: Vec<(String, String, String)> = theme::THEME_PRESETS
        .iter()
        .map(|(name, description, background)| {
            let active = *name == current;
            let marker = if active {
                theme::paint_hex(theme::BRAND, theme::glyph::BULLET, color)
            } else {
                theme::paint_hex(theme::SUBTLE, theme::glyph::RADIO_OFF, color)
            };
            let swatch = match background {
                Some(hex) => theme::paint_bg(theme::TEXT, hex, "  ", color),
                None => "  ".to_string(),
            };
            let name = format!(
                "{} {}",
                swatch,
                if active {
                    theme::paint_bold(theme::TEXT, name, color)
                } else {
                    theme::paint_hex(theme::TEXT, name, color)
                }
            );
            (marker, name, description.to_string())
        })
        .collect();
    out_list(&rows, color);
    write_out("\n");
    out_note("/theme <name> to switch · /theme bg #102a3a for a custom background", color);
}

pub(crate) fn print_git_diff(cwd: &Path, path: &str, color: bool) {
    let has_head = Command::new("git")
        .current_dir(cwd)
        .args(["rev-parse", "--verify", "HEAD"])
        .output()
        .map(|out| out.status.success())
        .unwrap_or(false);
    let mut command = Command::new("git");
    command.current_dir(cwd).arg("diff").arg("--no-color");
    if has_head {
        command.arg("HEAD");
    }
    if !path.is_empty() {
        command.arg("--").arg(path);
    }
    let output = match command.output() {
        Ok(output) => output,
        Err(err) => {
            out_err(&format!("Could not run git: {err}"), color);
            return;
        }
    };
    if !output.status.success() {
        let message = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let first = message.lines().next().unwrap_or("git diff failed").to_string();
        out_err(&first, color);
        return;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    if text.trim().is_empty() {
        out_note("No changes in the working tree", color);
        return;
    }
    let width = out_width().saturating_sub(4);
    let (mut adds, mut dels, mut files) = (0usize, 0usize, 0usize);
    for line in text.lines() {
        if line.starts_with("diff --git ") {
            files += 1;
        } else if line.starts_with('+') && !line.starts_with("+++") {
            adds += 1;
        } else if line.starts_with('-') && !line.starts_with("---") {
            dels += 1;
        }
    }
    out_heading_with(
        "Diff",
        &format!(
            "{files} file{} · {} · {}",
            if files == 1 { "" } else { "s" },
            format!("+{adds}"),
            format!("-{dels}")
        ),
        color,
    );
    let max_lines = 200usize;
    let mut shown = 0usize;
    let mut skipped = 0usize;
    for line in text.lines() {
        if shown >= max_lines {
            skipped += 1;
            continue;
        }
        if let Some(rest) = line.strip_prefix("diff --git ") {
            let name = rest.split(" b/").last().unwrap_or(rest);
            write_out(&format!("\n    {}\n", theme::paint_bold(theme::TEXT, name, color)));
        } else if line.starts_with("index ")
            || line.starts_with("--- ")
            || line.starts_with("+++ ")
            || line.starts_with("new file mode")
            || line.starts_with("deleted file mode")
        {
            continue;
        } else if line.starts_with("@@") {
            write_out(&format!("    {}\n", theme::paint_hex(theme::MUTED, &shorten(line, width), color)));
        } else if let Some(rest) = line.strip_prefix('+') {
            let content = theme::pad_visible(&shorten(&format!("+ {rest}"), width), width);
            write_out(&format!(
                "    {}\n",
                theme::style_hex(Some(theme::TEXT), Some(theme::DIFF_ADD_BG), "", &content, color)
            ));
        } else if let Some(rest) = line.strip_prefix('-') {
            let content = theme::pad_visible(&shorten(&format!("- {rest}"), width), width);
            write_out(&format!(
                "    {}\n",
                theme::style_hex(Some(theme::TEXT), Some(theme::DIFF_DEL_BG), "", &content, color)
            ));
        } else {
            write_out(&format!("    {}\n", theme::paint_hex(theme::MUTED, &shorten(line, width), color)));
        }
        shown += 1;
    }
    if skipped > 0 {
        write_out("\n");
        out_note(&format!("… +{skipped} lines"), color);
    }
}

pub(crate) async fn print_doctor(agent: &Agent, color: bool) {
    let check = |ok: bool| {
        if ok {
            theme::paint_hex(theme::SUCCESS, theme::glyph::CHECK, color)
        } else {
            theme::paint_hex(theme::ERROR, theme::glyph::CROSS, color)
        }
    };
    let models = agent.runtime.provider.list_models().await;
    let estimate = estimate_tokens(&agent.effective_system_prompt(), &agent.messages);
    let window = agent.runtime.context_window.max(1);
    let pct = (estimate as f64 / window as f64 * 100.0).round() as usize;
    let auth = agent.runtime.provider.config.resolved_api_key().is_some();
    let model_listed = models
        .as_ref()
        .map(|list| list.models.is_empty() || list.models.iter().any(|m| m.id == agent.model))
        .unwrap_or(false);
    out_heading_with(
        "Doctor",
        &format!("meccha {VERSION} · {}/{}", std::env::consts::OS, std::env::consts::ARCH),
        color,
    );
    let provider_value = match &models {
        Ok(list) => format!(
            "{} {} · {} model{}",
            check(true),
            agent.runtime.provider.endpoint(),
            list.models.len(),
            if list.models.len() == 1 { "" } else { "s" }
        ),
        Err(err) => format!(
            "{} {}",
            check(false),
            theme::paint_hex(theme::ERROR, &format!("unreachable: {}", shorten(&format!("{err:#}"), 80)), color)
        ),
    };
    let rows: Vec<(&str, String)> = vec![
        ("provider", provider_value),
        (
            "model",
            format!(
                "{} {}{}",
                check(models.is_ok() && model_listed),
                agent.model,
                if models.is_ok() && !model_listed {
                    theme::paint_hex(theme::WARNING, " · not in the provider's model list", color)
                } else {
                    String::new()
                }
            ),
        ),
        (
            "auth",
            format!("{} {}", check(true), if auth { "key configured" } else { "keyless" }),
        ),
        (
            "context",
            format!(
                "{} {pct}% used · {} of {} tokens",
                check(pct < 80),
                theme::format_tokens(estimate),
                theme::format_tokens(window)
            ),
        ),
        (
            "config",
            format!(
                "{} {}",
                check(agent.runtime.loaded.warnings.is_empty()),
                if agent.runtime.loaded.warnings.is_empty() {
                    "no warnings".to_string()
                } else {
                    format!("{} warning(s)", agent.runtime.loaded.warnings.len())
                }
            ),
        ),
    ];
    out_kv(&rows, color);
    if !agent.runtime.loaded.warnings.is_empty() {
        write_out("\n");
        for warning in &agent.runtime.loaded.warnings {
            write_out(&theme::status_warn(warning, color));
        }
    }
}

pub(crate) fn print_sessions(cwd: &Path, current: &str, color: bool) {
    match list_sessions(Some(cwd)) {
        Ok(infos) if infos.is_empty() => out_note("No saved sessions in this directory", color),
        Ok(infos) => {
            out_heading("Sessions", color);
            let rows: Vec<(String, String, String)> = infos
                .iter()
                .take(12)
                .map(|info| {
                    let id: String = info.id.chars().take(8).collect();
                    let marker = if info.id == current {
                        theme::paint_hex(theme::BRAND, theme::glyph::BULLET, color)
                    } else {
                        String::new()
                    };
                    let name = theme::paint_hex(theme::TEXT, &shorten(&info.title, 44), color);
                    let desc = format!(
                        "{id} · {} · {} message{}",
                        relative_time(&info.updated_at),
                        info.message_count,
                        if info.message_count == 1 { "" } else { "s" }
                    );
                    (marker, name, desc)
                })
                .collect();
            out_list(&rows, color);
            write_out("\n");
            out_note("/resume <id> to continue a session", color);
        }
        Err(err) => out_err(&format!("Could not list sessions: {err:#}"), color),
    }
}

pub(crate) fn expand_command_body(body: &str, args: &str) -> String {
    let mut prompt = body.replace("$ARGUMENTS", args.trim());
    for i in 1..=9 {
        let value = args.split_whitespace().nth(i - 1).unwrap_or("");
        prompt = prompt.replace(&format!("${i}"), value);
    }
    prompt
}

pub(crate) fn skill_invocation_prompt(skill: &crate::context::Skill, args: &str) -> String {
    format!(
        "<skill_content name=\"{}\">\nBase directory: {}\nArguments: {}\n\n{}\n\nPaths inside this skill resolve from the base directory above.\n</skill_content>",
        skill.name,
        skill.base_dir.display(),
        args.trim(),
        skill.body
    )
}


// ── Output grammar for slash commands ───────────────────────────────────────
//
//   Heading                      bold, two-space indent
//     key        value           kv rows, values wrap under the value column
//     name       description     two-column lists, one line each
//   note                         muted, two-space indent

/// Usable width for command output.
pub(crate) fn out_width() -> usize {
    theme::content_width().max(40)
}

pub(crate) fn out_heading(title: &str, color: bool) {
    write_out(&theme::heading(title, color));
}

/// Like `out_heading`, with a muted suffix: `Models  from config.json`.
pub(crate) fn out_heading_with(title: &str, detail: &str, color: bool) {
    write_out(&format!(
        "{}{}  {}\n",
        theme::INDENT,
        theme::paint_bold(theme::TEXT, title, color),
        theme::paint_hex(theme::MUTED, detail, color)
    ));
}

/// Key/value rows. Plain values wrap with a hanging indent at the value
/// column; styled values (containing ANSI) are truncated instead.
pub(crate) fn out_kv(rows: &[(&str, String)], color: bool) {
    let key_w = rows.iter().map(|(k, _)| theme::str_width(k)).max().unwrap_or(0);
    let value_col = 4 + key_w + 2;
    let avail = out_width().saturating_sub(value_col).max(16);
    let mut out = String::new();
    for (key, value) in rows {
        let pad = " ".repeat(key_w.saturating_sub(theme::str_width(key)) + 2);
        let parts: Vec<String> = if value.contains('\x1b') {
            vec![theme::truncate_visible(value, avail)]
        } else if !value.contains(char::is_whitespace) {
            // Paths and identifiers: shorten in the middle rather than wrap.
            vec![theme::paint_hex(theme::TEXT, &middle_ellipsis(value, avail), color)]
        } else {
            theme::wrap_plain(value, avail)
                .into_iter()
                .map(|p| theme::paint_hex(theme::TEXT, &p, color))
                .collect()
        };
        for (index, part) in parts.iter().enumerate() {
            if index == 0 {
                out.push_str(&format!("    {}{pad}{part}\n", theme::paint_hex(theme::MUTED, key, color)));
            } else {
                out.push_str(&format!("{}{part}\n", " ".repeat(value_col)));
            }
        }
    }
    write_out(&out);
}

/// Two-column `name  description` rows; `marker` is an optional styled
/// one-column prefix (e.g. `●`). Descriptions are cut to one line.
pub(crate) fn out_list(rows: &[(String, String, String)], color: bool) {
    let name_w = rows
        .iter()
        .map(|(_, n, _)| theme::visible_width(n))
        .max()
        .unwrap_or(0)
        .min(out_width() / 2);
    let has_marker = rows.iter().any(|(m, _, _)| !m.is_empty());
    let lead = if has_marker { 6 } else { 4 };
    let avail = out_width().saturating_sub(lead + name_w + 2);
    let mut out = String::new();
    for (marker, name, desc) in rows {
        let prefix = if has_marker {
            format!("    {} ", if marker.is_empty() { " ".to_string() } else { marker.clone() })
        } else {
            "    ".to_string()
        };
        let name_cell = theme::pad_visible(&theme::truncate_visible(name, name_w), name_w);
        let desc = if avail >= 12 && !desc.is_empty() {
            format!("  {}", theme::paint_hex(theme::MUTED, &theme::truncate_visible(desc, avail), color))
        } else {
            String::new()
        };
        out.push_str(&format!("{prefix}{name_cell}{desc}\n"));
    }
    write_out(&out);
}

/// A muted note, wrapped, two-space indent.
pub(crate) fn out_note(text: &str, color: bool) {
    for part in theme::wrap_plain(text, out_width().saturating_sub(4)) {
        write_out(&theme::status_note(&part, color));
    }
}

pub(crate) fn out_ok(text: &str, color: bool) {
    write_out(&theme::status_ok(text, color));
}

pub(crate) fn out_err(text: &str, color: bool) {
    write_out(&theme::status_err(text, color));
}

pub(crate) fn out_usage(usage: &str, color: bool) {
    write_out(&theme::status_note(&format!("Usage: {usage}"), color));
}

/// `3h ago` style relative time from an RFC 3339 timestamp.
pub(crate) fn relative_time(rfc3339: &str) -> String {
    let Ok(then) = chrono::DateTime::parse_from_rfc3339(rfc3339) else {
        return rfc3339.to_string();
    };
    let secs = (chrono::Utc::now() - then.with_timezone(&chrono::Utc)).num_seconds().max(0);
    match secs {
        0..=59 => "just now".to_string(),
        60..=3599 => format!("{}m ago", secs / 60),
        3600..=86_399 => format!("{}h ago", secs / 3600),
        _ => format!("{}d ago", secs / 86_400),
    }
}

/// Display a path for output: relative to the working directory, `~` for home.
pub(crate) fn nice_path(path: &Path, cwd: &Path) -> String {
    theme::display_path(&path.display().to_string(), cwd)
}
