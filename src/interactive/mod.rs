//! Interactive terminal session: line editing, streaming output, permission and
//! question prompts, and slash commands.

use crate::agent::{Agent, AgentEvent};
use crate::config::{PermissionMode, VERSION};
use crate::evolve;
use crate::permissions::permission_target;
use crate::render::{render_events, OutputFormat, RenderOptions};
use crate::sessions::{export_markdown, list_sessions, SessionStore};
use crate::input::expand_pastes;
use crate::live::{self, page};
use crate::line::{State, Working};
use crate::theme;
use crate::tools::{rewind_checkpoints, undo_last_checkpoint, SubagentRecord};
use crate::ui::{PermissionChoice, Prompter};
use meccha_sys::proc::SpawnGroup as _;
use anyhow::{anyhow, Result};
use serde_json::{json, Value};
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::mpsc::unbounded_channel;

pub fn term_color_enabled(no_color: bool) -> bool {
    crate::live::on() || theme::styling_enabled(no_color, std::io::stdout().is_terminal())
}

pub(crate) fn write_out(text: &str) {
    crate::input::write_stdout(text);
}


mod commands;
mod config_page;
mod look_ui;
pub(crate) mod memory_entries;
mod memory_page;
mod status;
mod provider_setup;
pub(crate) mod complete;
mod prompter;
mod views;
mod missions;
pub(crate) mod allow;
mod inbox;
pub(crate) mod talk_ui;
mod inbox_page;
mod mission_page;
pub(crate) mod overlay;
pub(crate) mod voice_ui;
pub(crate) mod browser_ui;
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
pub(crate) use prompter::{format_answers, markdown_preview, PermissionWords, Question, DISMISSED};
pub(crate) use views::{expand_command_body, pluralize};
pub(crate) use commands::{modes_here, use_model};
use commands::*;
use look_ui::*;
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
    settle(agent).await;
    let live = crate::live::on();
    if live {
        crate::live::turn_begins();
    }
    // Theirs to have back, should it not come to the model.
    let theirs = agent.typed.as_deref().or(agent.polish_original.as_deref()).unwrap_or(prompt).trim().to_string();
    agent.took_prompt = false;
    let (tx, rx) = unbounded_channel();
    let opts = RenderOptions {
        format: if live { OutputFormat::StreamJson } else { OutputFormat::Text },
        include_partial: live,
        verbose,
        interactive: true,
        color,
        cwd: agent.runtime.cwd.clone(),
    };
    let mut renderer = tokio::spawn(render_events(rx, opts));
    publish_mode(agent);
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
    let ends = live.then(|| tx.clone());
    let interrupted = {
        let input = crate::input::TurnInput::start(true);
        let maybe_tx = Some(tx);
        let mut end = None;
        let mut run = Box::pin(agent.run_turn(prompt, &maybe_tx));
        let interrupted;
        if let Some(input) = input.as_ref() {
            let session = input.session();
            tokio::select! {
                // Told to stop before it began: it does not begin.
                biased;
                _ = session.wait_interrupt() => {
                    interrupted = true;
                }
                result = &mut run => {
                    interrupted = result.subtype == "interrupted";
                    failed = result.is_error && !interrupted;
                    end = Some(result);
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
        if interrupted {
            agent.state.account.broken_off();
        }
        let unsent = interrupted && !agent.took_prompt && !theirs.is_empty();
        if unsent && live {
            crate::live::draft(&theirs);
        } else if unsent {
            set_composer_draft(theirs);
        }
        if let Some(ends) = ends {
            // The last word of the turn, should it not have come to it. One
            // counts.
            let end = end.unwrap_or_else(|| {
                let account = agent.state.account.take();
                crate::agent::TurnResult { account, ..crate::agent::TurnResult::new(&crate::live::session(), if unsent { "not_sent" } else { "interrupted" }, false) }
            });
            let _ = ends.send(AgentEvent::Result(end));
        }
        drop(maybe_tx);
        // Restore the terminal before printing the summary or next prompt.
        drop(input);
        interrupted
    };
    if interrupted {
        agent.abort_interrupted_turn();
    }
    if live {
        // It goes on for the helpers that work in the background.
        crate::live::turn_told().await;
        crate::live::state::watch(agent);
        return after_turn(agent, started, failed, interrupted, color);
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
    // A live session's `result` says it.
    if interrupted && !live::on() {
        write_out(&crate::render::interrupted_line(color));
    }
    after_turn(agent, started, failed, interrupted, color)
}

/// What follows every turn. Returns `interrupted`.
fn after_turn(agent: &mut Agent, started: std::time::Instant, failed: bool, interrupted: bool, color: bool) -> bool {
    // The turn may have created `.meccha/` (notes, skills, agent memory).
    crate::context::exclude_private_dir_from_git(&agent.runtime.cwd);
    // A turn that finished the mission ends review first.
    if let Some(block) = supervise::mission_ending(agent, color) {
        if let Some(mission) = agent.state.mission.lock().unwrap().clone().filter(|_| !crate::live::on()) {
            crate::finish::celebrate(&mission, color);
        }
        write_out(&format!("\n{block}"));
    }
    supervise::turn_ended(agent, started.elapsed(), failed);
    interrupted
}


/// A turn of instructions that stand for `line`, the command the person
/// typed (empty when Meccha starts it by itself).
pub(crate) async fn run_command_turn(agent: &mut Agent, line: &str, prompt: &str, verbose: bool, color: bool) -> bool {
    agent.typed = Some(line.trim().to_string());
    let interrupted = run_one_interactive_turn(agent, prompt, verbose, color).await;
    agent.typed = None;
    interrupted
}

pub(crate) async fn run_one_interactive_turn_with(
    agent: &mut Agent,
    line: &str,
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
    let model = agent.model.clone();
    run_command_turn(agent, line, prompt, verbose, color).await;
    agent.allowed_tools = previous_tools;
    // Another one chosen meanwhile stays.
    if agent.model == model {
        agent.model = previous_model;
    }
}


/// The line above the prompt shows the agent's permission mode, and
/// Shift+Tab changes it.
fn publish_mode(agent: &Agent) {
    let bypass_allowed = agent.runtime.initial_permission_mode == PermissionMode::BypassPermissions
        || agent.permissions.chosen_mode() == PermissionMode::BypassPermissions;
    crate::input::set_turn_mode(agent.permissions.clone(), bypass_allowed, mode_label);
    if crate::live::on() {
        crate::live::state::watch(agent);
    }
}

/// Run `work` with the prompt live under a row that says what goes on;
/// `news` keeps the row and the line up to date. `None`: Esc stopped it.
pub(crate) async fn while_working<T>(
    work: impl std::future::Future<Output = T>,
    mut working: Working,
    news: impl Fn(&mut Working),
) -> Option<T> {
    let input = crate::input::TurnInput::start(true);
    let session = input.as_ref().map(|input| input.session());
    let since = working.started;
    let mut tick = tokio::time::interval(std::time::Duration::from_millis(250));
    let stopped = async {
        match &session {
            Some(session) => session.wait_interrupt().await,
            None => drop(tokio::signal::ctrl_c().await),
        }
    };
    tokio::pin!(work, stopped);
    let outcome = loop {
        tokio::select! {
            result = &mut work => break Some(result),
            _ = &mut stopped => break None,
            _ = tick.tick() => {
                news(&mut working);
                crate::composer::work(working.clone(), State::Working { since });
                crate::input::draw_bottom_line();
            }
        }
    };
    if input.is_none() {
        crate::composer::show(false);
    }
    outcome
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
    let band = color && !theme::monochrome() && theme::depth() > theme::Depth::Ansi16;
    let mut out = String::new();
    let body_w = width.saturating_sub(4).max(10);
    let mut first = true;
    let text = crate::composer::paste::shown(text);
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
        if band {
            out.push_str(&theme::paint_bg(marker_hex, theme::BAND, &format!("{lead} "), true));
            out.push_str(&theme::paint_bg(theme::INACTIVE, theme::BAND, &format!("{part}{pad}"), true));
        } else {
            out.push_str(&theme::paint_hex(marker_hex, &format!("{lead} "), color));
            out.push_str(&theme::paint_hex(theme::INACTIVE, &part, color));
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

/// One line under what was typed: what came of it.
pub(crate) fn out_result(text: &str, failed: bool, color: bool) {
    if live::on() {
        return if failed { out_err(text, color) } else { page::note(text) };
    }
    write_out(&result_block(&[theme::paint_hex(if failed { theme::ERROR } else { theme::MUTED }, text, color)], color));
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
        .take(1000)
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
    let used = estimate as f64 / agent.window().max(1) as f64;
    let left = (((0.8 - used) / 0.8) * 100.0).clamp(0.0, 100.0).round() as usize;
    if left > 20 {
        return None;
    }
    let hex = if left <= 5 { theme::ERROR } else { theme::WARNING };
    Some((format!("Context left until auto-compact: {left}%"), hex))
}

/// Commands that set Meccha up, or only say how it stands. They need no end
/// of the turn: a running one makes room for them between two steps, and at
/// once while it waits for a server that does not answer.
pub(crate) fn sets_up(line: &str) -> bool {
    const SETUP: &[&str] = &["provider", "model", "config", "permissions", "appearance", "status", "context", "cost"];
    crate::input::names_command(line) && SETUP.contains(&own_or_builtin(line).as_str())
}

/// Of those, the ones that change who answers: a call that has brought
/// nothing yet is dropped for them.
pub(crate) fn changes_server(line: &str) -> bool {
    crate::input::names_command(line) && matches!(own_or_builtin(line).as_str(), "provider" | "model")
}

/// The command `line` calls, by its own name; empty for one of the user's.
fn own_or_builtin(line: &str) -> String {
    let name = line.trim_start_matches('/').split_whitespace().next().unwrap_or("");
    let command = canonical_command(name);
    let theirs = complete::published().iter().any(|e| e.command_plain() == name && !complete::command_exists(e.command()));
    if theirs { String::new() } else { command }
}

/// Run a line that [`sets_up`] in the middle of a turn, between two calls.
pub(crate) fn set_up_now(agent: &mut Agent, line: &str) {
    let color = crate::panel::color();
    let sent = crate::live::on().then(|| crate::live::command_begins(crate::live::waiting::line_taken(line)));
    if sent.is_none() {
        write_out(&format!("\n{}", user_echo(line, theme::glyph::USER, theme::MUTED, color)));
    }
    let verbose = agent.runtime.verbose;
    let done = tokio::task::block_in_place(|| tokio::runtime::Handle::current().block_on(handle_slash(agent, line, color, verbose)));
    if let Err(err) = done {
        out_failure(&err, color);
    }
    if let Some(sent) = sent {
        sent.end();
    }
    publish_mode(agent);
}

/// Run a line that only looks, on a copy of the agent while it works.
pub(crate) async fn look_up(agent: &mut Agent, line: &str) {
    let (color, verbose) = (crate::panel::color(), agent.runtime.verbose);
    if let Err(err) = handle_slash(agent, line, color, verbose).await {
        out_failure(&err, color);
    }
}

/// The first prompt waits for what the server says about itself: which
/// window, tools and prompt the session gets. Mostly that is long there.
async fn settle(agent: &mut Agent) {
    let Some(opening) = &agent.opening else { return };
    if !opening.is_answered() {
        let answered = opening.answered();
        let host = url_host(&agent.runtime.provider.config.base_url);
        let changed = async {
            tokio::select! {
                _ = answered => {}
                _ = crate::input::command_waits(changes_server) => {}
            }
        };
        while_working(changed, Working::new(&format!("Asking {host} what it offers"), "esc to go on without"), |_| {}).await;
    }
    agent.settle();
}

/// A mission that was at work when its session ended (the program was killed,
/// the computer went down): nothing goes on until somebody says so.
fn cut_off_mission(agent: &Agent) -> Option<&'static str> {
    let cut_off = agent.state.mission.lock().unwrap().as_ref().is_some_and(|m| m.status == "active" && !m.goal.trim().is_empty());
    cut_off.then_some("The mission here is not finished, and nothing of it is lost · /mission resume goes on with it")
}

/// Say it under the open prompt when the server is not there. A turn that
/// has begun says it itself.
fn tell_unreachable(agent: &Agent, color: bool) {
    let Some(answered) = agent.opening.as_ref().map(|o| o.answered()) else { return };
    let (reach, model) = (agent.runtime.provider.reach.clone(), agent.model.clone());
    tokio::spawn(async move {
        answered.await;
        let Some(trouble) = reach.shut(&model) else { return };
        let row = format!("{} {}", theme::paint_hex(theme::WARNING, theme::glyph::WARN, color), theme::paint_hex(theme::MUTED, &format!("{} · start it, or /provider for another", trouble.retry.reason), color));
        for _ in 0..50 {
            if crate::input::turn_running() || crate::composer::say(&format!("  {row}")) {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        }
    });
}

/// The interactive session between turns.
struct Repl {
    agent: Agent,
    verbose: bool,
    color: bool,
    composer: Arc<std::sync::Mutex<crate::composer::Composer>>,
    /// Counts model turns only, so the placeholder changes after real work
    /// and not after `/help` or `!ls`.
    turn: usize,
    /// Set when the prompt holds a polished text the person chose to edit
    /// (preview mode): what they originally typed.
    polish_edit: Option<String>,
    /// The open-work strip is printed again after every model turn, but
    /// after a command or a cleared screen only when it changed, so `/cost`,
    /// `/tasks`, `!ls` don't each repeat it.
    strip_due: bool,
    /// Background commands running when the prompt last opened: one that
    /// ends before the next model turn is announced in one quiet line.
    watched: Vec<String>,
    vocabulary_due: bool,
    /// The person stopped the last turn: what they had queued waits for
    /// them.
    stopped: bool,
    /// Tells of old copies for undoing, once somebody has looked.
    old_copies: Option<std::sync::mpsc::Receiver<String>>,
}

/// Run the interactive session. `initial` (the prompt from the command line,
/// `meccha "…"`) is submitted as the first turn, as if typed.
pub async fn run_repl(agent: Agent, verbose: bool, color: bool, mut initial: Option<String>) -> Result<()> {
    crate::input::install_exit_handlers();
    // What is typed while nothing reads keys stays unseen until something
    // does.
    let _quiet = crate::input::quiet_typeahead();
    let composer = crate::composer::session();
    {
        let mut composer = crate::composer::lock(&composer);
        composer.color = color;
        composer.history = crate::composer::history::History::load(&agent.runtime.config_dir.join("history.txt"));
    }
    // Typed while the terminal was asked for its colors.
    let (sent, draft) = crate::input::typed_ahead();
    let mut kept: Vec<String> = Vec::new();
    match initial {
        Some(_) => kept.extend(sent),
        None => initial = sent,
    }
    kept.extend((!draft.is_empty()).then_some(draft));
    if !kept.is_empty() {
        crate::composer::lock(&composer).editor.set(kept.join("\n"));
    }
    publish_commands(&all_slash_entries(&agent));
    let saved = &agent.runtime.app_config;
    if !crate::live::on() {
        theme::open_session(saved);
    }
    crate::dictate::configure(saved);
    crate::voice_mode::runs_here();
    crate::tools::browser::keep_logins(saved.browser.as_ref());
    crate::context::exclude_private_dir_from_git(&agent.runtime.cwd);
    let mut fox = if crate::live::on() {
        crate::live::open(&agent);
        None
    } else {
        if color && theme::active_canvas().is_some() {
            theme::clear_screen(color);
        }
        Some(print_banner(&agent, color))
    };
    print_config_warnings(&agent, color, &mut fox);
    // A running daemon's missions and agents join this session's views.
    let log = agent.session.as_ref().map(|s| s.path.clone());
    crate::panel::set_source(agent.state.clone(), &agent.runtime.cwd, color, log.as_deref(), &[]);
    crate::daemon::client::attach(agent.state.clone());
    // Presence, notifications, the title; the catch-up when you come back.
    let _watcher = supervise::start(&agent);
    // Daemon missions changed since you last looked: the catch-up, or the
    // digest notice.
    if let Some(text) = supervise::opening_note(&agent, color) {
        write_out(&text);
        if let Some(fox) = &mut fox {
            fox.printed(&text);
        }
    }
    tell_unreachable(&agent, color);
    agent.hear_what_was_left();
    if let Some(text) = cut_off_mission(&agent) {
        if crate::live::on() {
            crate::live::notice(text);
        } else {
            out_note(text, color);
        }
    }
    let mut repl = Repl {
        agent,
        verbose,
        color,
        composer,
        turn: 0,
        polish_edit: None,
        strip_due: true,
        watched: Vec::new(),
        vocabulary_due: true,
        stopped: false,
        old_copies: None,
    };
    repl.run(initial.filter(|line| !line.trim().is_empty()), fox).await;
    crate::composer::show(false);
    let mut agent = repl.agent;
    // Nothing reads what a review would still find.
    agent.state.review.forget(&agent.session_id);
    // Leaving closes the microphone, whoever was speaking.
    crate::composer::lock(&crate::composer::session()).voice = None;
    crate::voice_mode::stop();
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
    crate::tools::browser::close().await;
    crate::tools::computer::release_all();
    // Say how to come back: sessions persist, which a new user can't know.
    crate::input::set_exit_note(None);
    agent.save_unsaved();
    if let Some(session) = agent.session.as_ref().filter(|_| live::on()) {
        // A program may open one only to ask what there is.
        session.remove_unused();
    }
    if let Some(line) = session_saved_line(&agent, false, color).filter(|_| !crate::live::on()) {
        write_out(&format!("\n{line}\n"));
    }
    theme::reset_canvas();
    Ok(())
}

impl Repl {
    async fn run(&mut self, mut initial: Option<String>, mut fox: Option<WelcomeFox>) {
        let mut shown_strip: Option<String> = None;
        let (color, verbose) = (self.color, self.verbose);
        loop {
            // What was sent while the last thing ran goes first, in order.
            if let Some(quit) = self.run_waiting().await {
                if quit {
                    return;
                }
                continue;
            }
            // A signal (terminal closed, `kill`) exits from another thread; it
            // prints the same resume hint as a normal exit.
            crate::input::set_exit_note(session_saved_line(&self.agent, false, color));
            self.tell_ended_commands();
            self.tell_old_copies();
            // Back after a while, and long-running work changed.
            // (The ledger is cloned first: building the rows reads attention,
            // which takes the mission lock.)
            let mission = self.agent.state.mission.lock().unwrap().clone();
            if crate::catchup::due(mission.as_ref()) {
                if let Some(block) = supervise::catchup_block(&self.agent, color) {
                    write_out(&format!("\n{block}"));
                }
            }
            let strip = workflow_strip(&self.agent, color);
            if !crate::live::on() && (self.strip_due || strip != shown_strip) {
                if let Some(strip) = &strip {
                    write_out(strip);
                }
            }
            shown_strip = strip;
            self.strip_due = false;
            self.prepare_prompt();
            if let Some(fox) = fox.take() {
                fox.wake();
            }
            let asked = match initial.take() {
                Some(line) => {
                    crate::composer::lock(&self.composer).history.add(line.trim());
                    Some(crate::composer::Asked::Send(line.trim().to_string()))
                }
                None => {
                    let watch = BackgroundWatch::start(self.agent.state.clone(), self.watched.clone(), color);
                    let _warm = self.agent.keep_warm();
                    let asked = crate::composer::read();
                    let shown = watch.finish();
                    self.watched.retain(|id| !shown.contains(id));
                    asked
                }
            };
            use crate::composer::Asked;
            let command = match asked {
                None | Some(Asked::Exit) => return,
                Some(Asked::Send(line)) => {
                    if self.submit(&line, true).await {
                        return;
                    }
                    continue;
                }
                Some(Asked::Said(words)) => {
                    self.send(&words, false).await;
                    continue;
                }
                Some(Asked::ClearScreen) => {
                    crate::composer::show(false);
                    self.strip_due = true;
                    theme::clear_screen(color);
                    print_banner_compact(&self.agent, color);
                    continue;
                }
                Some(Asked::Suspend) => {
                    crate::input::suspend();
                    continue;
                }
                Some(Asked::Edit) => {
                    crate::composer::edit_draft(&self.composer);
                    continue;
                }
                Some(Asked::Attention) => {
                    crate::composer::show(false);
                    match supervise::attend(&mut self.agent, verbose, color).await {
                        Ok(true) => return,
                        Ok(false) => {}
                        Err(err) => out_failure(&err, color),
                    }
                    continue;
                }
                Some(Asked::StopWatching) => {
                    crate::tools::watch::stop(&self.agent.session_id);
                    crate::tools::record::stop(&self.agent.session_id);
                    continue;
                }
                Some(Asked::Transcript) => "/transcript",
                Some(Asked::Agents) => "/subagents",
                // Said at the top of the loop.
                Some(Asked::CatchUp | Asked::Stop) => continue,
            };
            crate::composer::show(false);
            if let Err(err) = handle_slash(&mut self.agent, command, color, verbose).await {
                out_err(&format!("{err:#}"), color);
            }
        }
    }

    /// Run what was sent while something else ran: the messages as one turn,
    /// then a command, a `!` line or a lesson. `None`: nothing waits.
    async fn run_waiting(&mut self) -> Option<bool> {
        if crate::live::on() {
            return self.run_sent().await;
        }
        if !self.stopped {
            let messages: Vec<String> = crate::composer::lock(&self.composer).messages.drain(..).collect();
            if !messages.is_empty() {
                return Some(self.submit(&messages.join("\n\n"), false).await);
            }
        }
        let next = crate::input::take_first_command()?;
        Some(self.submit(&next, false).await)
    }

    /// The same for what a program sends, which hears how each thing ended.
    async fn run_sent(&mut self) -> Option<bool> {
        use crate::live::{self, waiting::Next};
        let quit = match live::waiting::next()? {
            Next::Settings => {
                live::state::apply(&mut self.agent).await;
                false
            }
            Next::Line { id, line } => {
                let command = live::command_begins(id);
                let quit = self.submit(&line, false).await;
                // Whoever asks after the command's end is told of what it left.
                live::state::watch(&self.agent);
                command.end();
                quit
            }
            Next::Message { text, fresh } => {
                self.send(&text, fresh).await;
                // Nothing came of it: it still ends.
                live::end_turn("not_sent");
                false
            }
        };
        live::state::watch(&self.agent);
        Some(quit)
    }

    /// Ended while a command ran, or before the prompt was there to say it.
    fn tell_ended_commands(&mut self) {
        let ended: Vec<(String, String)> = {
            let tasks = self.agent.state.background.lock().unwrap();
            self.watched.iter().filter_map(|id| tasks.get(id).map(|t| (id.clone(), t.status.lock().unwrap().clone()))).collect()
        };
        if let Some(line) = background_finished_line(&ended, composer_width(), self.color) {
            write_out(&format!("\n{line}\n"));
            crate::alerts::background_finished(strip_ansi(&line).trim());
        }
        if let Some(note) = self.agent.state.review.take_note() {
            write_out(&format!("\n{}\n", review_line(&note, composer_width(), self.color)));
        }
        self.watched = running_background(&self.agent).into_iter().map(|t| t.id).collect();
    }

    /// Old copies nobody needs, said once ever, after an answer. A line and
    /// no question: whoever types on must not answer it by that.
    fn tell_old_copies(&mut self) {
        use crate::daemon::janitor::copies;
        if self.turn == 0 {
            return;
        }
        let state_dir = crate::daemon::state_dir();
        let looked = self.old_copies.get_or_insert_with(|| copies::look_beside(state_dir.clone(), crate::sessions::sessions_root()));
        let Some(text) = looked.try_recv().ok().filter(|_| copies::say_once(&state_dir)) else { return };
        if live::on() {
            live::notice(&text);
        } else {
            out_note(&text, self.color);
        }
    }

    /// What the prompt offers and says when it opens.
    fn prepare_prompt(&mut self) {
        // One that was stopped before the model had it.
        if let Some(draft) = take_composer_draft() {
            self.give_back(&draft);
        }
        let agent = &self.agent;
        publish_mode(agent);
        publish_commands(&all_slash_entries(agent));
        if crate::live::on() {
            if self.vocabulary_due && crate::dictate::settings().on {
                self.vocabulary_due = false;
                refresh_vocabulary(agent, &gather_files(&agent.runtime.cwd));
            }
            return;
        }
        let files = gather_files(&agent.runtime.cwd);
        let problem = crate::setup::provider_problem(&agent.runtime.provider.config, &agent.runtime.provider_source);
        let around = crate::composer::Around {
            placeholder: placeholder(
                self.turn,
                example_file(&agent.runtime.cwd, &files).as_deref(),
                workspace_kind(&agent.runtime.cwd, &files),
                problem.as_ref(),
            ),
            placeholder_short: problem.as_ref().map(|p| p.placeholder_short()),
            context_note: context_note(agent),
        };
        if self.vocabulary_due && crate::dictate::settings().on {
            self.vocabulary_due = false;
            refresh_vocabulary(agent, &files);
        }
        crate::composer::lock(&self.composer).around = around;
    }

    /// Put a text back into the prompt, before what was typed since.
    fn give_back(&self, text: &str) {
        if crate::live::on() {
            return crate::live::draft(text);
        }
        let mut composer = crate::composer::lock(&self.composer);
        let typed = std::mem::take(&mut composer.editor.text);
        composer.editor.set(if typed.trim().is_empty() { text.to_string() } else { format!("{text}\n{typed}") });
    }

    /// Do what a sent line asks for. `typed`: it was sent from the waiting
    /// prompt. Returns true to leave Meccha.
    async fn submit(&mut self, line: &str, typed: bool) -> bool {
        let (color, verbose) = (self.color, self.verbose);
        let expanded = expand_pastes(line);
        let text = expanded.trim();
        let new = crate::composer::needs_echo();
        let echo = |line: &str| {
            if new {
                write_out(&format!("\n{}", user_echo(line, theme::glyph::USER, theme::MUTED, color)));
            }
        };
        let other = text == "?" || text.starts_with(['#', '!']) || crate::input::names_command(text);
        if other {
            // These print, ask and open things of their own, so an open
            // microphone would not be seen.
            crate::composer::finish_speaking();
        }
        if text == "?" {
            echo(line);
            if live::on() {
                say_help(&all_slash_entries(&self.agent), "");
            } else {
                print_lines(&help_lines(out_width(), color));
            }
            return false;
        }
        if let Some(lesson) = text.strip_prefix('#') {
            write_out("\n");
            remember(&mut self.agent, lesson.trim(), new, color);
            return false;
        }
        if let Some(command) = text.strip_prefix('!') {
            write_out("\n");
            run_shell(&mut self.agent, command.trim(), new, color).await;
            return false;
        }
        if crate::input::names_command(text) {
            echo(line);
            let name = text[1..].split_whitespace().next().unwrap_or("");
            // A new session or cleared screen shows its open work again.
            self.strip_due |= matches!(complete::canonical_command(name).as_str(), "clear" | "appearance" | "resume");
            crate::composer::show(false);
            let outcome = handle_slash(&mut self.agent, text, color, verbose).await;
            match outcome {
                Ok(true) => return true,
                Ok(false) => {}
                Err(err) => out_failure(&err, color),
            }
            if crate::live::on() {
                if let Some(draft) = take_composer_draft() {
                    crate::live::draft(&draft);
                }
                return false;
            }
            let mut composer = crate::composer::lock(&self.composer);
            // A rewound prompt comes back for editing.
            if let Some(draft) = take_composer_draft() {
                composer.editor.set(draft);
            }
            if take_talk_request() {
                composer.talk();
            }
            return false;
        }
        self.send(line, typed).await;
        false
    }

    /// Told to stop before its turn began: then `line` is given back.
    fn stopped_before(&self, line: &str) -> bool {
        let stopped = crate::live::on() && crate::live::waiting::stopped();
        if stopped {
            self.give_back(line);
        }
        stopped
    }

    /// Give a message to the agent and let it work.
    async fn send(&mut self, line: &str, typed: bool) {
        if self.stopped_before(line) {
            return;
        }
        let (color, verbose) = (self.color, self.verbose);
        let expanded = expand_pastes(line);
        let text = expanded.trim();
        // A provider that cannot work would only fail the turn: connect one
        // first, then send. Esc puts the prompt back untouched.
        if crate::setup::provider_problem(&self.agent.runtime.provider.config, &self.agent.runtime.provider_source).is_some()
            && picker_available()
            && !connect_provider(&mut self.agent, Some("Connect a provider to send this prompt"), color).await
        {
            self.give_back(line);
            return;
        }
        if crate::composer::needs_echo() {
            write_out(&format!("\n{}", user_echo(line, theme::glyph::USER, theme::MUTED, color)));
        }
        if typed {
            // Say up front when an @mention names nothing, instead of
            // leaving it to the model to discover.
            let missing = missing_mentions(text, &self.agent.runtime.cwd);
            if !missing.is_empty() {
                let names: Vec<String> = missing.iter().map(|m| format!("@{m}")).collect();
                let line = format!("Not found: {} · sent as written", names.join(", "));
                out_result(&line, false, color);
            }
        }
        // Translate it into a clear prompt (`crate::polish`). What was typed
        // while Meccha worked goes out as typed.
        settle(&mut self.agent).await;
        crate::pace::mark("settled");
        // However this one goes out, the next is not the edited one.
        let edited = self.polish_edit.take().is_some();
        let decision = if typed {
            polish_prompt(&self.agent, line, edited, color).await
        } else {
            self.agent.state.review.pause().await;
            PolishDecision::Send { prompt: expanded.clone(), original: None }
        };
        let prompt = match decision {
            PolishDecision::Send { prompt, original } => {
                self.agent.polish_original = original;
                prompt
            }
            PolishDecision::Edit { text, original } => {
                self.polish_edit = Some(original);
                self.give_back(&text);
                return;
            }
            PolishDecision::Restore(text) => {
                self.give_back(&text);
                return;
            }
        };
        if self.stopped_before(line) {
            self.agent.polish_original = None;
            return;
        }
        crate::pace::mark("worded");
        // The turn reports on its own commands.
        self.watched.clear();
        self.stopped = run_one_interactive_turn(&mut self.agent, &prompt, verbose, color).await;
        self.agent.polish_original = None;
        self.turn += 1;
        self.strip_due = true;
        self.vocabulary_due = true;
    }
}

/// The project's files for the `@` menu, gathered in the background each
/// time the prompt opens. Returns what is known now: the new list if it
/// comes at once, else the last one. A home folder is not gone through
/// before somebody types `@`.
fn gather_files(cwd: &Path) -> Vec<String> {
    if crate::config::is_home_or_above(cwd) {
        files_when_asked(cwd);
        return Vec::new();
    }
    static GATHERING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    static LAST: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
    let known = || LAST.lock().unwrap_or_else(|p| p.into_inner()).clone();
    if GATHERING.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return known();
    }
    let (done, wait) = std::sync::mpsc::channel();
    let cwd = cwd.to_path_buf();
    std::thread::spawn(move || {
        let files = collect_project_files(&cwd, MOST_FILES);
        publish_files(&files);
        *LAST.lock().unwrap_or_else(|p| p.into_inner()) = files;
        GATHERING.store(false, std::sync::atomic::Ordering::SeqCst);
        let _ = done.send(());
        crate::composer::redraw();
    });
    let _ = wait.recv_timeout(std::time::Duration::from_millis(30));
    known()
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
        let line = crate::cli_out::as_typed(&format!("Session not fully saved: {why} · meccha -r {id} has it up to that point"));
        return Some(format!("  {}", theme::paint_hex(theme::WARNING, &line, color)));
    }
    let tokens = agent.state.total_usage().total();
    let mut line = crate::cli_out::as_typed(&format!("Session saved · meccha -r {id}"));
    if tokens > 0 {
        line.push_str(&format!(" · {} tokens", theme::format_tokens(tokens as usize)));
    }
    Some(format!("  {}", theme::paint_hex(theme::MUTED, &line, color)))
}

/// `# lesson`: save a durable lesson and confirm under the echo.
fn remember(agent: &mut Agent, lesson: &str, echo: bool, color: bool) {
    if echo {
        write_out(&user_echo(lesson, "#", theme::MODE_MEMORY, color));
    }
    if lesson.is_empty() {
        out_result("Type a lesson after #, e.g. # run tests with cargo nextest", false, color);
        return;
    }
    match memory_entries::remember(agent, lesson, None) {
        Ok(()) => {
            if live::on() {
                return page::status(theme::glyph::CHECK, "Remembered", "kept for this folder · /memory shows it");
            }
            write_out(&result_block(
                &[format!(
                    "{} {}",
                    theme::paint_hex(theme::TEXT, "Remembered", color),
                    theme::paint_hex(theme::MUTED, "· kept for this folder · /memory shows it", color)
                )],
                color,
            ));
        }
        Err(err) => out_result(&format!("Could not save lesson: {err:#}"), true, color),
    }
}

/// Lines of `!` output shown before `… +N lines`.
const SHELL_PREVIEW_LINES: usize = 10;

/// The end of a `!` command's output that a program is given.
const SHELL_LIVE_BYTES: usize = 1_000_000;

/// Output larger than this is also saved to a file whose path is shown.
const SHELL_SAVE_CHARS: usize = 30_000;

/// `! command`: run a shell command directly and show its output under the
/// echo, with a live `Running…` row while it runs (Esc interrupts).
async fn run_shell(agent: &mut Agent, command: &str, echo: bool, color: bool) {
    if echo {
        write_out(&user_echo(command, "!", theme::MODE_SHELL, color));
    }
    if command.is_empty() {
        out_result("Type a command after !, e.g. ! git status", false, color);
        return;
    }
    let ctx = agent.tool_context();
    if live::on() {
        return run_shell_live(agent, &ctx, command).await;
    }
    let child = tokio::process::Command::from(meccha_sys::shell::command(&meccha_sys::shell::run(command)))
        .current_dir(&ctx.cwd)
        .env("MECCHA", "1")
        .env("MECCHA_SESSION_ID", &ctx.session_id)
        .envs([crate::security::daemon_guard::rights(&ctx.session_id, ctx.permissions.current_mode())])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn_group();
    let child = match child {
        Ok(child) => child,
        Err(err) => {
            out_result(&format!("Could not start {}: {err}", meccha_sys::shell::name()), true, color);
            return;
        }
    };
    // What it started stops with it, now or when Meccha ends.
    let mut group = crate::tools::shell::GroupGuard::new(child.id());
    let outcome = while_working(child.wait_with_output(), Working::new("Running your command", "esc to stop"), |_| {}).await;
    let Some(outcome) = outcome else {
        out_result("Interrupted", true, color);
        agent.add_context_message(shell_context(command, "", "", None, true));
        return;
    };
    group.finished = true;
    let output = match outcome {
        Ok(output) => output,
        Err(err) => {
            out_result(&format!("Command failed: {err}"), true, color);
            return;
        }
    };
    let stdout = meccha_sys::term::decode(&output.stdout);
    let stderr = meccha_sys::term::decode(&output.stderr);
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

/// The same for a live session, where the command can ask.
async fn run_shell_live(agent: &mut Agent, ctx: &crate::tools::ToolContext, command: &str) {
    let ran = while_working(live::command::run(ctx, command), Working::new("Running your command", "esc to stop"), |_| {}).await;
    let ran = match ran {
        Some(Err(err)) => return out_result(&format!("Could not run it with {}: {err}", meccha_sys::shell::name()), true, false),
        Some(Ok(Some(ran))) => ran,
        Some(Ok(None)) | None => {
            out_result("Interrupted", true, false);
            agent.add_context_message(shell_context(command, "", "", None, true));
            return;
        }
    };
    let long = ran.stdout.len() + ran.stderr.len() > SHELL_SAVE_CHARS;
    let saved = long.then(|| save_shell_output(&ctx.session_dir, &ctx.cwd, command, &ran.stdout, &ran.stderr)).flatten();
    say_shell_result(command, &ran.stdout, &ran.stderr, ran.code, saved.as_deref());
    agent.add_context_message(shell_context(command, &ran.stdout, &ran.stderr, ran.code, false));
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

/// What came of a `!` command in a live session: all of it, up to where it
/// is kept in a file as well.
fn say_shell_result(command: &str, stdout: &str, stderr: &str, code: Option<i32>, saved: Option<&str>) {
    let shown = |text: &str| {
        let text = text.trim_end();
        let from = text.len().saturating_sub(SHELL_LIVE_BYTES);
        let from = (from..=text.len()).find(|at| text.is_char_boundary(*at)).unwrap_or(0);
        if from == 0 { text.to_string() } else { format!("[…]\n{}", &text[from..]) }
    };
    for text in [stdout, stderr].map(shown).iter().filter(|text| !text.trim().is_empty()) {
        page::say(&page::code("", text));
    }
    if stdout.trim().is_empty() && stderr.trim().is_empty() {
        page::note("No output");
    }
    match code {
        Some(0) => {}
        Some(code) => out_err(&format!("Exit code {code}"), false),
        None => out_err("Killed by a signal", false),
    }
    if let Some(path) = saved {
        page::note(&format!("Full output: {path}"));
    }
    page::data("shell", json!({"command": command, "exit_code": code, "saved": saved}));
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
    let lines_of = |text: &str| crate::render::sanitize(text.trim()).lines().map(str::to_string).collect::<Vec<_>>();
    let (out, err) = (lines_of(stdout), lines_of(stderr));
    // Errors usually come last and matter most: keep the tail of stderr and
    // give stdout the rest of the preview.
    let most = SHELL_PREVIEW_LINES;
    let err_show = err.len().min(if out.is_empty() { most } else { (most - 6).max(4) });
    let out_show = out.len().min(most - err_show);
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

fn print_config_warnings(agent: &Agent, color: bool, fox: &mut Option<WelcomeFox>) {
    for warning in &agent.runtime.loaded.warnings {
        let warning = crate::render::capitalize(&crate::cli_out::as_typed(warning));
        if live::on() {
            out_warn(&warning, color);
            continue;
        }
        let text = theme::status_warn(&warning, color);
        write_out(&text);
        if let Some(fox) = fox {
            fox.printed(&text);
        }
    }
}

#[allow(dead_code)]
pub(crate) fn _keep(_: AgentEvent, _: Arc<InteractivePrompter>) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pasted_text_is_shown_by_its_label() {
        let paste = crate::input::paste_insert(&"line\n".repeat(30), Path::new("/"));
        let echo = user_echo(&format!("why? {paste}"), ">", theme::MUTED, false);
        assert!(echo.starts_with("> why? [Pasted text #") && echo.ends_with(" +30 lines]\n"), "{echo}");
    }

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
}
