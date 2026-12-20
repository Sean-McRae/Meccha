//! Interactive terminal session: line editing, streaming output, permission and
//! question prompts, and slash commands.

use crate::agent::{estimate_tokens, Agent, AgentEvent};
use crate::config::{PermissionMode, VERSION};
use crate::evolve;
use crate::permissions::permission_target;
use crate::render::{render_events, OutputFormat, RenderOptions};
use crate::sessions::{export_markdown, list_sessions, SessionStore};
use crate::tools::{list_background_tasks, undo_last_checkpoint};
use crate::ui::{PermissionChoice, Prompter};
use anyhow::{anyhow, Result};
use rustyline::error::ReadlineError;
use rustyline::history::DefaultHistory;
use rustyline::Editor;
use serde_json::{json, Value};
use std::io::{IsTerminal, Write};
use std::path::Path;
use std::sync::Arc;
use tokio::sync::mpsc::unbounded_channel;

pub fn term_color_enabled(no_color: bool) -> bool {
    !no_color && std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none()
}

fn paint(code: &str, text: &str, color: bool) -> String {
    if color {
        format!("\x1b[{code}m{text}\x1b[0m")
    } else {
        text.to_string()
    }
}

fn write_out(text: &str) {
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(text.as_bytes());
    let _ = out.flush();
}

fn read_stdin_line() -> String {
    let mut line = String::new();
    let _ = std::io::stdin().read_line(&mut line);
    line.trim().to_string()
}

#[derive(Clone, Debug, Default)]
pub struct InteractivePrompter;

impl Prompter for InteractivePrompter {
    fn ask_permission(&self, tool: &str, input: &Value, reason: &str) -> PermissionChoice {
        let target = permission_target(tool, input);
        let label = if target.is_empty() {
            tool.to_string()
        } else {
            format!("{tool}({target})")
        };
        write_out(&format!(
            "\n\x1b[1;33mAllow {}?\x1b[0m\n  {}\n  [y] yes  [a] always  [n] no  (default: no) › ",
            label, reason
        ));
        let answer = read_stdin_line().to_ascii_lowercase();
        match answer.as_str() {
            "y" | "yes" | "allow" | "allow once" | "1" => PermissionChoice::Allow,
            "a" | "always" | "allow always" => PermissionChoice::AllowAlways,
            _ => PermissionChoice::Deny,
        }
    }

    fn ask_question(&self, questions: &Value) -> Result<String, String> {
        let Some(items) = questions.as_array() else {
            return Err("questions must be an array".to_string());
        };
        let mut answers = Vec::new();
        for item in items {
            let header = item.get("header").and_then(|v| v.as_str()).unwrap_or("Question");
            let question = item.get("question").and_then(|v| v.as_str()).unwrap_or("");
            let options: Vec<(String, String)> = item
                .get("options")
                .and_then(|v| v.as_array())
                .map(|opts| {
                    opts.iter()
                        .map(|o| {
                            (
                                o.get("label").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                                o.get("description").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                            )
                        })
                        .collect()
                })
                .unwrap_or_default();
            let multi = item.get("multiSelect").and_then(|v| v.as_bool()).unwrap_or(false);
            write_out(&format!("\n\x1b[1;36m{header}\x1b[0m — {question}\n"));
            for (i, (label, description)) in options.iter().enumerate() {
                write_out(&format!("  {}. {} — {}\n", i + 1, label, description));
            }
            let prompt = if multi {
                "Choose numbers (comma separated) or type an answer › "
            } else {
                "Choose a number or type an answer › "
            };
            write_out(prompt);
            let raw = read_stdin_line();
            if raw.is_empty() {
                answers.push(format!("{header}: (no answer)"));
                continue;
            }
            let mut selected = Vec::new();
            let mut all_numbers = true;
            for part in raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                match part.parse::<usize>() {
                    Ok(n) if n >= 1 && n <= options.len() => selected.push(options[n - 1].0.clone()),
                    _ => {
                        all_numbers = false;
                        break;
                    }
                }
            }
            let answer = if all_numbers && !selected.is_empty() {
                selected.join(", ")
            } else {
                raw
            };
            answers.push(format!("{header}: {answer}"));
        }
        Ok(answers.join("\n"))
    }
}

