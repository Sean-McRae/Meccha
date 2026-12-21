//! Slash-command dispatch.
//!
//! Output follows one grammar (see `views.rs`): a bold heading, aligned
//! key/value rows or two-column lists, and a muted note. Confirmations use
//! `✓`, failures `✗`, and empty states a single muted line.

use super::*;

/// Print a multi-line message from a tool helper: the first line as a
/// confirmation (or a muted note for "nothing to do"), `- item` lines below.
fn out_tool_message(message: &str, cwd: &Path, color: bool) {
    let mut lines = message.lines();
    let first = lines.next().unwrap_or("").trim().trim_end_matches('.');
    if first.starts_with("No ") {
        out_note(first, color);
    } else {
        out_ok(first.trim_end_matches(':'), color);
    }
    for line in lines {
        let item = line.trim().trim_start_matches("- ");
        if item.is_empty() {
            continue;
        }
        let item = item
            .split_whitespace()
            .map(|word| {
                if word.starts_with('/') {
                    theme::display_path(word, cwd)
                } else {
                    word.to_string()
                }
            })
            .collect::<Vec<_>>()
            .join(" ");
        write_out(&format!(
            "    {} {}\n",
            theme::paint_hex(theme::MUTED, theme::glyph::DOT, color),
            theme::truncate_visible(&item, out_width().saturating_sub(6))
        ));
    }
}

