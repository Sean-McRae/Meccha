//! Interactive terminal session: line editing, streaming output, permission and
//! question prompts, and slash commands.

use crate::agent::{Agent, AgentEvent};
use crate::config::{PermissionMode, VERSION};
use crate::evolve;
use crate::permissions::permission_target;
use crate::render::{render_events, OutputFormat, RenderOptions};
use crate::sessions::{export_markdown, list_sessions, SessionStore};
use crate::theme;
use crate::tools::{rewind_checkpoints, undo_last_checkpoint, SubagentRecord};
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
use std::sync::Arc;
use tokio::sync::mpsc::unbounded_channel;

pub fn term_color_enabled(no_color: bool) -> bool {
    theme::styling_enabled(no_color, std::io::stdout().is_terminal())
}

pub(crate) fn write_out(text: &str) {
    crate::input::write_stdout(text);
}


mod commands;
mod provider_setup;
pub(crate) mod complete;
mod prompter;
mod views;
mod missions;
mod inbox;
mod voice_ui;
mod org;
mod supervise;
pub(crate) use supervise::{attend_live as supervise_attend_live, peek_answer as supervise_peek_answer, peek_decide as supervise_peek_decide};

/// A diff since `base` as plain parts (path, status, adds, dels, binary,
/// hunks), and how many untracked files were left out: `/diff mission`.
pub(crate) fn diff_since(cwd: &std::path::Path, base: &str) -> std::result::Result<(Vec<(String, char, usize, usize, bool, String)>, usize), String> {
    let (files, hidden) = views::working_tree_diff_since(cwd, base, "")?;
    Ok((files.into_iter().map(|f| (f.path, f.status, f.adds, f.dels, f.binary, f.body)).collect(), hidden))
}
mod polish_ui;
pub use prompter::InteractivePrompter;
use commands::*;
use provider_setup::*;
use complete::*;
#[allow(unused_imports)]
use views::*;
use missions::*;
use polish_ui::*;
use voice_ui::*;