pub async fn run_one_interactive_turn(agent: &mut Agent, prompt: &str, verbose: bool, color: bool) {
    let (tx, rx) = unbounded_channel();
    let opts = RenderOptions {
        format: OutputFormat::Text,
        include_partial: false,
        verbose,
        interactive: true,
        color,
    };
    let renderer = tokio::spawn(render_events(rx, opts));
    let interrupted = {
        let maybe_tx = Some(tx);
        let mut run = Box::pin(agent.run_turn(prompt, &maybe_tx));
        let mut interrupted = false;
        tokio::select! {
            _ = &mut run => {}
            _ = tokio::signal::ctrl_c() => {
                interrupted = true;
            }
        }
        drop(run);
        drop(maybe_tx);
        interrupted
    };
    let _ = renderer.await;
    if interrupted {
        write_out(&paint("33", "\nInterrupted. Session kept; your next prompt can continue.\n", color));
    }
}

fn print_help(color: bool) {
    let title = paint("1;36", "Meccha commands", color);
    write_out(&format!("\n{title}\n"));
    let lines = [
        ("/help", "Show this help"),
        ("/status", "Show session, model, permissions, and token usage"),
        ("/model [id]", "List available models or switch model"),
        ("/provider", "Show resolved provider endpoint (secrets hidden)"),
        ("/permissions [mode]", "Show or change permission mode"),
        ("/plan [task]", "Enter plan mode, or ask for a plan for a task"),
        ("/review [focus]", "Review the current diff with an isolated reviewer"),
        ("/init", "Analyze the repo and create or update MECCHA.md"),
        ("/compact", "Summarize history to free context"),
        ("/context", "Show context usage and loaded configuration"),
        ("/cost", "Show session token usage"),
        ("/memory", "List loaded memory files"),
        ("/skills", "List available skills"),
        ("/agents", "List available subagents"),
        ("/mcp", "Show MCP server status"),
        ("/hooks", "Show configured hook events"),
        ("/todos", "Show the current todo list"),
        ("/tasks", "Show background processes and managed tasks"),
        ("/undo", "Restore the file changed by the last edit/write"),
        ("/sessions", "List recent sessions in this directory"),
        ("/resume [id]", "Resume a saved session by id (or latest)"),
        ("/export [path]", "Export this session as Markdown"),
        ("/clear", "Start a fresh session"),
        ("/learn <lesson>", "Save a durable lesson into project memory for future sessions"),
        ("/evolve [name]", "Turn this session into a reusable skill under .meccha/skills"),
        ("!<command>", "Run a shell command directly"),
        ("/exit", "Quit Meccha"),
    ];
    for (cmd, description) in lines {
        write_out(&format!("  {}  {}\n", paint("1", &format!("{cmd:<22}"), color), description));
    }
    write_out("\nCustom commands live in .meccha/commands/*.md; skills in .meccha/skills/<name>/SKILL.md.\n\n");
}

