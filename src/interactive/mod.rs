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
use rustyline::{Context, Editor, Helper};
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
        write_out(&interrupted_line(color));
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


/// Move up `rows` rows and clear everything below: erases the composer so the
/// transcript keeps only the user-turn echo.
fn erase_up(rows: usize) {
    if !std::io::stdout().is_terminal() {
        return;
    }
    let seq = if rows > 0 {
        format!("\x1b[{rows}A\r\x1b[J")
    } else {
        "\r\x1b[J".to_string()
    };
    let mut out = std::io::stdout().lock();
    let _ = std::io::Write::write_all(&mut out, seq.as_bytes());
    let _ = std::io::Write::flush(&mut out);
}

/// Blend `hex` toward white by `amount` (0.0–1.0).
fn lighten(hex: &str, amount: f64) -> String {
    let hex = hex.trim_start_matches('#');
    let channel = |i: usize| u8::from_str_radix(hex.get(i..i + 2).unwrap_or("00"), 16).unwrap_or(0) as f64;
    let mix = |c: f64| (c + (255.0 - c) * amount).round().clamp(0.0, 255.0) as u8;
    format!("{:02x}{:02x}{:02x}", mix(channel(0)), mix(channel(2)), mix(channel(4)))
}

/// Background for the user-turn band: a faint lift of the canvas color. Only
/// used on truecolor terminals that are not known to be light.
fn echo_band() -> Option<String> {
    if !theme::use_truecolor() {
        return None;
    }
    if let Some(bg) = theme::active_background() {
        return Some(lighten(&bg, 0.07));
    }
    let light = std::env::var("COLORFGBG")
        .ok()
        .and_then(|v| v.rsplit(';').next().and_then(|b| b.parse::<u8>().ok()))
        .map(|b| b == 7 || b >= 9)
        .unwrap_or(false);
    if light { None } else { Some("2e2e2e".to_string()) }
}

/// The user turn as it stays in scrollback: `> prompt`, muted, on a faint band.
pub(crate) fn user_echo(text: &str, marker: &str, marker_hex: &str, color: bool) -> String {
    let width = theme::content_width();
    let band = if color { echo_band() } else { None };
    let mut out = String::new();
    let body_w = width.saturating_sub(4).max(10);
    let mut first = true;
    for part in text.lines().flat_map(|l| theme::wrap_plain(l, body_w)) {
        let lead = if first { marker } else { " " };
        first = false;
        let used = 2 + theme::str_width(&part);
        let pad = " ".repeat(width.saturating_sub(used).min(width));
        match &band {
            Some(bg) => {
                out.push_str(&theme::style_hex(Some(marker_hex), Some(bg), "", &format!("{lead} "), true));
                out.push_str(&theme::style_hex(Some(theme::INACTIVE), Some(bg), "", &format!("{part}{pad}"), true));
            }
            None => {
                out.push_str(&theme::paint_hex(marker_hex, &format!("{lead} "), color));
                out.push_str(&theme::paint_hex(theme::INACTIVE, &part, color));
            }
        }
        out.push('\n');
    }
    out
}

/// `  ⎿  Interrupted · What should Meccha do instead?`
pub(crate) fn interrupted_line(color: bool) -> String {
    format!(
        "  {}  {}{}\n",
        theme::paint_hex(theme::MUTED, theme::glyph::RESULT, color),
        theme::paint_hex(theme::ERROR, "Interrupted", color),
        theme::paint_hex(theme::MUTED, " · What should Meccha do instead?", color)
    )
}

/// `  ⎿  first line` then continuation lines aligned under it.
pub(crate) fn result_block(lines: &[String], color: bool) -> String {
    let mut out = String::new();
    for (index, line) in lines.iter().enumerate() {
        if index == 0 {
            out.push_str(&format!("  {}  {line}\n", theme::paint_hex(theme::MUTED, theme::glyph::RESULT, color)));
        } else {
            out.push_str(&format!("     {line}\n"));
        }
    }
    out
}

