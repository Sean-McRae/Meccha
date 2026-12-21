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

pub(crate) fn mode_label(mode: PermissionMode) -> &'static str {
    match mode {
        PermissionMode::Default => "default",
        PermissionMode::AcceptEdits => "accept edits",
        PermissionMode::Plan => "plan",
        PermissionMode::BypassPermissions => "bypass",
        PermissionMode::DontAsk => "don't ask",
    }
}

pub(crate) fn mode_color(mode: PermissionMode) -> &'static str {
    match mode {
        PermissionMode::Default => theme::SUBTLE,
        PermissionMode::AcceptEdits => theme::BRAND,
        PermissionMode::Plan => theme::LAVENDER,
        PermissionMode::BypassPermissions => theme::MAGENTA,
        PermissionMode::DontAsk => theme::MUTED,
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

pub(crate) fn print_banner(agent: &Agent, color: bool) {
    let width = theme::terminal_width().min(100).max(64);
    let inner = width.saturating_sub(4);
    let left_w = 18usize;
    let right_max = inner.saturating_sub(left_w + 2).max(20);
    let mascot = [
        ("      ╱╲   ╱╲", theme::BRAND_BRIGHT),
        ("     ╱  ╲ ╱  ╲", theme::BRAND),
        ("    (  ●   ●  )", theme::BRAND_BRIGHT),
        ("     ╲   ▄   ╱", theme::BRAND),
        ("      ╲_____╱", theme::AMBER),
    ];
    let protocol = agent.runtime.provider.config.protocol.to_string();
    let base = agent
        .runtime
        .provider
        .config
        .base_url
        .trim_start_matches("http://")
        .trim_start_matches("https://")
        .trim_end_matches('/');
    let auth = if agent.runtime.provider.config.resolved_api_key().is_some() {
        "auth configured"
    } else {
        "keyless"
    };
    let cwd = match git_branch(&agent.runtime.cwd) {
        Some(branch) => format!("{} · git {branch}", theme::short_path(&agent.runtime.cwd)),
        None => theme::short_path(&agent.runtime.cwd),
    };
    let mode = agent.permissions.current_mode();
    let access = format!(
        "{} · auto-review {}",
        mode,
        if agent.runtime.auto_verify { "on" } else { "off" }
    );
    let session_short: String = agent.session_id.chars().take(8).collect();
    let rows: Vec<(&str, String)> = vec![
        ("", "Welcome back · local-first coding agent".to_string()),
        ("model", agent.model.clone()),
        (
            "provider",
            format!("{protocol} · {base} · {auth}"),
        ),
        ("directory", cwd),
        ("access", access),
        ("theme", theme::theme_display()),
        ("session", session_short),
    ];
    let count = mascot.len().max(rows.len());
    let mut lines = Vec::new();
    for i in 0..count {
        let left = if i < mascot.len() {
            let (text, hex) = mascot[i];
            theme::pad_visible(&theme::paint_hex(hex, text, color), left_w)
        } else {
            " ".repeat(left_w)
        };
        let right = if i < rows.len() {
            let (label, value) = &rows[i];
            let shown = shorten(value, right_max);
            if label.is_empty() {
                theme::paint_bold(theme::TEXT, &shown, color)
            } else {
                format!(
                    "{} {}",
                    theme::paint_hex(theme::MUTED, &format!("{:<9}", label), color),
                    theme::paint_hex(theme::TEXT, &shown, color)
                )
            }
        } else {
            String::new()
        };
        lines.push(format!("{left}  {right}"));
    }
    lines.push(String::new());
    let tips = if width >= 90 {
        "/ commands · Tab complete · @ files · ! shell · # remember · ? shortcuts"
    } else {
        "/ commands · Tab complete · @ files · ! shell · # remember"
    };
    for (index, part) in theme::wrap_plain(tips, inner.saturating_sub(5).max(20)).iter().enumerate() {
        if index == 0 {
            lines.push(format!(
                "{} {}",
                theme::paint_bold(theme::BRAND_BRIGHT, "Tips", color),
                theme::paint_dim(part, color)
            ));
        } else {
            lines.push(format!("     {}", theme::paint_dim(part, color)));
        }
    }
    lines.push(format!(
        "     {}",
                    theme::paint_dim("Esc cancels input · Ctrl+C interrupts turns · type while working to steer · Ctrl+D exits", color)
    ));
    let banner = theme::rounded_box(
        &format!("Meccha v{VERSION}"),
        &lines,
        theme::BRAND,
        theme::BRAND_BRIGHT,
        color,
        width,
    );
    write_out(&format!("\n{banner}"));
}

pub(crate) fn print_command_palette(agent: &Agent, color: bool) {
    let entries = all_slash_entries(agent);
    let width = theme::terminal_width().min(112).max(48);
    let cmd_width = 4usize;
    let desc_indent = 4 + 22 + 2;
    let desc_width = width.saturating_sub(desc_indent + 2).max(24);
    write_out(&format!(
        "\n  {}\n",
        theme::paint_bold(theme::BRAND_BRIGHT, "Meccha commands", color)
    ));
    let mut last_group = "";
    for entry in &entries {
        if entry.group != last_group {
            write_out(&format!(
                "\n  {}\n",
                theme::paint_bold(theme::LAVENDER, &entry.group, color)
            ));
            last_group = &entry.group;
        }
        let parts = theme::wrap_plain(&entry.description, desc_width);
        for (index, part) in parts.iter().enumerate() {
            if index == 0 {
                write_out(&format!(
                    "{}{}  {}\n",
                    " ".repeat(cmd_width),
                    theme::paint_bold(
                        theme::BRAND_BRIGHT,
                        &format!("{:<22}", entry.name),
                        color
                    ),
                    theme::paint_dim(part, color)
                ));
            } else {
                write_out(&format!(
                    "{}{}\n",
                    " ".repeat(desc_indent),
                    theme::paint_dim(part, color)
                ));
            }
        }
    }
    let hint = "Tab completes · / palette · @ files · ! shell · # remembers a lesson · Esc cancels input · Ctrl+C interrupts turns · type while working to steer · Ctrl+D exits";
    write_out("\n");
    for part in theme::wrap_plain(hint, width.saturating_sub(4).max(24)) {
        write_out(&format!(
            "  {}\n",
            theme::paint_dim(&part, color)
        ));
    }
    write_out("\n");
}

pub(crate) fn print_workflow_overview(color: bool) {
    let width = theme::terminal_width().min(112).max(48);
    let name_width = 20usize;
    let indent = 4 + name_width + 2;
    let desc_width = width.saturating_sub(indent + 2).max(24);
    write_out(&format!(
        "\n  {}\n",
        theme::paint_bold(theme::BRAND_BRIGHT, "Workflow toolkit", color)
    ));
    for part in theme::wrap_plain(
        "Optional, composable stations. Use only what the task needs; normal prompts stay free-form.",
        width.saturating_sub(4).max(24),
    ) {
        write_out(&format!("  {}\n", theme::paint_dim(&part, color)));
    }
    write_out("\n");
    let rows = [
        ("/goal <mission>", "Persist a long-horizon mission with criteria, facts, and next steps; auto-continue and audit before finishing"),
        ("/spec <task>", "Capture goal, constraints, non-goals, acceptance criteria, and test plan in .meccha/specs/"),
        ("/plan [task]", "Enter plan mode, or ask for an implementation plan before editing"),
        ("/research <question>", "Gather sources, cross-check claims, and report with citations"),
        ("/review [focus]", "Independent code-reviewer pass over the current diff"),
        ("/ux [focus]", "Interface UX audit with the ux-reviewer subagent"),
        ("/verify [focus]", "Run focused checks and report evidence, gaps, and residual risk"),
        ("/ship [message]", "Verify, review, and create a clean local commit (add 'push' to push)"),
        ("/learn <lesson>", "Save a durable lesson for future sessions"),
        ("/evolve [name]", "Turn a session into a reusable skill"),
    ];
    for (name, desc) in rows {
        let parts = theme::wrap_plain(desc, desc_width);
        for (index, part) in parts.iter().enumerate() {
            if index == 0 {
                write_out(&format!(
                    "    {}  {}\n",
                    theme::paint_bold(theme::BRAND_BRIGHT, &format!("{name:<name_width$}"), color),
                    theme::paint_dim(part, color)
                ));
            } else {
                write_out(&format!(
                    "{}{}\n",
                    " ".repeat(indent),
                    theme::paint_dim(part, color)
                ));
            }
        }
    }
    let footer = "No mandatory pipeline: reorder, skip, or mix stations freely. Subagents: Explore · Plan · researcher · code-reviewer · test-runner · ux-reviewer · file-picker · general-purpose.";
    write_out("\n");
    for part in theme::wrap_plain(footer, width.saturating_sub(4).max(24)) {
        write_out(&format!("  {}\n", theme::paint_dim(&part, color)));
    }
}

pub(crate) fn print_workflow_strip(agent: &Agent, color: bool) {
    let width = theme::terminal_width().min(100).max(48);
    let todos = agent.state.todos.lock().unwrap().clone();
    let mission = agent.state.mission.lock().unwrap().clone();
    let sub_count = agent.state.subagents.lock().unwrap().len();
    if todos.is_empty() && sub_count == 0 && mission.is_none() {
        return;
    }
    let mut parts: Vec<String> = Vec::new();
    if let Some(mission) = &mission {
        let (icon, col) = match mission.status.as_str() {
            "blocked" => ("✗", theme::ERROR),
            "done" => ("☒", theme::SUCCESS),
            _ => ("◎", theme::AMBER),
        };
        let total = mission.criteria.len();
        let done = mission.done_criteria();
        let label = if total > 0 {
            format!("goal {done}/{total} ({})", mission.status)
        } else {
            format!("goal ({})", mission.status)
        };
        parts.push(format!(
            "{} {} · /goal",
            theme::paint_hex(col, icon, color),
            theme::paint_hex(col, &label, color)
        ));
    }
    if !todos.is_empty() {
        let mut done = 0usize;
        let mut active = 0usize;
        let mut pending = 0usize;
        let mut active_text = String::new();
        for todo in &todos {
            let status = todo.get("status").and_then(|v| v.as_str()).unwrap_or("pending");
            match status {
                "completed" => done += 1,
                "in_progress" => {
                    active += 1;
                    active_text = todo
                        .get("content")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                }
                _ => pending += 1,
            }
        }
        parts.push(format!(
            "{} {}",
            theme::paint_hex(theme::SUCCESS, "☒", color),
            theme::paint_dim(&format!("{done} done"), color)
        ));
        if active > 0 {
            parts.push(format!(
                "{} {}",
                theme::paint_hex(theme::AMBER, "◐", color),
                theme::paint_hex(theme::TEXT, &format!("{active} active"), color)
            ));
            if !active_text.trim().is_empty() {
                parts.push(theme::paint_dim(&shorten(&active_text, width / 3), color));
            }
        }
        if pending > 0 {
            parts.push(format!(
                "{} {}",
                theme::paint_hex(theme::MUTED, "☐", color),
                theme::paint_dim(&format!("{pending} pending"), color)
            ));
        }
        parts.push(theme::paint_dim("/todos", color));
    }
    if sub_count > 0 {
        parts.push(format!(
            "{} {}",
            theme::paint_hex(theme::LAVENDER, "◆", color),
            theme::paint_dim(
                &format!(
                    "{sub_count} subagent{} · /subagents",
                    if sub_count == 1 { "" } else { "s" }
                ),
                color
            )
        ));
    }
    write_out(&format!("  {}\n", parts.join("  ·  ")));
}

pub(crate) fn print_mission(agent: &Agent, color: bool) {
    let state = agent.harness_state();
    let width = theme::terminal_width().min(110).max(48);
    let body_width = width.saturating_sub(6).max(28);
    let Some(mission) = &state.mission else {
        write_out("\n");
        for part in theme::wrap_plain(
            "No active long-horizon mission. Use /goal <goal> to persist a mission. Meccha will keep working through open criteria, survive compaction and resume, and run an independent read-only audit before treating it as complete.",
            body_width,
        ) {
            write_out(&format!("  {}\n", theme::paint_dim(&part, color)));
        }
        let open = state.open_work_lines();
        if !open.is_empty() {
            write_out(&format!(
                "\n  {} {}\n",
                theme::paint_dim("Session ledger:", color),
                theme::paint_dim(&format!("{} open item(s) in todos/tasks", open.len()), color)
            ));
        }
        write_out(&format!(
            "  {}\n",
            theme::paint_dim("Examples: /goal map the target's external attack surface · /goal status · /goal clear", color)
        ));
        return;
    };
    let (status_icon, status_col) = match mission.status.as_str() {
        "blocked" => ("✗", theme::ERROR),
        "done" => ("☒", theme::SUCCESS),
        _ => ("◐", theme::AMBER),
    };
    write_out(&format!(
        "\n  {} {} {}\n",
        theme::paint_bold(theme::BRAND_BRIGHT, "Long-horizon mission", color),
        theme::paint_hex(status_col, status_icon, color),
        theme::paint_hex(status_col, &mission.status, color)
    ));
    for (index, part) in theme::wrap_plain(mission.goal.trim(), body_width).iter().enumerate() {
        if index == 0 {
            write_out(&format!(
                "  {} {}\n",
                theme::paint_hex(theme::MUTED, &format!("{:<11}", "goal"), color),
                theme::paint_hex(theme::TEXT, part, color)
            ));
        } else {
            write_out(&format!("  {} {}\n", " ".repeat(11), theme::paint_hex(theme::TEXT, part, color)));
        }
    }
    let total = mission.criteria.len();
    let done = mission.done_criteria();
    let when = mission
        .updated_at
        .get(..16)
        .unwrap_or(&mission.updated_at)
        .replace('T', " ");
    let progress = format!(
        "{when} UTC · {done}/{total} criteria done · {} fact{} · {} artifact{}",
        mission.facts.len(),
        if mission.facts.len() == 1 { "" } else { "s" },
        mission.artifacts.len(),
        if mission.artifacts.len() == 1 { "" } else { "s" }
    );
    for (index, part) in theme::wrap_plain(&progress, width.saturating_sub(16).max(24)).iter().enumerate() {
        if index == 0 {
            write_out(&format!(
                "  {} {}\n",
                theme::paint_hex(theme::MUTED, &format!("{:<11}", "progress"), color),
                theme::paint_dim(part, color)
            ));
        } else {
            write_out(&format!("  {} {}\n", " ".repeat(11), theme::paint_dim(part, color)));
        }
    }
    let write_items = |label: &str, items: &[String], color: bool| {
        if items.is_empty() {
            return;
        }
        write_out(&format!(
            "  {}\n",
            theme::paint_hex(theme::LAVENDER, &format!("{label}:"), color)
        ));
        for item in items.iter().take(12) {
            for (index, part) in theme::wrap_plain(item, body_width.saturating_sub(4)).iter().enumerate() {
                if index == 0 {
                    write_out(&format!(
                        "    {} {}\n",
                        theme::paint_dim("·", color),
                        theme::paint_hex(theme::TEXT, part, color)
                    ));
                } else {
                    write_out(&format!("      {}\n", theme::paint_hex(theme::TEXT, part, color)));
                }
            }
        }
        if items.len() > 12 {
            write_out(&format!(
                "    {}\n",
                theme::paint_dim(&format!("… +{} more", items.len() - 12), color)
            ));
        }
    };
    if !mission.criteria.is_empty() {
        write_out(&format!(
            "  {}\n",
            theme::paint_hex(theme::LAVENDER, "Criteria:", color)
        ));
        for criterion in mission.criteria.iter().take(16) {
            let (mark, col) = match criterion.status.as_str() {
                "done" => ("✓", theme::SUCCESS),
                "in_progress" => ("◐", theme::AMBER),
                "blocked" => ("✗", theme::ERROR),
                _ => ("☐", theme::MUTED),
            };
            let text = if criterion.evidence.trim().is_empty() {
                criterion.text.clone()
            } else {
                format!("{} — {}", criterion.text, criterion.evidence)
            };
            for (index, part) in theme::wrap_plain(&text, body_width.saturating_sub(4)).iter().enumerate() {
                if index == 0 {
                    write_out(&format!(
                        "    {} {}\n",
                        theme::paint_hex(col, mark, color),
                        theme::paint_hex(if criterion.status == "done" { theme::MUTED } else { theme::TEXT }, part, color)
                    ));
                } else {
                    write_out(&format!("      {}\n", theme::paint_dim(part, color)));
                }
            }
        }
        if mission.criteria.len() > 16 {
            write_out(&format!(
                "    {}\n",
                theme::paint_dim(&format!("… +{} more criteria", mission.criteria.len() - 16), color)
            ));
        }
    }
    write_items("Next steps", &mission.next_steps, color);
    write_items("Blockers", &mission.blockers, color);
    write_items("Facts and evidence", &mission.facts, color);
    write_items("Artifacts", &mission.artifacts, color);
    let open_todos: Vec<String> = state
        .todos
        .iter()
        .filter(|todo| todo.get("status").and_then(|v| v.as_str()) != Some("completed"))
        .map(|todo| {
            format!(
                "[{}] {}",
                todo.get("status").and_then(|v| v.as_str()).unwrap_or("pending"),
                todo.get("content").and_then(|v| v.as_str()).unwrap_or("")
            )
        })
        .filter(|line| !line.ends_with("[] "))
        .collect();
    let open_tasks: Vec<String> = state
        .tasks
        .iter()
        .filter(|task| {
            let status = task.get("status").and_then(|v| v.as_str()).unwrap_or("pending");
            status != "completed" && status != "stopped"
        })
        .map(|task| {
            format!(
                "{} [{}] {}",
                task.get("id").and_then(|v| v.as_str()).unwrap_or("?"),
                task.get("status").and_then(|v| v.as_str()).unwrap_or("pending"),
                task.get("subject").and_then(|v| v.as_str()).unwrap_or("")
            )
        })
        .collect();
    if !open_todos.is_empty() || !open_tasks.is_empty() {
        write_out(&format!(
            "  {}\n",
            theme::paint_hex(theme::LAVENDER, "Session ledger:", color)
        ));
        for line in open_todos.iter().chain(open_tasks.iter()).take(10) {
            for (index, part) in theme::wrap_plain(line, body_width.saturating_sub(4)).iter().enumerate() {
                if index == 0 {
                    write_out(&format!("    {} {}\n", theme::paint_dim("·", color), theme::paint_hex(theme::TEXT, part, color)));
                } else {
                    write_out(&format!("      {}\n", theme::paint_hex(theme::TEXT, part, color)));
                }
            }
        }
    }
    write_out("\n");
    let footer = "Saved in this session's state.json · update with GoalUpdate · /goal clear removes this mission";
    for part in theme::wrap_plain(footer, width.saturating_sub(4).max(24)) {
        write_out(&format!("  {}\n", theme::paint_dim(&part, color)));
    }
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
    let cells = 24usize;
    let filled = ((ratio * cells as f64).round() as usize).min(cells);
    let col = if ratio >= 0.8 {
        theme::ERROR
    } else if ratio >= 0.5 {
        theme::AMBER
    } else {
        theme::BRAND
    };
    let bar = format!("{}{}", "█".repeat(filled), "░".repeat(cells - filled));
    format!("{} {:.1}%", theme::paint_hex(col, &bar, color), ratio * 100.0)
}

pub(crate) fn print_theme_palette(color: bool) {
    write_out(&format!(
        "\n  {}\n",
        theme::paint_bold(theme::BRAND_BRIGHT, "Appearance", color)
    ));
    write_out(&format!(
        "  {} {}  {}\n\n",
        theme::paint_hex(theme::MUTED, &format!("{:<12}", "current"), color),
        theme::paint_hex(theme::TEXT, &theme::theme_display(), color),
        theme::paint_dim("saved in config.json", color)
    ));
    let current = theme::active_theme_name();
    for (name, description, background) in theme::THEME_PRESETS {
        let active = *name == current;
        let marker = if active {
            theme::paint_hex(theme::BRAND_BRIGHT, "●", color)
        } else {
            theme::paint_hex(theme::MUTED, "○", color)
        };
        let swatch = match background {
            Some(hex) => theme::paint_bg(theme::TEXT, hex, "      ", color),
            None => theme::paint_hex(theme::MUTED, "▒▒▒▒▒▒", color),
        };
        write_out(&format!(
            "  {} {} {}  {}\n",
            marker,
            swatch,
            theme::paint_bold(if active { theme::TEXT } else { theme::INACTIVE }, &format!("{name:<10}"), color),
            theme::paint_dim(description, color)
        ));
    }
    let width = theme::terminal_width().min(110).max(48);
    let hint = "Custom: /theme bg #102a3a  ·  Default: /theme off  ·  Also try /theme midnight, graphite, forest, plum, ocean";
    write_out("\n");
    for part in theme::wrap_plain(hint, width.saturating_sub(4).max(24)) {
        write_out(&format!("  {}\n", theme::paint_dim(&part, color)));
    }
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
            write_out(&format!(
                "  {} {}\n",
                theme::paint_hex(theme::ERROR, "✗", color),
                theme::paint_hex(theme::ERROR, &format!("Could not run git: {err}"), color)
            ));
            return;
        }
    };
    if !output.status.success() {
        let message = String::from_utf8_lossy(&output.stderr).trim().to_string();
        write_out(&format!(
            "  {} {}\n",
            theme::paint_hex(theme::ERROR, "✗", color),
            theme::paint_hex(
                theme::ERROR,
                if message.is_empty() { "git diff failed." } else { &message },
                color
            )
        ));
        return;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    if text.trim().is_empty() {
        write_out(&format!(
            "\n  {}\n",
            theme::paint_dim("No changes relative to HEAD in the working tree.", color)
        ));
        return;
    }
    let width = theme::terminal_width().min(110).max(48);
    write_out(&format!(
        "\n  {}{}\n",
        theme::paint_bold(theme::BRAND_BRIGHT, "Working tree diff", color),
        theme::paint_dim(
            &format!("  {}", path),
            color
        )
    ));
    let max_lines = 220usize;
    let mut shown = 0usize;
    let mut skipped = 0usize;
    for line in text.lines() {
        if shown >= max_lines {
            skipped += 1;
            continue;
        }
        if line.starts_with("diff --git ") {
            write_out(&format!(
                "\n  {}\n",
                theme::paint_bold(theme::LAVENDER, &shorten(line, width.saturating_sub(4)), color)
            ));
        } else if line.starts_with("index ") || line.starts_with("--- ") || line.starts_with("+++ ") {
            write_out(&format!(
                "  {}\n",
                theme::paint_dim(&shorten(line, width.saturating_sub(4)), color)
            ));
        } else if line.starts_with("@@") {
            write_out(&format!(
                "  {}\n",
                theme::paint_hex(theme::LAVENDER, &shorten(line, width.saturating_sub(4)), color)
            ));
        } else if let Some(rest) = line.strip_prefix('+') {
            let content = shorten(&format!("+ {rest}"), width.saturating_sub(4));
            write_out(&format!(
                "  {}\n",
                theme::style_hex(Some("bbf7d0"), Some(theme::DIFF_ADD_BG), "", &content, color)
            ));
        } else if let Some(rest) = line.strip_prefix('-') {
            let content = shorten(&format!("- {rest}"), width.saturating_sub(4));
            write_out(&format!(
                "  {}\n",
                theme::style_hex(Some("fecdd3"), Some(theme::DIFF_DEL_BG), "", &content, color)
            ));
        } else {
            write_out(&format!(
                "  {}\n",
                theme::paint_dim(&shorten(line, width.saturating_sub(4)), color)
            ));
        }
        shown += 1;
    }
    if skipped > 0 {
        write_out(&format!(
            "\n  {}\n",
            theme::paint_dim(&format!("… +{skipped} diff lines hidden"), color)
        ));
    }
}

