//! Interactive terminal session: line editing, streaming output, permission and
//! question prompts, and slash commands.

use crate::agent::{estimate_tokens, Agent, AgentEvent};
use crate::config::{load_app_config, save_app_config, PermissionMode, VERSION};
use crate::evolve;
use crate::permissions::permission_target;
use crate::render::{format_inline, render_events, OutputFormat, RenderOptions};
use crate::sessions::{export_markdown, list_sessions, SessionStore};
use crate::theme;
use crate::tools::{list_background_tasks, list_checkpoints, rewind_checkpoints, undo_last_checkpoint, SubagentRecord};
use crate::ui::{PermissionChoice, Prompter};
use anyhow::{anyhow, Result};
use rustyline::completion::{Completer, Pair};
use rustyline::error::ReadlineError;
use rustyline::highlight::Highlighter;
use rustyline::hint::Hinter;
use rustyline::history::DefaultHistory;
use rustyline::validate::Validator;
use rustyline::config::Configurer;
use rustyline::{CompletionType, Context, Editor, Helper};
use serde_json::{json, Value};
use std::borrow::Cow;
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use tokio::sync::mpsc::unbounded_channel;
use walkdir::WalkDir;

pub fn term_color_enabled(no_color: bool) -> bool {
    !no_color && std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none()
}

pub(crate) fn paint(code: &str, text: &str, color: bool) -> String {
    if color {
        format!("\x1b[{code}m{text}\x1b[0m")
    } else {
        text.to_string()
    }
}

pub(crate) fn write_out(text: &str) {
    crate::input::write_stdout(text);
}

pub(crate) fn prompt_hint(color: bool, hint: &str) -> String {
    format!("  {}\n", theme::paint_dim(hint, color))
}


mod commands;
mod complete;
mod prompter;
mod views;
pub use prompter::InteractivePrompter;
use commands::*;
use complete::*;
#[allow(unused_imports)]
use views::*;

pub async fn run_one_interactive_turn(agent: &mut Agent, prompt: &str, verbose: bool, color: bool) {
    let (tx, rx) = unbounded_channel();
    let opts = RenderOptions {
        format: OutputFormat::Text,
        include_partial: false,
        verbose,
        interactive: true,
        color,
        cwd: agent.runtime.cwd.clone(),
    };
    let mut renderer = tokio::spawn(render_events(rx, opts));
    let interrupted = {
        let input = crate::input::TurnInput::start(true);
        let maybe_tx = Some(tx);
        let mut run = Box::pin(agent.run_turn(prompt, &maybe_tx));
        let mut interrupted = false;
        if let Some(input) = input.as_ref() {
            let session = input.session();
            tokio::select! {
                _ = &mut run => {}
                _ = session.wait_interrupt() => {
                    interrupted = true;
                }
            }
        } else {
            tokio::select! {
                _ = &mut run => {}
                _ = tokio::signal::ctrl_c() => {
                    interrupted = true;
                }
            }
        }
        drop(run);
        drop(maybe_tx);
        // Restore the terminal before printing the summary or next prompt.
        drop(input);
        interrupted
    };
    if interrupted {
        agent.abort_interrupted_turn();
    }
    // Flush the renderer, but never hang if another task still holds a sender.
    match tokio::time::timeout(std::time::Duration::from_millis(600), &mut renderer).await {
        Ok(_) => {}
        Err(_) => {
            renderer.abort();
            let _ = renderer.await;
            crate::input::clear_bottom_line();
        }
    }
    if interrupted {
        write_out(&format!(
            "\n  {} {} {}\n",
            theme::paint_hex(theme::AMBER, "■", color),
            theme::paint_bold(theme::TEXT, "Interrupted.", color),
            theme::paint_dim("Session kept · your next prompt can continue.", color)
        ));
    }
}