fn print_sessions(cwd: &Path, color: bool) {
    match list_sessions(Some(cwd)) {
        Ok(infos) if infos.is_empty() => write_out("No saved sessions for this directory.\n"),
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

fn expand_command_body(body: &str, args: &str) -> String {
    let mut prompt = body.replace("$ARGUMENTS", args.trim());
    for i in 1..=9 {
        let value = args.split_whitespace().nth(i - 1).unwrap_or("");
        prompt = prompt.replace(&format!("${i}"), value);
    }
    prompt
}

fn skill_invocation_prompt(skill: &crate::context::Skill, args: &str) -> String {
    format!(
        "<skill_content name=\"{}\">\nBase directory: {}\nArguments: {}\n\n{}\n\nPaths inside this skill resolve from the base directory above.\n</skill_content>",
        skill.name,
        skill.base_dir.display(),
        args.trim(),
        skill.body
    )
}

async fn run_one_interactive_turn_with(
    agent: &mut Agent,
    prompt: &str,
    allowed_tools: Option<Vec<String>>,
    model: Option<String>,
    verbose: bool,
    color: bool,
) {
    let previous_tools = agent.allowed_tools.clone();
    let previous_model = agent.model.clone();
    if let Some(tools) = allowed_tools {
        agent.allowed_tools = Some(tools);
    }
    if let Some(model) = model {
        agent.model = agent.runtime.model_for(Some(&model));
    }
    run_one_interactive_turn(agent, prompt, verbose, color).await;
    agent.allowed_tools = previous_tools;
    agent.model = previous_model;
}

async fn handle_slash(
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
        "help" | "h" | "?" => print_help(color),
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
            let ctx = agent.tool_context();
            let usage = agent.state.total_usage();
            let estimate = estimate_tokens(&agent.system_prompt, &agent.messages);
            write_out(&format!(
                "session     {}\nmodel       {}\nprovider    {} · {}\npermissions {}\ncontext     ~{} / {} tokens ({} messages)\nusage       {} in / {} out tokens\nworking dir {}\nauto-review {}\n",
                agent.session_id,
                agent.model,
                agent.runtime.provider.config.protocol,
                agent.runtime.provider.config.base_url,
                agent.permissions.current_mode(),
                estimate,
                agent.runtime.context_window,
                agent.messages.len(),
                usage.input_tokens,
                usage.output_tokens,
                ctx.cwd.display(),
                if agent.runtime.auto_verify { "on (multi-file edits)" } else { "off" },
            ));
        }
        "model" => {
            if args.is_empty() {
                match agent.runtime.provider.list_models().await {
                    Ok(list) if !list.models.is_empty() => {
                        write_out(&format!(
                            "Model: {} (from {})\n",
                            paint("36", &agent.model, color),
                            agent.runtime.provider_source
                        ));
                        for model in list.models {
                            let marker = if model.id == agent.model { "*" } else { " " };
                            let details = match (model.context_window, model.max_output) {
                                (Some(c), Some(m)) => format!("  context {c} · max output {m}"),
                                _ => String::new(),
                            };
                            write_out(&format!("  {marker} {}{}\n", model.id, details));
                        }
                    }
                    Ok(_) => write_out(&format!("Model: {} (provider listed no models)\n", agent.model)),
                    Err(err) => write_out(&format!(
                        "Model: {}\nCould not list models: {err:#}\n",
                        agent.model
                    )),
                }
            } else {
                agent.model = args.trim().to_string();
                if let Some(session) = &mut agent.session {
                    session.meta.model = agent.model.clone();
                }
                write_out(&format!("Switched model to {}.\n", paint("36", &agent.model, color)));
            }
        }
        "provider" => {
            write_out(&format!(
                "{}\n",
                serde_json::to_string_pretty(&agent.runtime.provider.config.public_summary())?
            ));
        }
        "permissions" | "permission" | "perms" => {
            if args.is_empty() {
                let modes = "default, acceptEdits, plan, bypassPermissions, dontAsk";
                write_out(&format!(
                    "Permission mode: {}\nAvailable modes: {modes}\n",
                    paint("36", &agent.permissions.current_mode().to_string(), color)
                ));
            } else {
                let mode: PermissionMode = args.parse()?;
                agent.permissions.set_mode(mode);
                write_out(&format!(
                    "Permission mode set to {}.\n",
                    paint("36", &mode.to_string(), color)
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
        "compact" => match agent.compact_now(&None).await {
            Ok(message) => write_out(&format!("{message}\n")),
            Err(err) => write_out(&format!("Compaction failed: {err:#}\n")),
        },
        "context" => {
            let estimate = estimate_tokens(&agent.system_prompt, &agent.messages);
            let window = agent.runtime.context_window.max(1);
            write_out(&format!(
                "Context estimate ~{} tokens of {} ({:.1}%)\nMessages: {}\nSystem prompt: ~{} tokens\nMemory files: {}\nSkills: {}\nCommands: {}\nAgents: {}\nMCP tools: {}\n",
                estimate,
                window,
                estimate as f64 / window as f64 * 100.0,
                agent.messages.len(),
                agent.system_prompt.len() / 4,
                agent.runtime.loaded.memory_files.len(),
                agent.runtime.loaded.skills.len(),
                agent.runtime.loaded.commands.len(),
                agent.runtime.loaded.agents.len(),
                agent.runtime.mcp.tool_defs().len(),
            ));
        }
        "cost" => {
            let usage = agent.state.total_usage();
            write_out(&format!(
                "Session tokens: {} input, {} output, {} cache read, {} cache write (total {})\nCost: $0.00 (provider pricing is not configured; no cost estimate is invented)\n",
                usage.input_tokens,
                usage.output_tokens,
                usage.cache_read_input_tokens,
                usage.cache_creation_input_tokens,
                usage.total()
            ));
        }
        "memory" => {
            if agent.runtime.loaded.memory_files.is_empty() {
                write_out("No MECCHA.md/AGENTS.md/rules memory files are loaded.\n");
            } else {
                write_out("Loaded memory files:\n");
                for file in &agent.runtime.loaded.memory_files {
                    write_out(&format!("  {file}\n"));
                }
            }
        }
        "skills" => {
            if agent.runtime.loaded.skills.is_empty() {
                write_out("No skills found. Create .meccha/skills/<name>/SKILL.md or run /evolve.\n");
            } else {
                for skill in agent.runtime.loaded.skills.values() {
                    write_out(&format!(
                        "  {} — {} ({})\n",
                        paint("36", &skill.name, color),
                        skill.description,
                        skill.path.display()
                    ));
                }
            }
        }
        "agents" => {
            for agent_def in agent.runtime.loaded.agents.values() {
                let tag = if agent_def.builtin { "built-in" } else { "custom" };
                write_out(&format!(
                    "  {} [{}] — {}\n",
                    paint("36", &agent_def.name, color),
                    tag,
                    agent_def.description
                ));
            }
        }
        "mcp" => {
            let statuses = agent.runtime.mcp.statuses();
            if statuses.is_empty() {
                write_out("No MCP servers connected. Configure servers in .meccha/mcp.json or .meccha/settings.json.\n");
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
                write_out("No hooks configured. Add hooks under .meccha/settings.json.\n");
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
                write_out("No todos.\n");
            } else {
                for todo in todos {
                    let status = todo.get("status").and_then(|v| v.as_str()).unwrap_or("pending");
                    let mark = match status {
                        "completed" => "[x]",
                        "in_progress" => "[~]",
                        _ => "[ ]",
                    };
                    write_out(&format!(
                        "  {mark} {}\n",
                        todo.get("content").and_then(|v| v.as_str()).unwrap_or("")
                    ));
                }
            }
        }
        "tasks" => {
            write_out(&format!("{}\n", list_background_tasks(&agent.state)));
            let tasks = agent.state.tasks.lock().unwrap().clone();
            if !tasks.is_empty() {
                write_out("Managed tasks:\n");
                for task in tasks {
                    write_out(&format!(
                        "  {} [{}] {}\n",
                        task.get("id").and_then(|v| v.as_str()).unwrap_or("?"),
                        task.get("status").and_then(|v| v.as_str()).unwrap_or("pending"),
                        task.get("subject").and_then(|v| v.as_str()).unwrap_or("")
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
                write_out(&format!(
                    "Unknown command '/{other}'. Use /help to see available commands.\n"
                ));
            }
        }
    }
    Ok(false)
}

pub async fn run_repl(mut agent: Agent, verbose: bool, color: bool) -> Result<()> {
    let history_path = agent.runtime.config_dir.join("history.txt");
    if let Some(parent) = history_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut editor: Editor<(), DefaultHistory> = Editor::new()?;
    let _ = editor.load_history(&history_path);
    let model = agent.model.clone();
    let protocol = agent.runtime.provider.config.protocol.to_string();
    let cwd = agent.runtime.cwd.display().to_string();
    write_out(&format!(
        "\n  {}  v{}\n  {} · {} · {}\n  /help for commands · !cmd for shell · Ctrl+C interrupts · Ctrl+D exits\n\n",
        paint("1;36", "M E C C H A", color),
        VERSION,
        paint("36", &model, color),
        protocol,
        cwd,
    ));
    for warning in &agent.runtime.loaded.warnings {
        write_out(&paint("33", &format!("warning: {warning}\n"), color));
    }
    let prompt_text = if color {
        "\x1b[1;36mmeccha ›\x1b[0m ".to_string()
    } else {
        "meccha › ".to_string()
    };
    loop {
        match editor.readline(&prompt_text) {
            Ok(line) => {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let _ = editor.add_history_entry(trimmed);
                if let Some(command) = trimmed.strip_prefix('!') {
                    if command.trim().is_empty() {
                        write_out("Usage: !<shell command>\n");
                        continue;
                    }
                    let ctx = agent.tool_context();
                    let outcome = crate::tools::shell::run_bash(
                        &ctx,
                        &json!({"command": command.trim(), "timeout": 120000}),
                    )
                    .await;
                    if !outcome.output.is_empty() {
                        write_out(&format!("{}\n", outcome.output));
                    }
                    continue;
                }
                if trimmed.starts_with('/') {
                    match handle_slash(&mut agent, trimmed, color, verbose).await {
                        Ok(true) => break,
                        Ok(false) => {}
                        Err(err) => write_out(&format!("{}\n", paint("31", &format!("Error: {err:#}"), color))),
                    }
                    continue;
                }
                run_one_interactive_turn(&mut agent, trimmed, verbose, color).await;
            }
            Err(ReadlineError::Interrupted) => {
                write_out("^C\n");
                continue;
            }
            Err(ReadlineError::Eof) => {
                write_out("\n");
                break;
            }
            Err(err) => {
                return Err(anyhow!("input error: {err}"));
            }
        }
    }
    let _ = editor.save_history(&history_path);
    let end = agent
        .runtime
        .hooks
        .run(
            "SessionEnd",
            &agent.session_id,
            &agent.permissions.current_mode().to_string(),
            &json!({"reason": "prompt_input_exit"}),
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
    Ok(())
}

#[allow(dead_code)]
fn _keep(_: AgentEvent, _: Arc<InteractivePrompter>) {}