pub(crate) async fn print_doctor(agent: &Agent, color: bool) {
    let ok_mark = |ok: bool| {
        if ok {
            theme::paint_hex(theme::SUCCESS, "✓", color)
        } else {
            theme::paint_hex(theme::ERROR, "✗", color)
        }
    };
    let protocol = agent.runtime.provider.config.protocol.to_string();
    let endpoint = agent.runtime.provider.endpoint();
    let auth = if agent.runtime.provider.config.resolved_api_key().is_some() {
        "configured"
    } else {
        "keyless"
    };
    let models = agent.runtime.provider.list_models().await;
    write_out(&format!(
        "\n  {}\n",
        theme::paint_bold(theme::BRAND_BRIGHT, "Meccha doctor", color)
    ));
    write_out(&format!(
        "  {} {}  ·  {}/{}\n",
        theme::paint_hex(theme::MUTED, &format!("{:<10}", "version"), color),
        theme::paint_hex(theme::TEXT, &format!("meccha {VERSION}"), color),
        std::env::consts::OS,
        std::env::consts::ARCH
    ));
    write_out(&format!(
        "  {} {}\n",
        theme::paint_hex(theme::MUTED, &format!("{:<10}", "provider"), color),
        theme::paint_hex(theme::TEXT, &format!("{protocol} · {endpoint} · {auth}"), color)
    ));
    write_out(&format!(
        "  {} {}\n",
        theme::paint_hex(theme::MUTED, &format!("{:<10}", "model"), color),
        theme::paint_bold(theme::TEXT, &agent.model, color)
    ));
    match &models {
        Ok(list) => {
            let count = list.models.len();
            write_out(&format!(
                "  {} {}\n",
                theme::paint_hex(theme::MUTED, &format!("{:<10}", "models"), color),
                format!(
                    "{} model list reachable ({count} {})",
                    ok_mark(true),
                    if count == 1 { "model" } else { "models" }
                )
            ));
        }
        Err(err) => write_out(&format!(
            "  {} {}\n",
            theme::paint_hex(theme::MUTED, &format!("{:<10}", "models"), color),
            format!("{} model list unreachable — {err:#}", ok_mark(false))
        )),
    }
    let estimate = estimate_tokens(&agent.effective_system_prompt(), &agent.messages);
    let window = agent.runtime.context_window.max(1);
    write_out(&format!(
        "  {} {} {}\n",
        theme::paint_hex(theme::MUTED, &format!("{:<10}", "context"), color),
        theme::paint_hex(
            theme::TEXT,
            &format!(
                "~{} / {} tokens",
                theme::format_number(estimate),
                theme::format_number(window)
            ),
            color
        ),
        context_bar(estimate, window, color)
    ));
    write_out(&format!(
        "  {} {} memory · {} skills · {} commands · {} agents · {} MCP tools\n",
        theme::paint_hex(theme::MUTED, &format!("{:<10}", "loaded"), color),
        agent.runtime.loaded.memory_files.len(),
        agent.runtime.loaded.skills.len(),
        agent.runtime.loaded.commands.len(),
        agent.runtime.loaded.agents.len(),
        agent.runtime.mcp.tool_defs().len()
    ));
    write_out(&format!(
        "  {} {} · auto-review {} · theme {}\n",
        theme::paint_hex(theme::MUTED, &format!("{:<10}", "session"), color),
        agent.permissions.current_mode(),
        if agent.runtime.auto_verify { "on" } else { "off" },
        theme::theme_display()
    ));
    if !agent.runtime.loaded.warnings.is_empty() {
        write_out(&format!(
            "\n  {}\n",
            theme::paint_bold(theme::WARNING, "Warnings", color)
        ));
        for warning in &agent.runtime.loaded.warnings {
            write_out(&format!(
                "  {} {}\n",
                theme::paint_hex(theme::WARNING, "!", color),
                theme::paint_hex(theme::WARNING, warning, color)
            ));
        }
    }
    write_out(&format!(
        "\n  {} {}\n",
        ok_mark(models.is_ok()),
        theme::paint_dim("Use /model to list models, /status for session details.", color)
    ));
}

pub(crate) fn print_sessions(cwd: &Path, color: bool) {
    match list_sessions(Some(cwd)) {
        Ok(infos) if infos.is_empty() => write_out(&format!(
            "\n  {} {}\n",
            theme::paint_hex(theme::SUBTLE, "·", color),
            theme::paint_dim("No saved sessions for this directory.", color)
        )),
        Ok(infos) => {
            write_out(&paint("1", "Saved sessions in this directory:\n", color));
            for info in infos.into_iter().take(20) {
                let title: String = info.title.chars().take(60).collect();
                write_out(&format!(
                    "  {}  {}  {} msgs  {}\n",
                    paint("36", &info.id, color),
                    info.updated_at,
                    info.message_count,
                    title
                ));
            }
        }
        Err(err) => write_out(&format!("Could not list sessions: {err:#}\n")),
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