fn mode_name(mode: PermissionMode) -> &'static str {
    match mode {
        PermissionMode::Default => "default",
        PermissionMode::AcceptEdits => "accept edits",
        PermissionMode::Plan => "plan",
        PermissionMode::BypassPermissions => "bypass permissions",
        PermissionMode::DontAsk => "don't ask",
    }
}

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
    // Commands that print directly get a blank line under the user echo;
    // commands that run a model turn leave spacing to the renderer.
    let runs_turn = match cmd.as_str() {
        "review" | "init" | "verify" | "ship" | "ux" => true,
        "plan" | "research" | "spec" => !args.is_empty(),
        "exit" | "quit" | "q" | "clear" | "new" | "reset" | "transcript" => true,
        other => {
            agent.runtime.loaded.commands.contains_key(other)
                || agent.runtime.loaded.skills.contains_key(other)
        }
    };
    if !runs_turn {
        write_out("\n");
    }
    match cmd.as_str() {
        "exit" | "quit" | "q" => return Ok(true),
        "" | "help" | "h" | "?" | "commands" | "shortcuts" => print_command_palette(agent, color),
        "clear" | "new" | "reset" => {
            let mode = agent.permissions.current_mode().to_string();
            let old_id = agent.session_id.clone();
            let end = agent
                .runtime
                .hooks
                .run("SessionEnd", &old_id, &mode, &json!({"reason": "clear"}), None)
                .await;
            agent.start_fresh_session()?;
            let start = agent
                .runtime
                .hooks
                .run("SessionStart", &agent.session_id, &mode, &json!({"source": "clear"}), None)
                .await;
            if !start.additional_context.is_empty() {
                agent.system_prompt.push_str(&format!(
                    "\n\n# Session context (from SessionStart hook)\n{}",
                    start.additional_context.join("\n\n")
                ));
            }
            if color && theme::active_background().is_some() {
                theme::clear_screen(color);
            } else if std::io::stdout().is_terminal() {
                write_out("\x1b[2J\x1b[3J\x1b[H");
            }
            print_banner_compact(agent, color);
            for message in end.system_messages.iter().chain(start.system_messages.iter()) {
                out_note(message, color);
            }
            if verbose {
                for warning in end.warnings.iter().chain(start.warnings.iter()) {
                    write_out(&theme::status_warn(&format!("Hook: {warning}"), color));
                }
            }
        }
        "status" => {
            let estimate = estimate_tokens(&agent.effective_system_prompt(), &agent.messages);
            let window = agent.runtime.context_window.max(1);
            let pct = (estimate as f64 / window as f64 * 100.0).round() as usize;
            let mode = agent.permissions.current_mode();
            let sub_count = agent.state.subagents.lock().unwrap().len();
            let host = agent
                .runtime
                .provider
                .config
                .base_url
                .trim_start_matches("http://")
                .trim_start_matches("https://")
                .trim_end_matches('/')
                .to_string();
            let session = match agent.session_meta().and_then(|m| m.title.clone()) {
                Some(title) => format!("{title} · {}", agent.session_id.chars().take(8).collect::<String>()),
                None => agent.session_id.chars().take(8).collect(),
            };
            out_heading("Status", color);
            let mut rows: Vec<(&str, String)> = vec![
                ("model", agent.model.clone()),
                ("provider", format!("{} · {host}", agent.runtime.provider.config.protocol)),
                (
                    "permissions",
                    match mode_indicator(mode, true) {
                        Some((_, hex)) => theme::paint_hex(hex, mode_name(mode), color),
                        None => mode_name(mode).to_string(),
                    },
                ),
                (
                    "context",
                    format!(
                        "{pct}% · {} of {} tokens · {} messages",
                        theme::format_tokens(estimate),
                        theme::format_tokens(window),
                        agent.messages.len()
                    ),
                ),
                ("directory", theme::short_path(&agent.runtime.cwd)),
                ("session", session),
            ];
            if let Some(mission) = agent.state.mission.lock().unwrap().clone() {
                rows.push(("mission", format!("{} · {}", mission.status, mission.goal.trim())));
            }
            if sub_count > 0 {
                rows.push(("subagents", format!("{sub_count} · /subagents to browse")));
            }
            if theme::active_theme_name() != "default" {
                rows.push(("theme", theme::theme_display()));
            }
            out_kv(&rows, color);
        }
        "model" => {
            if args.is_empty() {
                match agent.runtime.provider.list_models().await {
                    Ok(list) if !list.models.is_empty() => {
                        out_heading("Models", color);
                        let rows: Vec<(String, String, String)> = list
                            .models
                            .iter()
                            .map(|model| {
                                let active = model.id == agent.model;
                                let marker = if active {
                                    theme::paint_hex(theme::BRAND, theme::glyph::BULLET, color)
                                } else {
                                    String::new()
                                };
                                let name = if active {
                                    theme::paint_bold(theme::TEXT, &model.id, color)
                                } else {
                                    theme::paint_hex(theme::TEXT, &model.id, color)
                                };
                                let details = match (model.context_window, model.max_output) {
                                    (Some(c), Some(m)) => format!(
                                        "{} context · {} output",
                                        theme::format_tokens(c as usize),
                                        theme::format_tokens(m as usize)
                                    ),
                                    (Some(c), None) => format!("{} context", theme::format_tokens(c as usize)),
                                    _ => String::new(),
                                };
                                (marker, name, details)
                            })
                            .collect();
                        out_list(&rows, color);
                        write_out("\n");
                        out_note("/model <id> to switch", color);
                    }
                    Ok(_) => out_note(&format!("Using {} · the provider lists no models", agent.model), color),
                    Err(err) => {
                        out_err(&format!("Could not list models: {}", shorten(&format!("{err:#}"), 120)), color);
                    }
                }
            } else {
                agent.model = args.trim().to_string();
                if let Some(session) = &mut agent.session {
                    session.meta.model = agent.model.clone();
                }
                out_ok(&format!("Switched to {}", agent.model), color);
            }
        }
        "provider" => {
            let summary = agent.runtime.provider.config.public_summary();
            out_heading("Provider", color);
            let mut rows: Vec<(&str, String)> = Vec::new();
            for (label, key) in [
                ("protocol", "protocol"),
                ("endpoint", "endpoint"),
                ("model", "model"),
                ("small model", "small_model"),
                ("max tokens", "max_tokens"),
                ("context", "context_window"),
                ("auth", "auth"),
            ] {
                let value = match summary.get(key) {
                    Some(serde_json::Value::String(s)) if !s.is_empty() => s.clone(),
                    Some(serde_json::Value::Number(n)) => n
                        .as_u64()
                        .map(|v| theme::format_number(v as usize))
                        .unwrap_or_else(|| n.to_string()),
                    Some(serde_json::Value::Bool(b)) => b.to_string(),
                    _ => continue,
                };
                rows.push((label, value));
            }
            out_kv(&rows, color);
            write_out("\n");
            out_note(&format!("From {} · secrets are never shown", agent.runtime.provider_source), color);
        }
        "permissions" | "permission" | "perms" => {
            if args.is_empty() {
                let current = agent.permissions.current_mode();
                out_heading("Permission mode", color);
                let modes = [
                    (PermissionMode::Default, "Ask before edits and mutating commands"),
                    (PermissionMode::AcceptEdits, "Auto-approve edits in the workspace; shell still asks"),
                    (PermissionMode::Plan, "Read and plan only; edits are blocked"),
                    (PermissionMode::BypassPermissions, "Allow everything except deny rules and dangerous commands"),
                    (PermissionMode::DontAsk, "Never ask; unapproved actions are denied"),
                ];
                let rows: Vec<(String, String, String)> = modes
                    .iter()
                    .map(|(mode, desc)| {
                        let active = *mode == current;
                        let marker = if active {
                            theme::paint_hex(theme::BRAND, theme::glyph::BULLET, color)
                        } else {
                            String::new()
                        };
                        let name = if active {
                            theme::paint_bold(theme::TEXT, &mode.to_string(), color)
                        } else {
                            theme::paint_hex(theme::TEXT, &mode.to_string(), color)
                        };
                        (marker, name, desc.to_string())
                    })
                    .collect();
                out_list(&rows, color);
                write_out("\n");
                out_note("shift+tab cycles modes · /permissions <mode> sets one", color);
            } else {
                let mode: PermissionMode = args.parse()?;
                agent.permissions.set_mode(mode);
                out_ok(&format!("Permission mode set to {}", mode_name(mode)), color);
            }
        }
        "plan" => {
            if args.is_empty() {
                agent.permissions.set_mode(PermissionMode::Plan);
                out_ok("Plan mode on · edits are blocked until you approve a plan", color);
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
                out_usage("/research <question>", color);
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
                out_usage("/spec <task>", color);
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
            match trimmed.to_ascii_lowercase().as_str() {
                "" | "status" | "show" => print_mission(agent, color),
                "clear" | "off" | "reset" | "stop" => {
                    if agent.state.mission.lock().unwrap().is_none() {
                        out_note("No active mission", color);
                    } else {
                        agent.clear_mission()?;
                        out_ok("Mission cleared · todos and tasks remain", color);
                    }
                }
                "help" => {
                    out_usage("/goal <goal> · /goal status · /goal clear", color);
                }
                _ => {
                    agent.set_mission_goal(trimmed)?;
                    out_ok("Mission set · Meccha keeps working until its criteria pass an audit", color);
                }
            }
        }
        "compact" => match agent.compact_now(&None).await {
            Ok(message) => {
                let message = message.trim().trim_end_matches('.');
                if message.contains("too short") {
                    out_note(message, color);
                } else {
                    out_ok(message, color);
                }
            }
            Err(err) => out_err(&format!("Compaction failed: {err:#}"), color),
        },
        "theme" | "appearance" | "background" | "bg" => {
            let trimmed = args.trim();
            if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("list") {
                print_theme_palette(color);
            } else {
                let lower = trimmed.to_ascii_lowercase();
                let hex_arg = trimmed
                    .strip_prefix("bg ")
                    .map(str::trim)
                    .or_else(|| {
                        (trimmed.starts_with('#')
                            || (trimmed.len() == 6 && trimmed.chars().all(|c| c.is_ascii_hexdigit())))
                        .then_some(trimmed)
                    });
                let (name, background): (String, Option<String>) =
                    if matches!(lower.as_str(), "off" | "default" | "meccha" | "none") {
                        ("default".to_string(), None)
                    } else if let Some(raw) = hex_arg {
                        match theme::normalize_hex(raw) {
                            Some(hex) => ("custom".to_string(), Some(hex)),
                            None => {
                                out_err("Use a 6-digit hex color, e.g. /theme bg #102a3a", color);
                                return Ok(false);
                            }
                        }
                    } else if let Some(resolved) = theme::resolve_theme(trimmed) {
                        match resolved {
                            Some(hex) => (lower, Some(hex.to_string())),
                            None => ("default".to_string(), None),
                        }
                    } else {
                        out_err(&format!("Unknown theme {trimmed} · /theme lists themes"), color);
                        return Ok(false);
                    };
                let had_background = theme::active_background().is_some();
                let mut app = load_app_config().unwrap_or_default();
                app.theme = if name == "default" { None } else { Some(name.clone()) };
                app.background = background.clone();
                save_app_config(&app)?;
                theme::set_theme(&name, background.as_deref());
                if color && (had_background || background.is_some()) {
                    theme::clear_screen(color);
                    print_banner_compact(agent, color);
                }
                out_ok(&format!("Theme set to {}", theme::theme_display()), color);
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
            let pct = (estimate as f64 / window as f64 * 100.0).round() as usize;
            out_heading("Context", color);
            let loaded = &agent.runtime.loaded;
            let mut parts: Vec<String> = Vec::new();
            for (count, label) in [
                (loaded.memory_files.len(), "memory file"),
                (loaded.skills.len(), "skill"),
                (loaded.commands.len(), "command"),
                (loaded.agents.len(), "agent"),
                (agent.runtime.mcp.tool_defs().len(), "MCP tool"),
            ] {
                if count > 0 {
                    parts.push(format!("{count} {label}{}", if count == 1 { "" } else { "s" }));
                }
            }
            out_kv(
                &[
                    (
                        "used",
                        format!(
                            "{}  {pct}% · {} of {} tokens",
                            context_bar(estimate, window, color),
                            theme::format_tokens(estimate),
                            theme::format_tokens(window)
                        ),
                    ),
                    ("messages", agent.messages.len().to_string()),
                    ("system", format!("{} tokens", theme::format_tokens(system_prompt.len() / 4))),
                    ("loaded", if parts.is_empty() { "nothing extra".to_string() } else { parts.join(" · ") }),
                ],
                color,
            );
            write_out("\n");
            out_note("Auto-compacts at 80% · /compact to do it now", color);
        }
        "cost" | "usage" => {
            let usage = agent.state.total_usage();
            out_heading("Usage", color);
            let mut rows: Vec<(&str, String)> = vec![
                ("input", theme::format_number(usage.input_tokens as usize)),
                ("output", theme::format_number(usage.output_tokens as usize)),
            ];
            if usage.cache_read_input_tokens > 0 {
                rows.push(("cache read", theme::format_number(usage.cache_read_input_tokens as usize)));
            }
            if usage.cache_creation_input_tokens > 0 {
                rows.push(("cache write", theme::format_number(usage.cache_creation_input_tokens as usize)));
            }
            rows.push(("total", theme::format_number(usage.total() as usize)));
            let pricing = agent.runtime.provider.config.pricing.as_ref().filter(|p| p.configured());
            if let Some(pricing) = pricing {
                rows.push(("cost", format!("${:.4}", usage.cost_usd(pricing))));
            }
            out_kv(&rows, color);
            if pricing.is_none() {
                write_out("\n");
                out_note("No cost shown · provider pricing is not configured", color);
            }
        }
        "memory" => {
            if agent.runtime.loaded.memory_files.is_empty() {
                out_note("No memory files loaded · /init creates MECCHA.md", color);
            } else {
                out_heading("Memory", color);
                for file in &agent.runtime.loaded.memory_files {
                    write_out(&format!(
                        "    {}\n",
                        theme::display_path(file, &agent.runtime.cwd)
                    ));
                }
            }
        }
        "skills" => {
            if agent.runtime.loaded.skills.is_empty() {
                out_note("No skills · add .meccha/skills/<name>/SKILL.md or run /evolve", color);
            } else {
                out_heading("Skills", color);
                let mut skills: Vec<_> = agent.runtime.loaded.skills.values().collect();
                skills.sort_by(|a, b| a.name.cmp(&b.name));
                let rows: Vec<(String, String, String)> = skills
                    .iter()
                    .map(|s| (String::new(), theme::paint_hex(theme::TEXT, &s.name, color), s.description.clone()))
                    .collect();
                out_list(&rows, color);
            }
        }
        "agents" => {
            out_heading("Subagent types", color);
            let mut defs: Vec<_> = agent.runtime.loaded.agents.values().collect();
            defs.sort_by(|a, b| b.builtin.cmp(&a.builtin).then(a.name.cmp(&b.name)));
            let rows: Vec<(String, String, String)> = defs
                .iter()
                .map(|d| {
                    let name = if d.builtin {
                        theme::paint_hex(theme::TEXT, &d.name, color)
                    } else {
                        format!(
                            "{} {}",
                            theme::paint_hex(theme::TEXT, &d.name, color),
                            theme::paint_hex(theme::MUTED, "(custom)", color)
                        )
                    };
                    (String::new(), name, d.description.lines().next().unwrap_or("").to_string())
                })
                .collect();
            out_list(&rows, color);
            write_out("\n");
            out_note("/subagents browses the ones spawned in this session", color);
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
            let log = agent.session.as_ref().map(|s| s.path.as_path());
            let cwd = agent.runtime.cwd.clone();
            if agent.messages.is_empty() {
                write_out(&format!(
                    "\n{}",
                    theme::status_note("Nothing to show yet · the transcript fills in as you chat", color)
                ));
            } else if !crate::viewer::open_transcript(&agent.messages, log, records.clone(), &cwd, color) {
                let width = theme::content_width();
                write_out("\n");
                for line in crate::viewer::transcript_lines(&agent.messages, log, &records, &cwd, width, color) {
                    write_out(&format!("{line}\n"));
                }
            }
        }
        "mcp" => {
            let statuses = agent.runtime.mcp.statuses();
            if statuses.is_empty() {
                out_note("No MCP servers · configure them in .meccha/mcp.json", color);
            } else {
                out_heading("MCP servers", color);
                let rows: Vec<(String, String, String)> = statuses
                    .into_iter()
                    .map(|status| {
                        let ok = status.error.is_none();
                        let marker = theme::paint_hex(
                            if ok { theme::SUCCESS } else { theme::ERROR },
                            theme::glyph::BULLET,
                            color,
                        );
                        let desc = match status.error {
                            Some(err) => format!("{} · {err}", status.status),
                            None => format!(
                                "{} · {} tool{}",
                                status.status,
                                status.tools,
                                if status.tools == 1 { "" } else { "s" }
                            ),
                        };
                        (marker, theme::paint_hex(theme::TEXT, &status.name, color), desc)
                    })
                    .collect();
                out_list(&rows, color);
            }
        }
        "hooks" => {
            if agent.runtime.hooks.hooks.is_empty() {
                out_note("No hooks · add them under hooks in .meccha/settings.json", color);
            } else {
                out_heading("Hooks", color);
                let mut events: Vec<&String> = agent.runtime.hooks.hooks.keys().collect();
                events.sort();
                let rows: Vec<(&str, String)> = events
                    .iter()
                    .map(|event| {
                        let count = agent.runtime.hooks.hooks[*event].len();
                        (event.as_str(), format!("{count} matcher{}", if count == 1 { "" } else { "s" }))
                    })
                    .collect();
                out_kv(&rows, color);
            }
        }
        "todos" | "todo" => {
            let todos = agent.state.todos.lock().unwrap().clone();
            if todos.is_empty() {
                out_note("No todos · Meccha keeps a list when it plans multi-step work", color);
            } else {
                out_heading("Todos", color);
                let width = out_width().saturating_sub(8);
                for todo in todos {
                    let status = todo.get("status").and_then(|v| v.as_str()).unwrap_or("pending");
                    let text = todo.get("content").and_then(|v| v.as_str()).unwrap_or("");
                    let text = theme::truncate_visible(text, width);
                    let row = match status {
                        "completed" => format!(
                            "{} {}",
                            theme::paint_hex(theme::SUCCESS, theme::glyph::TODO_DONE, color),
                            theme::style_hex(Some(theme::MUTED), None, "9", &text, color)
                        ),
                        "in_progress" => format!(
                            "{} {}",
                            theme::paint_hex(theme::BRAND, theme::glyph::TODO_ACTIVE, color),
                            theme::paint_bold(theme::TEXT, &text, color)
                        ),
                        _ => format!(
                            "{} {}",
                            theme::paint_hex(theme::MUTED, theme::glyph::TODO_OPEN, color),
                            text
                        ),
                    };
                    write_out(&format!("    {row}\n"));
                }
            }
        }
        "tasks" => {
            let background = list_background_tasks(&agent.state);
            let tasks = agent.state.tasks.lock().unwrap().clone();
            let processes: Vec<String> = background
                .lines()
                .map(|l| l.trim().trim_start_matches("- ").to_string())
                .filter(|l| !l.is_empty() && l != "Background tasks:" && l != "No background tasks.")
                .collect();
            if processes.is_empty() && tasks.is_empty() {
                out_note("No background processes or tasks", color);
            } else {
                out_heading("Tasks", color);
                let width = out_width().saturating_sub(8);
                for process in &processes {
                    write_out(&format!(
                        "    {} {}\n",
                        theme::paint_hex(theme::WARNING, theme::glyph::BULLET, color),
                        theme::truncate_visible(process, width)
                    ));
                }
                for task in tasks {
                    let status = task.get("status").and_then(|v| v.as_str()).unwrap_or("pending");
                    let (mark, hex) = match status {
                        "completed" => (theme::glyph::TODO_DONE, theme::SUCCESS),
                        "in_progress" | "running" => (theme::glyph::TODO_ACTIVE, theme::BRAND),
                        "stopped" => (theme::glyph::CROSS, theme::ERROR),
                        _ => (theme::glyph::TODO_OPEN, theme::MUTED),
                    };
                    let subject = task.get("subject").and_then(|v| v.as_str()).unwrap_or("");
                    let id = task.get("id").and_then(|v| v.as_str()).unwrap_or("?");
                    write_out(&format!(
                        "    {} {} {}\n",
                        theme::paint_hex(hex, mark, color),
                        theme::truncate_visible(subject, width.saturating_sub(id.len() + 3)),
                        theme::paint_hex(theme::MUTED, &format!("#{id}"), color)
                    ));
                }
            }
        }
        "undo" => {
            let ctx = agent.tool_context();
            match undo_last_checkpoint(&ctx) {
                Ok(message) => out_tool_message(&message, &agent.runtime.cwd, color),
                Err(err) => out_err(&format!("Undo failed: {err:#}"), color),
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
                        out_usage("/rewind [n]  (n ≥ 1)", color);
                        return Ok(false);
                    }
                }
            };
            match rewind_checkpoints(&ctx, count) {
                Ok(message) => out_tool_message(&message, &agent.runtime.cwd, color),
                Err(err) => out_err(&format!("Rewind failed: {err:#}"), color),
            }
        }
        "checkpoints" => {
            let ctx = agent.tool_context();
            let listing = list_checkpoints(&ctx);
            let mut lines = listing.lines();
            let first = lines.next().unwrap_or("");
            if first.starts_with("No ") {
                out_note(first.trim_end_matches('.'), color);
            } else {
                out_heading("Checkpoints", color);
                let width = out_width().saturating_sub(6);
                for line in lines {
                    let item = line.trim().trim_start_matches("- ");
                    let item = item
                        .split_whitespace()
                        .map(|w| if w.starts_with('/') { theme::display_path(w, &agent.runtime.cwd) } else { w.to_string() })
                        .collect::<Vec<_>>()
                        .join(" ");
                    write_out(&format!("    {}\n", theme::truncate_visible(&item, width)));
                }
                write_out("\n");
                out_note("/undo restores the latest · /rewind <n> restores several", color);
            }
        }
        "rename" => {
            let name = args.trim();
            if name.is_empty() {
                let current = agent
                    .session_meta()
                    .and_then(|meta| meta.title.clone())
                    .unwrap_or_else(|| "untitled".to_string());
                out_note(&format!("Session name: {current} · /rename <name> to change it"), color);
            } else if let Some(session) = agent.session.as_mut() {
                session.set_title(name)?;
                out_ok(&format!("Renamed session to {name}"), color);
            } else {
                out_err("Sessions are not saved (--no-persist), so there is nothing to rename", color);
            }
        }
        "sessions" => print_sessions(&agent.runtime.cwd, &agent.session_id, color),
        "resume" => {
            let loaded = if args.is_empty() {
                SessionStore::latest(&agent.runtime.cwd)?
            } else {
                Some(SessionStore::open(&agent.runtime.cwd, args.trim())?)
            };
            match loaded {
                Some((store, messages)) => {
                    let id: String = store.id().chars().take(8).collect();
                    let count = messages.len();
                    agent.load_session(store, messages);
                    agent.permissions.set_mode(agent.runtime.initial_permission_mode);
                    let title = agent.session_meta().and_then(|m| m.title.clone());
                    out_ok(
                        &format!(
                            "Resumed {} · {count} message{}",
                            title.unwrap_or(id),
                            if count == 1 { "" } else { "s" }
                        ),
                        color,
                    );
                }
                None => out_note("No saved session in this directory", color),
            }
        }
        "export" => {
            let meta = agent.session_meta().cloned();
            let markdown = export_markdown(&agent.messages, meta.as_ref());
            let path = if args.is_empty() {
                agent.runtime.cwd.join(format!(
                    "meccha-session-{}.md",
                    &agent.session_id.chars().take(8).collect::<String>()
                ))
            } else {
                crate::config::resolve_user_path(args, &agent.runtime.cwd)
            };
            std::fs::write(&path, markdown)?;
            out_ok(&format!("Exported to {}", nice_path(&path, &agent.runtime.cwd)), color);
        }
        "learn" => {
            if args.trim().is_empty() {
                out_usage("/learn <lesson>", color);
            } else {
                evolve::record_lesson(&agent.runtime.cwd, args)?;
                agent
                    .system_prompt
                    .push_str(&format!("\n- Learned lesson: {}\n", args.trim()));
                out_ok("Remembered · saved to .meccha/lessons.jsonl", color);
            }
        }
        "evolve" => {
            if agent.messages.len() < 2 {
                out_note("Nothing to learn from yet · finish a task first", color);
            } else {
                out_note("Deriving a reusable skill from this session…", color);
                let name = if args.trim().is_empty() { None } else { Some(args.trim()) };
                match evolve::propose_skill(&agent.runtime, &agent.messages, name).await {
                    Ok((skill_name, markdown)) => {
                        match evolve::save_skill(&agent.runtime.cwd, &skill_name, &markdown) {
                            Ok(path) => out_ok(
                                &format!(
                                    "Saved skill {skill_name} to {} · loads next session",
                                    nice_path(&path, &agent.runtime.cwd)
                                ),
                                color,
                            ),
                            Err(err) => out_err(&format!("Could not save skill: {err:#}"), color),
                        }
                    }
                    Err(err) => out_err(&format!("Could not generate skill: {err:#}"), color),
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
                    out_note(
                        &format!("Skill {} is model-only · ask Meccha to use it", skill.name),
                        color,
                    );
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
            } else if other == "transcript" {
                out_note("The transcript viewer is not available in this build", color);
            } else {
                let entries = all_slash_entries(agent);
                out_err(&format!("Unknown command /{other}"), color);
                match suggest_command(other, &entries) {
                    Some(guess) => out_note(&format!("Did you mean {guess}?"), color),
                    None => out_note("/help lists commands", color),
                }
            }
        }
    }
    Ok(false)
}