const PLACEHOLDERS: &[&str] = &[
    "how does @{file} work?",
    "refactor @{file}",
    "write a test for @{file}",
    "fix lint errors",
    "find and fix a bug in @{file}",
    "explain this codebase",
];

fn placeholder(turn: usize, files: &[String]) -> String {
    let file = files
        .iter()
        .find(|f| f.starts_with("src/main") || f.starts_with("src/lib"))
        .or_else(|| files.iter().find(|f| !f.ends_with(".md") && !f.ends_with(".lock")))
        .cloned();
    let candidates: Vec<&str> = PLACEHOLDERS
        .iter()
        .copied()
        .filter(|p| file.is_some() || !p.contains("{file}"))
        .collect();
    let pick = candidates[turn % candidates.len()];
    format!("Try \"{}\"", pick.replace("{file}", file.as_deref().unwrap_or("")))
}

/// Context warning shown on the footer only when auto-compaction is near.
fn context_note(agent: &Agent) -> Option<(String, &'static str)> {
    let estimate = estimate_tokens(&agent.effective_system_prompt(), &agent.messages);
    let used = estimate as f64 / agent.runtime.context_window.max(1) as f64;
    let left = (((0.8 - used) / 0.8) * 100.0).clamp(0.0, 100.0).round() as usize;
    if left > 20 {
        return None;
    }
    let hex = if left <= 5 { theme::ERROR } else { theme::WARNING };
    Some((format!("Context left until auto-compact: {left}%"), hex))
}