/// Run one model turn with the live renderer. Returns true when the user
/// interrupted it.
pub async fn run_one_interactive_turn(agent: &mut Agent, prompt: &str, verbose: bool, color: bool) -> bool {
    // Commands and skills start turns too: a provider that cannot work
    // would only fail this one, so connect one first.
    if crate::setup::provider_problem(&agent.runtime.provider.config, &agent.runtime.provider_source).is_some() && picker_available() {
        if !connect_provider(agent, Some("Connect a provider to run this"), color).await {
            out_note("Not sent · no provider is connected", color);
            return false;
        }
        write_out("\n");
    }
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
    let bypass_allowed = agent.runtime.initial_permission_mode == PermissionMode::BypassPermissions
        || agent.permissions.current_mode() == PermissionMode::BypassPermissions;
    crate::input::set_turn_mode(agent.permissions.clone(), bypass_allowed, |mode| mode_indicator(mode, true));
    crate::input::set_exit_note(session_saved_line(agent, true, color));
    // The agent panel opens sessions from here while the turn runs. The
    // session log has the main history; without one, snapshot it.
    let log = agent.session.as_ref().map(|s| s.path.clone());
    let snapshot: &[crate::provider::Message] = if log.is_some() { &[] } else { &agent.messages };
    crate::panel::set_source(agent.state.clone(), &agent.runtime.cwd, color, log.as_deref(), snapshot);
    supervise::turn_started(prompt);
    supervise::note_mission_status(agent);
    let started = std::time::Instant::now();
    let mut failed = false;
    let interrupted = {
        let input = crate::input::TurnInput::start(true);
        let maybe_tx = Some(tx);
        let mut run = Box::pin(agent.run_turn(prompt, &maybe_tx));
        let interrupted;
        if let Some(input) = input.as_ref() {
            let session = input.session();
            tokio::select! {
                result = &mut run => {
                    interrupted = result.subtype == "interrupted";
                    failed = result.is_error && !interrupted;
                }
                _ = session.wait_interrupt() => {
                    interrupted = true;
                }
            }
        } else {
            tokio::select! {
                result = &mut run => {
                    interrupted = result.subtype == "interrupted";
                    failed = result.is_error && !interrupted;
                }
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
        write_out(&crate::render::interrupted_line(color));
    }
    // The turn may have created `.meccha/` (notes, skills, agent memory).
    crate::context::exclude_private_dir_from_git(&agent.runtime.cwd);
    // A turn that finished the mission ends review first.
    if let Some(block) = supervise::mission_ending(agent, color) {
        write_out(&format!("\n{block}"));
    }
    supervise::turn_ended(agent, started.elapsed(), failed);
    interrupted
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
    let _ = run_one_interactive_turn(agent, prompt, verbose, color).await;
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

/// One line of a user turn wrapped to `width`, keeping its leading
/// indentation on every wrapped row: pasted code and tracebacks keep their
/// shape. Tabs count as four spaces; very deep indents are capped so text
/// still has room.
fn wrap_indented(line: &str, width: usize) -> Vec<String> {
    let body = line.trim_start();
    let indent: usize = line[..line.len() - body.len()].chars().map(|c| if c == '\t' { 4 } else { 1 }).sum();
    let indent = indent.min(width / 2);
    let pad = " ".repeat(indent);
    theme::wrap_plain(body, width - indent)
        .into_iter()
        .map(|part| if part.is_empty() { part } else { format!("{pad}{part}") })
        .collect()
}

/// Rows a user turn takes in scrollback at most.
const ECHO_MAX_ROWS: usize = 12;

/// The user turn as it stays in scrollback: `> prompt`, muted, on a faint band.
pub(crate) fn user_echo(text: &str, marker: &str, marker_hex: &str, color: bool) -> String {
    let width = theme::content_width();
    let band = if color { echo_band() } else { None };
    let mut out = String::new();
    let body_w = width.saturating_sub(4).max(10);
    let mut first = true;
    let mut rows: Vec<String> = text.lines().flat_map(|l| wrap_indented(l, body_w)).collect();
    // A long paste stays in the transcript (ctrl+o) but not in full here:
    // it would push the conversation off the screen.
    if rows.len() > ECHO_MAX_ROWS {
        let hidden = rows.len() - (ECHO_MAX_ROWS - 1);
        rows.truncate(ECHO_MAX_ROWS - 1);
        rows.push(format!("{} (ctrl+o to see all)", theme::more_lines(hidden)));
    }
    for part in rows {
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

/// `@path` mentions in a prompt that name nothing on disk. Only words that
/// look like paths count (`@team` or an email address does not).
pub(crate) fn missing_mentions(text: &str, cwd: &Path) -> Vec<String> {
    let mut missing: Vec<String> = Vec::new();
    for word in text.split_whitespace() {
        let Some(raw) = word.strip_prefix('@') else { continue };
        let path = raw
            .trim_matches(|c: char| matches!(c, '"' | '\'' | '`' | '(' | ')' | ','  | ';' | '!' | '?'))
            .trim_end_matches(['.', ':']);
        // `@file#L10-20` and `@file:12` name lines of a file.
        let path = path.split('#').next().unwrap_or(path);
        let path = match path.rsplit_once(':') {
            Some((file, line)) if !line.is_empty() && line.chars().all(|c| c.is_ascii_digit() || c == '-') => file,
            _ => path,
        };
        if path.is_empty() || path.contains('@') || !(path.contains('/') || path.contains('.')) {
            continue;
        }
        let resolved = if let Some(rest) = path.strip_prefix("~/") {
            match dirs::home_dir() {
                Some(home) => home.join(rest),
                None => continue,
            }
        } else {
            cwd.join(path)
        };
        if !resolved.exists() && !missing.iter().any(|m| m == path) {
            missing.push(path.to_string());
        }
    }
    missing
}

/// Example prompts for the empty composer. Only ones that make sense in any
/// project: no tool-specific advice (a repo may have no linter or tests).
const PLACEHOLDERS: &[&str] = &[
    "explain this codebase",
    "how does @{file} work?",
    "write a test for @{file}",
    "refactor @{file}",
];

/// Source-file extensions worth naming in a placeholder.
const SOURCE_EXTS: &[&str] = &[
    "rs", "py", "ts", "tsx", "js", "jsx", "go", "java", "kt", "c", "h", "cc", "cpp", "hpp",
    "cs", "rb", "php", "swift", "scala", "ex", "exs", "lua", "zig", "sh", "vue", "svelte",
];

/// Smallest source file worth naming in a placeholder: an empty
/// `__init__.py` or a two-line stub makes a poor example.
const EXAMPLE_MIN_BYTES: u64 = 200;

/// The file a placeholder names: the most recently edited source file with
/// some substance to it.
fn example_file(cwd: &Path, files: &[String]) -> Option<String> {
    files
        .iter()
        .filter(|f| {
            f.rsplit_once('.')
                .map(|(_, ext)| SOURCE_EXTS.contains(&ext.to_ascii_lowercase().as_str()))
                .unwrap_or(false)
        })
        .filter_map(|f| {
            let meta = std::fs::metadata(cwd.join(f)).ok()?;
            if meta.len() < EXAMPLE_MIN_BYTES {
                return None;
            }
            Some((meta.modified().ok()?, f))
        })
        .max_by(|a, b| a.0.cmp(&b.0).then_with(|| b.1.cmp(a.1)))
        .map(|(_, f)| f.clone())
}

/// Example prompts for a folder without code (or the home directory).
const EMPTY_PLACEHOLDERS: &[&str] = &["what can you help me with?", "set up a new project here"];

/// The empty composer's placeholder. Without a working provider it says how
/// to get one instead of suggesting a prompt that would fail.
fn placeholder(turn: usize, file: Option<&str>, workspace: Workspace, problem: Option<&crate::setup::ProviderProblem>) -> String {
    if let Some(problem) = problem {
        return problem.placeholder();
    }
    let pool = if workspace == Workspace::Project { PLACEHOLDERS } else { EMPTY_PLACEHOLDERS };
    let candidates: Vec<&str> = pool
        .iter()
        .copied()
        .filter(|p| file.is_some() || !p.contains("{file}"))
        .collect();
    let pick = candidates[turn % candidates.len()];
    format!("Try \"{}\"", pick.replace("{file}", file.unwrap_or("")))
}

/// Context warning shown on the footer only when auto-compaction is near.
fn context_note(agent: &Agent) -> Option<(String, &'static str)> {
    let estimate = agent.estimate_request_tokens();
    let used = estimate as f64 / agent.runtime.window().max(1) as f64;
    let left = (((0.8 - used) / 0.8) * 100.0).clamp(0.0, 100.0).round() as usize;
    if left > 20 {
        return None;
    }
    let hex = if left <= 5 { theme::ERROR } else { theme::WARNING };
    Some((format!("Context left until auto-compact: {left}%"), hex))
}

/// Run the interactive session. `initial` (the prompt from the command line,
/// `meccha "…"`) is submitted as the first turn, as if typed.
pub async fn run_repl(mut agent: Agent, verbose: bool, color: bool, initial: Option<String>) -> Result<()> {
    let mut initial_prompt = initial;
    crate::input::install_exit_handlers();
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
    editor.set_keyseq_timeout(Some(75));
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
    crate::dictate::configure(saved);
    if color && theme_bg.is_some() {
        theme::clear_screen(color);
    }
    crate::context::exclude_private_dir_from_git(&agent.runtime.cwd);
    let mut fox = print_banner(&agent, color);
    print_config_warnings(&agent, color, &mut fox);
    // A running daemon's missions and agents join this session's views.
    let log = agent.session.as_ref().map(|s| s.path.clone());
    crate::panel::set_source(agent.state.clone(), &agent.runtime.cwd, color, log.as_deref(), &[]);
    crate::daemon::client::attach(agent.state.clone());
    // Presence, notifications, the title; the catch-up when you come back.
    let _watcher = supervise::start(&agent, shared.clone());
    // Daemon missions changed since you last looked: the catch-up, or the
    // digest notice.
    if let Some(text) = supervise::opening_note(&agent, color) {
        write_out(&text);
        fox.printed(&text);
    }
    // Counts model turns only, so the placeholder changes after real work
    // and not after `/help` or `!ls`.
    let mut turn = 0usize;
    let mut pending: Option<(String, usize)> = None;
    // Set when the composer holds a polished prompt the person chose to
    // edit (preview mode): what they originally typed.
    let mut polish_edit: Option<String> = None;
    let mut failure: Option<anyhow::Error> = None;
    // The open-work strip last printed. It is printed again after every model
    // turn, but after a command or a cleared screen only when it changed, so
    // `/cost`, `/tasks`, `!ls` don't each repeat it.
    let mut shown_strip: Option<String> = None;
    let mut strip_due = true;
    // Background commands running when the composer last opened: one that
    // ends before the next model turn is announced in one quiet line.
    let mut watched: Vec<String> = Vec::new();
    // Speak into the prompt next: `/voice`, or ctrl+t (`true`).
    let mut talk_next: Option<bool> = None;
    // What was said last, still on screen until the line editor draws.
    let mut spoken: Option<Spoken>;
    let mut vocabulary_due = true;
    loop {
        // Someone speaks, or is still speaking since the turn ended.
        let handed_over = crate::input::take_dictation();
        spoken = (handed_over.is_some() || talk_next.is_some()).then(|| {
            let pressed = talk_next.take().unwrap_or(false);
            speak(&shared, handed_over, pending.take(), pressed)
        });
        if let Some(said) = &mut spoken {
            let text = std::mem::take(&mut said.text);
            if said.send && said.action.is_none() {
                initial_prompt = Some(text);
            } else {
                pending = Some((text, said.cursor));
            }
        }
        // A signal (terminal closed, `kill`) exits from another thread; it
        // prints the same resume hint as a normal exit.
        crate::input::set_exit_note(session_saved_line(&agent, false, color));
        // Ended while a command ran or before the line could be painted.
        let ended: Vec<(String, String)> = {
            let tasks = agent.state.background.lock().unwrap();
            watched
                .iter()
                .filter_map(|id| tasks.get(id).map(|t| (id.clone(), t.status.lock().unwrap().clone())))
                .collect()
        };
        if let Some(line) = background_finished_line(&ended, composer_width(), color) {
            fox.before_output();
            write_out(&format!("\n{line}\n"));
            crate::alerts::background_finished(crate::viewer::lines::strip_ansi(&line).trim());
        }
        watched = running_background(&agent).into_iter().map(|t| t.id).collect();
        // Back after a while, and long-running work changed.
        // (The ledger is cloned first: building the rows reads attention,
        // which takes the mission lock.)
        let mission = agent.state.mission.lock().unwrap().clone();
        if crate::catchup::due(mission.as_ref()) {
            if let Some(block) = supervise::catchup_block(&agent, color) {
                fox.before_output();
                write_out(&format!("\n{block}"));
            }
        }
        let strip = workflow_strip(&agent, color);
        if strip_due || strip != shown_strip {
            if let Some(strip) = &strip {
                fox.before_output();
                write_out(strip);
            }
        }
        shown_strip = strip;
        strip_due = false;
        let width = composer_width();
        let files = collect_project_files(&agent.runtime.cwd);
        {
            let mode = agent.permissions.current_mode();
            let mut state = shared.state.lock().unwrap();
            state.mode = mode;
            state.bypass_allowed = agent.runtime.initial_permission_mode
                == PermissionMode::BypassPermissions
                || mode == PermissionMode::BypassPermissions;
            state.width = width;
            let problem = crate::setup::provider_problem(&agent.runtime.provider.config, &agent.runtime.provider_source);
            state.placeholder = placeholder(
                turn,
                example_file(&agent.runtime.cwd, &files).as_deref(),
                workspace_kind(&agent.runtime.cwd, &files),
                problem.as_ref(),
            );
            state.placeholder_short = problem.as_ref().map(|p| p.placeholder_short());
            state.context_note = context_note(&agent);
            state.show_shortcuts = false;
            state.action = None;
            state.accept_override = None;
            state.nav.dismissed = None;
            state.saved_input = None;
            state.esc_armed = false;
            state.exit_armed = false;
            state.reading = true;
            state.searching = false;
            state.paste = None;
            state.rule_drawn = 0;
            state.history_len = rustyline::history::History::len(editor.history());
            state.last_line = pending.as_ref().map(|(l, _)| l.clone()).unwrap_or_default();
        }
        if vocabulary_due && crate::dictate::settings().on {
            vocabulary_due = false;
            refresh_vocabulary(&agent, &files);
        }
        *shared.files.lock().unwrap() = files;
        // Spacer row, then the row the top rule is painted on; the prompt
        // itself is only the chevron (see `RAW_PROMPT`).
        write_out("\n\n");
        let (initial, cursor) = pending.take().unwrap_or_default();
        let cursor = cursor.min(initial.len());
        // A command-line prompt skips the composer: rest the welcome fox
        // where the prompt row would be, then return to the rule row, where
        // a typed prompt's echo starts too.
        let submitted = initial_prompt.take().filter(|p| !p.trim().is_empty());
        let injected = submitted.is_some();
        fox.before_prompt(&shared);
        // A key pressed while speaking asked for more than editing.
        let asked = spoken.as_mut().and_then(|said| said.action.take());
        // Out of quiet mode only as the next reader takes over.
        drop(spoken.take());
        let result = match submitted {
            _ if asked.is_some() => {
                let mut state = shared.state.lock().unwrap();
                state.action = asked;
                state.saved_input = Some((initial, cursor));
                state.last_line = String::new();
                state.last_hint = String::new();
                drop(state);
                write_out("\n");
                Err(ReadlineError::Interrupted)
            }
            Some(line) => {
                fox.settle(0);
                erase_up(1);
                Ok(line)
            }
            None => {
                let watch = BackgroundWatch::start(agent.state.clone(), watched.clone(), shared.clone());
                let result = editor.readline_with_initial(RAW_PROMPT, (&initial[..cursor], &initial[cursor..]));
                let shown = watch.finish();
                watched.retain(|id| !shown.contains(id));
                result
            }
        };
        fox.after_prompt();
        let chosen_mode = {
            let mut state = shared.state.lock().unwrap();
            state.searching = false;
            state.reading = false;
            state.mode
        };
        if chosen_mode != agent.permissions.current_mode() {
            agent.permissions.set_mode(chosen_mode);
        }
        let cols = real_cols();
        match result {
            Ok(line) => {
                // Rows from the cursor (after rustyline's final newline) back
                // up to the prompt row, plus the rule row above it.
                let rows = layout_end_row(&format!("{RAW_PROMPT}{line}"), cols) + 2;
                let again = {
                    let mut state = shared.state.lock().unwrap();
                    (state.action == Some(ComposerAction::Reenter)).then(|| state.saved_input.take()).flatten()
                };
                if again.is_some() {
                    erase_up(rows + 1);
                    pending = again;
                    continue;
                }
                let override_line = shared.state.lock().unwrap().accept_override.take();
                let trimmed_raw = line.trim().to_string();
                if trimmed_raw.is_empty() {
                    erase_up(rows + 1);
                    continue;
                }
                if !injected {
                    fox.settle(rows - 1);
                    erase_up(rows);
                }
                let _ = editor.add_history_entry(trimmed_raw.as_str());
                keep_history(&mut editor, &history_path);
                crate::dictate::clear_note();
                if starts_at_once(&trimmed_raw) {
                    // The spacer row too: the prompt opens in its place.
                    erase_up(1);
                    talk_next = Some(false);
                    continue;
                }
                let shown = override_line.unwrap_or(trimmed_raw);
                let expanded = expand_pastes(&shown);
                let trimmed = expanded.as_str();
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
                    run_shell(&mut agent, command.trim(), color).await;
                    continue;
                }
                // A provider that cannot work would only fail the turn: connect
                // one first, then send. Esc puts the prompt back untouched.
                if !trimmed.starts_with('/')
                    && crate::setup::provider_problem(&agent.runtime.provider.config, &agent.runtime.provider_source).is_some()
                    && picker_available()
                {
                    if !connect_provider(&mut agent, Some("Connect a provider to send this prompt"), color).await {
                        pending = Some((shown.clone(), shown.len()));
                        continue;
                    }
                    write_out("\n");
                }
                write_out(&user_echo(&shown, theme::glyph::USER, theme::MUTED, color));
                if trimmed.starts_with('/') {
                    let name = trimmed[1..].split_whitespace().next().unwrap_or("");
                    // A new session or cleared screen shows its open work again.
                    strip_due = matches!(name, "clear" | "new" | "reset" | "theme" | "resume");
                    let quiet = crate::input::quiet_typeahead();
                    let outcome = handle_slash(&mut agent, trimmed, color, verbose).await;
                    drop(quiet);
                    match outcome {
                        Ok(true) => break,
                        Ok(false) => {}
                        Err(err) => out_failure(&err, color),
                    }
                    if take_talk_request() {
                        talk_next = Some(false);
                    }
                    // A rewound prompt comes back for editing.
                    if let Some(draft) = take_composer_draft() {
                        pending = Some((draft.clone(), draft.len()));
                    }
                    continue;
                }
                // Say up front when an @mention names nothing, instead of
                // leaving it to the model to discover.
                let missing = missing_mentions(trimmed, &agent.runtime.cwd);
                if !missing.is_empty() {
                    let names: Vec<String> = missing.iter().map(|m| format!("@{m}")).collect();
                    let line = format!("Not found: {} · sent as written", names.join(", "));
                    write_out(&result_block(&[theme::paint_hex(theme::MUTED, &line, color)], color));
                }
                // Drop requests left over from an earlier turn.
                let _ = crate::input::take_queued_commands();
                let _ = crate::input::take_leftover();
                // Translate it into a clear prompt (`crate::polish`).
                let prompt = match polish_prompt(&agent, &shown, polish_edit.take(), true, color).await {
                    PolishDecision::Send { prompt, original } => {
                        agent.polish_original = original;
                        prompt
                    }
                    PolishDecision::Edit { text, original } => {
                        polish_edit = Some(original);
                        pending = Some((text.clone(), text.len()));
                        continue;
                    }
                    PolishDecision::Restore(text) => {
                        pending = Some((text.clone(), text.len()));
                        continue;
                    }
                };
                // The turn reports on its own commands.
                watched.clear();
                let mut interrupted = run_one_interactive_turn(&mut agent, &prompt, verbose, color).await;
                agent.polish_original = None;
                turn += 1;
                strip_due = true;
                vocabulary_due = true;
                // Messages queued after the model's last step run next, as
                // their own turn. After an interrupt they
                // return to the composer with any unsent draft instead.
                loop {
                    let (queued, draft) = crate::input::take_leftover();
                    shared.state.lock().unwrap().doubts = crate::input::take_leftover_doubts();
                    let mut restore: Vec<String> = Vec::new();
                    if interrupted {
                        restore.extend(queued);
                    } else if !queued.is_empty() {
                        let next = queued.join("\n\n");
                        if !draft.trim().is_empty() {
                            pending = Some((draft.clone(), draft.len()));
                        }
                        // The next turn takes over a dictation as it starts, but
                        // while the message is polished nothing would show it.
                        if crate::polish::settings(&agent.runtime.app_config).mode != crate::polish::PolishMode::Off {
                            finish_speaking(&shared, &mut pending);
                        }
                        write_out(&user_echo(&next, theme::glyph::USER, theme::MUTED, color));
                        let prompt = match polish_prompt(&agent, &next, None, false, color).await {
                            PolishDecision::Send { prompt, original } => {
                                agent.polish_original = original;
                                prompt
                            }
                            _ => expand_pastes(&next),
                        };
                        interrupted = run_one_interactive_turn(&mut agent, &prompt, verbose, color).await;
                        agent.polish_original = None;
                        turn += 1;
                        continue;
                    }
                    if !draft.trim().is_empty() {
                        restore.push(draft);
                    }
                    if !restore.is_empty() {
                        let text = restore.join("\n");
                        pending = Some((text.clone(), text.len()));
                    }
                    break;
                }
                // `/commands` typed while the turn ran execute now, in order.
                let mut quit = false;
                let commands = crate::input::take_queued_commands();
                if !commands.is_empty() {
                    finish_speaking(&shared, &mut pending);
                }
                for queued in commands {
                    // A blank row after the turn's last output, like a typed command.
                    write_out("\n");
                    write_out(&user_echo(&queued, theme::glyph::USER, theme::MUTED, color));
                    match handle_slash(&mut agent, &queued, color, verbose).await {
                        Ok(true) => {
                            quit = true;
                            break;
                        }
                        Ok(false) => {}
                        Err(err) => out_failure(&err, color),
                    }
                    if let Some(draft) = take_composer_draft() {
                        pending = Some((draft.clone(), draft.len()));
                    }
                }
                if quit {
                    break;
                }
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
                // rustyline leaves the cursor after the hint, then a newline.
                let rows = layout_end_row(&format!("{RAW_PROMPT}{shown}{hint}"), cols) + 2;
                if matches!(action, Some(ComposerAction::ClearScreen | ComposerAction::Transcript | ComposerAction::Suspend)) {
                    fox.settle(rows - 1);
                }
                erase_up(rows + 1);
                pending = saved_input;
                match action {
                    Some(ComposerAction::ClearScreen) => {
                        strip_due = true;
                        theme::clear_screen(color);
                        print_banner_compact(&agent, color);
                    }
                    Some(ComposerAction::Transcript) => {
                        if let Err(err) = handle_slash(&mut agent, "/transcript", color, verbose).await {
                            write_out(&theme::status_err(&format!("{err:#}"), color));
                        }
                    }
                    Some(ComposerAction::Agents) => {
                        if let Err(err) = handle_slash(&mut agent, "/subagents", color, verbose).await {
                            write_out(&theme::status_err(&format!("{err:#}"), color));
                        }
                    }
                    Some(ComposerAction::ClearDraft) => {
                        if let Some((draft, _)) = pending.take() {
                            let _ = editor.add_history_entry(draft.trim());
                        }
                    }
                    Some(ComposerAction::Suspend) => {
                        crate::input::suspend();
                    }
                    Some(ComposerAction::Voice) => talk_next = Some(true),
                    Some(ComposerAction::Attention) => match supervise::attend(&mut agent, verbose, color).await {
                        Ok(true) => break,
                        Ok(false) => {}
                        Err(err) => out_failure(&err, color),
                    },
                    // Printed at the top of the loop.
                    Some(ComposerAction::CatchUp) => {}
                    Some(ComposerAction::Reenter) | None => {}
                }
            }
            Err(ReadlineError::Eof) => {
                let rows = layout_end_row(RAW_PROMPT, cols) + 2;
                fox.settle(rows - 1);
                erase_up(rows + 1);
                break;
            }
            Err(err) => {
                failure = Some(anyhow!("input error: {err}"));
                break;
            }
        }
    }
    keep_history(&mut editor, &history_path);
    // Leaving closes the microphone, whoever was speaking.
    drop(crate::input::take_dictation());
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
    // Say how to come back: sessions persist, which a new user can't know.
    crate::input::set_exit_note(None);
    agent.save_unsaved();
    if let Some(line) = session_saved_line(&agent, false, color) {
        write_out(&format!("\n{line}\n"));
    }
    theme::reset_canvas();
    match failure {
        Some(err) => Err(err),
        None => Ok(()),
    }
}

/// Add this session's new prompts to the history file, after those other
/// terminals added meanwhile. Done as each is sent, so a session that is
/// killed keeps its own.
fn keep_history(editor: &mut Editor<MecchaHelper, DefaultHistory>, path: &Path) {
    let _ = editor.append_history(path);
}

/// `  Session saved · meccha -r <id> · 12k tokens`, printed on every way
/// out of the REPL once the session has messages.
/// `turn_starting`: a prompt is about to be added, so count it as saved.
fn session_saved_line(agent: &Agent, turn_starting: bool, color: bool) -> Option<String> {
    if agent.session.is_none() || (agent.messages.is_empty() && !turn_starting) {
        return None;
    }
    let id: String = agent.session_id.chars().take(8).collect();
    if let Some(why) = &agent.unsaved {
        let line = format!("Session not fully saved: {why} · meccha -r {id} has it up to that point");
        return Some(format!("  {}", theme::paint_hex(theme::WARNING, &line, color)));
    }
    let tokens = agent.state.total_usage().total();
    let mut line = format!("Session saved · meccha -r {id}");
    if tokens > 0 {
        line.push_str(&format!(" · {} tokens", theme::format_tokens(tokens as usize)));
    }
    Some(format!("  {}", theme::paint_hex(theme::MUTED, &line, color)))
}

/// `# lesson`: save a durable lesson and confirm under the echo.
fn remember(agent: &mut Agent, lesson: &str, color: bool) {
    write_out(&user_echo(lesson, "#", theme::MODE_MEMORY, color));
    if lesson.is_empty() {
        write_out(&result_block(&[theme::paint_hex(theme::MUTED, "Type a lesson after #, e.g. # run tests with cargo nextest", color)], color));
        return;
    }
    match evolve::record_lesson_in(&agent.runtime.cwd, lesson, &agent.session_id, &agent.state.memory) {
        Ok(_) => {
            agent
                .system_prompt
                .push_str(&format!("\n- Learned lesson: {lesson}\n"));
            write_out(&result_block(
                &[format!(
                    "{} {}",
                    theme::paint_hex(theme::TEXT, "Remembered", color),
                    theme::paint_hex(theme::MUTED, "· saved to .meccha/memory/notes/feedback.md", color)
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

/// Lines of `!` output shown before `… +N lines`.
const SHELL_PREVIEW_LINES: usize = 10;
/// Output larger than this is also saved to a file whose path is shown.
const SHELL_SAVE_CHARS: usize = 30_000;

/// `! command`: run a shell command directly and show its output under the
/// echo, with a live `Running…` row while it runs (Esc interrupts).
async fn run_shell(agent: &mut Agent, command: &str, color: bool) {
    write_out(&user_echo(command, "!", theme::MODE_SHELL, color));
    if command.is_empty() {
        write_out(&result_block(&[theme::paint_hex(theme::MUTED, "Type a command after !, e.g. ! git status", color)], color));
        return;
    }
    let ctx = agent.tool_context();
    let child = tokio::process::Command::new("bash")
        .arg("-lc")
        .arg(command)
        .current_dir(&ctx.cwd)
        .env("MECCHA", "1")
        .env("MECCHA_SESSION_ID", &ctx.session_id)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn();
    let child = match child {
        Ok(child) => child,
        Err(err) => {
            write_out(&result_block(&[theme::paint_hex(theme::ERROR, &format!("Could not start bash: {err}"), color)], color));
            return;
        }
    };
    let input = crate::input::TurnInput::start(false);
    let session = input.as_ref().map(|input| input.session());
    let started = std::time::Instant::now();
    let mut run = Box::pin(child.wait_with_output());
    let mut ticker = tokio::time::interval(std::time::Duration::from_millis(250));
    let mut outcome = None;
    loop {
        let interrupt = async {
            match session.as_ref() {
                Some(session) => session.wait_interrupt().await,
                None => {
                    let _ = tokio::signal::ctrl_c().await;
                }
            }
        };
        tokio::select! {
            res = &mut run => { outcome = Some(res); break; }
            _ = interrupt => { break; }
            _ = ticker.tick() => {
                if crate::input::set_bottom_line(Some(shell_running_row(started.elapsed().as_secs(), color))) {
                    crate::input::draw_bottom_line();
                }
            }
        }
    }
    drop(run); // kills the child if it is still running
    crate::input::clear_bottom_line();
    drop(input);
    let Some(outcome) = outcome else {
        write_out(&result_block(&[theme::paint_hex(theme::ERROR, "Interrupted", color)], color));
        agent.add_context_message(shell_context(command, "", "", None, true));
        return;
    };
    let output = match outcome {
        Ok(output) => output,
        Err(err) => {
            write_out(&result_block(&[theme::paint_hex(theme::ERROR, &format!("Command failed: {err}"), color)], color));
            return;
        }
    };
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    let saved = if stdout.len() + stderr.len() > SHELL_SAVE_CHARS {
        save_shell_output(&ctx.session_dir, &ctx.cwd, command, &stdout, &stderr)
    } else {
        None
    };
    let width = theme::content_width().saturating_sub(5).max(20);
    let lines = shell_result_lines(&stdout, &stderr, output.status.code(), saved.as_deref(), width, color);
    write_out(&result_block(&lines, color));
    agent.add_context_message(shell_context(command, &stdout, &stderr, output.status.code(), false));
}

/// Most of a `!` command's output the model sees; the rest is elided from the
/// middle so both the start and the (usually decisive) end survive.
const SHELL_CONTEXT_CHARS: usize = 12_000;

/// The context message recording a `!` command the user ran themselves, so
/// follow-ups like "fix that error" work.
pub(crate) fn shell_context(command: &str, stdout: &str, stderr: &str, code: Option<i32>, interrupted: bool) -> String {
    fn clip(text: &str, max: usize) -> String {
        let text = text.trim_end();
        let count = text.chars().count();
        if count <= max {
            return text.to_string();
        }
        let head: String = text.chars().take(max / 2).collect();
        let tail: String = text.chars().skip(count - max / 2).collect();
        format!("{head}\n[… {} characters omitted …]\n{tail}", count - max)
    }
    let mut out = format!(
        "<user-shell-command>\nThe user ran this shell command themselves (not a tool call):\n$ {command}\n"
    );
    if interrupted {
        out.push_str("The user interrupted it before it finished.\n");
    } else {
        if !stdout.trim().is_empty() {
            out.push_str(&format!("<stdout>\n{}\n</stdout>\n", clip(stdout, SHELL_CONTEXT_CHARS)));
        }
        if !stderr.trim().is_empty() {
            out.push_str(&format!("<stderr>\n{}\n</stderr>\n", clip(stderr, SHELL_CONTEXT_CHARS / 2)));
        }
        match code {
            Some(code) => out.push_str(&format!("Exit code: {code}\n")),
            None => out.push_str("Terminated by a signal.\n"),
        }
    }
    out.push_str("</user-shell-command>");
    out
}

#[cfg(test)]
mod shell_context_tests {
    use super::shell_context;

    #[test]
    fn records_command_output_and_exit() {
        let text = shell_context("cargo test", "ok\n", "warn\n", Some(1), false);
        assert!(text.contains("$ cargo test"));
        assert!(text.contains("<stdout>\nok\n</stdout>"));
        assert!(text.contains("<stderr>\nwarn\n</stderr>"));
        assert!(text.contains("Exit code: 1"));
    }

    #[test]
    fn elides_the_middle_of_huge_output() {
        let big = "x".repeat(50_000);
        let text = shell_context("yes", &big, "", Some(0), false);
        assert!(text.len() < 20_000);
        assert!(text.contains("characters omitted"));
    }
}

/// `Running… (3s · esc to interrupt)` for the live row under a `!` command.
fn shell_running_row(secs: u64, color: bool) -> String {
    format!(
        "  {}  {}",
        theme::paint_hex(theme::MUTED, theme::glyph::RESULT, color),
        theme::paint_hex(theme::MUTED, &format!("Running… ({secs}s · esc to interrupt)"), color)
    )
}

fn save_shell_output(session_dir: &Path, cwd: &Path, command: &str, stdout: &str, stderr: &str) -> Option<String> {
    let dir = session_dir.join("tool-output");
    std::fs::create_dir_all(&dir).ok()?;
    let path = dir.join(format!("shell-{}.txt", uuid::Uuid::new_v4().simple()));
    let mut text = format!("$ {command}\n\n{stdout}");
    if !stderr.is_empty() {
        text.push_str(&format!("\n\nstderr:\n{stderr}"));
    }
    std::fs::write(&path, text).ok()?;
    Some(theme::display_path(&path.display().to_string(), cwd))
}

/// The rows shown under a `!` command: the first lines of output (stderr
/// muted), `… +N lines`, a non-zero exit code, and where the full output went.
pub(crate) fn shell_result_lines(
    stdout: &str,
    stderr: &str,
    code: Option<i32>,
    saved: Option<&str>,
    width: usize,
    color: bool,
) -> Vec<String> {
    let failed = code != Some(0);
    let clean = |l: &str| strip_ansi(&l.replace('\t', "    ").replace('\r', ""));
    let out: Vec<String> = stdout.trim().lines().map(clean).collect();
    let err: Vec<String> = stderr.trim().lines().map(clean).collect();
    // Errors usually come last and matter most: keep the tail of stderr and
    // give stdout the rest of the preview.
    let err_show = err.len().min(if out.is_empty() { SHELL_PREVIEW_LINES } else { 4 });
    let out_show = out.len().min(SHELL_PREVIEW_LINES - err_show);
    let more = |n: usize| theme::paint_hex(theme::MUTED, &theme::more_lines(n), color);
    let mut lines: Vec<String> = out[..out_show]
        .iter()
        .map(|l| theme::paint_hex(theme::TEXT, &theme::truncate_visible(l, width), color))
        .collect();
    if out.len() > out_show {
        lines.push(more(out.len() - out_show));
    }
    if err.len() > err_show {
        lines.push(more(err.len() - err_show));
    }
    let err_hex = if failed { theme::ERROR } else { theme::MUTED };
    lines.extend(
        err[err.len() - err_show..]
            .iter()
            .map(|l| theme::paint_hex(err_hex, &theme::truncate_visible(l, width), color)),
    );
    if lines.is_empty() {
        lines.push(theme::paint_hex(theme::MUTED, "(No output)", color));
    }
    match code {
        Some(0) => {}
        Some(code) => lines.push(theme::paint_hex(theme::ERROR, &format!("Exit code {code}"), color)),
        None => lines.push(theme::paint_hex(theme::ERROR, "Killed by a signal", color)),
    }
    if let Some(path) = saved {
        let label = "Full output: ";
        let fitted = theme::fit_path(path, width.saturating_sub(label.len()));
        lines.push(theme::paint_hex(theme::MUTED, &format!("{label}{fitted}"), color));
    }
    lines
}

fn print_config_warnings(agent: &Agent, color: bool, fox: &mut WelcomeFox) {
    for warning in &agent.runtime.loaded.warnings {
        let text = theme::status_warn(warning, color);
        write_out(&text);
        fox.printed(&text);
    }
}

#[allow(dead_code)]
pub(crate) fn _keep(_: AgentEvent, _: Arc<InteractivePrompter>) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pasted_text_keeps_its_indentation() {
        let echo = user_echo("why?\n  File \"a.py\", line 1\n    x = 1\n\tdone", ">", theme::MUTED, false);
        let rows: Vec<&str> = echo.lines().collect();
        assert_eq!(rows, vec!["> why?", "    File \"a.py\", line 1", "      x = 1", "      done"]);
        let long: String = (1..=40).map(|i| format!("line {i}\n")).collect();
        let rows: Vec<String> = user_echo(&long, ">", theme::MUTED, false).lines().map(str::to_string).collect();
        assert_eq!(rows.len(), ECHO_MAX_ROWS);
        assert_eq!(rows[ECHO_MAX_ROWS - 1], "  … +29 lines (ctrl+o to see all)");
        // Wrapped rows of an indented line stay under its text.
        assert_eq!(wrap_indented("    aaaa bbbb", 12), vec!["    aaaa", "    bbbb"]);
    }

    #[test]
    fn shell_output_previews_head_and_error_tail() {
        let out: String = (1..=30).map(|i| format!("{i}\n")).collect();
        let lines = shell_result_lines(&out, "ls: nope\n", Some(2), None, 60, false);
        assert_eq!(lines[0], "1");
        assert!(lines.contains(&"… +21 lines".to_string()));
        assert!(lines.contains(&"ls: nope".to_string()));
        assert_eq!(lines.last().unwrap(), "Exit code 2");
        assert!(!lines.iter().any(|l| l.contains("stdout:") || l.contains("Exit code: ")));
        let lines = shell_result_lines("", "", Some(0), Some("/very/long/path/to/the/session/tool-output/shell-abc.txt"), 30, false);
        assert_eq!(lines[0], "(No output)");
        assert!(lines[1].starts_with("Full output: …/"));
        assert!(theme::str_width(&lines[1]) <= 30);
    }

    #[test]
    fn placeholders_never_assume_project_tooling() {
        for turn in 0..8 {
            let text = placeholder(turn, Some("src/app.py"), Workspace::Project, None);
            assert!(!text.contains("lint"), "{text}");
            assert!(!placeholder(turn, None, Workspace::Project, None).contains('@'));
            let home = placeholder(turn, Some("src/app.py"), Workspace::Home, None);
            assert!(!home.contains("codebase") && !home.contains('@'), "{home}");
        }
    }

    #[test]
    fn missing_mentions_only_count_paths() {
        let dir = std::env::temp_dir().join(format!("meccha-mentions-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/main.rs"), "fn main() {}").unwrap();
        let found = missing_mentions(
            "explain @src/main.rs, @src/main.rs#L1-2 and @src/ and @nope.rs. ask @team or me@x.io about @src/gone/",
            &dir,
        );
        assert_eq!(found, vec!["nope.rs".to_string(), "src/gone/".to_string()]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn placeholder_says_how_to_start_without_a_provider() {
        let problem = crate::setup::ProviderProblem::NotConfigured;
        let text = placeholder(0, None, Workspace::Project, Some(&problem));
        assert_eq!(text, "Type /provider to connect a model, or ask anything to start");
    }

    #[test]
    fn lighten_moves_toward_white() {
        assert_eq!(lighten("000000", 0.5), "808080");
        assert_eq!(lighten("#ffffff", 0.3), "ffffff");
    }
}
