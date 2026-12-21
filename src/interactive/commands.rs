//! Slash-command dispatch.

use super::*;

pub(crate) async fn handle_slash(
    agent: &mut Agent,
    line: &str,
    color: bool,
    verbose: bool,
) -> Result<bool> {
    let raw = line.trim().trim_start_matches('/');
    let (cmd, args) = match raw.split_once(char::is_whitespace) {
        Some((c, rest)) => (c.to_ascii_lowercase(), rest.trim()),
        None => (raw.to_ascii_lowercase(), ""),
    };
    match cmd.as_str() {
        "exit" | "quit" | "q" => return Ok(true),
        "" | "help" | "h" | "?" | "commands" | "shortcuts" => print_command_palette(agent, color),
        "clear" | "new" | "reset" => {
            let mode = agent.permissions.current_mode().to_string();
            let old_id = agent.session_id.clone();
            let end = agent
                .runtime
                .hooks
                .run(
                    "SessionEnd",
                    &old_id,
                    &mode,
                    &json!({"reason": "clear"}),
                    None,
                )
                .await;
            for message in &end.system_messages {
                write_out(&format!("{message}\n"));
            }
            if verbose {
                for warning in &end.warnings {
                    write_out(&format!("Hook warning: {warning}\n"));
                }
            }
            agent.start_fresh_session()?;
            let start = agent
                .runtime
                .hooks
                .run(
                    "SessionStart",
                    &agent.session_id,
                    &mode,
                    &json!({"source": "clear"}),
                    None,
                )
                .await;
            for message in &start.system_messages {
                write_out(&format!("· {message}\n"));
            }
            if verbose {
                for warning in &start.warnings {
                    write_out(&format!("Hook warning: {warning}\n"));
                }
            }
            if !start.additional_context.is_empty() {
                agent.system_prompt.push_str(&format!(
                    "\n\n# Session context (from SessionStart hook)\n{}",
                    start.additional_context.join("\n\n")
                ));
            }
            write_out(&format!(
                "Started a new session {}.\n",
                paint("36", &agent.session_id, color)
            ));
        }
        "status" => {
            let usage = agent.state.total_usage();
            let estimate = estimate_tokens(&agent.effective_system_prompt(), &agent.messages);
            let mode = agent.permissions.current_mode();
            let sub_count = agent.state.subagents.lock().unwrap().len();
            write_out(&format!(
                "\n  {}\n",
                theme::paint_bold(theme::BRAND_BRIGHT, "Session status", color)
            ));
            write_out(&format!(
                "  {} {}\n",
                theme::paint_hex(theme::MUTED, &format!("{:<13}", "session"), color),
                theme::paint_hex(theme::TEXT, &agent.session_id, color)
            ));
            write_out(&format!(
                "  {} {}\n",
                theme::paint_hex(theme::MUTED, &format!("{:<13}", "model"), color),
                theme::paint_bold(theme::TEXT, &agent.model, color)
            ));
            write_out(&format!(
                "  {} {} · {}\n",
                theme::paint_hex(theme::MUTED, &format!("{:<13}", "provider"), color),
                theme::paint_hex(theme::TEXT, &agent.runtime.provider.config.protocol.to_string(), color),
                theme::paint_dim(&agent.runtime.provider.config.base_url, color)
            ));
            write_out(&format!(
                "  {} {}\n",
                theme::paint_hex(theme::MUTED, &format!("{:<13}", "permissions"), color),
                theme::paint_hex(mode_color(mode), &mode.to_string(), color)
            ));
            if let Some(mission) = agent.state.mission.lock().unwrap().clone() {
                let status_col = match mission.status.as_str() {
                    "blocked" => theme::ERROR,
                    "done" => theme::SUCCESS,
                    _ => theme::AMBER,
                };
                let width_now = theme::terminal_width().min(112).max(48);
                let goal_width = width_now.saturating_sub(34).max(20);
                write_out(&format!(
                    "  {} {} · {}\n",
                    theme::paint_hex(theme::MUTED, &format!("{:<13}", "mission"), color),
                    theme::paint_hex(status_col, &mission.status, color),
                    theme::paint_hex(theme::TEXT, &shorten(mission.goal.trim(), goal_width), color)
                ));
            }
            let width = theme::terminal_width().min(112).max(48);
            let estimate_text = theme::format_number(estimate);
            let window_text = theme::format_number(agent.runtime.context_window);
            let value = format!(
                "~{estimate_text} / {window_text} tokens ({} messages)",
                agent.messages.len()
            );
            let bar = context_bar(estimate, agent.runtime.context_window, color);
            let label = theme::paint_hex(theme::MUTED, &format!("{:<13}", "context"), color);
            let value_plain_len = value.chars().count();
            let bar_plain_len = theme::visible_width(&bar);
            if 2 + 13 + 1 + value_plain_len + 2 + bar_plain_len <= width {
                write_out(&format!(
                    "  {label} {}  {bar}\n",
                    theme::paint_hex(theme::TEXT, &value, color)
                ));
            } else {
                write_out(&format!(
                    "  {label} {}\n",
                    theme::paint_hex(theme::TEXT, &value, color)
                ));
                write_out(&format!("  {} {}\n", " ".repeat(13), bar));
            }
            write_out(&format!(
                "  {} {} in / {} out tokens\n",
                theme::paint_hex(theme::MUTED, &format!("{:<13}", "usage"), color),
                usage.input_tokens,
                usage.output_tokens
            ));
            write_out(&format!(
                "  {} {}\n",
                theme::paint_hex(theme::MUTED, &format!("{:<13}", "working dir"), color),
                theme::paint_hex(theme::TEXT, &theme::short_path(&agent.runtime.cwd), color)
            ));
            write_out(&format!(
                "  {} {} · auto-review {}\n",
                theme::paint_hex(theme::MUTED, &format!("{:<13}", "subagents"), color),
                sub_count,
                if agent.runtime.auto_verify { "on" } else { "off" }
            ));
            write_out(&format!(
                "  {} {}\n",
                theme::paint_hex(theme::MUTED, &format!("{:<13}", "theme"), color),
                theme::paint_hex(theme::TEXT, &theme::theme_display(), color)
            ));
        }
        "model" => {
            let width = theme::terminal_width().min(110).max(48);
            if args.is_empty() {
                match agent.runtime.provider.list_models().await {
                    Ok(list) if !list.models.is_empty() => {
                        write_out(&format!(
                            "\n  {} {}\n  {} {}\n\n",
                            theme::paint_bold(theme::BRAND_BRIGHT, "Models", color),
                            theme::paint_dim(&format!("from {}", agent.runtime.provider_source), color),
                            theme::paint_hex(theme::MUTED, &format!("{:<13}", "current"), color),
                            theme::paint_bold(theme::TEXT, &agent.model, color)
                        ));
                        for model in list.models {
                            let active = model.id == agent.model;
                            let marker = if active { "●" } else { "○" };
                            let marker_col = if active { theme::BRAND_BRIGHT } else { theme::MUTED };
                            let details = match (model.context_window, model.max_output) {
                                (Some(c), Some(m)) => format!(
                                    "context {} · max output {}",
                                    theme::format_number(c as usize),
                                    theme::format_number(m as usize)
                                ),
                                _ => String::new(),
                            };
                            write_out(&format!(
                                "  {} {}  {}\n",
                                theme::paint_hex(marker_col, marker, color),
                                theme::paint_bold(if active { theme::TEXT } else { theme::INACTIVE }, &model.id, color),
                                theme::paint_dim(&details, color)
                            ));
                        }
                    }
                    Ok(_) => write_out(&format!(
                        "\n  {} {}\n",
                        theme::paint_hex(theme::MUTED, "·", color),
                        theme::paint_dim(&format!("Model {} (provider listed no models)", agent.model), color)
                    )),
                    Err(err) => {
                        write_out(&format!(
                            "\n  {} {}\n",
                            theme::paint_hex(theme::ERROR, "✗", color),
                            theme::paint_hex(theme::ERROR, &format!("Could not list models for {}", agent.model), color)
                        ));
                        for part in theme::wrap_plain(&format!("{err:#}"), width.saturating_sub(6).max(24)) {
                            write_out(&format!("    {}\n", theme::paint_dim(&part, color)));
                        }
                    }
                }
            } else {
                agent.model = args.trim().to_string();
                if let Some(session) = &mut agent.session {
                    session.meta.model = agent.model.clone();
                }
                write_out(&format!(
                    "  {} Switched model to {}.\n",
                    theme::paint_hex(theme::SUCCESS, "✓", color),
                    theme::paint_bold(theme::TEXT, &agent.model, color)
                ));
            }
        }
        "provider" => {
            let summary = agent.runtime.provider.config.public_summary();
            let width = theme::terminal_width().min(110).max(48);
            let value_width = width.saturating_sub(18).max(24);
            write_out(&format!(
                "\n  {}\n",
                theme::paint_bold(theme::BRAND_BRIGHT, "Provider settings", color)
            ));
            for (label, key) in [
                ("protocol", "protocol"),
                ("base url", "base_url"),
                ("endpoint", "endpoint"),
                ("model", "model"),
                ("small model", "small_model"),
                ("max tokens", "max_tokens"),
                ("context", "context_window"),
                ("auth", "auth"),
            ] {
                let raw = summary.get(key).cloned().unwrap_or(serde_json::Value::Null);
                let (display, dim) = match &raw {
                    serde_json::Value::String(s) if !s.is_empty() => (s.clone(), false),
                    serde_json::Value::Number(n) => {
                        let value = n.as_u64().map(|v| theme::format_number(v as usize)).unwrap_or_else(|| n.to_string());
                        (value, false)
                    }
                    serde_json::Value::Null => ("(not set)".to_string(), true),
                    other => (other.to_string(), false),
                };
                let parts = theme::wrap_plain(&display, value_width);
                for (index, part) in parts.iter().enumerate() {
                    if index == 0 {
                        write_out(&format!(
                            "  {} {}\n",
                            theme::paint_hex(theme::MUTED, &format!("{label:<14}"), color),
                            if dim { theme::paint_dim(part, color) } else { theme::paint_hex(theme::TEXT, part, color) }
                        ));
                    } else {
                        write_out(&format!(
                            "  {} {}\n",
                            " ".repeat(14),
                            theme::paint_hex(theme::TEXT, part, color)
                        ));
                    }
                }
            }
            write_out(&format!(
                "\n  {}\n",
                theme::paint_dim("Secrets are never shown. Edit with /provider or config.json.", color)
            ));
        }
        "permissions" | "permission" | "perms" => {
            if args.is_empty() {
                let current = agent.permissions.current_mode();
                let width = theme::terminal_width().min(110).max(48);
                let desc_width = width.saturating_sub(25).max(24);
                write_out(&format!(
                    "\n  {}\n\n",
                    theme::paint_bold(theme::BRAND_BRIGHT, "Permission mode", color)
                ));
                let modes = [
                    (PermissionMode::Default, "Read-only tools work. Edits and mutating shell ask first."),
                    (PermissionMode::AcceptEdits, "Edits inside the workspace are auto-approved. Shell still asks."),
                    (PermissionMode::Plan, "Explore and plan only. Edits and mutating commands are blocked."),
                    (PermissionMode::BypassPermissions, "Allow tools, except deny rules, hook denials, and dangerous commands."),
                    (PermissionMode::DontAsk, "Never prompt. Unapproved edits and commands are denied."),
                ];
                for (mode, desc) in modes {
                    let marker = if mode == current { "●" } else { "○" };
                    let parts = theme::wrap_plain(desc, desc_width);
                    for (index, part) in parts.iter().enumerate() {
                        if index == 0 {
                            write_out(&format!(
                                "  {} {}  {}\n",
                                theme::paint_hex(if mode == current { theme::BRAND_BRIGHT } else { theme::MUTED }, marker, color),
                                theme::paint_hex(if mode == current { theme::TEXT } else { theme::INACTIVE }, &format!("{:<18}", mode.to_string()), color),
                                theme::paint_dim(part, color)
                            ));
                        } else {
                            write_out(&format!(
                                "{}{}\n",
                                " ".repeat(24),
                                theme::paint_dim(part, color)
                            ));
                        }
                    }
                }
                write_out(&format!(
                    "\n  {}\n",
                    theme::paint_dim("Change with /permissions <mode>.", color)
                ));
            } else {
                let mode: PermissionMode = args.parse()?;
                agent.permissions.set_mode(mode);
                write_out(&format!(
                    "  {} Permission mode set to {}.\n",
                    theme::paint_hex(theme::SUCCESS, "✓", color),
                    theme::paint_bold(mode_color(mode), &mode.to_string(), color)
                ));
            }
        }
        "plan" => {
            if args.is_empty() {
                agent.permissions.set_mode(PermissionMode::Plan);
                write_out("Plan mode is on. Edits and mutating shell commands are blocked until you approve a plan.\n");
            } else {
                let prompt = format!(
                    "Enter plan mode with EnterPlanMode, investigate the codebase, and produce a concrete implementation plan for this request. Do not edit files.\n\nRequest: {args}"
                );
                run_one_interactive_turn(agent, &prompt, verbose, color).await;
            }
        }
        "review" => {
            let focus = if args.is_empty() {
                String::new()
            } else {
                format!("\nFocus especially on: {args}")
            };
            let prompt = format!(
                "Review the current uncommitted changes in this repository. Run `git status` and `git diff` first (or inspect recent files if this is not a git repository). You may use the code-reviewer Agent for an isolated review. Report severity-ranked, actionable findings with file and line or symbol, failure scenario, and fix. Do not modify files.{focus}"
            );
            run_one_interactive_turn(agent, &prompt, verbose, color).await;
        }
        "init" => {
            let prompt = "Analyze this repository and create or update MECCHA.md at the project root. Include: project purpose, architecture and key directories, build/test/lint commands, important conventions, and gotchas. Read existing MECCHA.md/AGENTS.md first if present and preserve accurate content. Keep it concise and factual. Do not include secrets.";
            run_one_interactive_turn(agent, prompt, verbose, color).await;
        }
        "research" => {
            if args.trim().is_empty() {
                write_out(&format!(
                    "  {} Usage: /research <question or topic>\n",
                    theme::paint_hex(theme::ERROR, "✗", color)
                ));
            } else {
                let prompt = format!(
                    "Research this question thoroughly and return a concise, evidence-based report:\n{}\n\nMethod:\n- Break the question into 2-4 focused sub-questions.\n- Use WebSearch to find sources; prefer primary sources (papers, official docs, original data).\n- Use WebFetch to read the most relevant pages directly. Use the researcher Agent when isolated web research would keep context clean.\n- Cross-check key claims across independent sources when possible.\n- Cite every external claim inline with its URL. Never invent sources, titles, dates, numbers, or quotes.\n- If a search backend fails or returns weak results, retry with simpler terms or fetch known authoritative URLs (for example arXiv, Wikipedia, or official documentation).\n- Separate established evidence from inference and open questions.\n\nReturn: a short summary, key findings grouped by theme, caveats/open questions, and a numbered Sources list with URLs.",
                    args.trim()
                );
                run_one_interactive_turn(agent, &prompt, verbose, color).await;
            }
        }
        "workflow" | "stations" => print_workflow_overview(color),
        "spec" => {
            if args.trim().is_empty() {
                write_out(&format!(
                    "  {} Usage: /spec <task or feature>\n",
                    theme::paint_hex(theme::ERROR, "✗", color)
                ));
            } else {
                let prompt = format!(
                    "Create a concise, implementation-ready specification for the request below.\n\nRequest: {}\n\nInspect the relevant repository files first so the spec is grounded in the actual codebase. Save it to `.meccha/specs/<short-slug>.md` (create the directory if needed), then summarize it briefly in your reply. Only ask the user a question if a missing decision truly blocks the spec; otherwise choose the smallest reasonable assumption and state it explicitly.\n\nInclude only what the task needs from:\n- Goal and user-visible outcome\n- Constraints and non-goals\n- Acceptance criteria (observable checks)\n- Affected components or files\n- Test and verification plan\n- Risks, edge cases, and open questions\n\nDo not implement code in this turn. Keep it minimal for small tasks and expand only when the work needs it.",
                    args.trim()
                );
                run_one_interactive_turn(agent, &prompt, verbose, color).await;
            }
        }
        "verify" => {
            let focus = if args.trim().is_empty() {
                "the current working-tree changes".to_string()
            } else {
                format!("the current changes, focusing on: {}", args.trim())
            };
            let prompt = format!(
                "Verify {focus} in this repository.\n\n1. Inspect the working tree and recent changes to choose the smallest checks that prove behavior.\n2. Run the relevant build, tests, lint, and runtime checks; for UI/UX changes, exercise the actual interface and capture evidence.\n3. If a check fails because of the current changes, fix the cause and rerun that same check. Do not weaken tests, skip assertions, or hide errors to make a check pass.\n4. Use the test-runner or ux-reviewer Agent when isolation helps.\n5. Report exact commands run, what passed or failed, evidence paths or observed behavior, and what remains unverified or risky. Never claim a check passed unless you saw it pass."
            );
            run_one_interactive_turn(agent, &prompt, verbose, color).await;
        }
        "ship" => {
            let wants_push = args
                .split_whitespace()
                .any(|word| word.eq_ignore_ascii_case("push"));
            let message = if args.trim().is_empty() {
                "Choose a concise factual commit message from the actual diff.".to_string()
            } else {
                args.trim().to_string()
            };
            let prompt = format!(
                "Prepare and ship the current working changes.\n\nUser message (may include the desired commit message or focus): {message}\n\nSteps:\n1. Inspect `git status` and `git diff`; understand every changed file before committing.\n2. Run the smallest relevant build, tests, lint, and runtime checks. Fix failures caused by the changes and rerun the same checks.\n3. Review for secrets, debug output, unrelated edits, and missing docs or tests; remove accidental files.\n4. Stage only the files of this change and create one clean local commit with a factual 1-2 sentence message that explains why. Do not add co-authors or AI attribution. Do not create an empty commit.\n5. {}\n6. Report the commit hash, files changed, checks run, and anything not verified.\n\nIf there are no changes, say so and do not commit.",
                if wants_push {
                    "The user explicitly asked to push: push the current branch now."
                } else {
                    "Do not push; leave the commit local until the user asks."
                }
            );
            run_one_interactive_turn(agent, &prompt, verbose, color).await;
        }
        "goal" | "mission" => {
            let trimmed = args.trim();
            let lower = trimmed.to_ascii_lowercase();
            match lower.as_str() {
                "" | "status" | "show" => print_mission(agent, color),
                "clear" | "off" | "reset" | "stop" => {
                    if agent.state.mission.lock().unwrap().is_none() {
                        write_out(&format!(
                            "  {} No active mission to clear.\n",
                            theme::paint_dim("·", color)
                        ));
                    } else {
                        agent.clear_mission()?;
                        write_out(&format!(
                            "  {} Mission cleared. Session todos and managed tasks remain.\n",
                            theme::paint_hex(theme::SUCCESS, "✓", color)
                        ));
                    }
                }
                "help" => {
                    write_out(&format!(
                        "\n  {} /goal <goal> · /goal status · /goal clear\n  {}\n\n",
                        theme::paint_bold(theme::BRAND_BRIGHT, "Mission:", color),
                        theme::paint_dim("Open-ended goals persist across compaction and resume, auto-continue while work remains, and get an independent audit before finishing.", color)
                    ));
                }
                _ => {
                    agent.set_mission_goal(trimmed)?;
                    write_out(&format!(
                        "  {} Long-horizon mission set. Meccha will keep working through open criteria, survive compaction and resume, and run an independent read-only audit before finishing.\n",
                        theme::paint_hex(theme::SUCCESS, "✓", color)
                    ));
                    print_mission(agent, color);
                }
            }
        }
        "compact" => match agent.compact_now(&None).await {
            Ok(message) => write_out(&format!("{message}\n")),
            Err(err) => write_out(&format!("Compaction failed: {err:#}\n")),
        },
        "theme" | "appearance" | "background" | "bg" => {
            let trimmed = args.trim();
            if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("list") {
                print_theme_palette(color);
            } else {
                let lower = trimmed.to_ascii_lowercase();
                let (name, background): (String, Option<String>);
                if matches!(lower.as_str(), "off" | "default" | "meccha" | "none") {
                    name = "default".to_string();
                    background = None;
                } else if let Some(rest) = trimmed.strip_prefix("bg ") {
                    match theme::normalize_hex(rest) {
                        Some(hex) => {
                            name = "custom".to_string();
                            background = Some(hex);
                        }
                        None => {
                            write_out(&format!(
                                "  {} {}\n",
                                theme::paint_hex(theme::ERROR, "✗", color),
                                theme::paint_hex(theme::ERROR, "Background must be a 6-digit hex color, for example /theme bg #102a3a.", color)
                            ));
                            return Ok(false);
                        }
                    }
                } else if trimmed.starts_with('#') || (trimmed.len() == 6 && trimmed.chars().all(|c| c.is_ascii_hexdigit())) {
                    match theme::normalize_hex(trimmed) {
                        Some(hex) => {
                            name = "custom".to_string();
                            background = Some(hex);
                        }
                        None => {
                            write_out(&format!(
                                "  {} {}\n",
                                theme::paint_hex(theme::ERROR, "✗", color),
                                theme::paint_hex(theme::ERROR, "Color must be a 6-digit hex value, for example /theme #102a3a.", color)
                            ));
                            return Ok(false);
                        }
                    }
                } else if let Some(resolved) = theme::resolve_theme(trimmed) {
                    match resolved {
                        Some(hex) => {
                            name = lower;
                            background = Some(hex.to_string());
                        }
                        None => {
                            name = "default".to_string();
                            background = None;
                        }
                    }
                } else {
                    write_out(&format!(
                        "  {} {} {}\n",
                        theme::paint_hex(theme::ERROR, "✗", color),
                        theme::paint_hex(theme::ERROR, &format!("Unknown theme '{trimmed}'."), color),
                        theme::paint_dim("Run /theme to list presets.", color)
                    ));
                    return Ok(false);
                }
                let had_background = theme::active_background().is_some();
                let mut app = load_app_config().unwrap_or_default();
                app.theme = if name == "default" { None } else { Some(name.clone()) };
                app.background = background.clone();
                save_app_config(&app)?;
                theme::set_theme(&name, background.as_deref());
                if color && (had_background || background.is_some()) {
                    theme::clear_screen(color);
                    print_banner(agent, color);
                }
                write_out(&format!(
                    "  {} Theme set to {}. Saved to config.\n",
                    theme::paint_hex(theme::SUCCESS, "✓", color),
                    theme::paint_bold(theme::TEXT, &theme::theme_display(), color)
                ));
            }
        }
        "diff" => print_git_diff(&agent.runtime.cwd, args.trim(), color),
        "doctor" => print_doctor(agent, color).await,
        "ux" => {
            let focus = if args.is_empty() {
                String::new()
            } else {
                format!("\nFocus especially on: {args}")
            };
            let prompt = format!(
                "Audit the current interface and terminal UX of this project. Use the ux-reviewer Agent for an isolated review (or inspect directly if the project is small). Evaluate visual hierarchy, spacing, alignment, color and contrast, theme/background behavior, copy, empty/loading/error states, keyboard flow, and interaction polish. Report prioritized, concrete findings with exact files or lines and specific fixes. Do not modify files.{focus}"
            );
            run_one_interactive_turn(agent, &prompt, verbose, color).await;
        }
        "context" => {
            let system_prompt = agent.effective_system_prompt();
            let estimate = estimate_tokens(&system_prompt, &agent.messages);
            let window = agent.runtime.context_window.max(1);
            write_out(&format!(
                "\n  {}\n",
                theme::paint_bold(theme::BRAND_BRIGHT, "Context window", color)
            ));
            write_out(&format!(
                "  {} ~{} tokens of {} · {} messages\n",
                context_bar(estimate, window, color),
                theme::format_number(estimate),
                theme::format_number(window),
                agent.messages.len()
            ));
            write_out(&format!(
                "  {} ~{} tokens ({} chars)\n",
                theme::paint_hex(theme::MUTED, &format!("{:<14}", "system prompt"), color),
                theme::format_number(system_prompt.len() / 4),
                theme::format_number(system_prompt.len())
            ));
            write_out(&format!(
                "  {} {} memory · {} skills · {} commands · {} agents · {} MCP tools\n",
                theme::paint_hex(theme::MUTED, &format!("{:<14}", "loaded"), color),
                agent.runtime.loaded.memory_files.len(),
                agent.runtime.loaded.skills.len(),
                agent.runtime.loaded.commands.len(),
                agent.runtime.loaded.agents.len(),
                agent.runtime.mcp.tool_defs().len()
            ));
            write_out(&format!(
                "  {}\n",
                theme::paint_dim("Auto-compaction runs at 80% of the context window.", color)
            ));
        }
        "cost" => {
            let usage = agent.state.total_usage();
            write_out(&format!(
                "\n  {}\n",
                theme::paint_bold(theme::BRAND_BRIGHT, "Session tokens", color)
            ));
            for (label, value) in [
                ("input", usage.input_tokens),
                ("output", usage.output_tokens),
                ("cache read", usage.cache_read_input_tokens),
                ("cache write", usage.cache_creation_input_tokens),
                ("total", usage.total()),
            ] {
                write_out(&format!(
                    "  {} {}\n",
                    theme::paint_hex(theme::MUTED, &format!("{label:<13}"), color),
                    theme::paint_hex(theme::TEXT, &theme::format_number(value as usize), color)
                ));
            }
            let width = theme::terminal_width().min(110).max(48);
            let price = if let Some(pricing) = agent.runtime.provider.config.pricing.as_ref() {
                if pricing.configured() {
                    format!("estimated ${:.4} from configured provider pricing", usage.cost_usd(pricing))
                } else {
                    "provider pricing is not configured; no cost estimate is invented".to_string()
                }
            } else {
                "provider pricing is not configured; no cost estimate is invented".to_string()
            };
            for (index, part) in theme::wrap_plain(&price, width.saturating_sub(18).max(24)).iter().enumerate() {
                if index == 0 {
                    write_out(&format!(
                        "  {} {}\n",
                        theme::paint_hex(theme::MUTED, &format!("{:<13}", "price"), color),
                        theme::paint_dim(part, color)
                    ));
                } else {
                    write_out(&format!(
                        "  {} {}\n",
                        " ".repeat(13),
                        theme::paint_dim(part, color)
                    ));
                }
            }
        }
        "memory" => {
            if agent.runtime.loaded.memory_files.is_empty() {
                write_out(&format!(
                    "\n  {} {}\n",
                    theme::paint_hex(theme::SUBTLE, "·", color),
                    theme::paint_dim("No MECCHA.md/AGENTS.md/rules memory files are loaded.", color)
                ));
            } else {
                write_out(&format!(
                    "\n  {} {}\n",
                    theme::paint_bold(theme::BRAND_BRIGHT, "Loaded memory files", color),
                    theme::paint_dim(&format!("· {}", agent.runtime.loaded.memory_files.len()), color)
                ));
                for file in &agent.runtime.loaded.memory_files {
                    write_out(&format!(
                        "  {} {}\n",
                        theme::paint_hex(theme::SUBTLE, "·", color),
                        theme::paint_hex(theme::TEXT, file, color)
                    ));
                }
            }
        }
        "skills" => {
            if agent.runtime.loaded.skills.is_empty() {
                write_out(&format!(
                    "\n  {} {}\n",
                    theme::paint_hex(theme::SUBTLE, "·", color),
                    theme::paint_dim("No skills found. Create .meccha/skills/<name>/SKILL.md or run /evolve.", color)
                ));
            } else {
                let width = theme::terminal_width().min(110).max(48);
                for skill in agent.runtime.loaded.skills.values() {
                    write_out(&format!(
                        "  {} {}\n",
                        theme::paint_hex(theme::LAVENDER, "◆", color),
                        theme::paint_bold(theme::LAVENDER, &skill.name, color)
                    ));
                    for part in theme::wrap_plain(&skill.description, width.saturating_sub(6).max(24)) {
                        write_out(&format!("    {}\n", theme::paint_dim(&part, color)));
                    }
                    write_out(&format!(
                        "    {}\n",
                        theme::paint_dim(&format!("{}", skill.path.display()), color)
                    ));
                }
            }
        }
        "agents" => {
            let width = theme::terminal_width().min(110).max(48);
            let desc_width = width.saturating_sub(6).max(24);
            let count = agent.runtime.loaded.agents.len();
            write_out(&format!(
                "\n  {} {}\n",
                theme::paint_bold(theme::BRAND_BRIGHT, "Available subagent types", color),
                theme::paint_dim(&format!("· {count}"), color)
            ));
            for agent_def in agent.runtime.loaded.agents.values() {
                let tag = if agent_def.builtin { "built-in" } else { "custom" };
                write_out(&format!(
                    "  {} {}  {}\n",
                    theme::paint_hex(theme::LAVENDER, "◆", color),
                    theme::paint_bold(theme::LAVENDER, &agent_def.name, color),
                    theme::paint_dim(&format!("[{tag}]"), color)
                ));
                for part in theme::wrap_plain(&agent_def.description, desc_width) {
                    write_out(&format!(
                        "    {}\n",
                        theme::paint_dim(&part, color)
                    ));
                }
            }
            write_out(&format!(
                "\n  {}\n",
                theme::paint_dim("Inspect runs from this session with /subagents; run /workflow for stations.", color)
            ));
        }
        "subagents" | "subagent" => {
            let records = agent.state.subagents.lock().unwrap().clone();
            let query = args.trim();
            if records.is_empty() {
                write_out(&format!(
                    "\n{}",
                    theme::status_note(
                        "No subagents yet · ask Meccha to delegate (\"use an Explore subagent to…\") and they will show up here",
                        color
                    )
                ));
            } else {
                let focus = if query.is_empty() {
                    None
                } else {
                    match pick_subagent(&records, query) {
                        Some(found) => records.iter().position(|r| r.id == found.id),
                        None => {
                            write_out(&theme::status_err(
                                &format!("No subagent matches '{query}' · /subagents lists them"),
                                color,
                            ));
                            return Ok(false);
                        }
                    }
                };
                let cwd = agent.runtime.cwd.clone();
                if !crate::viewer::open_subagents(records.clone(), focus, &cwd, color) {
                    match focus {
                        Some(index) => print_subagent_detail(&records[index], &records, &cwd, color),
                        None => print_subagent_list(&records, color),
                    }
                }
            }
        }
        "transcript" => {
            let records = agent.state.subagents.lock().unwrap().clone();
            let cwd = agent.runtime.cwd.clone();
            if agent.messages.is_empty() {
                write_out(&format!(
                    "\n{}",
                    theme::status_note("Nothing to show yet · the transcript fills in as you chat", color)
                ));
            } else if !crate::viewer::open_transcript(&agent.messages, records.clone(), &cwd, color) {
                let width = theme::content_width();
                write_out("\n");
                for line in crate::viewer::transcript_lines(&agent.messages, &records, &cwd, width, color) {
                    write_out(&format!("{line}\n"));
                }
            }
        }
        "mcp" => {
            let statuses = agent.runtime.mcp.statuses();
            if statuses.is_empty() {
                write_out(&format!(
                    "\n  {} {}\n",
                    theme::paint_hex(theme::SUBTLE, "·", color),
                    theme::paint_dim("No MCP servers connected. Configure servers in .meccha/mcp.json or .meccha/settings.json.", color)
                ));
            } else {
                for status in statuses {
                    write_out(&format!(
                        "  {} [{}] — {} tools{}\n",
                        status.name,
                        status.status,
                        status.tools,
                        status.error.map(|e| format!(" — {e}")).unwrap_or_default()
                    ));
                }
            }
        }
        "hooks" => {
            if agent.runtime.hooks.hooks.is_empty() {
                write_out(&format!(
                    "\n  {} {}\n",
                    theme::paint_hex(theme::SUBTLE, "·", color),
                    theme::paint_dim("No hooks configured. Add hooks under .meccha/settings.json.", color)
                ));
            } else {
                let mut events: Vec<&String> = agent.runtime.hooks.hooks.keys().collect();
                events.sort();
                for event in events {
                    let count = agent.runtime.hooks.hooks[event].len();
                    write_out(&format!("  {event}: {count} matcher(s)\n"));
                }
            }
        }
        "todos" | "todo" => {
            let todos = agent.state.todos.lock().unwrap().clone();
            if todos.is_empty() {
                write_out(&format!(
                    "\n  {} {}\n",
                    theme::paint_hex(theme::SUBTLE, "·", color),
                    theme::paint_dim("No todos. The task list appears when Meccha plans multi-step work.", color)
                ));
            } else {
                write_out(&format!(
                    "\n  {}\n",
                    theme::paint_bold(theme::BRAND_BRIGHT, "Task checklist", color)
                ));
                for todo in todos {
                    let status = todo.get("status").and_then(|v| v.as_str()).unwrap_or("pending");
                    let (mark, col) = match status {
                        "completed" => ("☒", theme::SUCCESS),
                        "in_progress" => ("◐", theme::AMBER),
                        _ => ("☐", theme::MUTED),
                    };
                    write_out(&format!(
                        "  {} {}\n",
                        theme::paint_hex(col, mark, color),
                        theme::paint_hex(if status == "completed" { theme::INACTIVE } else { theme::TEXT }, todo.get("content").and_then(|v| v.as_str()).unwrap_or(""), color)
                    ));
                }
            }
        }
        "tasks" => {
            let background = list_background_tasks(&agent.state);
            let tasks = agent.state.tasks.lock().unwrap().clone();
            let no_background = background.trim() == "No background tasks.";
            if no_background && tasks.is_empty() {
                write_out(&format!(
                    "\n  {} {}\n",
                    theme::paint_hex(theme::SUBTLE, "·", color),
                    theme::paint_dim("No background processes or managed tasks.", color)
                ));
            } else {
                write_out(&format!(
                    "\n  {}\n",
                    theme::paint_bold(theme::BRAND_BRIGHT, "Tasks & processes", color)
                ));
                if !no_background {
                    for line in background.lines() {
                        let trimmed = line.trim();
                        if trimmed.is_empty() || trimmed == "Background tasks:" {
                            continue;
                        }
                        write_out(&format!(
                            "  {} {}\n",
                            theme::paint_hex(theme::AMBER, "▸", color),
                            theme::paint_dim(trimmed.trim_start_matches("- "), color)
                        ));
                    }
                }
                for task in tasks {
                    let status = task.get("status").and_then(|v| v.as_str()).unwrap_or("pending");
                    let (mark, col) = match status {
                        "completed" => ("☒", theme::SUCCESS),
                        "in_progress" | "running" => ("◐", theme::AMBER),
                        "stopped" => ("✗", theme::ERROR),
                        _ => ("☐", theme::MUTED),
                    };
                    write_out(&format!(
                        "  {} {} {}\n",
                        theme::paint_hex(col, mark, color),
                        theme::paint_hex(theme::AMBER, task.get("id").and_then(|v| v.as_str()).unwrap_or("?"), color),
                        theme::paint_hex(theme::TEXT, task.get("subject").and_then(|v| v.as_str()).unwrap_or(""), color)
                    ));
                }
            }
        }
        "undo" => {
            let ctx = agent.tool_context();
            match undo_last_checkpoint(&ctx) {
                Ok(message) => write_out(&format!("{message}\n")),
                Err(err) => write_out(&format!("Undo failed: {err:#}\n")),
            }
        }
        "rewind" => {
            let ctx = agent.tool_context();
            let count = if args.trim().is_empty() {
                1
            } else {
                match args.trim().parse::<usize>() {
                    Ok(value) if value >= 1 => value,
                    _ => {
                        write_out("Usage: /rewind [positive number of checkpoints]\n");
                        return Ok(false);
                    }
                }
            };
            match rewind_checkpoints(&ctx, count) {
                Ok(message) => write_out(&format!("{message}\n")),
                Err(err) => write_out(&format!("Rewind failed: {err:#}\n")),
            }
        }
        "checkpoints" => {
            let ctx = agent.tool_context();
            write_out(&format!("{}\n", list_checkpoints(&ctx)));
        }
        "rename" => {
            let name = args.trim();
            if name.is_empty() {
                let current = agent
                    .session_meta()
                    .and_then(|meta| meta.title.clone())
                    .unwrap_or_else(|| "(untitled)".to_string());
                write_out(&format!("Current session name: {current}\nUsage: /rename <name>\n"));
            } else if let Some(session) = agent.session.as_mut() {
                session.set_title(name)?;
                write_out(&format!("Renamed session to: {name}\n"));
            } else {
                write_out("Session persistence is disabled (--no-persist); cannot rename.\n");
            }
        }
        "sessions" => print_sessions(&agent.runtime.cwd, color),
        "resume" => {
            let loaded = if args.is_empty() {
                SessionStore::latest(&agent.runtime.cwd)?
            } else {
                Some(SessionStore::open(&agent.runtime.cwd, args.trim())?)
            };
            match loaded {
                Some((store, messages)) => {
                    let id = store.id().to_string();
                    let count = messages.len();
                    agent.load_session(store, messages);
                    agent.permissions.set_mode(agent.runtime.initial_permission_mode);
                    write_out(&format!(
                        "Resumed session {} ({count} messages).\n",
                        paint("36", &id, color)
                    ));
                }
                None => write_out("No saved session found for this directory.\n"),
            }
        }
        "export" => {
            let meta = agent.session_meta().cloned();
            let markdown = export_markdown(&agent.messages, meta.as_ref());
            let path = if args.is_empty() {
                agent.runtime.cwd.join(format!("meccha-session-{}.md", &agent.session_id.chars().take(8).collect::<String>()))
            } else {
                crate::config::resolve_user_path(args, &agent.runtime.cwd)
            };
            std::fs::write(&path, markdown)?;
            write_out(&format!("Exported session to {}.\n", path.display()));
        }
        "learn" => {
            if args.trim().is_empty() {
                write_out("Usage: /learn <durable lesson>\n");
            } else {
                evolve::record_lesson(&agent.runtime.cwd, args)?;
                agent
                    .system_prompt
                    .push_str(&format!("\n- Learned lesson: {}\n", args.trim()));
                write_out("Saved lesson to .meccha/lessons.jsonl. It is active now and in future sessions.\n");
            }
        }
        "evolve" => {
            if agent.messages.len() < 2 {
                write_out("Not enough conversation to learn from yet. Complete a task first.\n");
            } else {
                write_out("Deriving a reusable skill from this session…\n");
                let name = if args.trim().is_empty() { None } else { Some(args.trim()) };
                match evolve::propose_skill(&agent.runtime, &agent.messages, name).await {
                    Ok((skill_name, markdown)) => match evolve::save_skill(&agent.runtime.cwd, &skill_name, &markdown) {
                        Ok(path) => write_out(&format!(
                            "Saved skill {} to {}. It will be loaded next session.\n",
                            paint("36", &skill_name, color),
                            path.display()
                        )),
                        Err(err) => write_out(&format!("Could not save skill: {err:#}\n")),
                    },
                    Err(err) => write_out(&format!("Could not generate skill: {err:#}\n")),
                }
            }
        }
        other => {
            if let Some(command) = agent.runtime.loaded.commands.get(other).cloned() {
                let prompt = expand_command_body(&command.body, args);
                run_one_interactive_turn_with(
                    agent,
                    &prompt,
                    command.allowed_tools.clone(),
                    command.model.clone(),
                    verbose,
                    color,
                )
                .await;
            } else if let Some(skill) = agent.runtime.loaded.skills.get(other).cloned() {
                if !skill.user_invocable {
                    write_out(&format!(
                        "Skill '{}' is not user-invocable. Ask the model to load it with the Skill tool instead.\n",
                        skill.name
                    ));
                } else {
                    let prompt = skill_invocation_prompt(&skill, args);
                    run_one_interactive_turn_with(
                        agent,
                        &prompt,
                        skill.allowed_tools.clone(),
                        skill.model.clone(),
                        verbose,
                        color,
                    )
                    .await;
                }
            } else {
                let entries = all_slash_entries(agent);
                write_out(&format!(
                    "  {} {}\n",
                    theme::paint_hex(theme::ERROR, "✗", color),
                    theme::paint_hex(theme::ERROR, &format!("Unknown command '/{other}'."), color)
                ));
                if let Some(guess) = suggest_command(other, &entries) {
                    write_out(&format!(
                        "  {} Did you mean {}?\n",
                        theme::paint_dim("·", color),
                        theme::paint_bold(theme::BRAND_BRIGHT, &guess, color)
                    ));
                }
                write_out(&format!(
                    "  {}\n",
                    theme::paint_dim("Type / for the command palette, or press Tab to complete.", color)
                ));
            }
        }
    }
    Ok(false)
}