pub async fn run_repl(mut agent: Agent, verbose: bool, color: bool) -> Result<()> {
    let history_path = agent.runtime.config_dir.join("history.txt");
    if let Some(parent) = history_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut editor: Editor<MecchaHelper, DefaultHistory> = Editor::new()?;
    let helper = MecchaHelper::new(&agent, color);
    let shared = helper.shared.clone();
    editor.set_helper(Some(helper));
    let _ = editor.load_history(&history_path);
    // Treat a lone Esc as a key press quickly.
    editor.set_keyseq_timeout(Some(25));
    bind_composer_keys(&mut editor, &shared);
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
    print_config_warnings(&agent, color);
    let mut turn = 0usize;
    let mut pending: Option<(String, usize)> = None;
    loop {
        print_workflow_strip(&agent, color);
        let width = theme::content_width();
        let files = collect_project_files(&agent.runtime.cwd);
        {
            let mode = agent.permissions.current_mode();
            let mut state = shared.state.lock().unwrap();
            state.mode = mode;
            state.bypass_allowed = agent.runtime.initial_permission_mode
                == PermissionMode::BypassPermissions
                || mode == PermissionMode::BypassPermissions;
            state.width = width;
            state.placeholder = placeholder(turn, &files);
            state.context_note = context_note(&agent);
            state.show_shortcuts = false;
            state.action = None;
            state.accept_override = None;
            state.menu_dismissed = None;
            state.saved_input = None;
            state.last_line = pending.as_ref().map(|(l, _)| l.clone()).unwrap_or_default();
        }
        *shared.files.lock().unwrap() = files;
        turn += 1;
        write_out("\n");
        let raw_prompt = composer_prompt(width, "", false);
        let (initial, cursor) = pending.take().unwrap_or_default();
        let cursor = cursor.min(initial.len());
        let result = editor.readline_with_initial(&raw_prompt, (&initial[..cursor], &initial[cursor..]));
        let chosen_mode = shared.state.lock().unwrap().mode;
        if chosen_mode != agent.permissions.current_mode() {
            agent.permissions.set_mode(chosen_mode);
        }
        let cols = theme::terminal_width();
        match result {
            Ok(line) => {
                let rows = layout_end_row(&format!("{raw_prompt}{line}"), cols) + 1;
                let override_line = shared.state.lock().unwrap().accept_override.take();
                let trimmed_raw = line.trim().to_string();
                if trimmed_raw.is_empty() {
                    erase_up(rows + 1);
                    continue;
                }
                erase_up(rows);
                let _ = editor.add_history_entry(trimmed_raw.as_str());
                let line = override_line.unwrap_or(trimmed_raw);
                let trimmed = line.as_str();
                if trimmed == "?" {
                    write_out(&user_echo(trimmed, theme::glyph::USER, theme::MUTED, color));
                    print_command_palette(&agent, color);
                    continue;
                }
                if let Some(lesson) = trimmed.strip_prefix('#') {
                    remember(&mut agent, lesson.trim(), color);
                    continue;
                }
                if let Some(command) = trimmed.strip_prefix('!') {
                    run_shell(&agent, command.trim(), color).await;
                    continue;
                }
                write_out(&user_echo(trimmed, theme::glyph::USER, theme::MUTED, color));
                if trimmed.starts_with('/') {
                    match handle_slash(&mut agent, trimmed, color, verbose).await {
                        Ok(true) => break,
                        Ok(false) => {}
                        Err(err) => write_out(&theme::status_err(&format!("{err:#}"), color)),
                    }
                    continue;
                }
                run_one_interactive_turn(&mut agent, trimmed, verbose, color).await;
            }
            Err(ReadlineError::Interrupted) => {
                let (action, saved_input, shown, hint) = {
                    let mut state = shared.state.lock().unwrap();
                    (
                        state.action.take(),
                        state.saved_input.take(),
                        state.last_line.clone(),
                        state.last_hint.clone(),
                    )
                };
                let rows = layout_end_row(&format!("{raw_prompt}{shown}{hint}"), cols) + 1;
                erase_up(rows + 1);
                pending = saved_input;
                match action {
                    Some(ComposerAction::ClearScreen) => {
                        if color && theme::active_background().is_some() {
                            theme::clear_screen(color);
                        } else {
                            write_out("\x1b[2J\x1b[H");
                        }
                        print_banner_compact(&agent, color);
                    }
                    Some(ComposerAction::Transcript) => {
                        if let Err(err) = handle_slash(&mut agent, "/transcript", color, verbose).await {
                            write_out(&theme::status_err(&format!("{err:#}"), color));
                        }
                    }
                    Some(ComposerAction::Reenter) | None => {}
                }
            }
            Err(ReadlineError::Eof) => {
                let rows = layout_end_row(&raw_prompt, cols) + 1;
                erase_up(rows + 1);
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

/// `# lesson`: save a durable lesson and confirm under the echo.
fn remember(agent: &mut Agent, lesson: &str, color: bool) {
    write_out(&user_echo(lesson, "#", theme::MODE_MEMORY, color));
    if lesson.is_empty() {
        write_out(&result_block(&[theme::paint_hex(theme::MUTED, "Type a lesson after #, e.g. # run tests with cargo nextest", color)], color));
        return;
    }
    match evolve::record_lesson(&agent.runtime.cwd, lesson) {
        Ok(_) => {
            agent
                .system_prompt
                .push_str(&format!("\n- Learned lesson: {lesson}\n"));
            write_out(&result_block(
                &[format!(
                    "{} {}",
                    theme::paint_hex(theme::TEXT, "Remembered", color),
                    theme::paint_hex(theme::MUTED, "· saved to .meccha/lessons.jsonl", color)
                )],
                color,
            ));
        }
        Err(err) => write_out(&result_block(
            &[theme::paint_hex(theme::ERROR, &format!("Could not save lesson: {err:#}"), color)],
            color,
        )),
    }
}

/// `! command`: run a shell command directly and show its output under the echo.
async fn run_shell(agent: &Agent, command: &str, color: bool) {
    write_out(&user_echo(command, "!", theme::MODE_SHELL, color));
    if command.is_empty() {
        write_out(&result_block(&[theme::paint_hex(theme::MUTED, "Type a command after !, e.g. ! git status", color)], color));
        return;
    }
    let ctx = agent.tool_context();
    let input_json = json!({"command": command, "timeout": 120000});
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
        write_out(&interrupted_line(color));
        return;
    }
    let Some(outcome) = outcome else {
        write_out(&result_block(&[theme::paint_hex(theme::ERROR, "Command did not return a result", color)], color));
        return;
    };
    let width = theme::content_width().saturating_sub(5).max(20);
    let parsed = parse_shell_output(&outcome.output);
    let mut styled: Vec<(String, &str)> = Vec::new();
    for line in parsed.stdout.lines() {
        styled.push((line.to_string(), theme::TEXT));
    }
    for line in parsed.stderr.lines() {
        styled.push((line.to_string(), if outcome.is_error { theme::ERROR } else { theme::MUTED }));
    }
    while styled.last().map(|(l, _)| l.trim().is_empty()).unwrap_or(false) {
        styled.pop();
    }
    let max_lines = 30usize;
    let total = styled.len();
    let mut lines: Vec<String> = styled
        .iter()
        .take(max_lines)
        .map(|(l, hex)| theme::paint_hex(hex, &theme::truncate_visible(&l.replace('\t', "    "), width), color))
        .collect();
    if total > max_lines {
        lines.push(theme::paint_hex(theme::MUTED, &format!("… +{} lines", total - max_lines), color));
    }
    match parsed.exit_code {
        Some(code) if code != 0 => lines.push(theme::paint_hex(
            if outcome.is_error { theme::ERROR } else { theme::MUTED },
            &format!("Exit code {code}"),
            color,
        )),
        _ => {}
    }
    if lines.is_empty() {
        lines.push(theme::paint_hex(theme::MUTED, "(No output)", color));
    }
    write_out(&result_block(&lines, color));
}

pub(crate) struct ShellOutput {
    pub(crate) stdout: String,
    pub(crate) stderr: String,
    pub(crate) exit_code: Option<i32>,
}

/// Split the Bash tool's `stdout:` / `stderr:` / `Exit code:` envelope.
pub(crate) fn parse_shell_output(output: &str) -> ShellOutput {
    let mut body = output.trim_end().to_string();
    let mut exit_code = None;
    if let Some((rest, code)) = body.rsplit_once("Exit code: ") {
        if let Ok(value) = code.trim().parse::<i32>() {
            exit_code = Some(value);
            body = rest.trim_end().to_string();
        }
    }
    let (out_part, err_part) = if let Some(rest) = body.strip_prefix("stderr:\n") {
        (String::new(), rest.to_string())
    } else if let Some((out, err)) = body.split_once("\n\nstderr:\n") {
        (out.to_string(), err.to_string())
    } else {
        (body.clone(), String::new())
    };
    let stdout = out_part.strip_prefix("stdout:\n").unwrap_or(&out_part).to_string();
    let stdout = if stdout.trim() == "(no output)" { String::new() } else { stdout };
    ShellOutput { stdout, stderr: err_part, exit_code }
}

fn print_config_warnings(agent: &Agent, color: bool) {
    for warning in &agent.runtime.loaded.warnings {
        write_out(&theme::status_warn(warning, color));
    }
}

#[allow(dead_code)]
pub(crate) fn _keep(_: AgentEvent, _: Arc<InteractivePrompter>) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_envelope_is_split() {
        let p = parse_shell_output("stdout:\na\n\nb\n\nstderr:\noops\n\nExit code: 2");
        assert_eq!(p.stdout, "a\n\nb");
        assert_eq!(p.stderr, "oops");
        assert_eq!(p.exit_code, Some(2));
        let p = parse_shell_output("(no output)\n\nExit code: 0");
        assert_eq!(p.stdout, "");
        assert_eq!(p.exit_code, Some(0));
        let p = parse_shell_output("stderr:\nbad");
        assert_eq!(p.stderr, "bad");
    }

    #[test]
    fn lighten_moves_toward_white() {
        assert_eq!(lighten("000000", 0.5), "808080");
        assert_eq!(lighten("#ffffff", 0.3), "ffffff");
    }
}