pub(crate) async fn run_one_interactive_turn_with(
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


pub async fn run_repl(mut agent: Agent, verbose: bool, color: bool) -> Result<()> {
    let history_path = agent.runtime.config_dir.join("history.txt");
    if let Some(parent) = history_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut editor: Editor<MecchaHelper, DefaultHistory> = Editor::new()?;
    editor.set_helper(Some(MecchaHelper::new(&agent, color)));
    editor.set_completion_type(CompletionType::List);
    let _ = editor.load_history(&history_path);
    // Treat a lone Esc as a key press quickly, and clear the input line on it.
    editor.set_keyseq_timeout(Some(25));
    let _ = editor.bind_sequence(
        rustyline::KeyEvent::from('\x1b'),
        rustyline::Cmd::Interrupt,
    );
    let saved = &agent.runtime.app_config;
    let mut theme_name = saved.theme.clone().unwrap_or_else(|| "default".to_string());
    if theme_name == "default" && saved.background.is_some() {
        theme_name = "custom".to_string();
    }
    let theme_bg = if theme_name == "custom" {
        saved.background.as_deref().and_then(theme::normalize_hex)
    } else if let Some(resolved) = theme::resolve_theme(&theme_name) {
        resolved.map(str::to_string)
    } else {
        saved.background.as_deref().and_then(theme::normalize_hex)
    };
    theme::set_theme(&theme_name, theme_bg.as_deref());
    if color && theme_bg.is_some() {
        theme::clear_screen(color);
    }
    print_banner(&agent, color);
    for warning in &agent.runtime.loaded.warnings {
        write_out(&format!(
            "  {} {}\n",
            theme::paint_hex(theme::WARNING, "⚠", color),
            theme::paint_hex(theme::WARNING, &format!("warning: {warning}"), color)
        ));
    }
    loop {
        let mode = agent.permissions.current_mode();
        print_workflow_strip(&agent, color);
        let width = theme::terminal_width();
        let border_hex = mode_color(mode);
        let estimate = estimate_tokens(&agent.effective_system_prompt(), &agent.messages);
        let ctx_pct = ((estimate as f64 / agent.runtime.context_window.max(1) as f64) * 100.0)
            .round() as usize;
        let header = format!(
            "╭─ {}  ·  {}  ·  {}% ctx ",
            mode_label(mode),
            shorten(&agent.model, 20),
            ctx_pct.min(100)
        );
        let header = shorten(&header, width.saturating_sub(1));
        let fill = width.saturating_sub(theme::visible_width(&header));
        write_out(&format!(
            "\n{}{}\n",
            theme::paint_hex(border_hex, &header, color),
            theme::paint_hex(theme::SUBTLE, &"─".repeat(fill), color)
        ));
        let prompt_text = if color {
            format!(
                "{} {} ",
                theme::paint_hex(theme::SUBTLE, "│", true),
                theme::paint_bold(border_hex, "❯", true)
            )
        } else {
            "│ ❯ ".to_string()
        };
        let prompt_text = theme::paint_prompt_canvas(prompt_text, color);
        let bottom_border = format!(
            "{}{}\n",
            theme::paint_hex(border_hex, "╰", color),
            theme::paint_hex(theme::SUBTLE, &"─".repeat(width.saturating_sub(1)), color)
        );
        match editor.readline(&prompt_text) {
            Ok(line) => {
                write_out(&bottom_border);
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let _ = editor.add_history_entry(trimmed);
                if trimmed == "?" {
                    print_command_palette(&agent, color);
                    continue;
                }
                if let Some(lesson) = trimmed.strip_prefix('#') {
                    let lesson = lesson.trim();
                    if lesson.is_empty() {
                        write_out(&format!(
                            "  {}\n",
                            theme::paint_dim("Usage: # <durable lesson to remember>", color)
                        ));
                        continue;
                    }
                    match evolve::record_lesson(&agent.runtime.cwd, lesson) {
                        Ok(_) => {
                            agent
                                .system_prompt
                                .push_str(&format!("\n- Learned lesson: {lesson}\n"));
                            write_out(&format!(
                                "  {} {} {}\n",
                                theme::paint_hex(theme::SUCCESS, "✓", color),
                                theme::paint_bold(theme::TEXT, "Remembered:", color),
                                theme::paint_hex(theme::TEXT, lesson, color)
                            ));
                            write_out(&format!(
                                "  {}\n",
                                theme::paint_dim(
                                    "Saved to .meccha/lessons.jsonl · active now and in future sessions.",
                                    color
                                )
                            ));
                        }
                        Err(err) => write_out(&format!(
                            "  {} {}\n",
                            theme::paint_hex(theme::ERROR, "✗", color),
                            theme::paint_hex(theme::ERROR, &format!("Could not save lesson: {err:#}"), color)
                        )),
                    }
                    continue;
                }
                if let Some(command) = trimmed.strip_prefix('!') {
                    if command.trim().is_empty() {
                        write_out("Usage: !<shell command>\n");
                        continue;
                    }
                    let ctx = agent.tool_context();
                    let input_json = json!({"command": command.trim(), "timeout": 120000});
                    let input = crate::input::TurnInput::start(false);
                    let session = input.as_ref().map(|input| input.session());
                    let mut run = Box::pin(crate::tools::shell::run_bash(&ctx, &input_json));
                    let mut outcome = None;
                    let mut interrupted = false;
                    if let Some(session) = session.as_ref() {
                        tokio::select! {
                            res = &mut run => { outcome = Some(res); }
                            _ = session.wait_interrupt() => { interrupted = true; }
                        }
                    } else {
                        tokio::select! {
                            res = &mut run => { outcome = Some(res); }
                            _ = tokio::signal::ctrl_c() => { interrupted = true; }
                        }
                    }
                    drop(run);
                    drop(input);
                    if interrupted {
                        write_out(&format!(
                            "\n  {} {}\n",
                            theme::paint_hex(theme::AMBER, "■", color),
                            theme::paint_bold(theme::TEXT, "Command interrupted.", color)
                        ));
                        continue;
                    }
                    let Some(outcome) = outcome else {
                        write_out(&format!(
                            "  {} {}\n",
                            theme::paint_hex(theme::ERROR, "✗", color),
                            theme::paint_hex(theme::ERROR, "Command did not return a result.", color)
                        ));
                        continue;
                    };
                    if !outcome.output.is_empty() {
                        let col = if outcome.is_error { theme::ERROR } else { theme::TEXT };
                        let max_lines = 60usize;
                        let lines: Vec<&str> = outcome.output.lines().collect();
                        for output_line in lines.iter().take(max_lines) {
                            write_out(&format!(
                                "  {}\n",
                                theme::paint_hex(col, output_line, color)
                            ));
                        }
                        if lines.len() > max_lines {
                            write_out(&format!(
                                "  {}\n",
                                theme::paint_dim(
                                    &format!("… +{} lines", lines.len() - max_lines),
                                    color
                                )
                            ));
                        }
                    }
                    continue;
                }
                if trimmed.starts_with('/') {
                    match handle_slash(&mut agent, trimmed, color, verbose).await {
                        Ok(true) => break,
                        Ok(false) => {}
                        Err(err) => write_out(&format!(
                            "  {} {}\n",
                            theme::paint_hex(theme::ERROR, "✗", color),
                            theme::paint_hex(theme::ERROR, &format!("Error: {err:#}"), color)
                        )),
                    }
                    continue;
                }
                run_one_interactive_turn(&mut agent, trimmed, verbose, color).await;
            }
            Err(ReadlineError::Interrupted) => {
                write_out(&bottom_border);
                write_out(&prompt_hint(color, "Input cancelled."));
                continue;
            }
            Err(ReadlineError::Eof) => {
                write_out(&bottom_border);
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
    theme::reset_canvas();
    Ok(())
}

#[allow(dead_code)]
pub(crate) fn _keep(_: AgentEvent, _: Arc<InteractivePrompter>) {}
