//! Event rendering for headless formats and the interactive terminal.

use crate::agent::{AgentEvent, TurnResult};
use crate::line::{self, Working};
use crate::permissions::permission_target;
use crate::provider::content_blocks_to_json;
use crate::theme;
use clap::ValueEnum;
use std::io::Write;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::time::MissedTickBehavior;

pub mod browser;
pub mod screen;
#[cfg(test)]
mod perf;

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum OutputFormat {
    Text,
    Json,
    StreamJson,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum InputFormat {
    Text,
    StreamJson,
}

#[derive(Clone, Debug)]
pub struct RenderOptions {
    pub format: OutputFormat,
    pub include_partial: bool,
    pub verbose: bool,
    pub interactive: bool,
    pub color: bool,
    /// Working directory; tool targets are shown relative to it.
    pub cwd: std::path::PathBuf,
}

fn stdout_write(text: &str) {
    crate::input::write_stdout(text);
}

/// Activity of a `--verbose` run and notes about it: at the margin every
/// command keeps on a terminal, as they are when redirected.
fn stderr_write(text: &str) {
    if std::io::IsTerminal::is_terminal(&std::io::stderr()) {
        let text: String = text.lines().map(|line| if line.is_empty() { "\n".to_string() } else { format!("  {line}\n") }).collect();
        crate::cli_out::put_err(&text);
        return;
    }
    let mut err = std::io::stderr().lock();
    let _ = err.write_all(text.as_bytes());
    let _ = err.flush();
}

fn is_table_row(text: &str) -> bool {
    let trimmed = text.trim();
    trimmed.starts_with('|') && trimmed.ends_with('|') && trimmed.matches('|').count() >= 2
}

fn split_table_cells(line: &str) -> Vec<String> {
    let trimmed = line.trim();
    let mut cells: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut in_code = false;
    for ch in trimmed.chars() {
        if ch == '`' {
            in_code = !in_code;
            current.push(ch);
        } else if ch == '|' && !in_code {
            cells.push(current.trim().to_string());
            current.clear();
        } else {
            current.push(ch);
        }
    }
    if !current.trim().is_empty() {
        cells.push(current.trim().to_string());
    }
    if trimmed.starts_with('|') && cells.first().map(|cell| cell.is_empty()).unwrap_or(false) {
        cells.remove(0);
    }
    if trimmed.ends_with('|') && cells.last().map(|cell| cell.is_empty()).unwrap_or(false) {
        cells.pop();
    }
    cells
}

fn one_line(text: &str, max: usize) -> String {
    let flat = text
        .replace('\n', " ")
        .replace('\r', "")
        .replace('\t', "    ");
    if flat.chars().count() > max {
        format!("{}…", flat.chars().take(max).collect::<String>())
    } else {
        flat
    }
}

/// Headless stdout: raw bytes, no canvas painting or live-region handling,
/// so pipes receive exactly the answer (or the JSON).
/// With no reader left the run stops: nobody would see the rest.
fn plain_stdout_write(text: &str) {
    let mut out = std::io::stdout().lock();
    let written = out.write_all(text.as_bytes()).and_then(|()| out.flush());
    drop(out);
    if written.is_err_and(|e| e.kind() == std::io::ErrorKind::BrokenPipe) {
        crate::input::exit_on_broken_pipe();
    }
}

/// The stream-json `assistant` event: the message plus, when known, the
/// model that wrote it, why it stopped, and that call's token usage.
fn assistant_event_json(
    message: &crate::provider::Message,
    meta: Option<&(String, String, crate::provider::Usage)>,
    session_id: &str,
) -> serde_json::Value {
    let mut body = serde_json::json!({
        "type": "message",
        "role": "assistant",
        "content": content_blocks_to_json(&message.content),
    });
    if let Some((model, stop_reason, usage)) = meta {
        body["model"] = serde_json::json!(model);
        body["stop_reason"] = serde_json::json!(stop_reason);
        body["usage"] = serde_json::json!(usage);
    }
    serde_json::json!({
        "type": "assistant",
        "message": body,
        "session_id": session_id,
        "parent_tool_use_id": null,
    })
}

/// `  ⎿  text` under a `--verbose` tool line, wrapped under itself on a
/// terminal so its rows never fall back to the first column.
fn activity_rows(text: &str, is_error: bool, color: bool) -> String {
    let hex = if is_error { theme::ERROR } else { theme::MUTED };
    let rows = match std::io::IsTerminal::is_terminal(&std::io::stderr()) {
        true => theme::wrap_plain(text, theme::content_width().saturating_sub(8).max(20)),
        false => vec![text.to_string()],
    };
    let mut out = String::new();
    for (i, row) in rows.iter().enumerate() {
        let lead = if i == 0 { theme::paint_hex(theme::MUTED, theme::glyph::RESULT, color) } else { " ".to_string() };
        out.push_str(&format!("  {lead}  {}\n", theme::paint_hex(hex, row, color)));
    }
    out
}

fn emit_stream_json(value: &serde_json::Value) {
    if crate::live::on() {
        return crate::live::emit_ref(value);
    }
    if let Ok(line) = serde_json::to_string(value) {
        plain_stdout_write(&format!("{line}\n"));
    }
}

/// Whether diagnostics written to stderr may use color.
pub fn stderr_color_enabled(no_color: bool) -> bool {
    use std::io::IsTerminal;
    crate::theme::styling_enabled(no_color, std::io::stderr().is_terminal())
}

/// Rewrite raw provider/transport error text into something a person can act
/// on: the root cause first, the URL second, JSON bodies reduced to their
/// message. Display only — machine-readable outputs keep the raw text.
pub fn friendly_error(message: &str) -> String {
    let mut text = message.trim().to_string();
    for prefix in ["Provider error: ", "network error: ", "provider stream error: "] {
        if let Some(rest) = text.strip_prefix(prefix) {
            text = rest.to_string();
        }
    }
    // Context wrapped around a transport error ("the provider refused the
    // request (…): HTTP 401: {…}", "gave up after 3 retries: error sending
    // …") only restates it: lead with the cause, keep a retry count.
    static CAUSE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let cause = CAUSE.get_or_init(|| {
        regex::Regex::new(r": (HTTP \d{3}: |error sending request for url \()").expect("valid regex")
    });
    if let Some(found) = cause.find(&text) {
        let head = &text[..found.start()];
        let inner = friendly_error(&text[found.start() + 2..]);
        let retries = regex::Regex::new(r"gave up after (\d+) retr")
            .ok()
            .and_then(|re| re.captures(head).map(|c| c[1].to_string()));
        // Any other "gave up after …" context (a provider never reached)
        // follows the cause as it was written.
        let gave_up = head
            .to_ascii_lowercase()
            .find("gave up after ")
            .map(|at| head[at..].split(':').next().unwrap_or("").trim().to_ascii_lowercase());
        return match (retries, gave_up) {
            (Some(n), _) => format!("{inner} · gave up after {n} {}", if n == "1" { "retry" } else { "retries" }),
            (None, Some(note)) => format!("{inner} · {note}"),
            (None, None) => inner,
        };
    }
    // "error sending request for url (URL): ROOT" → "Can't reach host (root)"
    if let Some(rest) = text.strip_prefix("error sending request for url (") {
        if let Some(close) = rest.find(')') {
            let url = &rest[..close];
            let host = url
                .split_once("://")
                .map(|(_, r)| r)
                .unwrap_or(url)
                .split('/')
                .next()
                .unwrap_or(url);
            let chain = rest[close + 1..].trim_start_matches(':').trim();
            // reqwest nests causes as "a: b: c"; the innermost says why.
            let root = strip_os_error(chain.rsplit(": ").next().unwrap_or(chain).trim());
            return if root.is_empty() {
                format!("Can't reach {host}")
            } else {
                format!("Can't reach {host} ({})", lower_first(&root))
            };
        }
    }
    // "HTTP 401: {json}" → "Authentication failed: message"
    if let Some(rest) = text.strip_prefix("HTTP ") {
        if let Some((code, body)) = rest.split_once(": ") {
            let msg = serde_json::from_str::<serde_json::Value>(body)
                .ok()
                .and_then(|value| {
                    // The shapes servers use: {error:{message}}, {message},
                    // {error:"…"}, {detail:"…"} (FastAPI), {errors:[{message}]}.
                    ["/error/message", "/message", "/error", "/detail", "/errors/0/message", "/detail/0/msg"]
                        .iter()
                        .filter_map(|p| value.pointer(p).and_then(|v| v.as_str()))
                        .find(|m| !m.trim().is_empty())
                        .map(str::to_string)
                })
                .unwrap_or_else(|| one_line(body, 200));
            let lead = match code.parse::<u16>().unwrap_or(0) {
                401 => "Authentication failed".to_string(),
                403 => "Access denied".to_string(),
                404 => "Not found".to_string(),
                413 => "Request too large".to_string(),
                429 => "Rate limited".to_string(),
                503 | 529 => "Provider overloaded".to_string(),
                c if c >= 500 => format!("Provider error (HTTP {c})"),
                _ => format!("HTTP {code}"),
            };
            if code == "401" && is_missing_key(&msg) {
                return "No API key configured".to_string();
            }
            return if msg.trim().is_empty() { lead } else { format!("{lead}: {}", msg.trim()) };
        }
    }
    text
}

/// A 401 body that means no key was sent at all (rather than a wrong one).
fn is_missing_key(message: &str) -> bool {
    let m = message.to_ascii_lowercase();
    m.contains("header is required")
        || m.contains("didn't provide an api key")
        || m.contains("missing api key")
        || m.contains("no api key")
        || m.contains("missing authentication")
}

pub(crate) fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(c) => c.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

fn strip_os_error(text: &str) -> String {
    match text.find(" (os error") {
        Some(i) => text[..i].to_string(),
        None => text.to_string(),
    }
}

fn lower_first(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(c) if !text.starts_with("HTTP") => c.to_lowercase().collect::<String>() + chars.as_str(),
        Some(c) => c.to_string() + chars.as_str(),
        None => String::new(),
    }
}

/// The variable holding the configured provider's key (see
/// `ProviderConfig::key_env_name`), for hints about a missing or rejected
/// key. Set once the provider is resolved.
static KEY_ENV: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

pub fn set_key_env(name: Option<String>) {
    *KEY_ENV.lock().unwrap_or_else(|p| p.into_inner()) = name;
}

/// A next step for a known class of failure, or `None`.
pub fn error_hint(message: &str) -> Option<String> {
    static_error_hint(message).map(|hint| match KEY_ENV.lock().unwrap_or_else(|p| p.into_inner()).as_deref() {
        Some(env) if hint == KEY_HINT => hint.replace("the API key", env),
        _ => hint.to_string(),
    })
}

const KEY_HINT: &str = "Check the API key or run `meccha config set-provider`";

fn static_error_hint(message: &str) -> Option<&'static str> {
    let m = message.to_ascii_lowercase();
    if m.contains("of retries") {
        return Some("Wait longer with `--max-retry-time 1h`, or check the provider with `meccha doctor`");
    }
    if m.contains("error sending request")
        || m.contains("could not reach")
        || m.contains("can't reach")
        || m.contains("connection refused")
        || m.contains("dns error")
        || m.contains("timed out")
    {
        return Some("Is the provider running? Check with `meccha doctor`");
    }
    if m.contains("http 401")
        || m.contains("http 403")
        || m.contains("access denied")
        || m.contains("authentication")
        || m.contains("api key")
        || m.contains("api-key")
    {
        return Some(KEY_HINT);
    }
    if m.contains("http 404") && m.contains("model") {
        return Some("Check the model id with `meccha doctor`");
    }
    if m.contains("parsing config") {
        return Some("Fix the file or move it aside (`meccha config path` prints its location)");
    }
    if m.contains("no previous session") || (m.contains("session") && m.contains("not found")) {
        return Some("See saved sessions with `meccha sessions list`");
    }
    if m.contains("no saved session") {
        return Some("Sessions from every directory: `meccha sessions list --all`");
    }
    if m.contains("daemon is not running") {
        return Some("Start it with `meccha daemon start`");
    }
    None
}

/// `error_hint` in the words of the REPL: slash commands instead of
/// subcommands.
pub fn repl_error_hint(message: &str) -> Option<String> {
    let hint = error_hint(message)?;
    Some(if hint.contains("config set-provider") {
        "Check the API key · /provider to change it".to_string()
    } else if hint.contains("meccha sessions list") {
        "/resume lists saved sessions".to_string()
    } else if hint.contains("meccha config path") {
        "Fix the file or move it aside · /config shows where it is".to_string()
    } else {
        hint.replace("`meccha doctor`", "/doctor")
    })
}

/// `✗ message` + muted detail lines + muted hint, for stderr.
pub fn error_block(message: &str, details: &[String], color: bool) -> String {
    if std::io::IsTerminal::is_terminal(&std::io::stderr()) {
        return error_for_person(message, details, theme::content_width(), color);
    }
    let shown = capitalize(&friendly_error(message));
    // Wrapped under its own text on a terminal, whole when captured.
    let room = std::io::IsTerminal::is_terminal(&std::io::stderr()).then(|| theme::content_width().saturating_sub(5).max(20));
    let rows = |text: &str| -> Vec<String> { text.lines().flat_map(|l| room.map_or(vec![l.to_string()], |w| theme::wrap_plain(l, w))).collect() };
    let mut out = String::new();
    for (i, row) in rows(&shown).iter().enumerate() {
        let lead = if i == 0 { format!("  {} ", theme::paint_hex(theme::ERROR, theme::glyph::CROSS, color)) } else { "    ".to_string() };
        out.push_str(&format!("{lead}{row}\n"));
    }
    for detail in details {
        let detail = friendly_error(detail);
        if detail.trim().is_empty() || shown.contains(detail.trim()) {
            continue;
        }
        out.push_str(&format!("    {}\n", theme::paint_hex(theme::MUTED, detail.trim(), color)));
    }
    let all = std::iter::once(message.to_string())
        .chain(details.iter().cloned())
        .collect::<Vec<_>>()
        .join("\n");
    if let Some(hint) = error_hint(&all).or_else(|| error_hint(&shown)) {
        for row in rows(&hint) {
            out.push_str(&format!("    {}\n", theme::paint_hex(theme::MUTED, &row, color)));
        }
    }
    out
}

/// The same error for a person: what failed, muted details, and what to do
/// on a line of its own after `→`.
fn error_for_person(message: &str, details: &[String], width: usize, color: bool) -> String {
    let shown = capitalize(&friendly_error(message));
    let details: Vec<String> = details.iter().map(|d| friendly_error(d).trim().to_string()).filter(|d| !d.is_empty() && !shown.contains(d.as_str())).collect();
    let all = std::iter::once(message).chain(details.iter().map(String::as_str)).collect::<Vec<_>>().join("\n");
    let next = error_hint(&all).or_else(|| error_hint(&shown));
    crate::cli_out::error_text(&shown, &details, next.as_deref(), width, color)
}

/// Consume agent events and write them in the requested format. This task is
/// always spawned before `run_turn` and awaited after it, so streaming output is
/// flushed in order.
///
/// Headless text mode writes only the final answer to stdout. With
/// One model call's prompt-cache use, when the server reports any:
/// `prompt cache: 38.0k of 41.2k input tokens reused (92%) · 1.2k written`.
pub fn cache_line(usage: &crate::provider::Usage) -> Option<String> {
    let read = usage.cache_read_input_tokens;
    let written = usage.cache_creation_input_tokens;
    if read == 0 && written == 0 {
        return None;
    }
    let prompt = usage.input_tokens + read + written;
    let mut line = format!(
        "prompt cache: {} of {} input tokens reused ({}%)",
        theme::format_tokens(read as usize),
        theme::format_tokens(prompt as usize),
        (read * 100).checked_div(prompt).unwrap_or(0)
    );
    if written > 0 {
        line.push_str(&format!(" · {} written", theme::format_tokens(written as usize)));
    }
    Some(line)
}

/// `--verbose`, tool and subagent activity goes to stderr (colored when stderr
/// is a terminal), so pipes stay clean.
/// `Connection lost · retrying in 30s (attempt 7)`; `secs` None means the
/// retry is under way.
pub fn retry_status_text(reason: &str, secs: Option<u64>, attempt: u32, discarded_partial: bool) -> String {
    let cut = if discarded_partial { " mid-reply (partial reply discarded)" } else { "" };
    format!("{} (attempt {attempt})", retry_countdown(&format!("{reason}{cut}"), secs))
}

/// `Connection lost · retrying in 30s`.
pub(crate) fn retry_countdown(reason: &str, secs: Option<u64>) -> String {
    let when = match secs {
        None | Some(0) => "retrying now".to_string(),
        Some(s) if s < 120 => format!("retrying in {s}s"),
        Some(s) => format!("retrying in {}m {:02}s", s / 60, s % 60),
    };
    format!("{reason} · {when}")
}

pub async fn render_events(mut rx: UnboundedReceiver<AgentEvent>, opts: RenderOptions) {
    if opts.format == OutputFormat::Text && opts.interactive {
        render_interactive_events(rx, opts).await;
        return;
    }
    // A live session says its id once and has many turns.
    let live = crate::live::on();
    let mut told = false;
    let mut session_id = crate::live::session();
    let mut cwd_path = std::path::PathBuf::new();
    // Model, stop reason and usage of the model call whose message is next.
    let mut message_meta: Option<(String, String, crate::provider::Usage)> = None;
    let color = opts.color;
    let muted = |text: &str| theme::paint_hex(theme::MUTED, text, color);
    let verbose_text = opts.format == OutputFormat::Text && opts.verbose;

    while let Some(event) = rx.recv().await {
        if live {
            crate::live::events::also(&event);
        }
        crate::voice_mode::also(&event);
        // Work on the answer, not a word to the person.
        let checking = matches!(event, AgentEvent::Checking(_));
        match event {
            AgentEvent::Init {
                session_id: id,
                model,
                cwd,
                tools,
                mcp_servers,
                permission_mode,
            } => {
                session_id = id.clone();
                cwd_path = std::path::PathBuf::from(&cwd);
                match opts.format {
                    OutputFormat::StreamJson => {
                        emit_stream_json(&serde_json::json!({
                            "type": "system",
                            "subtype": "init",
                            "session_id": id,
                            "model": model,
                            "cwd": cwd,
                            "tools": tools,
                            "mcp_servers": mcp_servers,
                            "permissionMode": permission_mode,
                            "apiKeySource": "configured",
                            "output_style": "default",
                            "meccha_version": crate::config::VERSION,
                        }));
                    }
                    OutputFormat::Text if opts.verbose => {
                        let short: String = id.chars().take(8).collect();
                        stderr_write(&format!(
                            "{}\n",
                            muted(&format!("{model} · {permission_mode} · session {short}"))
                        ));
                    }
                    _ => {}
                }
            }
            AgentEvent::TextDelta(text) => {
                if opts.format == OutputFormat::StreamJson && opts.include_partial {
                    emit_stream_json(&serde_json::json!({
                        "type": "stream_event",
                        "session_id": session_id,
                        "event": {
                            "type": "content_block_delta",
                            "index": 0,
                            "delta": {"type": "text_delta", "text": text}
                        }
                    }));
                }
            }
            AgentEvent::ThinkingDelta(text) => {
                if opts.format == OutputFormat::StreamJson && opts.include_partial {
                    emit_stream_json(&serde_json::json!({
                        "type": "stream_event",
                        "session_id": session_id,
                        "event": {
                            "type": "content_block_delta",
                            "index": 0,
                            "delta": {"type": "thinking_delta", "thinking": text}
                        }
                    }));
                }
            }
            AgentEvent::AssistantMeta { model, stop_reason, usage } => {
                if verbose_text {
                    if let Some(line) = cache_line(&usage) {
                        stderr_write(&format!("{}\n", muted(&format!("· {line}"))));
                    }
                }
                message_meta = Some((model, stop_reason, usage));
            }
            AgentEvent::AssistantMessage(message) => {
                let meta = message_meta.take();
                if opts.format == OutputFormat::StreamJson {
                    emit_stream_json(&assistant_event_json(&message, meta.as_ref(), &session_id));
                }
            }
            AgentEvent::UserMessage(message) => {
                if opts.format == OutputFormat::StreamJson {
                    // Only echo real user prompts and tool result batches; the
                    // agent emits both kinds through this event.
                    let mut content = content_blocks_to_json(&message.content);
                    if crate::live::on() {
                        crate::live::events::held_is_no_failure(&mut content);
                    }
                    emit_stream_json(&serde_json::json!({
                        "type": "user",
                        "message": {
                            "role": "user",
                            "content": content,
                        },
                        "session_id": session_id,
                        "parent_tool_use_id": null,
                    }));
                }
            }
            AgentEvent::ToolStart { id: _id, name, input } => {
                if verbose_text {
                    // Paths are shown relative to the working directory, from
                    // the raw input (permission_target pre-truncates them).
                    let path = input
                        .get("file_path")
                        .or_else(|| input.get("notebook_path"))
                        .and_then(|v| v.as_str());
                    let target = match path {
                        Some(path) => theme::display_path(path, &cwd_path),
                        None => permission_target(&name, &input),
                    };
                    let title = if target.is_empty() {
                        name.clone()
                    } else {
                        format!("{name}({})", one_line(&target, 120))
                    };
                    let title = match std::io::IsTerminal::is_terminal(&std::io::stderr()) {
                        true => theme::truncate_visible(&title, theme::content_width().saturating_sub(5).max(20)),
                        false => title,
                    };
                    stderr_write(&format!(
                        "{} {}\n",
                        theme::paint_hex(theme::MUTED, theme::glyph::BULLET, color),
                        theme::paint_bold(theme::TEXT, &title, color)
                    ));
                }
            }
            AgentEvent::ToolResult {
                tool_use_id: _,
                name: _,
                output,
                is_error,
            } => {
                if verbose_text {
                    // Skip shell section labels so the preview shows content.
                    let lines: Vec<&str> = output
                        .lines()
                        .map(str::trim)
                        .filter(|l| !l.is_empty() && !matches!(*l, "stdout:" | "stderr:" | "Exit code: 0"))
                        .collect();
                    let first = lines.first().copied().unwrap_or("");
                    let extra = lines.len().saturating_sub(1);
                    let mut preview = one_line(first.trim(), 160);
                    if preview.is_empty() {
                        preview = "(no output)".to_string();
                    }
                    if extra > 0 {
                        preview.push_str(&format!(" {}", theme::more_lines(extra)));
                    }
                    stderr_write(&activity_rows(&preview, is_error, color));
                }
            }
            AgentEvent::SubagentStart {
                id: _,
                agent_type,
                description,
                model,
                parent_id: _,
            } => {
                if verbose_text {
                    stderr_write(&format!(
                        "{} {} {}\n",
                        theme::paint_hex(theme::MUTED, theme::glyph::BULLET, color),
                        theme::paint_bold(theme::TEXT, &format!("Task({})", one_line(&description, 100)), color),
                        muted(&format!("{agent_type} · {model}"))
                    ));
                }
            }
            AgentEvent::SubagentActivity {
                id: _,
                agent_type,
                kind,
                name,
                text,
                is_error,
            } => {
                if verbose_text && kind != "prompt" {
                    let label = name.unwrap_or_else(|| kind.clone());
                    let line = format!("{agent_type} {label}: {}", one_line(&text, 160));
                    stderr_write(&activity_rows(&line, is_error, color));
                }
            }
            AgentEvent::SubagentEnd {
                id: _,
                agent_type,
                description: _,
                status,
                summary: _,
                duration_ms,
                turns: _,
                tool_calls,
            } => {
                if verbose_text {
                    let ok = !status.to_ascii_lowercase().contains("error")
                        && !status.to_ascii_lowercase().contains("fail");
                    let label = if ok { "Done".to_string() } else { status.clone() };
                    let line = format!(
                        "{label} ({agent_type} · {tool_calls} tool use{} · {})",
                        if tool_calls == 1 { "" } else { "s" },
                        theme::format_duration(duration_ms)
                    );
                    let body = if ok { muted(&line) } else { theme::paint_hex(theme::ERROR, &line, color) };
                    stderr_write(&format!("  {}  {body}\n", muted(theme::glyph::RESULT)));
                }
            }
            AgentEvent::PromptActive(_) => {}
            // Headless: swarm scheduling is visible with --verbose and in
            // stream-json (the interactive agent panel renders it live).
            AgentEvent::SubagentState { id, state } => match opts.format {
                OutputFormat::Text if verbose_text => {
                    let label = match &state {
                        crate::agent::SubagentState::Queued { position } => format!("queued #{position}"),
                        crate::agent::SubagentState::Running => "running".to_string(),
                        crate::agent::SubagentState::Waiting => "waiting on its agents (slot lent)".to_string(),
                    };
                    let short: String = id.rsplit("-sub-").next().unwrap_or(&id).to_string();
                    stderr_write(&format!("  {}  {}\n", muted(theme::glyph::RESULT), muted(&format!("agent {short} {label}"))));
                }
                OutputFormat::StreamJson => {
                    let mut record = serde_json::json!({
                        "type": "system",
                        "subtype": "subagent_state",
                        "agent_id": id,
                        "session_id": session_id,
                    });
                    if let (Some(map), Ok(serde_json::Value::Object(extra))) =
                        (record.as_object_mut(), serde_json::to_value(&state))
                    {
                        map.extend(extra);
                    }
                    emit_stream_json(&record);
                }
                _ => {}
            },
            AgentEvent::SubagentTokens { .. } | AgentEvent::ToolProgress { .. } | AgentEvent::ToolInputDelta(_) | AgentEvent::Reading(_) | AgentEvent::View(_) | AgentEvent::Looking { .. } => {}
            AgentEvent::Retrying { attempt, max_retries, delay_ms, reason, error, status, discarded_partial } => {
                match opts.format {
                    // Always shown: otherwise a print run waiting out an
                    // outage looks hung.
                    OutputFormat::Text | OutputFormat::Json => stderr_write(&format!(
                        "{}\n",
                        muted(&format!("· {}", retry_status_text(&reason, Some(delay_ms.div_ceil(1000)), attempt, discarded_partial)))
                    )),
                    OutputFormat::StreamJson => emit_stream_json(&serde_json::json!({
                        "type": "system",
                        "subtype": "api_retry",
                        "attempt": attempt,
                        "max_retries": max_retries,
                        "retry_delay_ms": delay_ms,
                        "error_status": status,
                        "error": error,
                        "discarded_partial": discarded_partial,
                        "session_id": session_id,
                    })),
                }
            }
            AgentEvent::Compacting => match opts.format {
                OutputFormat::Text if opts.verbose => {
                    stderr_write(&format!("{}\n", muted("· Compacting conversation…")));
                }
                OutputFormat::StreamJson => emit_stream_json(&serde_json::json!({
                    "type": "system",
                    "subtype": "status",
                    "status": "compacting",
                    "session_id": session_id,
                })),
                _ => {}
            },
            AgentEvent::Compacted { summarized } => match opts.format {
                OutputFormat::Text if opts.verbose => {
                    stderr_write(&format!("{}\n", muted(&format!("· {}", compacted_text(summarized)))));
                }
                OutputFormat::StreamJson => emit_stream_json(&serde_json::json!({
                    "type": "system",
                    "subtype": "compact_boundary",
                    "compact_metadata": {"trigger": "auto", "summarized_messages": summarized},
                    "session_id": session_id,
                })),
                _ => {}
            },
            AgentEvent::Notice(message) | AgentEvent::Checking(message) => match opts.format {
                OutputFormat::Text => {
                    if opts.verbose {
                        stderr_write(&format!("{}\n", muted(&format!("· {message}"))));
                    }
                }
                // Its `steered` said it.
                OutputFormat::StreamJson if crate::live::waiting::steered(&message) => {}
                OutputFormat::StreamJson => {
                    emit_stream_json(&serde_json::json!({
                        "type": "system",
                        "subtype": "status",
                        "status": "notice",
                        "message": message,
                        "checking": checking,
                        "session_id": session_id,
                    }));
                }
                OutputFormat::Json => {}
            },
            AgentEvent::Result(result) => {
                session_id = result.session_id.clone();
                match opts.format {
                    OutputFormat::Text => {
                        if result.is_error {
                            let mut details = Vec::new();
                            if opts.verbose {
                                details.push(result.subtype.clone());
                            }
                            crate::cli_out::put_err(&error_block(&result.result, &details, color));
                        } else {
                            let text = result.result.trim_end();
                            if !text.is_empty() {
                                plain_stdout_write(&format!("{text}\n"));
                            }
                            if opts.verbose {
                                let cached = match result.usage.cache_read_input_tokens {
                                    0 => String::new(),
                                    n => format!(" · {} read from the prompt cache", theme::format_tokens(n as usize)),
                                };
                                stderr_write(&format!(
                                    "{}\n",
                                    muted(&format!(
                                        "{} turn{} · {} · {} in / {} out tokens{cached}",
                                        result.num_turns,
                                        if result.num_turns == 1 { "" } else { "s" },
                                        theme::format_duration(result.duration_ms),
                                        theme::format_tokens(result.usage.input_tokens as usize),
                                        theme::format_tokens(result.usage.output_tokens as usize),
                                    ))
                                ));
                            }
                        }
                    }
                    OutputFormat::Json => {
                        if let Ok(text) = serde_json::to_string_pretty(&result) {
                            plain_stdout_write(&format!("{text}\n"));
                        }
                    }
                    OutputFormat::StreamJson => {
                        // One for each turn: a stopped turn may have ended by
                        // itself in the same moment.
                        if live && (std::mem::replace(&mut told, true) || !crate::live::turn_open()) {
                            continue;
                        }
                        let result = serde_json::to_value(&result).unwrap_or(serde_json::Value::Null);
                        if live {
                            crate::live::say_result(&result);
                        } else {
                            emit_stream_json(&result);
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod headless_tests {
    use super::*;

    #[test]
    fn network_errors_read_as_root_cause() {
        let raw = "Provider error: network error: error sending request for url (http://127.0.0.1:9/v1/messages): Connection refused (os error 111)";
        assert_eq!(friendly_error(raw), "Can't reach 127.0.0.1:9 (connection refused)");
        assert_eq!(
            friendly_error(&format!("gave up after 5m without ever reaching it: {raw}")),
            "Can't reach 127.0.0.1:9 (connection refused) · gave up after 5m without ever reaching it"
        );
        let nested = "network error: error sending request for url (http://h:1/v1): client error (Connect): tcp connect error: Connection refused (os error 111)";
        assert_eq!(friendly_error(nested), "Can't reach h:1 (connection refused)");
        assert!(error_hint(raw).unwrap().contains("meccha doctor"));
    }

    #[test]
    fn http_json_bodies_are_reduced_to_their_message() {
        let raw = r#"HTTP 401: {"type":"error","error":{"type":"authentication_error","message":"x-api-key header is required"}}"#;
        assert_eq!(friendly_error(raw), "No API key configured");
        let wrong = r#"HTTP 401: {"type":"error","error":{"type":"authentication_error","message":"invalid x-api-key"}}"#;
        assert_eq!(friendly_error(wrong), "Authentication failed: invalid x-api-key");
        set_key_env(Some("OPENAI_API_KEY".into()));
        assert_eq!(error_hint(raw).unwrap(), "Check OPENAI_API_KEY or run `meccha config set-provider`");
        assert_eq!(repl_error_hint(raw).unwrap(), "Check the API key · /provider to change it");
        assert_eq!(friendly_error("HTTP 500: oops"), "Provider error (HTTP 500): oops");
    }

    #[test]
    fn server_messages_come_out_of_any_json_shape() {
        let fastapi = r#"HTTP 404: {"detail":"model 'x' not found"}"#;
        assert_eq!(friendly_error(fastapi), "Not found: model 'x' not found");
        let refused = r#"the provider refused the request (check the model name and base URL: `meccha doctor`): HTTP 404: {"type":"error","error":{"type":"not_found_error","message":"model: x"}}"#;
        let block = error_block(refused, &[], false);
        assert_eq!(block.matches("meccha doctor").count(), 1, "{block}");
        assert!(!block.contains('{'), "{block}");
    }

    #[test]
    fn context_around_a_cause_is_dropped() {
        let refused = r#"the provider refused the request (check the API key and auth settings: `meccha doctor`): HTTP 401: {"type":"error","error":{"type":"authentication_error","message":"invalid x-api-key"}}"#;
        assert_eq!(friendly_error(refused), "Authentication failed: invalid x-api-key");
        let retried = "gave up after 3 retries: network error: error sending request for url (http://h:1/v1): Connection refused (os error 111)";
        assert_eq!(friendly_error(retried), "Can't reach h:1 (connection refused) · gave up after 3 retries");
    }

    #[test]
    fn stream_json_assistant_events_carry_stop_reason_and_usage() {
        let message = crate::provider::Message::assistant_text("hi");
        let usage = crate::provider::Usage { input_tokens: 12, output_tokens: 5, ..Default::default() };
        let meta = ("m".to_string(), "end_turn".to_string(), usage);
        let event = assistant_event_json(&message, Some(&meta), "s1");
        assert_eq!(event["type"], "assistant");
        assert_eq!(event["session_id"], "s1");
        assert_eq!(event["message"]["role"], "assistant");
        assert_eq!(event["message"]["model"], "m");
        assert_eq!(event["message"]["stop_reason"], "end_turn");
        assert_eq!(event["message"]["usage"]["input_tokens"], 12);
        assert_eq!(event["message"]["usage"]["output_tokens"], 5);
        assert_eq!(event["message"]["content"][0]["text"], "hi");
        let bare = assistant_event_json(&message, None, "s1");
        assert!(bare["message"].get("stop_reason").is_none());
    }

    #[test]
    fn error_block_is_plain_without_color() {
        let block = error_block("session 'x' was not found", &[], false);
        assert_eq!(
            block,
            "  ✗ Session 'x' was not found\n    See saved sessions with `meccha sessions list`\n"
        );
    }
}

// ---------------------------------------------------------------------------
// Interactive terminal renderer
//
// Scrollback only ever receives finished blocks; everything still happening
// (the spinner, a thinking preview, running tools and subagents, a partial
// line of prose, the steering composer) lives in the live region at the
// bottom of the screen (see `crate::input`). Grammar, per docs/design/transcript.md:
//
//   ● Verb(target)        tool call; bullet green on success, red on error
//     ⎿  summary          one-line result, then an optional short preview
//   ● prose               assistant markdown, wrapped to the content width
// ---------------------------------------------------------------------------

use similar::{ChangeTag, TextDiff};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::path::{Path, PathBuf};

/// True while the last block the interactive renderer printed is a tool call
/// still waiting for its result (or nothing was printed yet), so the
/// interrupt line can hang under it as that call's outcome.
static INTERRUPT_HANGS: AtomicBool = AtomicBool::new(true);

/// The line printed under a turn the user interrupted. It hangs under an
/// unfinished tool call; after anything else (prose, a thinking summary, a
/// finished block) it starts its own block so it does not read as part of it.
pub fn interrupted_line(color: bool) -> String {
    // A subagent block that just printed `⎿  Interrupted (2 tool uses · 26s)`
    // as the last line takes the question too, as one line.
    let merged = INTERRUPTED_AGENT_ROW.lock().unwrap().take().and_then(|(seq, counts)| {
        (seq == crate::input::scrollback_seq() && crate::input::retract_rows(1)).then_some(counts)
    });
    let (lead, counts) = match merged {
        Some(counts) => ("", format!(" {counts}")),
        None => (if INTERRUPT_HANGS.load(Ordering::SeqCst) { "" } else { "\n" }, String::new()),
    };
    format!(
        "{lead}  {}  {}{}\n",
        theme::paint_hex(theme::SUBTLE, theme::glyph::RESULT, color),
        theme::paint_hex(theme::MUTED, "Interrupted", color),
        theme::paint_hex(theme::MUTED, &format!("{counts} · What should Meccha do instead?"), color)
    )
}

/// The last subagent block printed ended with its `Interrupted (…)` row:
/// (scrollback sequence after printing it, the counts in parentheses).
static INTERRUPTED_AGENT_ROW: std::sync::Mutex<Option<(u64, String)>> = std::sync::Mutex::new(None);

const COLLAPSE_HINT: &str = "(ctrl+o to expand)";
const RESULT_INDENT: &str = "     ";

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// `12s`, `1m 05s`, `1h 02m` for live and summary timers.
/// `Conversation compacted · 16 earlier messages summarized (ctrl+o for history)`.
fn compacted_text(summarized: usize) -> String {
    format!(
        "Conversation compacted · {} summarized (ctrl+o for history)",
        plural(summarized, "earlier message", "earlier messages")
    )
}

/// What is said until the model does (see `AgentEvent::Reading`).
fn reading_words(far: Option<(u64, u64)>) -> String {
    let count = |n: u64| crate::tools::thousands(n as usize);
    match far {
        None => "Reading your question".to_string(),
        Some((read, of)) if read < of => format!("The server is reading ({} of {})", count(read), count(of)),
        _ => "Thinking".to_string(),
    }
}

/// `54s`, `4m 12s`, `2h 05m`, `3d 4h`: two units at most, so the times of
/// runs that last hours or days stay short.
pub fn short_elapsed(secs: u64) -> String {
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m {:02}s", secs / 60, secs % 60)
    } else if secs < 86_400 {
        format!("{}h {:02}m", secs / 3600, (secs % 3600) / 60)
    } else {
        format!("{}d {}h", secs / 86_400, (secs % 86_400) / 3600)
    }
}

/// Tool output as a terminal would have left it, without what it obeys.
pub use meccha_stage::clean::clean as sanitize;

fn clip(text: &str, max: usize) -> String {
    theme::truncate_visible(text, max.max(4))
}

// ── Tool headers ───────────────────────────────────────────────────────────

fn input_str<'a>(input: &'a serde_json::Value, key: &str) -> &'a str {
    input.get(key).and_then(|v| v.as_str()).unwrap_or("")
}

/// The citation check under an answer: one muted summary line, and when
/// something is flagged a warning glyph and one wrapped row per claim.
fn citation_footer_rows(message: &str, width: usize, color: bool) -> Vec<String> {
    let flagged = message.contains("\nFlagged");
    let width = width.saturating_sub(6).max(20);
    let mut rows = Vec::new();
    for (n, line) in message.lines().filter(|l| !l.trim().is_empty()).enumerate() {
        let item = line.trim_start().strip_prefix("- ");
        for (i, part) in theme::wrap_plain(item.unwrap_or(line).trim(), width).into_iter().enumerate() {
            let lead = match (n, i, item.is_some()) {
                (0, 0, _) if flagged => theme::paint_hex(theme::WARNING, theme::glyph::WARN, color),
                (0, 0, _) => theme::paint_hex(theme::MUTED, theme::glyph::DOT, color),
                (_, 0, true) => "  -".to_string(),
                (_, _, true) => "   ".to_string(),
                _ => " ".to_string(),
            };
            let hex = if item.is_some() { theme::TEXT } else { theme::MUTED };
            rows.push(format!("  {lead} {}", theme::paint_hex(hex, &part, color)));
        }
    }
    rows
}

/// Whom an `AgentWait` waits for: `2 agents`.
fn waited_for(input: &serde_json::Value) -> String {
    match input.get("ids").and_then(|v| v.as_array()).map_or(0, |ids| ids.len()) {
        0 if input_str(input, "ids").is_empty() && input_str(input, "id").is_empty() => "its agents".into(),
        0 | 1 => "1 agent".into(),
        n => format!("{n} agents"),
    }
}

fn flat(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Friendly verb and target for a tool call: `("Update", "src/a.rs")`.
fn tool_label(name: &str, input: &serde_json::Value, cwd: &Path, creates: bool) -> (String, String) {
    let path = |key: &str| theme::display_path(input_str(input, key), cwd);
    match name {
        "Read" => ("Read".into(), path("file_path")),
        "Write" => (if creates { "Create" } else { "Update" }.into(), path("file_path")),
        "Edit" | "MultiEdit" => ("Update".into(), path("file_path")),
        "NotebookEdit" => ("Update".into(), path("notebook_path")),
        "Bash" => ("Bash".into(), bash_display(input_str(input, "command"), cwd)),
        "Grep" => ("Search".into(), search_target(input, cwd)),
        "Glob" => ("Find".into(), search_target(input, cwd)),
        "WebFetch" => ("Fetch".into(), input_str(input, "url").to_string()),
        "WebSearch" => ("Web Search".into(), format!("\"{}\"", flat(input_str(input, "query")))),
        "Browser" => ("Browser".into(), browser::header(input)),
        "Agent" => ("Task".into(), flat(input_str(input, "description"))),
        "AgentWait" => ("Wait".into(), waited_for(input)),
        "TodoWrite" => ("Update Todos".into(), String::new()),
        // Its result shows the mission; raw criteria JSON says nothing here.
        "GoalUpdate" => ("Update Goal".into(), String::new()),
        "Skill" => ("Skill".into(), input_str(input, "skill").to_string()),
        "BashOutput" => (
            "BashOutput".into(),
            [input_str(input, "task_id"), input_str(input, "bash_id")].into_iter().find(|s| !s.is_empty()).unwrap_or("").to_string(),
        ),
        "TaskStop" => ("TaskStop".into(), input_str(input, "task_id").to_string()),
        "TaskCreate" => ("TaskCreate".into(), flat(input_str(input, "subject"))),
        "TaskGet" | "TaskUpdate" => (name.into(), input_str(input, "taskId").to_string()),
        "AskUserQuestion" => ("Question".into(), String::new()),
        "EnterPlanMode" => ("Plan mode".into(), String::new()),
        "ExitPlanMode" => ("Exit plan mode".into(), String::new()),
        "ToolSearch" => ("ToolSearch".into(), flat(input_str(input, "query"))),
        "MemorySearch" => ("Recall".into(), format!("\"{}\"", flat(input_str(input, "query")))),
        "History" => ("History".into(), {
            let action = input_str(input, "action");
            let detail = ["id", "pattern"].iter().map(|k| input_str(input, k)).find(|v| !v.is_empty()).unwrap_or("");
            if detail.is_empty() { action.to_string() } else { format!("{action} · {}", flat(detail)) }
        }),
        "CodeMap" => ("CodeMap".into(), input.get("focus").and_then(|f| f.as_array()).map(|f| f.iter().filter_map(|v| v.as_str()).collect::<Vec<_>>().join(", ")).unwrap_or_default()),
        "FieldNotes" => ("Field notes".into(), {
            let action = input_str(input, "action");
            let key = [input_str(input, "domain"), input_str(input, "topic")].iter().filter(|v| !v.is_empty()).cloned().collect::<Vec<_>>().join("/");
            let detail = if key.is_empty() { flat(input_str(input, "query")) } else { key };
            if detail.is_empty() { action.to_string() } else { format!("{action} · {detail}") }
        }),
        "Memory" => ("Memory".into(), {
            let action = input_str(input, "action").replace('_', " ");
            let detail = ["text", "title", "key", "tried", "id"].iter().map(|k| input_str(input, k)).find(|v| !v.is_empty()).unwrap_or("");
            if detail.is_empty() { action } else { format!("{action} · {}", flat(detail)) }
        }),
        other if crate::tools::registry::find(other).is_some() => crate::tools::registry::label(other, input).unwrap_or_default(),
        _ => {
            let verb = match name.strip_prefix("mcp__").and_then(|rest| rest.split_once("__")) {
                Some((server, tool)) => format!("{server} - {tool} (MCP)"),
                None => name.to_string(),
            };
            let target = input
                .as_object()
                .map(|map| {
                    map.iter()
                        .take(2)
                        .map(|(key, value)| match value.as_str() {
                            Some(s) => format!("{key}: \"{}\"", flat(s)),
                            None => format!("{key}: {value}"),
                        })
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .unwrap_or_default();
            (verb, target)
        }
    }
}

/// A shell command as headers and activity rows show it: on one line, and
/// without a leading `cd <dir> &&` (or `;`) when `<dir>` is the working
/// directory the command runs in anyway.
pub fn bash_display(command: &str, cwd: &Path) -> String {
    let flat = flat(command);
    crate::permissions::name_scratch(strip_cd_prefix(&flat, cwd).unwrap_or(&flat))
}

fn strip_cd_prefix<'a>(command: &'a str, cwd: &Path) -> Option<&'a str> {
    let rest = command.strip_prefix("cd ")?.trim_start();
    let quote = rest.chars().next().filter(|c| *c == '"' || *c == '\'');
    let (dir, after) = match quote {
        Some(q) => {
            let body = &rest[1..];
            let end = body.find(q)?;
            (&body[..end], &body[end + 1..])
        }
        None => {
            let end = rest.find(|c: char| c.is_whitespace() || c == ';' || c == '&').unwrap_or(rest.len());
            (&rest[..end], &rest[end..])
        }
    };
    let after = after.trim_start();
    let tail = after.strip_prefix("&&").or_else(|| after.strip_prefix(';'))?.trim_start();
    (!tail.is_empty() && same_dir(dir, cwd)).then_some(tail)
}

/// `dir` names the working directory (`.`, the path itself, or a path that
/// resolves to it through symlinks).
fn same_dir(dir: &str, cwd: &Path) -> bool {
    let trimmed = dir.trim_end_matches('/');
    if trimmed.is_empty() {
        return false;
    }
    if trimmed == "." || Path::new(trimmed) == cwd {
        return true;
    }
    let path = Path::new(trimmed);
    let full = if path.is_absolute() { path.to_path_buf() } else { cwd.join(path) };
    match (meccha_sys::path::canonicalize(&full), meccha_sys::path::canonicalize(cwd)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// `pattern`, ` in path` when one is given, and the Grep file filter:
/// `Decimal in src, *.py`. Shared by tool headers and subagent rows.
fn search_target(input: &serde_json::Value, cwd: &Path) -> String {
    let pattern = flat(input_str(input, "pattern"));
    // Quote a pattern with spaces so ` in path` stays unambiguous.
    let mut target = if pattern.contains(' ') { format!("\"{pattern}\"") } else { pattern };
    let p = input_str(input, "path");
    if !p.is_empty() && theme::display_path(p, cwd) != "." {
        target.push_str(&format!(" in {}", theme::display_path(p, cwd)));
    }
    let g = input_str(input, "glob");
    if !g.is_empty() {
        target.push_str(if p.is_empty() { " in " } else { ", " });
        target.push_str(g);
    }
    target
}

fn is_path_tool(name: &str) -> bool {
    matches!(name, "Read" | "Write" | "Edit" | "MultiEdit" | "NotebookEdit")
}

/// `● Verb(target)` fitted to one row of `width`, with the bullet in
/// `bullet_hex`. When the target does not fit, `alt` (the call's own short
/// description, if it has one) follows its start: the words are the model's,
/// so they never stand in for what runs.
fn header_line(
    name: &str,
    verb: &str,
    target: &str,
    alt: &str,
    bullet_hex: &str,
    width: usize,
    color: bool,
) -> String {
    let bullet = theme::paint_hex(bullet_hex, theme::glyph::BULLET, color);
    let verb_styled = theme::paint_bold(theme::TEXT, verb, color);
    if target.is_empty() {
        return format!("{bullet} {verb_styled}");
    }
    let room = width.saturating_sub(theme::str_width(verb) + 5).max(8);
    // Room for the description, once the target keeps enough of its own.
    let said = if is_path_tool(name) || alt.is_empty() || theme::str_width(target) <= room { 0 } else { theme::str_width(alt).min(room * 2 / 5) };
    let said = if said >= 8 && room >= said + 3 + 16 { said } else { 0 };
    let shown = if is_path_tool(name) {
        theme::fit_path(target, room)
    } else {
        clip(target, room - if said > 0 { said + 3 } else { 0 })
    };
    let after = if said > 0 { theme::paint_hex(theme::MUTED, &format!(" · {}", clip(alt, said)), color) } else { String::new() };
    format!(
        "{bullet} {verb_styled}{}{after}",
        theme::paint_hex(theme::TEXT, &format!("({shown})"), color)
    )
}

/// Untruncated target of a tool call, used for subagent activity so paths
/// can still be shown relative to the working directory.
pub fn activity_target(name: &str, input: &serde_json::Value) -> String {
    match name {
        "Read" | "Write" | "Edit" | "MultiEdit" => input_str(input, "file_path").to_string(),
        "NotebookEdit" => input_str(input, "notebook_path").to_string(),
        "Bash" => {
            // Commands that start alike (`cd <dir> && …`) look the same once
            // a narrow row cuts them off: the call's own description, when
            // it has one, says what each is doing.
            let description = flat(input_str(input, "description"));
            if description.is_empty() {
                bash_display(input_str(input, "command"), &std::env::current_dir().unwrap_or_default())
            } else {
                description
            }
        }
        "Grep" | "Glob" => search_target(input, &std::env::current_dir().unwrap_or_default()),
        "FieldNotes" | "Browser" | "AgentWait" => tool_label(name, input, Path::new(""), false).1,
        _ => permission_target(name, input),
    }
}

// ── Result blocks ──────────────────────────────────────────────────────────

/// `● Verb(target)` for a tool call, fitted to one row of `width`. Shared by
/// the live renderer and the `/resume` replay.
pub fn tool_header(
    name: &str,
    input: &serde_json::Value,
    cwd: &Path,
    creates: bool,
    bullet_hex: &str,
    width: usize,
    color: bool,
) -> String {
    let (verb, target) = tool_label(name, input, cwd, creates);
    let alt = flat(input_str(input, "description"));
    header_line(name, &verb, &target, &alt, bullet_hex, width, color)
}

/// The rows under a finished tool call's header (connected with `⎿`), each
/// fitted to `width`.
#[allow(clippy::too_many_arguments)]
pub fn tool_result_block_rows(
    name: &str,
    input: &serde_json::Value,
    output: &str,
    is_error: bool,
    cwd: &Path,
    width: usize,
    verbose: bool,
    color: bool,
) -> Vec<String> {
    let ctx = ResultCtx { name, input, cwd, width: width.saturating_sub(5), verbose, color };
    tool_result_rows(&ctx, output, is_error).into_iter().map(|row| clip(&row, width)).collect()
}

/// What a permission dialog left under a call the user denied, recovered
/// from the tool result: `(bullet, rows)`. `None` when it was not a denial.
fn denial_rows(name: &str, output: &str, width: usize, color: bool) -> Option<(&'static str, Vec<String>)> {
    let rest = output.strip_prefix(crate::ui::USER_DENIED_PREFIX)?;
    let muted = |s: &str| theme::paint_hex(theme::MUTED, s, color);
    let plan = name == "ExitPlanMode";
    if rest.contains("stopped the turn") {
        let row = format!(
            "{}{}",
            theme::paint_hex(theme::MUTED, "Interrupted", color),
            muted(" · What should Meccha do instead?")
        );
        return Some((theme::MUTED, under(vec![row], color)));
    }
    let note = rest.split_once("The user said: ").map(|(_, note)| flat(note));
    let label = if plan { muted("Kept planning") } else { theme::paint_hex(theme::ERROR, "Denied", color) };
    let row = match note {
        Some(note) => {
            let shown = theme::truncate_visible(&note, width.saturating_sub(20).max(20));
            format!("{label}{}", muted(&format!(" · \"{shown}\"")))
        }
        None => label,
    };
    Some((if plan { theme::MUTED } else { theme::ERROR }, under(vec![row], color)))
}

/// A finished tool call as one scrollback block, the way the live renderer
/// prints it: header with a green/red bullet, then the result summary. A
/// denial shows the dialog's outcome line (`Denied · "note"`).
#[allow(clippy::too_many_arguments)]
pub fn finished_tool_block(
    name: &str,
    input: &serde_json::Value,
    output: &str,
    is_error: bool,
    creates: bool,
    cwd: &Path,
    width: usize,
    color: bool,
) -> Vec<String> {
    let (note, output) = split_approval_note(output);
    let (bullet, mut rows) = match denial_rows(name, output, width, color) {
        Some(denied) => denied,
        None => (result_bullet(output, is_error), tool_result_block_rows(name, input, output, is_error, cwd, width, false, color)),
    };
    // What the dialog left under the call when it was approved with a note.
    if let Some(note) = note {
        let shown = theme::truncate_visible(&flat(note), width.saturating_sub(20).max(20));
        rows.splice(0..0, under(vec![theme::paint_hex(theme::MUTED, &format!("Approved · \"{shown}\""), color)], color));
    }
    let mut block = vec![tool_header(name, input, cwd, creates, bullet, width, color)];
    block.extend(rows);
    block
}

/// A successful Read or search that can join a run of adjacent ones:
/// `(is_read, label)`.
pub fn groupable_item(name: &str, input: &serde_json::Value, is_error: bool, cwd: &Path) -> Option<(bool, String)> {
    if is_error {
        return None;
    }
    match name {
        "Read" => Some((true, theme::display_path(input_str(input, "file_path"), cwd))),
        "Grep" | "Glob" => Some((false, search_target(input, cwd))),
        _ => None,
    }
}


/// Attach the `  ⎿  ` connector to the first row and indent the rest.
fn under(rows: Vec<String>, color: bool) -> Vec<String> {
    rows.into_iter()
        .enumerate()
        .map(|(i, row)| {
            if i == 0 {
                format!("  {}  {row}", theme::paint_hex(theme::SUBTLE, theme::glyph::RESULT, color))
            } else {
                format!("{RESULT_INDENT}{row}")
            }
        })
        .collect()
}

/// Keep at most `max` rows, ending with `… +N lines (ctrl+o to expand)`.
/// A single hidden row is simply shown.
fn collapse(mut rows: Vec<String>, max: usize, color: bool) -> Vec<String> {
    if rows.len() > max.saturating_add(1) {
        let hidden = rows.len() - max;
        rows.truncate(max);
        rows.push(collapse_hint(hidden, color));
    }
    rows
}

/// Keep the last `max` rows, preceded by `… +N lines (ctrl+o to expand)`.
fn collapse_tail(mut rows: Vec<String>, max: usize, color: bool) -> Vec<String> {
    if rows.len() > max.saturating_add(1) {
        let hidden = rows.len() - max;
        rows.drain(..hidden);
        rows.insert(0, collapse_hint(hidden, color));
    }
    rows
}

fn collapse_hint(hidden: usize, color: bool) -> String {
    theme::paint_hex(
        theme::MUTED,
        &format!("{} {COLLAPSE_HINT}", theme::more_lines(hidden)),
        color,
    )
}

fn bold_num(n: usize, color: bool) -> String {
    theme::paint_bold(theme::TEXT, &n.to_string(), color)
}

struct ResultCtx<'a> {
    name: &'a str,
    input: &'a serde_json::Value,
    cwd: &'a Path,
    /// Columns available after the 5-column result indent.
    width: usize,
    verbose: bool,
    color: bool,
}

impl ResultCtx<'_> {
    fn max_rows(&self) -> usize {
        if self.verbose {
            24
        } else {
            3
        }
    }

    fn muted(&self, text: &str) -> String {
        theme::paint_hex(theme::MUTED, &clip(text, self.width), self.color)
    }

    /// The call's file path, relative to the working directory and fitted to
    /// `max` columns (keeping the file name).
    fn path_within(&self, max: usize) -> String {
        let key = if self.name == "NotebookEdit" { "notebook_path" } else { "file_path" };
        theme::fit_path(&theme::display_path(input_str(self.input, key), self.cwd), max.max(12))
    }
}

/// Rows under a tool header (already connected with `⎿`).
fn tool_result_rows(ctx: &ResultCtx, output: &str, is_error: bool) -> Vec<String> {
    // The marks around third-party content are for the model.
    let out = crate::security::provenance::body(output.trim_end());
    // Not a failure: it waits for the user.
    if let Some((_, reason)) = crate::mission::parse_held_line(out) {
        let row = format!("{}{}", theme::paint_hex(theme::WARNING, "Held for you", ctx.color), ctx.muted(&format!(" · {}", flat(reason))));
        return under(vec![clip(&row, ctx.width)], ctx.color);
    }
    let rows = match ctx.name {
        "Bash" => bash_rows(ctx, out, is_error),
        "Browser" => browser::result_rows(ctx.input, out, is_error, ctx.width.max(12), ctx.verbose, ctx.color),
        _ if is_error => error_rows(ctx, out),
        "BashOutput" => bash_output_rows(ctx, out),
        "Read" => read_rows(ctx, out),
        "Write" if output.starts_with("Overwrote ") => edit_rows(ctx, out),
        "Write" => write_rows(ctx),
        "Edit" | "MultiEdit" => edit_rows(ctx, out),
        "Grep" | "Glob" => search_rows(ctx, out),
        "TodoWrite" => todo_rows(ctx),
        "GoalUpdate" => goal_rows(ctx),
        "WebSearch" => web_search_rows(ctx, out),
        "WebFetch" => web_fetch_rows(ctx, out),
        "Skill" => vec![ctx.muted("Loaded skill instructions")],
        "AskUserQuestion" if out.starts_with(crate::mission::QUESTIONS_RECORDED) => question_rows(ctx, out),
        // What was chosen for them, and why.
        "AskUserQuestion" if out.starts_with(crate::tools::UNANSWERED) => {
            let settled = out.lines().filter_map(|l| l.strip_prefix("- ")).flat_map(|l| theme::wrap_plain(&flat(l), ctx.width.max(12)));
            settled.map(|row| theme::paint_hex(theme::TEXT, &row, ctx.color)).collect()
        }
        // These outputs are instructions to the model; the user sees what changed.
        "EnterPlanMode" if out.starts_with(crate::account::UNASKED) => vec![ctx.muted("Full autonomy · it plans and goes on")],
        "EnterPlanMode" => vec![ctx.muted("Plan mode on · no edits until the plan is approved")],
        // The plan stays readable: the work is checked against it.
        "ExitPlanMode" if out.starts_with("Plan approved") => {
            let onward = if out.contains("auto-accepted") {
                " · edits run without asking"
            } else if out.contains("from before the plan") {
                " · back in the mode you had chosen"
            } else {
                ""
            };
            let mut rows = vec![ctx.muted(&format!("Plan approved{onward}"))];
            let plan = theme::reveal_controls(input_str(ctx.input, "plan"));
            if !plan.trim().is_empty() {
                rows.push(String::new());
                rows.extend(crate::interactive::markdown_preview(plan.trim(), ctx.width, ctx.color));
            }
            rows
        }
        "ExitPlanMode" => vec![ctx.muted("Plan mode was not on, so there was nothing to approve")],
        "Agent" if output.starts_with("Queued background agent") => {
            vec![ctx.muted("Queued · starts when a model slot frees up")]
        }
        "Agent" if crate::agent::is_background_start(output) => {
            vec![ctx.muted("Running in the background · its report arrives when it finishes")]
        }
        "Agent" => vec![theme::paint_hex(theme::TEXT, "Done", ctx.color)],
        // The reports are for the model, which says what is in them.
        "AgentWait" if out.contains(crate::swarm::REPORT_OPEN) => {
            let count = out.matches(crate::swarm::REPORT_OPEN).count();
            let more = if out.contains("Still running: ") { " · others still work" } else { "" };
            vec![theme::paint_hex(theme::TEXT, &format!("{} in{more}", crate::interactive::pluralize(count, "report")), ctx.color)]
        }
        _ => generic_rows(ctx, out),
    };
    under(rows, ctx.color)
}

/// A mission's questions, asked without waiting: each one with what
/// becomes of it (`Q1 Which store? · likely SQLite in 5m`).
fn question_rows(ctx: &ResultCtx, out: &str) -> Vec<String> {
    let asked = ctx.input.get("questions").and_then(|v| v.as_array()).cloned().unwrap_or_default();
    asked
        .iter()
        .zip(crate::mission::recorded_questions(out))
        .map(|(q, (id, state))| {
            let state = format!(" · {state}");
            let room = ctx.width.saturating_sub(theme::str_width(&state) + theme::str_width(id) + 1).max(12);
            format!("{} {}{}", theme::paint_hex(theme::LAVENDER, id, ctx.color), theme::paint_hex(theme::TEXT, &clip(&flat(input_str(q, "question")), room), ctx.color), ctx.muted(&state))
        })
        .collect()
}

/// The user's note on their approval leads a result; the dialog showed it
/// already: `(note, the tool's own output)`.
fn split_approval_note(output: &str) -> (Option<&str>, &str) {
    match output.strip_prefix(crate::ui::USER_APPROVED_NOTE_PREFIX).and_then(|rest| rest.split_once("\n\n")) {
        Some((note, rest)) => (Some(note.trim()), rest),
        None => (None, output),
    }
}

/// The colour of a finished call's bullet.
fn result_bullet(output: &str, is_error: bool) -> &'static str {
    match is_error {
        true if crate::mission::parse_held_line(output).is_some() => theme::WARNING,
        true => theme::ERROR,
        false => theme::SUCCESS,
    }
}

fn error_rows(ctx: &ResultCtx, out: &str) -> Vec<String> {
    let cwd_prefix = format!("{}/", ctx.cwd.display());
    let lines: Vec<String> = out
        .lines()
        .map(|l| sanitize(&l.replace(&cwd_prefix, "")))
        .filter(|l| !l.trim().is_empty())
        .collect();
    if lines.is_empty() {
        return vec![theme::paint_hex(theme::ERROR, "Error", ctx.color)];
    }
    let rows = lines
        .iter()
        .enumerate()
        .map(|(i, line)| {
            let mut text = if i == 0 && !line.to_ascii_lowercase().starts_with("error") {
                format!("Error: {line}")
            } else {
                line.clone()
            };
            // Tool errors go on to tell the model what to try next; when
            // the line does not fit, its first sentence (what happened) is
            // the part for the user, instead of a cut-off half sentence.
            if theme::str_width(&text) > ctx.width {
                let end = sentence_end(&text);
                if end < text.len() && theme::str_width(text[..end].trim_end_matches('.')) <= ctx.width {
                    text = text[..end].trim_end_matches('.').to_string();
                }
            }
            theme::paint_hex(theme::ERROR, &clip(&text, ctx.width), ctx.color)
        })
        .collect();
    collapse(rows, if ctx.verbose { 12 } else { 2 }, ctx.color)
}

fn generic_rows(ctx: &ResultCtx, out: &str) -> Vec<String> {
    let rows: Vec<String> = out
        .lines()
        .map(sanitize)
        .filter(|l| !l.trim().is_empty())
        .map(|l| ctx.muted(&l))
        .collect();
    if rows.is_empty() {
        return vec![ctx.muted("(No content)")];
    }
    collapse(rows, ctx.max_rows(), ctx.color)
}

fn read_rows(ctx: &ResultCtx, out: &str) -> Vec<String> {
    let color = ctx.color;
    if let Some(rest) = out.strip_prefix("[binary file: ") {
        let size = rest
            .rsplit_once('(')
            .and_then(|(_, tail)| tail.split(')').next())
            .unwrap_or("");
        return vec![theme::paint_hex(theme::TEXT, &format!("Read binary file ({size})"), color)];
    }
    if let Some(summary) = crate::tools::fs_tools::image_read_summary(out) {
        return vec![theme::paint_hex(theme::TEXT, &summary, color)];
    }
    if out.ends_with("(empty file)") {
        return vec![format!("Read {} lines", bold_num(0, color))];
    }
    let (count, total) = read_counts(out);
    let num = |n: usize| theme::paint_bold(theme::TEXT, &theme::format_number(n), color);
    let unit = if total.unwrap_or(count) == 1 { "line" } else { "lines" };
    match total {
        Some(total) if total != count => vec![format!("Read {} of {} {unit}", num(count), num(total))],
        _ => vec![format!("Read {} {unit}", num(count))],
    }
}

/// Lines a Read call returned and, when it did not return the whole file,
/// the file's total line count. The count is the requested range (first to
/// last numbered line, so a middle elided for size still counts); the total
/// comes from the `[... N more lines; call Read with offset=M …]` trailer, or
/// from the last line number when reading started past line 1.
fn read_counts(out: &str) -> (usize, Option<usize>) {
    let numbers: Vec<usize> = out
        .lines()
        .filter_map(|line| line.split_once('\t').and_then(|(num, _)| num.trim().parse::<usize>().ok()))
        .collect();
    let (Some(first), Some(last)) = (numbers.first(), numbers.last()) else {
        return (0, None);
    };
    let count = last + 1 - first;
    let more = out.lines().find_map(|line| {
        let rest = line.trim().strip_prefix("[... ")?;
        let (n, tail) = rest.split_once(' ')?;
        tail.starts_with("more lines").then(|| n.parse::<usize>().ok()).flatten()
    });
    match more {
        Some(more) => (count, Some(last + more)),
        None if *first > 1 => (count, Some(*last)),
        None => (count, None),
    }
}

fn code_preview(ctx: &ResultCtx, content: &str, first_line: usize, max: usize) -> Vec<String> {
    let lines: Vec<&str> = content.lines().collect();
    let gutter = (first_line + lines.len()).to_string().len();
    let rows: Vec<String> = lines
        .iter()
        .enumerate()
        .map(|(i, line)| {
            format!(
                "{} {}",
                theme::paint_hex(theme::MUTED, &format!("{:>gutter$}", first_line + i), ctx.color),
                clip(&sanitize(line), ctx.width.saturating_sub(gutter + 1))
            )
        })
        .collect();
    collapse(rows, max, ctx.color)
}

fn write_rows(ctx: &ResultCtx) -> Vec<String> {
    let content = input_str(ctx.input, "content");
    let count = content.lines().count();
    let mut rows = vec![format!(
        "Wrote {} {} to {}",
        bold_num(count, ctx.color),
        if count == 1 { "line" } else { "lines" },
        theme::paint_bold(theme::TEXT, &ctx.path_within(ctx.width.saturating_sub(22)), ctx.color)
    )];
    let max = if ctx.verbose { 40 } else { 4 };
    rows.extend(code_preview(ctx, content, 1, max));
    rows
}

#[derive(Clone, Debug, PartialEq)]
enum DiffRow {
    Context(usize, String),
    Removed(usize, String),
    Added(usize, String),
    Gap,
}

/// Parse a unified diff into numbered rows.
fn parse_unified_diff(diff: &str) -> Vec<DiffRow> {
    let mut rows = Vec::new();
    let (mut old_no, mut new_no) = (0usize, 0usize);
    let mut seen_hunk = false;
    for line in diff.lines() {
        if line.starts_with("--- ") || line.starts_with("+++ ") {
            continue;
        }
        if let Some(rest) = line.strip_prefix("@@") {
            let mut parts = rest.split_whitespace();
            let parse = |part: Option<&str>, sign: char| {
                part.and_then(|p| p.strip_prefix(sign))
                    .and_then(|p| p.split(',').next())
                    .and_then(|n| n.parse::<usize>().ok())
                    .unwrap_or(1)
            };
            old_no = parse(parts.next(), '-');
            new_no = parse(parts.next(), '+');
            if seen_hunk {
                rows.push(DiffRow::Gap);
            }
            seen_hunk = true;
            continue;
        }
        if !seen_hunk {
            continue;
        }
        if let Some(text) = line.strip_prefix('+') {
            rows.push(DiffRow::Added(new_no, text.replace('\t', "    ")));
            new_no += 1;
        } else if let Some(text) = line.strip_prefix('-') {
            rows.push(DiffRow::Removed(old_no, text.replace('\t', "    ")));
            old_no += 1;
        } else if let Some(text) = line.strip_prefix(' ') {
            rows.push(DiffRow::Context(new_no, text.replace('\t', "    ")));
            old_no += 1;
            new_no += 1;
        } else if line.is_empty() {
            rows.push(DiffRow::Context(new_no, String::new()));
            old_no += 1;
            new_no += 1;
        }
    }
    rows
}

/// Word-level change ranges (char indices) for a removed/added line pair, or
/// None when the lines are too different for emphasis to help.
fn word_changes(old: &str, new: &str) -> Option<(Vec<(usize, usize)>, Vec<(usize, usize)>)> {
    let old_tokens = diff_tokens(old);
    let new_tokens = diff_tokens(new);
    let diff = TextDiff::configure().diff_slices(&old_tokens, &new_tokens);
    if diff.ratio() < 0.4 {
        return None;
    }
    let (mut old_ranges, mut new_ranges) = (Vec::new(), Vec::new());
    let (mut old_pos, mut new_pos) = (0usize, 0usize);
    for change in diff.iter_all_changes() {
        let len = change.value().chars().count();
        match change.tag() {
            ChangeTag::Equal => {
                old_pos += len;
                new_pos += len;
            }
            ChangeTag::Delete => {
                push_range(&mut old_ranges, old_pos, old_pos + len);
                old_pos += len;
            }
            ChangeTag::Insert => {
                push_range(&mut new_ranges, new_pos, new_pos + len);
                new_pos += len;
            }
        }
    }
    Some((old_ranges, new_ranges))
}

/// Merge adjacent ranges so emphasis reads as whole words.
fn push_range(ranges: &mut Vec<(usize, usize)>, start: usize, end: usize) {
    if let Some(last) = ranges.last_mut() {
        if last.1 == start {
            last.1 = end;
            return;
        }
    }
    ranges.push((start, end));
}

/// Split a line into identifier runs, whitespace runs, and single symbols.
fn diff_tokens(text: &str) -> Vec<&str> {
    let mut tokens = Vec::new();
    let mut start = 0usize;
    let mut kind = 0u8;
    for (idx, ch) in text.char_indices() {
        let k = if ch.is_alphanumeric() || ch == '_' {
            1
        } else if ch.is_whitespace() {
            2
        } else {
            3
        };
        if idx > start && (k != kind || k == 3) {
            tokens.push(&text[start..idx]);
            start = idx;
        }
        kind = k;
    }
    if start < text.len() {
        tokens.push(&text[start..]);
    }
    tokens
}

/// One diff row: muted line number, sign, then text on a full-width band.
fn render_diff_row(
    number: usize,
    gutter: usize,
    sign: char,
    text: &str,
    emphasis: &[(usize, usize)],
    width: usize,
    color: bool,
) -> String {
    let num = theme::paint_hex(theme::MUTED, &format!("{number:>gutter$}"), color);
    let text = text.replace('\t', "    ");
    let body_width = width.saturating_sub(gutter + 1);
    let mut body = format!("{sign} {text}");
    if theme::str_width(&body) > body_width {
        body = theme::truncate_visible(&body, body_width);
    }
    if !color {
        return format!("{num} {body}");
    }
    let (bg, word_bg, fg) = match sign {
        '+' => (theme::DIFF_ADD_BG, theme::DIFF_ADD_WORD, theme::SUCCESS),
        '-' => (theme::DIFF_DEL_BG, theme::DIFF_DEL_WORD, theme::ERROR),
        _ => {
            return format!("{num} {}", theme::paint_hex(theme::MUTED, &body, color));
        }
    };
    if !theme::use_truecolor() {
        // Without truecolor the bands look muddy; color the text instead.
        return format!("{num} {}", theme::paint_hex(fg, &body, color));
    }
    let pad = body_width.saturating_sub(theme::str_width(&body));
    // The band spans the whole row: line number, sign, text, and padding to
    // the content width, so every changed row is one solid bar.
    let mut out = theme::style_hex(None, Some(bg), "", &format!("{number:>gutter$} "), color);
    // Emphasis offsets are relative to `text`; the body starts with "± ".
    let mut current_word = None;
    let mut run = String::new();
    for (idx, ch) in body.chars().enumerate() {
        let in_word = idx >= 2 && emphasis.iter().any(|(s, e)| idx - 2 >= *s && idx - 2 < *e);
        if current_word != Some(in_word) && !run.is_empty() {
            let b = if current_word == Some(true) { word_bg } else { bg };
            out.push_str(&theme::style_hex(None, Some(b), "", &run, color));
            run.clear();
        }
        current_word = Some(in_word);
        run.push(ch);
    }
    if !run.is_empty() {
        let b = if current_word == Some(true) { word_bg } else { bg };
        out.push_str(&theme::style_hex(None, Some(b), "", &run, color));
    }
    out.push_str(&theme::style_hex(None, Some(bg), "", &" ".repeat(pad), color));
    out
}

/// Minimum width of the diff line-number column.
const DIFF_GUTTER: usize = 4;

fn render_diff(rows: &[DiffRow], width: usize, max: usize, color: bool) -> Vec<String> {
    let gutter = rows
        .iter()
        .map(|row| match row {
            DiffRow::Context(n, _) | DiffRow::Removed(n, _) | DiffRow::Added(n, _) => *n,
            DiffRow::Gap => 0,
        })
        .max()
        .unwrap_or(1)
        .to_string()
        .len()
        // A stable minimum keeps the +/- column in place from edit to edit.
        .max(DIFF_GUTTER);
    let mut emphasis: Vec<Vec<(usize, usize)>> = vec![Vec::new(); rows.len()];
    let mut i = 0;
    while i < rows.len() {
        let del_start = i;
        while i < rows.len() && matches!(rows[i], DiffRow::Removed(..)) {
            i += 1;
        }
        let add_start = i;
        while i < rows.len() && matches!(rows[i], DiffRow::Added(..)) {
            i += 1;
        }
        let dels = add_start - del_start;
        let adds = i - add_start;
        if dels > 0 && dels == adds {
            for k in 0..dels {
                if let (DiffRow::Removed(_, old), DiffRow::Added(_, new)) =
                    (&rows[del_start + k], &rows[add_start + k])
                {
                    if let Some((o, n)) = word_changes(old, new) {
                        emphasis[del_start + k] = o;
                        emphasis[add_start + k] = n;
                    }
                }
            }
        }
        if i == del_start {
            i += 1;
        }
    }
    let rendered: Vec<String> = rows
        .iter()
        .enumerate()
        .map(|(index, row)| match row {
            DiffRow::Context(n, text) => render_diff_row(*n, gutter, ' ', text, &[], width, color),
            DiffRow::Removed(n, text) => {
                render_diff_row(*n, gutter, '-', text, &emphasis[index], width, color)
            }
            DiffRow::Added(n, text) => {
                render_diff_row(*n, gutter, '+', text, &emphasis[index], width, color)
            }
            DiffRow::Gap => theme::paint_hex(theme::MUTED, &format!("{:>gutter$}", "..."), color),
        })
        .collect();
    collapse(rendered, max, color)
}

/// Numbered, banded rows for one file's unified diff (`@@` hunks), uncollapsed.
pub fn unified_diff_lines(diff: &str, width: usize, color: bool) -> Vec<String> {
    render_diff(&parse_unified_diff(diff), width, usize::MAX, color)
}

fn edit_rows(ctx: &ResultCtx, out: &str) -> Vec<String> {
    let diff = out.split_once('\n').map(|(_, rest)| rest).unwrap_or("");
    let rows = parse_unified_diff(diff);
    let adds = rows.iter().filter(|r| matches!(r, DiffRow::Added(..))).count();
    let dels = rows.iter().filter(|r| matches!(r, DiffRow::Removed(..))).count();
    let color = ctx.color;
    let mut counts = Vec::new();
    if adds > 0 {
        counts.push(format!("{} {}", bold_num(adds, color), if adds == 1 { "addition" } else { "additions" }));
    }
    if dels > 0 {
        counts.push(format!("{} {}", bold_num(dels, color), if dels == 1 { "removal" } else { "removals" }));
    }
    let tail = if counts.is_empty() {
        " (no changes)".to_string()
    } else {
        format!(" with {}", counts.join(" and "))
    };
    let path = ctx.path_within(ctx.width.saturating_sub(8 + theme::visible_width(&tail)));
    let summary = format!("Updated {}{tail}", theme::paint_bold(theme::TEXT, &path, color));
    let mut result = vec![summary];
    let max = if ctx.verbose { 200 } else { 16 };
    // Bands stop one column short of the edge: a row that fills the
    // terminal exactly leaves the cursor in the pending-wrap state, and
    // some terminals then drop its trailing (band) cells.
    result.extend(render_diff(&rows, ctx.width.saturating_sub(1), max, color));
    result.extend(check_rows(ctx, out));
    result
}

/// What the post-edit checks found (`crate::code::checks`): new errors in
/// the warning color with the first few, and a format note; a clean check
/// shows nothing.
fn check_rows(ctx: &ResultCtx, out: &str) -> Vec<String> {
    let mut rows = Vec::new();
    let lines: Vec<&str> = out.lines().collect();
    if let Some(line) = lines.iter().find(|l| l.starts_with("Formatted ")) {
        rows.push(ctx.muted(line.split(';').next().unwrap_or(line)));
    }
    if let Some(at) = lines.iter().position(|l| l.starts_with("Checks: ") && !l.starts_with("Checks: no new problems")) {
        let summary = lines[at].trim_start_matches("Checks: ");
        let mut chars = summary.chars();
        let summary: String = chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default();
        rows.push(theme::paint_hex(theme::WARNING, &clip(&summary, ctx.width), ctx.color));
        let problems: Vec<&&str> = lines[at + 1..].iter().filter(|l| !l.trim().is_empty()).collect();
        for problem in problems.iter().take(3) {
            rows.push(ctx.muted(problem.trim()));
        }
        if problems.len() > 3 {
            rows.push(ctx.muted(&format!("… +{} more", problems.len() - 3)));
        }
    }
    rows
}

/// A background task check: its state (`running · 0m 12s elapsed · 2 KB
/// output`), then the new output like any command's. The command and log
/// path the model gets are left out: the header already names the task.
fn bash_output_rows(ctx: &ResultCtx, out: &str) -> Vec<String> {
    let Some(state) = out
        .lines()
        .next()
        .and_then(|l| l.strip_prefix("Task "))
        .and_then(|l| Some(l.split_once(" [")?.1.strip_suffix(']')?.to_string()))
    else {
        return generic_rows(ctx, out);
    };
    let body = out.split_once("\nNew output:\n").map(|(_, b)| b).unwrap_or("");
    let body = body.split("\n\nStill running.").next().unwrap_or("").trim_end();
    let mut rows = vec![ctx.muted(&state)];
    if !body.is_empty() && !body.starts_with("(no new output") {
        rows.extend(bash_rows(ctx, body, false));
    }
    rows
}

fn bash_rows(ctx: &ResultCtx, out: &str, is_error: bool) -> Vec<String> {
    let color = ctx.color;
    if out.starts_with("Command started in the background.") {
        let id = out
            .lines()
            .find_map(|l| l.strip_prefix("Task ID: "))
            .unwrap_or("")
            .trim();
        return vec![ctx.muted(&format!("Running in the background · {id}"))];
    }
    let mut rows: Vec<String> = Vec::new();
    let mut stderr = false;
    let mut exit_code: Option<String> = None;
    let mut saved: Option<String> = None;
    let mut structured = false;
    let mut held: Option<String> = None;
    for line in out.lines() {
        // The line above the prompt says that commands are sandboxed; here
        // it matters when the sandbox stopped one.
        match crate::tools::sandbox::note_words(line) {
            Some(_) if ctx.verbose => {}
            Some(words) => {
                held = held.or(words);
                continue;
            }
            None => {}
        }
        match line.trim_end() {
            marker @ ("stdout:" | "stderr:") => {
                // The blank row before a section marker separates the
                // sections; inside one block it would read as a gap.
                while rows.last().map(|r| theme::visible_width(r) == 0).unwrap_or(false) {
                    rows.pop();
                }
                stderr = marker == "stderr:";
                structured = true;
                continue;
            }
            "(no output)" => continue,
            _ => {}
        }
        if let Some(code) = line.strip_prefix("Exit code: ") {
            exit_code = Some(code.trim().to_string());
            continue;
        }
        if let Some(path) = line.strip_prefix("[full output saved to ") {
            saved = Some(path.trim_end_matches(']').to_string());
            continue;
        }
        let clean = sanitize(line);
        let shown = clip(&clean, ctx.width);
        // Programs write progress and warnings to stderr too: it is only
        // an error when the command failed.
        rows.push(if is_error && (stderr || !structured) {
            theme::paint_hex(theme::ERROR, &shown, color)
        } else if stderr {
            theme::paint_hex(theme::MUTED, &shown, color)
        } else {
            theme::paint_hex(theme::TEXT, &shown, color)
        });
    }
    // Trim blank rows at both ends (section separators).
    while rows.last().map(|r| theme::visible_width(r) == 0).unwrap_or(false) {
        rows.pop();
    }
    while rows.first().map(|r| theme::visible_width(r) == 0).unwrap_or(false) {
        rows.remove(0);
    }
    let mut result = Vec::new();
    match exit_code.filter(|c| c != "0") {
        Some(code) if is_error => {
            result.push(theme::paint_hex(theme::ERROR, &format!("Error: Exit code {code}"), color))
        }
        // A non-zero exit that means "nothing found" (grep, diff) is not a failure.
        Some(code) => result.push(ctx.muted(&format!("Exit code {code}"))),
        None => {}
    }
    if rows.is_empty() && result.is_empty() {
        result.push(ctx.muted("(No content)"));
    }
    // The end of command output carries the verdict (test summaries, the
    // error that made it fail), so a long result shows its tail.
    let max = if ctx.verbose { 40 } else if result.is_empty() { 4 } else { 3 };
    result.extend(collapse_tail(rows, max, color));
    if let Some(held) = held {
        result.push(theme::paint_hex(theme::WARNING, &clip(&held, ctx.width), color));
    }
    if let Some(path) = saved {
        result.push(ctx.muted(&format!("Full output saved to {}", theme::display_path(&path, ctx.cwd))));
    }
    result
}

fn search_rows(ctx: &ResultCtx, out: &str) -> Vec<String> {
    let color = ctx.color;
    let first = out.lines().next().unwrap_or("");
    if first.starts_with("No files matched") || first.starts_with("No matches") || first.starts_with("No entries") {
        return vec![ctx.muted(if ctx.name == "Glob" { "No files found" } else { "No matches found" })];
    }
    let mut entries: Vec<&str> = Vec::new();
    let mut more = 0usize;
    let mut limited = false;
    let mut totals: Option<(usize, usize)> = None;
    for line in out.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("[... ") {
            if let Some(n) = rest.split_whitespace().next().and_then(|n| n.parse::<usize>().ok()) {
                more += n;
            } else {
                limited = true;
            }
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("Total matches: ") {
            let mut nums = rest
                .split(|c: char| !c.is_ascii_digit())
                .filter_map(|n| n.parse::<usize>().ok());
            totals = Some((nums.next().unwrap_or(0), nums.next().unwrap_or(0)));
            continue;
        }
        entries.push(trimmed);
    }
    let total = entries.len() + more;
    let is_content = ctx.name == "Grep" && input_str(ctx.input, "output_mode") == "content";
    let summary = match totals {
        Some((matches, files)) => format!(
            "Found {} across {}",
            plural(matches, "match", "matches"),
            plural(files, "file", "files")
        ),
        None if is_content => format!("Found {}", plural(total, "line", "lines")),
        None => format!(
            "Found {}{}",
            plural(total, "file", "files"),
            if limited { " (limited to the first 500)" } else { "" }
        ),
    };
    let mut rows = vec![theme::paint_hex(theme::TEXT, &summary, color)];
    let max = ctx.max_rows();
    let shown = if entries.len() > max + 1 { max } else { entries.len() };
    rows.extend(entries.iter().take(shown).map(|e| ctx.muted(&sanitize(e))));
    let hidden = entries.len() - shown + more;
    if hidden > 0 {
        rows.push(collapse_hint(hidden, color));
    }
    rows
}

fn todo_rows(ctx: &ResultCtx) -> Vec<String> {
    let Some(todos) = ctx.input.get("todos").and_then(|v| v.as_array()) else {
        return vec![ctx.muted("Updated todos")];
    };
    if todos.is_empty() {
        return vec![ctx.muted("Cleared todos")];
    }
    todos
        .iter()
        .map(|todo| {
            let content = clip(&flat(input_str(todo, "content")), ctx.width.saturating_sub(2));
            checklist_row(input_str(todo, "status"), &content, ctx.color)
        })
        .collect()
}

/// One todo (or goal criterion) row: `☒` done (muted, struck through),
/// `◼` in progress (bold), `☐` open, `✗` blocked.
pub fn checklist_row(status: &str, text: &str, color: bool) -> String {
    match status {
        "completed" | "done" => format!(
            "{} {}",
            theme::paint_hex(theme::MUTED, theme::glyph::TODO_DONE, color),
            theme::style_hex(Some(theme::MUTED), None, "9", text, color)
        ),
        "in_progress" => format!(
            "{} {}",
            theme::paint_bold(theme::TEXT, theme::glyph::TODO_ACTIVE, color),
            theme::paint_bold(theme::TEXT, text, color)
        ),
        "blocked" => format!(
            "{} {}",
            theme::paint_hex(theme::WARNING, theme::glyph::CROSS, color),
            theme::paint_hex(theme::TEXT, text, color)
        ),
        _ => format!(
            "{} {}",
            theme::paint_hex(theme::TEXT, theme::glyph::TODO_OPEN, color),
            theme::paint_hex(theme::TEXT, text, color)
        ),
    }
}

/// A todo update that keeps the same plan (same items, same order) shows
/// only the items whose status changed and the progress, so a long run's
/// transcript is not the whole list again at every step. `None` when the
/// plan itself changed (or there was none before): then the full list shows.
pub fn todo_progress_rows(previous: Option<&serde_json::Value>, input: &serde_json::Value, width: usize, color: bool) -> Option<Vec<String>> {
    let before = previous?.as_array()?;
    let after = input.get("todos")?.as_array()?;
    let content = |t: &serde_json::Value| flat(input_str(t, "content"));
    if before.len() != after.len() || after.is_empty() || before.iter().zip(after).any(|(a, b)| content(a) != content(b)) {
        return None;
    }
    let text_width = width.saturating_sub(5 + 2);
    let mut rows: Vec<String> = before
        .iter()
        .zip(after)
        .filter(|(a, b)| input_str(a, "status") != input_str(b, "status"))
        .map(|(_, b)| checklist_row(input_str(b, "status"), &clip(&content(b), text_width), color))
        .collect();
    let done = after.iter().filter(|t| input_str(t, "status") == "completed").count();
    let progress = if done == after.len() {
        format!("All {} todos done", after.len())
    } else {
        format!("{done} of {} done", after.len())
    };
    if rows.is_empty() {
        rows.push(theme::paint_hex(theme::MUTED, &format!("No changes · {progress}"), color));
    } else {
        rows.push(theme::paint_hex(theme::MUTED, &progress, color));
    }
    Some(under(rows, color).into_iter().map(|row| clip(&row, width)).collect())
}

/// GoalUpdate: the goal when it is set, the criteria as a checklist, and a
/// status change; otherwise one line naming what was recorded.
fn goal_rows(ctx: &ResultCtx) -> Vec<String> {
    let color = ctx.color;
    let input = ctx.input;
    let mut rows = Vec::new();
    let goal = flat(input_str(input, "goal"));
    if !goal.is_empty() {
        for part in theme::wrap_plain(&goal, ctx.width.max(20)) {
            rows.push(theme::paint_hex(theme::TEXT, &part, color));
        }
    }
    if let Some(criteria) = input.get("criteria").and_then(|v| v.as_array()) {
        let max = if ctx.verbose { criteria.len() } else { 8 };
        for criterion in criteria.iter().take(max) {
            let text = clip(&flat(input_str(criterion, "text")), ctx.width.saturating_sub(2));
            rows.push(checklist_row(input_str(criterion, "status"), &text, color));
        }
        if criteria.len() > max {
            rows.push(ctx.muted(&format!("… +{} more criteria (ctrl+o to expand)", criteria.len() - max)));
        }
    }
    // Questions nobody answered, decided or left for the user.
    for item in input.get("decide").and_then(|v| v.as_array()).into_iter().flatten() {
        let end = if item["leave"] == true { "waits for you".to_string() } else { format!("{} · {}", flat(input_str(item, "answer")), flat(input_str(item, "why"))) };
        rows.push(theme::paint_hex(theme::TEXT, &clip(&format!("{} → {end}", input_str(item, "question")), ctx.width), color));
    }
    let list_len = |key: &str| input.get(key).and_then(|v| v.as_array()).map(|a| a.len()).unwrap_or(0);
    match input_str(input, "status") {
        "done" => rows.push(theme::paint_hex(theme::SUCCESS, "Marked done", color)),
        "blocked" => {
            let blocker = input
                .get("blockers")
                .and_then(|v| v.as_array())
                .and_then(|a| a.first())
                .and_then(|v| v.as_str())
                .map(flat)
                .unwrap_or_default();
            let text = if blocker.is_empty() { "Blocked".to_string() } else { format!("Blocked: {blocker}") };
            rows.push(theme::paint_hex(theme::WARNING, &clip(&text, ctx.width), color));
        }
        _ => {}
    }
    if rows.is_empty() {
        let mut noted = Vec::new();
        if let Some(step) = input
            .get("nextSteps")
            .and_then(|v| v.as_array())
            .and_then(|a| a.first())
            .and_then(|v| v.as_str())
        {
            noted.push(format!("next: {}", flat(step)));
        }
        let facts = list_len("facts");
        if facts > 0 {
            noted.push(plural(facts, "fact noted", "facts noted"));
        }
        let artifacts = list_len("artifacts");
        if artifacts > 0 {
            noted.push(plural(artifacts, "artifact recorded", "artifacts recorded"));
        }
        if list_len("blockers") > 0 {
            noted.push(plural(list_len("blockers"), "blocker", "blockers"));
        }
        let text = if noted.is_empty() { "Updated the goal".to_string() } else { noted.join(" · ") };
        rows.push(ctx.muted(&text));
    }
    rows
}

fn url_host(url: &str) -> &str {
    let rest = url
        .trim_start_matches("https://")
        .trim_start_matches("http://");
    let host = rest.split('/').next().unwrap_or(rest);
    host.trim_start_matches("www.")
}

fn web_search_rows(ctx: &ResultCtx, out: &str) -> Vec<String> {
    let color = ctx.color;
    let mut results: Vec<(String, String)> = Vec::new();
    for raw in out.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with("Search results for:") {
            continue;
        }
        if let Some((_, title)) = split_numbered_item(line) {
            results.push((title.to_string(), String::new()));
        } else if let Some(last) = results.last_mut() {
            if last.1.is_empty() && (line.starts_with("http://") || line.starts_with("https://")) {
                last.1 = line.to_string();
            }
        }
    }
    if results.is_empty() {
        return generic_rows(ctx, out);
    }
    let mut rows = vec![theme::paint_hex(
        theme::TEXT,
        &format!("Found {}", plural(results.len(), "result", "results")),
        color,
    )];
    let listed: Vec<String> = results
        .iter()
        .map(|(title, url)| {
            let host = url_host(url);
            let room = ctx.width.saturating_sub(theme::str_width(host) + 3).max(12);
            let title = clip(&sanitize(title), room);
            if host.is_empty() {
                ctx.muted(&title)
            } else {
                format!(
                    "{} {}",
                    theme::paint_hex(theme::MUTED, &title, color),
                    theme::paint_hex(theme::MUTED, &format!("· {host}"), color)
                )
            }
        })
        .collect();
    rows.extend(collapse(listed, ctx.max_rows(), color));
    rows
}

fn human_size(chars: usize) -> String {
    if chars < 1024 {
        format!("{chars} B")
    } else if chars < 1024 * 1024 {
        format!("{:.1} KB", chars as f64 / 1024.0)
    } else {
        format!("{:.1} MB", chars as f64 / (1024.0 * 1024.0))
    }
}

fn web_fetch_rows(ctx: &ResultCtx, out: &str) -> Vec<String> {
    let mut title = String::new();
    let mut mime = String::new();
    let mut body_len = 0usize;
    let mut in_body = false;
    for line in out.lines() {
        if in_body {
            body_len += line.len() + 1;
            continue;
        }
        if line.trim().is_empty() {
            in_body = true;
        } else if let Some(rest) = line.strip_prefix("Title: ") {
            title = flat(rest);
        } else if let Some(rest) = line.strip_prefix("Content-Type: ") {
            mime = rest.split(';').next().unwrap_or("").trim().to_string();
        }
    }
    let mut summary = format!("Received {}", human_size(body_len));
    if !mime.is_empty() {
        summary.push_str(&format!(" ({mime})"));
    }
    let mut rows = vec![theme::paint_hex(theme::TEXT, &summary, ctx.color)];
    if !title.is_empty() {
        rows.push(ctx.muted(&title));
    }
    rows
}

// ── Markdown ───────────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Style {
    bold: bool,
    italic: bool,
    under: bool,
    strike: bool,
    code: bool,
    fg: Option<&'static str>,
}

fn paint_run(text: &str, style: Style, color: bool) -> String {
    if !color || text.is_empty() {
        return text.to_string();
    }
    let mut attrs: Vec<&str> = Vec::new();
    if style.bold {
        attrs.push("1");
    }
    if style.italic {
        attrs.push("3");
    }
    if style.under {
        attrs.push("4");
    }
    if style.strike {
        attrs.push("9");
    }
    let fg = if style.code { Some(theme::CODE_INLINE) } else { style.fg };
    if attrs.is_empty() && fg.is_none() {
        return text.to_string();
    }
    theme::style_hex(fg, None, &attrs.join(";"), text, color)
}

type StyledChars = Vec<(char, Style)>;

fn find_closing(chars: &[char], from: usize, marker: &[char]) -> Option<usize> {
    let n = marker.len();
    let mut i = from;
    while i + n <= chars.len() {
        if chars[i] == '\\' {
            i += 2;
            continue;
        }
        if chars[i] == '`' && marker[0] != '`' {
            if let Some(end) = chars[i + 1..].iter().position(|c| *c == '`') {
                i += end + 2;
                continue;
            }
        }
        if chars[i..i + n] == *marker {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// Parse inline markdown (code, bold, italic, strike, links) into styled chars.
fn parse_inline(text: &str, base: Style) -> StyledChars {
    let chars: Vec<char> = text.chars().collect();
    let mut out: StyledChars = Vec::with_capacity(chars.len());
    parse_inline_into(&chars, base, &mut out);
    out
}

fn parse_inline_into(chars: &[char], base: Style, out: &mut StyledChars) {
    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        if c == '\\' && i + 1 < chars.len() && chars[i + 1].is_ascii_punctuation() {
            out.push((chars[i + 1], base));
            i += 2;
            continue;
        }
        if c == '`' {
            let run = chars[i..].iter().take_while(|ch| **ch == '`').count();
            let marker = vec!['`'; run];
            if let Some(end) = find_closing(chars, i + run, &marker) {
                let inner: String = chars[i + run..end].iter().collect();
                let inner = if run > 1 { inner.trim().to_string() } else { inner };
                let style = Style { code: true, ..base };
                // Without color, code has no attribute to stand on: it keeps
                // its backticks so it still reads as code.
                let ticks = theme::monochrome().then_some(('`', style));
                out.extend(ticks.into_iter().chain(inner.chars().map(|ch| (ch, style))).chain(ticks));
                i = end + run;
                continue;
            }
        }
        for (marker, apply) in [
            (&['*', '*'][..], 0u8),
            (&['_', '_'][..], 0),
            (&['~', '~'][..], 2),
        ] {
            if chars[i..].starts_with(marker)
                && chars.get(i + 2).map(|n| !n.is_whitespace()).unwrap_or(false)
                && (marker[0] != '_' || underscore_opens(chars, i))
            {
                if let Some(end) = find_closing(chars, i + 2, marker) {
                    if end > i + 2 && (marker[0] != '_' || underscore_closes(chars, end + 2)) {
                        let mut style = base;
                        if apply == 0 {
                            style.bold = true;
                        } else {
                            style.strike = true;
                        }
                        parse_inline_into(&chars[i + 2..end], style, out);
                        i = end + 2;
                        // `continue` the outer loop.
                        return parse_inline_continue(chars, i, base, out);
                    }
                }
            }
        }
        if (c == '*' || c == '_')
            && chars.get(i + 1).map(|n| !n.is_whitespace() && *n != c).unwrap_or(false)
            && (c == '*' || underscore_opens(chars, i))
        {
            let mut j = i + 1;
            let mut found = None;
            while j < chars.len() {
                if chars[j] == c
                    && !chars[j - 1].is_whitespace()
                    && (c == '*' || underscore_closes(chars, j + 1))
                    && chars.get(j + 1) != Some(&c)
                {
                    found = Some(j);
                    break;
                }
                j += 1;
            }
            if let Some(end) = found {
                parse_inline_into(&chars[i + 1..end], Style { italic: true, ..base }, out);
                i = end + 1;
                continue;
            }
        }
        if c == '[' {
            if let Some(close) = find_closing(chars, i + 1, &[']']) {
                if chars.get(close + 1) == Some(&'(') {
                    if let Some(paren) = find_closing(chars, close + 2, &[')']) {
                        let label: String = chars[i + 1..close].iter().collect();
                        let url: String = chars[close + 2..paren].iter().collect();
                        parse_inline_into(
                            &chars[i + 1..close],
                            Style { under: true, ..base },
                            out,
                        );
                        if !url.is_empty() && label.trim() != url.trim() {
                            let muted = Style { fg: Some(theme::MUTED), ..base };
                            out.extend(format!(" ({url})").chars().map(|ch| (ch, muted)));
                        }
                        i = paren + 1;
                        continue;
                    }
                }
            }
        }
        if c == '<' {
            if let Some(close) = find_closing(chars, i + 1, &['>']) {
                let inner: String = chars[i + 1..close].iter().collect();
                if inner.starts_with("http://") || inner.starts_with("https://") {
                    let style = Style { under: true, ..base };
                    out.extend(inner.chars().map(|ch| (ch, style)));
                    i = close + 1;
                    continue;
                }
            }
        }
        out.push((c, base));
        i += 1;
    }
}

/// Underscore emphasis never starts inside a word or path (`a_b`,
/// `pkg/__init__.py`): the opener must follow whitespace or an opening bracket.
fn underscore_opens(chars: &[char], i: usize) -> bool {
    i == 0 || chars[i - 1].is_whitespace() || matches!(chars[i - 1], '(' | '[' | '{' | '"' | '\'')
}

/// Underscore emphasis closes only where a word ends: not before a letter,
/// digit, or a `.`/`/` that continues a path.
fn underscore_closes(chars: &[char], after: usize) -> bool {
    match chars.get(after) {
        None => true,
        Some(c) if c.is_alphanumeric() || *c == '_' => false,
        Some('.' | '/') => !chars.get(after + 1).map(|n| n.is_alphanumeric()).unwrap_or(false),
        Some(_) => true,
    }
}

fn parse_inline_continue(chars: &[char], from: usize, base: Style, out: &mut StyledChars) {
    if from < chars.len() {
        parse_inline_into(&chars[from..], base, out);
    }
}

fn render_styled(chars: &[(char, Style)], color: bool) -> String {
    let mut out = String::new();
    let mut run = String::new();
    let mut current: Option<Style> = None;
    for (ch, style) in chars {
        if current != Some(*style) && !run.is_empty() {
            out.push_str(&paint_run(&run, current.unwrap_or_default(), color));
            run.clear();
        }
        current = Some(*style);
        run.push(*ch);
    }
    if !run.is_empty() {
        out.push_str(&paint_run(&run, current.unwrap_or_default(), color));
    }
    out
}

/// Word-wrap styled chars to `width` columns, splitting overlong words.
fn wrap_styled(chars: &[(char, Style)], width: usize) -> Vec<StyledChars> {
    let width = width.max(4);
    let mut lines: Vec<StyledChars> = Vec::new();
    let mut current: StyledChars = Vec::new();
    let mut current_w = 0usize;
    let mut word: StyledChars = Vec::new();
    let mut word_w = 0usize;
    let flush_word = |current: &mut StyledChars,
                          current_w: &mut usize,
                          word: &mut StyledChars,
                          word_w: &mut usize,
                          lines: &mut Vec<StyledChars>| {
        if word.is_empty() {
            return;
        }
        let space = usize::from(!current.is_empty());
        // Chinese/Japanese runs may break before any character, so they
        // fill the row instead of moving whole to the next one.
        let first = word[0].0;
        let fills = theme::breaks_anywhere(first) && *current_w + space + theme::char_width(first) <= width;
        if *current_w + space + *word_w > width && !current.is_empty() && !fills {
            lines.push(std::mem::take(current));
            *current_w = 0;
        }
        if !current.is_empty() {
            let style = current.last().map(|(_, s)| *s).unwrap_or_default();
            // Do not underline/strike the gap between two styled words
            // unless both sides share the style.
            let next = word[0].1;
            let gap = if style == next { style } else { Style::default() };
            current.push((' ', gap));
            *current_w += 1;
        }
        for (ch, style) in word.drain(..) {
            let w = theme::char_width(ch);
            if *current_w + w > width && !current.is_empty() {
                lines.push(std::mem::take(current));
                *current_w = 0;
            }
            current.push((ch, style));
            *current_w += w;
        }
        *word_w = 0;
    };
    for (ch, style) in chars.iter().copied() {
        if ch == ' ' || ch == '\n' {
            flush_word(&mut current, &mut current_w, &mut word, &mut word_w, &mut lines);
            continue;
        }
        word_w += theme::char_width(ch);
        word.push((ch, style));
    }
    flush_word(&mut current, &mut current_w, &mut word, &mut word_w, &mut lines);
    if !current.is_empty() {
        lines.push(current);
    }
    if lines.is_empty() {
        lines.push(Vec::new());
    }
    lines
}

/// Wrap inline markdown with a first-line marker and a hanging indent.
fn wrap_markdown(text: &str, base: Style, marker: &str, marker_w: usize, width: usize, color: bool) -> Vec<String> {
    let chars = parse_inline(text, base);
    let lines = wrap_styled(&chars, width.saturating_sub(marker_w));
    let hang = " ".repeat(marker_w);
    lines
        .iter()
        .enumerate()
        .map(|(i, line)| {
            let lead = if i == 0 { marker } else { hang.as_str() };
            format!("{lead}{}", render_styled(line, color))
        })
        .collect()
}

const CODE_KEYWORDS: &[&str] = &[
    "fn", "let", "mut", "pub", "use", "mod", "impl", "struct", "enum", "trait", "match", "if",
    "else", "for", "while", "loop", "return", "break", "continue", "in", "as", "where", "async",
    "await", "move", "ref", "const", "static", "type", "self", "Self", "super", "crate", "true",
    "false", "None", "Some", "Ok", "Err", "def", "class", "import", "from", "with", "try",
    "except", "finally", "raise", "lambda", "yield", "pass", "and", "or", "not", "is", "elif",
    "function", "var", "new", "this", "export", "default", "extends", "interface", "package",
    "func", "go", "defer", "chan", "select", "case", "switch", "do", "throw", "catch", "null",
    "nil", "void", "int", "bool", "string", "public", "private", "protected", "unsafe", "dyn",
    "then", "fi", "done", "esac", "echo", "local", "export", "elsif", "end", "begin", "unless",
];

/// Light syntax tint for one line of fenced code: comments, strings, numbers,
/// and common keywords (diff lines by their sign). Stateless per line, so
/// streaming stays cheap. Tabs become four spaces.
fn highlight_code(line: &str, lang: &str) -> StyledChars {
    let text = line.replace('\t', "    ");
    let plain = Style::default();
    let paint = |s: &str, style: Style, out: &mut StyledChars| out.extend(s.chars().map(|ch| (ch, style)));
    let tint = |fg: &'static str| Style { fg: Some(fg), ..plain };
    let comment = Style { fg: Some(theme::MUTED), italic: true, ..plain };
    let mut out: StyledChars = Vec::with_capacity(text.len());
    // Unlabeled or plain-text blocks are usually command output or prose:
    // tinting numbers and quotes there is noise.
    if matches!(lang, "" | "text" | "txt" | "plain" | "plaintext" | "console" | "output" | "log") {
        paint(&text, plain, &mut out);
        return out;
    }
    if matches!(lang, "diff" | "patch") {
        let style = if text.starts_with("+++") || text.starts_with("---") {
            Style { bold: true, ..plain }
        } else if text.starts_with('+') {
            tint(theme::SUCCESS)
        } else if text.starts_with('-') {
            tint(theme::ERROR)
        } else if text.starts_with("@@") {
            tint(theme::MUTED)
        } else {
            plain
        };
        paint(&text, style, &mut out);
        return out;
    }
    let hash_comments = matches!(
        lang,
        "py" | "python" | "sh" | "bash" | "zsh" | "shell" | "toml" | "yaml" | "yml" | "ruby" | "rb" | "perl" | "r" | "dockerfile" | "make" | "makefile" | "conf" | "ini"
    );
    let dash_comments = matches!(lang, "sql" | "lua" | "haskell" | "hs");
    let single_quote_strings = !matches!(lang, "rust" | "rs");
    let chars: Vec<char> = text.chars().collect();
    let trimmed = text.trim_start();
    if trimmed.starts_with("/*") || trimmed.starts_with("* ") || trimmed == "*" || trimmed.starts_with("*/") {
        paint(&text, comment, &mut out);
        return out;
    }
    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        let rest_starts = |s: &str| chars[i..].iter().take(s.len()).copied().eq(s.chars());
        if rest_starts("//") || (hash_comments && c == '#') || (dash_comments && rest_starts("--")) {
            out.extend(chars[i..].iter().map(|ch| (*ch, comment)));
            return out;
        }
        if c == '"' || c == '`' || (c == '\'' && single_quote_strings) {
            let mut j = i + 1;
            while j < chars.len() && chars[j] != c {
                if chars[j] == '\\' {
                    j += 1;
                }
                j += 1;
            }
            let end = j.min(chars.len().saturating_sub(1));
            out.extend(chars[i..=end].iter().map(|ch| (*ch, tint(theme::CODE_STRING))));
            i = end + 1;
            continue;
        }
        if c.is_ascii_digit() && (i == 0 || !(chars[i - 1].is_alphanumeric() || chars[i - 1] == '_')) {
            let mut j = i;
            while j < chars.len() && (chars[j].is_ascii_alphanumeric() || chars[j] == '.' || chars[j] == '_') {
                j += 1;
            }
            out.extend(chars[i..j].iter().map(|ch| (*ch, tint(theme::CODE_NUMBER))));
            i = j;
            continue;
        }
        if c.is_alphabetic() || c == '_' {
            let mut j = i;
            while j < chars.len() && (chars[j].is_alphanumeric() || chars[j] == '_') {
                j += 1;
            }
            let word: String = chars[i..j].iter().collect();
            let style = if CODE_KEYWORDS.contains(&word.as_str()) { tint(theme::CODE_KEYWORD) } else { plain };
            out.extend(chars[i..j].iter().map(|ch| (*ch, style)));
            i = j;
            continue;
        }
        out.push((c, plain));
        i += 1;
    }
    out
}

/// Break one highlighted code line into rows of at most `width` columns.
/// Nothing is cut: continuation rows hang two columns past the line's own
/// indentation, so they read as part of the line above, not a new statement.
fn wrap_code(chars: &[(char, Style)], width: usize) -> Vec<StyledChars> {
    let width = width.max(8);
    let lead = chars.iter().take_while(|(c, _)| *c == ' ').count();
    let hang = (lead + 2).min(width / 2);
    let mut rows: Vec<StyledChars> = Vec::new();
    let mut row: StyledChars = Vec::new();
    let mut w = 0usize;
    for &(ch, style) in chars {
        let cw = theme::char_width(ch);
        if w + cw > width && !row.is_empty() {
            // Break after the row's last space when it is in the back half,
            // so words stay whole; otherwise break at the edge.
            let cut = row.iter().rposition(|(c, _)| *c == ' ').filter(|p| *p >= width / 2 && ch != ' ');
            let tail: StyledChars = match cut {
                Some(p) => row.split_off(p + 1),
                None => Vec::new(),
            };
            rows.push(std::mem::take(&mut row));
            row.extend(std::iter::repeat((' ', Style::default())).take(hang));
            row.extend(tail);
            w = row.iter().map(|(c, _)| theme::char_width(*c)).sum();
            if ch == ' ' {
                continue;
            }
        }
        row.push((ch, style));
        w += cw;
    }
    rows.push(row);
    rows
}

#[derive(Clone, Copy, PartialEq)]
enum Align {
    Left,
    Center,
    Right,
}

fn table_alignments(cells: &[String]) -> Option<Vec<Align>> {
    if cells.is_empty() {
        return None;
    }
    let mut aligns = Vec::new();
    for cell in cells {
        let c = cell.trim();
        if c.is_empty() || !c.contains('-') || !c.chars().all(|ch| ch == '-' || ch == ':' || ch == ' ') {
            return None;
        }
        aligns.push(match (c.starts_with(':'), c.ends_with(':')) {
            (true, true) => Align::Center,
            (false, true) => Align::Right,
            _ => Align::Left,
        });
    }
    Some(aligns)
}

/// Render a markdown table: bold header, a rule beneath it, `│` between
/// columns, and cells wrapped when the table is wider than `width`.
fn render_table(raw_rows: &[String], width: usize, color: bool) -> Vec<String> {
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut aligns: Vec<Align> = Vec::new();
    for line in raw_rows {
        let cells = split_table_cells(line);
        if let Some(a) = table_alignments(&cells) {
            aligns = a;
            continue;
        }
        rows.push(cells);
    }
    if rows.is_empty() {
        return Vec::new();
    }
    let ncols = rows.iter().map(Vec::len).max().unwrap_or(1).max(1);
    aligns.resize(ncols, Align::Left);
    let parsed: Vec<Vec<StyledChars>> = rows
        .iter()
        .enumerate()
        .map(|(r, row)| {
            (0..ncols)
                .map(|c| {
                    let base = Style { bold: r == 0, ..Style::default() };
                    parse_inline(row.get(c).map(String::as_str).unwrap_or(""), base)
                })
                .collect()
        })
        .collect();
    let cell_w = |cell: &StyledChars| cell.iter().map(|(ch, _)| theme::char_width(*ch)).sum::<usize>();
    let mut widths = vec![1usize; ncols];
    for row in &parsed {
        for (c, cell) in row.iter().enumerate() {
            widths[c] = widths[c].max(cell_w(cell));
        }
    }
    // Each column's longest word: shrinking below it breaks words apart.
    let mut min_widths = vec![1usize; ncols];
    for row in &parsed {
        for (c, cell) in row.iter().enumerate() {
            let longest = cell
                .split(|(ch, _)| *ch == ' ')
                .map(|word| word.iter().map(|(ch, _)| theme::char_width(*ch)).sum::<usize>())
                .max()
                .unwrap_or(0);
            min_widths[c] = min_widths[c].max(longest);
        }
    }
    let overhead = 3 * ncols.saturating_sub(1);
    let avail = width.saturating_sub(overhead);
    // Shrink columns where it costs the fewest table rows per column given
    // back (a long header label over short values wraps before a column of
    // prose), ties going to the bigger step. Columns keep their longest word
    // and stay readable as a grid while they can; only then do words break
    // (and below that the table becomes records, see `cramped`).
    let lines_at = |c: usize, w: usize| -> Vec<usize> {
        parsed.iter().map(|row| if cell_w(&row[c]) <= w { 1 } else { wrap_styled(&row[c], w).len() }).collect()
    };
    let mut lines: Vec<Vec<usize>> = (0..ncols).map(|c| lines_at(c, widths[c])).collect();
    let soft_min: Vec<usize> =
        (0..ncols).map(|c| min_widths[c].max(TABLE_MIN_COL.min(cell_max(&parsed, c))).min(widths[c])).collect();
    loop {
        let excess = widths.iter().sum::<usize>().saturating_sub(avail);
        if excess == 0 {
            break;
        }
        let words_fit = (0..ncols).any(|c| widths[c] > soft_min[c]);
        let floor = |c: usize| if words_fit { soft_min[c] } else { 3 };
        // (growth, step, column, lines at the new width)
        let mut best: Option<(usize, usize, usize, Vec<usize>)> = None;
        for c in (0..ncols).filter(|c| widths[*c] > floor(*c)) {
            let lowest = floor(c).max(widths[c].saturating_sub(excess));
            for w in (lowest..widths[c]).rev() {
                let next = lines_at(c, w);
                let growth: usize = (0..parsed.len())
                    .map(|r| {
                        let others = (0..ncols).filter(|o| *o != c).map(|o| lines[o][r]).max().unwrap_or(1);
                        others.max(next[r]) - others.max(lines[c][r])
                    })
                    .sum();
                let step = widths[c] - w;
                let better = match &best {
                    None => true,
                    // growth / step < best growth / best step
                    Some((g, st, _, _)) => growth * st < g * step || (growth * st == g * step && step > *st),
                };
                if better {
                    best = Some((growth, step, c, next));
                }
            }
        }
        let Some((_, step, index, next)) = best else { break };
        widths[index] -= step;
        lines[index] = next;
    }
    // Too narrow to read as a grid: columns squeezed under ~8 columns (or
    // under their content) read better as `header: value` records.
    let cramped = widths.iter().sum::<usize>() > avail
        || (0..ncols).any(|c| widths[c] < TABLE_MIN_COL.min(cell_max(&parsed, c)));
    if cramped {
        return render_table_records(&parsed, width, color);
    }
    let sep = theme::paint_hex(theme::SUBTLE, " │ ", color);
    let mut out = Vec::new();
    for (r, row) in parsed.iter().enumerate() {
        let wrapped: Vec<Vec<StyledChars>> = row
            .iter()
            .enumerate()
            .map(|(c, cell)| wrap_styled(cell, widths[c]))
            .collect();
        let height = wrapped.iter().map(Vec::len).max().unwrap_or(1);
        for line in 0..height {
            let cells: Vec<String> = wrapped
                .iter()
                .enumerate()
                .map(|(c, parts)| {
                    let part = parts.get(line).cloned().unwrap_or_default();
                    let w = cell_w(&part);
                    let text = render_styled(&part, color);
                    let gap = widths[c].saturating_sub(w);
                    match aligns[c] {
                        Align::Left => format!("{text}{}", " ".repeat(gap)),
                        Align::Right => format!("{}{text}", " ".repeat(gap)),
                        Align::Center => {
                            format!("{}{text}{}", " ".repeat(gap / 2), " ".repeat(gap - gap / 2))
                        }
                    }
                })
                .collect();
            out.push(cells.join(&sep).trim_end().to_string());
        }
        if r == 0 {
            let rule: Vec<String> = widths.iter().map(|w| "─".repeat(*w)).collect();
            out.push(theme::paint_hex(theme::SUBTLE, &rule.join("─┼─"), color));
        }
    }
    out
}

/// Narrowest column a table keeps before it switches to records.
const TABLE_MIN_COL: usize = 8;

fn cell_max(parsed: &[Vec<StyledChars>], c: usize) -> usize {
    parsed
        .iter()
        .filter_map(|row| row.get(c))
        .map(|cell| cell.iter().map(|(ch, _)| theme::char_width(*ch)).sum::<usize>())
        .max()
        .unwrap_or(0)
}

/// A table too wide for the terminal, one record per row:
/// `Header: value` lines (values wrapped under themselves), records apart.
fn render_table_records(parsed: &[Vec<StyledChars>], width: usize, color: bool) -> Vec<String> {
    let Some((header, body)) = parsed.split_first() else { return Vec::new() };
    let names: Vec<String> = header.iter().map(|cell| cell.iter().map(|(ch, _)| *ch).collect()).collect();
    let mut out = Vec::new();
    for (r, row) in body.iter().enumerate() {
        if r > 0 {
            out.push(String::new());
        }
        for (c, cell) in row.iter().enumerate() {
            let name = names.get(c).map(String::as_str).unwrap_or("");
            let label = if name.trim().is_empty() { String::new() } else { format!("{}: ", name.trim()) };
            let label_w = theme::str_width(&label);
            // A long header gets its own line; the value hangs under it.
            let own_line = label_w + 12 > width;
            let indent = if own_line { 2 } else { label_w };
            if own_line {
                out.push(theme::paint_bold(theme::TEXT, label.trim_end(), color));
            }
            let parts = wrap_styled(cell, width.saturating_sub(indent).max(8));
            for (i, part) in parts.iter().enumerate() {
                let text = render_styled(part, color);
                if i == 0 && !own_line {
                    out.push(format!("{}{text}", theme::paint_bold(theme::TEXT, &label, color)));
                } else {
                    out.push(format!("{}{text}", " ".repeat(indent)));
                }
            }
        }
    }
    out
}

fn list_marker(trimmed: &str) -> Option<(String, &str)> {
    for bullet in ["- ", "* ", "+ "] {
        if let Some(rest) = trimmed.strip_prefix(bullet) {
            return Some((bullet[..1].to_string(), rest));
        }
    }
    split_numbered_item(trimmed).map(|(num, rest)| (format!("{num}."), rest))
}

/// A line start that is only block syntax so far (`-`, `1.`, `##`, `>`,
/// `- [ ]`): what it becomes depends on the next character, so the live
/// preview waits for it instead of flashing the raw marker.
fn is_bare_marker(trimmed: &str) -> bool {
    let t = trimmed.trim_end();
    t.chars().count() <= 6 && t.chars().all(|c| matches!(c, '-' | '*' | '+' | '#' | '>' | '[' | ']' | 'x' | 'X' | '.' | ')' | ' ' | '=' | '_') || c.is_ascii_digit())
}

/// A partial line with its open inline spans closed, so streamed text shows
/// bold, code or a link as it arrives instead of literal markers that vanish
/// (and shift the line) when the closer comes. Dangling marker characters at
/// the end are held back until the next character says what they are.
fn close_inline(partial: &str) -> String {
    let mut text: Vec<char> = partial.trim_end().chars().collect();
    while let Some(last) = text.last() {
        let escaped = text.len() >= 2 && text[text.len() - 2] == '\\';
        if matches!(last, '*' | '_' | '`' | '~') && !escaped {
            text.pop();
        } else if last.is_whitespace() {
            text.pop();
        } else {
            break;
        }
    }
    let mut open: Vec<Vec<char>> = Vec::new();
    let mut i = 0usize;
    while i < text.len() {
        let c = text[i];
        if c == '\\' {
            i += 2;
            continue;
        }
        if c == '`' {
            let run = text[i..].iter().take_while(|ch| **ch == '`').count();
            let marker = vec!['`'; run];
            match find_closing(&text, i + run, &marker) {
                Some(end) => i = end + run,
                None => {
                    if i + run < text.len() {
                        open.push(marker);
                    }
                    i = text.len();
                }
            }
            continue;
        }
        if matches!(c, '*' | '_' | '~') {
            let run = text[i..].iter().take_while(|ch| **ch == c).count().min(2);
            if c == '~' && run < 2 {
                i += 1;
                continue;
            }
            let marker = vec![c; run];
            let after_ok = text.get(i + run).map(|n| !n.is_whitespace()).unwrap_or(false);
            let before_ok = i > 0 && !text[i - 1].is_whitespace();
            if open.last() == Some(&marker) && before_ok {
                open.pop();
            } else if after_ok && (c != '_' || underscore_opens(&text, i)) && (run == 2 || text.get(i + 1) != Some(&c)) {
                open.push(marker);
            }
            i += run;
            continue;
        }
        i += 1;
    }
    let mut out: String = text.iter().collect();
    // An open link target shows just the label until the target is complete:
    // `[label](https://exa` reads `label`, then `label (https://example.com)`.
    if let Some(start) = out.rfind("](") {
        if !out[start..].contains(')') && out[..start].contains('[') {
            out.truncate(start + 2);
            out.push(')');
        }
    }
    for marker in open.iter().rev() {
        out.extend(marker.iter());
    }
    out
}

/// Streaming markdown renderer for one assistant message. Lines go in, styled
/// rows (each with its 2-column prefix) come out.
#[derive(Clone, PartialEq)]
struct Markdown {
    width: usize,
    color: bool,
    bullet_pending: bool,
    code_lang: Option<String>,
    code_fence: String,
    table: Vec<String>,
    /// Open list levels: (source indent, content column).
    list_indents: Vec<(usize, usize)>,
    list_hang: usize,
    pending_blank: bool,
}

impl Markdown {
    fn new(width: usize, color: bool) -> Self {
        Self {
            width,
            color,
            bullet_pending: true,
            code_lang: None,
            code_fence: String::new(),
            table: Vec::new(),
            list_indents: Vec::new(),
            list_hang: 0,
            pending_blank: false,
        }
    }

    fn body_width(&self) -> usize {
        self.width.saturating_sub(2).max(20)
    }

    fn prefix_rows(&mut self, rows: Vec<String>) -> Vec<String> {
        let mut out = Vec::with_capacity(rows.len() + 1);
        if rows.is_empty() {
            return out;
        }
        if self.pending_blank && !self.bullet_pending {
            out.push(String::new());
        }
        self.pending_blank = false;
        for row in rows {
            if self.bullet_pending {
                self.bullet_pending = false;
                out.push(format!(
                    "{} {row}",
                    theme::paint_hex(theme::BRAND, theme::glyph::BULLET, self.color)
                ));
            } else if row.is_empty() {
                out.push(String::new());
            } else {
                out.push(format!("  {row}"));
            }
        }
        out
    }

    fn flush_table(&mut self) -> Vec<String> {
        if self.table.is_empty() {
            return Vec::new();
        }
        let rows = render_table(&self.table, self.body_width(), self.color);
        self.table.clear();
        self.prefix_rows(rows)
    }

    /// Render one complete source line.
    fn push_line(&mut self, line: &str) -> Vec<String> {
        let line = line.trim_end_matches('\r');
        let trimmed = line.trim_start();
        if let Some(lang) = self.code_lang.clone() {
            if trimmed.starts_with(&self.code_fence) && trimmed.trim_end().chars().all(|c| c == '`' || c == '~') {
                self.code_lang = None;
                return Vec::new();
            }
            let rows = self.code_rows(line, &lang);
            return self.prefix_rows(rows);
        }
        let mut out = Vec::new();
        if is_table_row(trimmed) {
            self.table.push(trimmed.to_string());
            return out;
        }
        out.extend(self.flush_table());
        if trimmed.is_empty() {
            self.pending_blank = !self.bullet_pending;
            return out;
        }
        let rows = self.block_rows(line);
        out.extend(self.prefix_rows(rows));
        out
    }

    fn code_rows(&self, line: &str, lang: &str) -> Vec<String> {
        let code = highlight_code(line, lang);
        wrap_code(&code, self.body_width().saturating_sub(2))
            .iter()
            .map(|row| format!("  {}", render_styled(row, self.color).trim_end()))
            .collect()
    }

    /// Rows for a non-table, non-code, non-blank line (no prefix).
    fn block_rows(&mut self, line: &str) -> Vec<String> {
        let color = self.color;
        let width = self.body_width();
        let indent = line.chars().take_while(|c| *c == ' ' || *c == '\t').map(|c| if c == '\t' { 4 } else { 1 }).sum::<usize>();
        let trimmed = line.trim();
        for fence in ["```", "~~~"] {
            if let Some(rest) = trimmed.strip_prefix(fence) {
                let run = trimmed.chars().take_while(|c| *c == fence.chars().next().unwrap()).count();
                self.code_fence = fence.chars().next().unwrap().to_string().repeat(run);
                let lang = rest.trim_start_matches(fence.chars().next().unwrap()).trim();
                self.code_lang = Some(lang.split_whitespace().next().unwrap_or("").to_ascii_lowercase());
                self.list_indents.clear();
                return Vec::new();
            }
        }
        if trimmed.starts_with('#') {
            let level = trimmed.chars().take_while(|c| *c == '#').count();
            let rest = &trimmed[level..];
            if level <= 6 && (rest.is_empty() || rest.starts_with(' ')) {
                self.list_indents.clear();
                let text = rest.trim().trim_end_matches('#').trim_end();
                let base = Style {
                    bold: true,
                    under: level == 1,
                    fg: if level >= 3 { None } else { Some(theme::TEXT) },
                    italic: level >= 4,
                    ..Style::default()
                };
                return wrap_markdown(text, base, "", 0, width, color);
            }
        }
        if matches!(trimmed.replace(' ', "").as_str(), "---" | "***" | "___") || (trimmed.len() >= 3 && trimmed.chars().all(|c| c == '-')) {
            self.list_indents.clear();
            return vec![theme::paint_hex(theme::SUBTLE, &"─".repeat(width.min(40)), color)];
        }
        if let Some(rest) = trimmed.strip_prefix('>') {
            let text = rest.strip_prefix(' ').unwrap_or(rest);
            let bar = format!("{} ", theme::paint_hex(theme::SUBTLE, "▎", color));
            let base = Style { italic: true, fg: Some(theme::MUTED), ..Style::default() };
            let chars = parse_inline(text, base);
            return wrap_styled(&chars, width.saturating_sub(2))
                .iter()
                .map(|line| format!("{bar}{}", render_styled(line, color)))
                .collect();
        }
        if let Some((marker, rest)) = list_marker(trimmed) {
            while self.list_indents.last().map(|(i, _)| *i > indent).unwrap_or(false) {
                self.list_indents.pop();
            }
            if self.list_indents.last().map(|(i, _)| *i == indent).unwrap_or(false) {
                self.list_indents.pop();
            }
            let level = self.list_indents.len().min(4);
            let parent_hang = self.list_indents.last().map(|(_, h)| *h).unwrap_or(0);
            let (glyph, text) = if marker.ends_with('.') {
                (marker.clone(), rest)
            } else if let Some(t) = rest.strip_prefix("[ ] ") {
                (theme::glyph::TODO_OPEN.to_string(), t)
            } else if let Some(t) = rest.strip_prefix("[x] ").or_else(|| rest.strip_prefix("[X] ")) {
                (theme::glyph::TODO_DONE.to_string(), t)
            } else {
                (["•", "◦", "▪"][level.min(2)].to_string(), rest)
            };
            let pad = " ".repeat(parent_hang);
            let marker_text = format!("{pad}{glyph} ");
            let marker_w = theme::str_width(&marker_text);
            self.list_hang = marker_w;
            self.list_indents.push((indent, marker_w));
            let styled_marker = format!(
                "{pad}{} ",
                if marker.ends_with('.') {
                    theme::paint_hex(theme::TEXT, &glyph, color)
                } else {
                    theme::paint_hex(theme::MUTED, &glyph, color)
                }
            );
            return wrap_markdown(text, Style::default(), &styled_marker, marker_w, width, color);
        }
        if indent > 0 && !self.list_indents.is_empty() {
            // Continuation paragraph inside a list item.
            let hang = " ".repeat(self.list_hang);
            return wrap_markdown(trimmed, Style::default(), &hang, self.list_hang, width, color);
        }
        self.list_indents.clear();
        wrap_markdown(trimmed, Style::default(), "", 0, width, color)
    }

    /// Rows that finish the message (an open table).
    fn finish(&mut self) -> Vec<String> {
        let out = self.flush_table();
        self.code_lang = None;
        out
    }

    /// Rows previewing a partial line (and any buffered table) without
    /// changing state, for the live region.
    /// True when [`Markdown::preview`] of `partial` is that of an empty line
    /// (the buffered table, if any).
    fn preview_ignores(&self, partial: &str) -> bool {
        let trimmed = partial.trim_start();
        partial.trim().is_empty()
            || (self.code_lang.is_none()
                && !trimmed.starts_with("```")
                && !trimmed.starts_with("~~~")
                && (trimmed.starts_with('|') || is_bare_marker(trimmed)))
    }

    fn preview(&self, partial: &str) -> Vec<String> {
        let mut probe = Markdown {
            width: self.width,
            color: self.color,
            bullet_pending: self.bullet_pending,
            code_lang: self.code_lang.clone(),
            code_fence: self.code_fence.clone(),
            table: self.table.clone(),
            list_indents: self.list_indents.clone(),
            list_hang: self.list_hang,
            pending_blank: false,
        };
        let mut rows = Vec::new();
        if !partial.trim().is_empty() {
            let trimmed = partial.trim_start();
            if probe.code_lang.is_none() {
                // A fence or table row means nothing until its line ends:
                // shown early it would flash as prose, then jump.
                if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
                    return rows;
                }
                if trimmed.starts_with('|') || is_bare_marker(trimmed) {
                    return probe.flush_table();
                }
                rows.extend(probe.push_line(&close_inline(partial)));
            } else {
                rows.extend(probe.push_line(partial));
            }
        }
        rows.extend(probe.flush_table());
        rows
    }
}

/// The first sentence of substance in a subagent report. Headings, table
/// rows, rules, lead-ins ending in `:`, and filler openers ("I have
/// everything I need.", "Let me…", "Now…", "Done.") say less than what
/// follows, so they are skipped (sentence by sentence within a line).
pub(crate) fn report_preview(lines: &[String]) -> Option<String> {
    const FILLER: &[&str] = &[
        "i'll ", "i will ", "i have everything", "i have enough", "i have all", "i've gathered", "i now have",
        "i'm ready", "i am ready", "let me ", "let's ", "now ", "now,", "done", "ok", "okay", "great", "alright",
        "all right", "perfect", "sure", "here's ", "here is ", "here are ", "below is ", "based on ",
    ];
    let is_filler = |sentence: &str| {
        let lower = sentence.trim().to_ascii_lowercase();
        let short = lower.split_whitespace().count() <= 10;
        lower.is_empty() || (short && FILLER.iter().any(|f| lower.starts_with(f)))
    };
    let structural = |l: &str| {
        l.starts_with('#') || l.starts_with('|') || l.starts_with("---") || l.starts_with("===") || l.ends_with(':')
    };
    for line in lines {
        // Emphasis markers would show literally in the one-line preview
        // (`**Assumptions:**` → `Assumptions:**`).
        let plain = line.replace("**", "").replace("__", "").replace('`', "");
        let line = plain.trim();
        if structural(line) {
            continue;
        }
        let line = line.trim_start_matches(['-', '*', '•', ' ']);
        // Split into sentences and drop leading filler ones.
        let mut rest = line;
        loop {
            let end = sentence_end(rest);
            let (sentence, tail) = rest.split_at(end);
            if !is_filler(sentence) {
                return Some(rest.trim().to_string());
            }
            if tail.trim().is_empty() {
                break;
            }
            rest = tail.trim_start();
        }
    }
    lines.first().map(|l| l.trim_start_matches('#').trim().to_string())
}

/// `activeForm` (or content) of the todo marked in progress, if any.
fn current_active_form(input: &serde_json::Value) -> Option<String> {
    let todos = input.get("todos").and_then(|v| v.as_array())?;
    let todo = todos.iter().find(|t| input_str(t, "status") == "in_progress")?;
    let form = input_str(todo, "activeForm");
    let form = if form.trim().is_empty() { input_str(todo, "content") } else { form };
    Some(flat(form)).filter(|f| !f.is_empty())
}

/// Byte index just past the first sentence of `text` (`.`, `!` or `?`
/// followed by a space), or its length.
fn sentence_end(text: &str) -> usize {
    let bytes = text.as_bytes();
    for (i, b) in bytes.iter().enumerate() {
        if matches!(b, b'.' | b'!' | b'?') && bytes.get(i + 1).map(|n| *n == b' ').unwrap_or(true) {
            return i + 1;
        }
    }
    text.len()
}

// ── Live state ─────────────────────────────────────────────────────────────

struct ToolCall {
    id: String,
    name: String,
    input: serde_json::Value,
    started: Instant,
    creates: bool,
    /// The header is in scrollback (it was shown above a dialog).
    header_printed: bool,
    /// `input::scrollback_seq()` right after the header was printed: while it
    /// is unchanged the header is the last scrollback line, directly above
    /// the live region, so it can be repainted or taken back.
    header_seq: u64,
    /// Visible width of the printed header.
    header_width: usize,
    /// Latest lines a running command printed (see `AgentEvent::ToolProgress`).
    tail: Vec<String>,
}

/// A run of adjacent Read/search results merged into one block.
struct ReadGroup {
    /// `(is_read, label)` per call, in order.
    items: Vec<(bool, String)>,
    /// Rows the printed block occupies, including its leading blank row.
    rows: usize,
    /// `input::scrollback_seq()` right after the block was printed.
    seq: u64,
    /// Terminal width when it was printed (rows are counted at this width).
    width: usize,
}

/// `● Read 3 files, searched 2 patterns` / `⎿  a.py, b.py, … (ctrl+o to expand)`.
pub fn group_block(items: &[(bool, String)], width: usize, color: bool) -> Vec<String> {
    let reads = items.iter().filter(|(r, _)| *r).count();
    let searches = items.len() - reads;
    let mut parts = Vec::new();
    if reads > 0 {
        parts.push(format!("{} {}", theme::paint_bold(theme::TEXT, "Read", color), plural(reads, "file", "files")));
    }
    if searches > 0 {
        let verb = if reads > 0 { "searched" } else { "Searched" };
        parts.push(format!(
            "{} {}",
            theme::paint_bold(theme::TEXT, verb, color),
            plural(searches, "pattern", "patterns")
        ));
    }
    let header = format!("{} {}", theme::paint_hex(theme::SUCCESS, theme::glyph::BULLET, color), parts.join(", "));
    // The files read, in call order (search patterns are counted above,
    // not listed as files; a run of searches alone lists its patterns), as
    // many as fit the width, then the expand hint.
    let names: Vec<&str> = items
        .iter()
        .filter(|(is_read, _)| *is_read || reads == 0)
        .map(|(_, label)| label.as_str())
        .collect();
    let room = width.saturating_sub(5);
    let hint_w = theme::str_width(COLLAPSE_HINT) + 1;
    let all = names.join(", ");
    let detail = if theme::str_width(&all) + hint_w <= room {
        format!("{all} {COLLAPSE_HINT}")
    } else {
        let more = format!(", {} {COLLAPSE_HINT}", theme::glyph::ELLIPSIS);
        let mut shown = String::new();
        for name in &names {
            let next = if shown.is_empty() { name.to_string() } else { format!("{shown}, {name}") };
            if theme::str_width(&next) + theme::str_width(&more) > room {
                break;
            }
            shown = next;
        }
        if shown.is_empty() {
            let first = clip(names[0], room.saturating_sub(theme::str_width(&more)).max(8));
            format!("{first}{more}")
        } else {
            format!("{shown}{more}")
        }
    };
    let mut block = vec![header];
    block.extend(under(vec![theme::paint_hex(theme::MUTED, &detail, color)], color));
    block
}

/// `● Task(description) · type` / `⎿  Done (N tool uses · 41s)`, then the
/// report's first line of substance and the collapse hint. Live subagents and
/// replayed ones print the same block.
#[allow(clippy::too_many_arguments)]
pub fn subagent_block(
    description: &str,
    agent_type: &str,
    status: &str,
    summary: &str,
    duration_ms: u64,
    uses: usize,
    width: usize,
    color: bool,
) -> Vec<String> {
    let ok = status == "done";
    let description = flat(description);
    let mut header = header_line(
        "Agent",
        "Task",
        &description,
        "",
        if ok { theme::SUCCESS } else { theme::ERROR },
        width.saturating_sub(theme::str_width(agent_type) + 3),
        color,
    );
    if !agent_type.is_empty() && agent_type != "general-purpose" {
        header.push_str(&theme::paint_hex(theme::MUTED, &format!(" · {agent_type}"), color));
    }
    let counts = format!("({} · {})", plural(uses, "tool use", "tool uses"), short_elapsed(duration_ms / 1000));
    let width = width.saturating_sub(5);
    let label = match status {
        "done" => theme::paint_hex(theme::TEXT, "Done", color),
        "interrupted" => theme::paint_hex(theme::MUTED, "Interrupted", color),
        "stopped" => theme::paint_hex(theme::ERROR, "Stopped", color),
        _ => theme::paint_hex(theme::ERROR, "Failed", color),
    };
    // A replayed agent whose counts were not saved shows none.
    let mut rows = vec![if uses == 0 && duration_ms == 0 {
        label
    } else {
        format!("{label} {}", theme::paint_hex(theme::MUTED, &counts, color))
    }];
    let lines: Vec<String> = summary
        .lines()
        .map(|l| sanitize(l.trim()))
        .filter(|l| !l.is_empty() && !l.starts_with("[agent_id:"))
        .collect();
    if let Some(first) = report_preview(&lines) {
        let base = Style { fg: Some(if ok { theme::MUTED } else { theme::ERROR }), ..Style::default() };
        let mut chars = parse_inline(&first, base);
        for (_, style) in chars.iter_mut() {
            style.bold = false;
            style.code = false;
        }
        rows.push(clip(&render_styled(&chars, color), width));
        if lines.len() > 1 {
            rows.push(collapse_hint(lines.len() - 1, color));
        }
    }
    let mut block = vec![header];
    block.extend(under(rows, color));
    block
}

/// Assistant prose as scrollback shows it (`● ` then markdown), the same
/// rows a streamed reply prints. Used by the `/resume` replay.
pub fn prose_rows(text: &str, width: usize, color: bool) -> Vec<String> {
    let mut md = Markdown::new(width, color);
    let mut rows = Vec::new();
    for line in text.trim_end().lines() {
        rows.extend(md.push_line(line));
    }
    rows.extend(md.finish());
    rows
}

/// Prose rendered exactly as scrollback renders it, without the bullet
/// column: the transcript viewer's markdown (code wraps with a hanging
/// indent, blank lines between blocks are kept).
pub fn markdown_body(text: &str, width: usize, color: bool) -> Vec<String> {
    let mut md = Markdown::new(width + 2, color);
    md.bullet_pending = false;
    let mut rows = Vec::new();
    for line in text.trim_end().lines() {
        rows.extend(md.push_line(line));
    }
    rows.extend(md.finish());
    // Drop the bullet column the scrollback block carries.
    let mut rows: Vec<String> =
        rows.into_iter().map(|row| row.strip_prefix("  ").map(str::to_string).unwrap_or(row)).collect();
    while rows.first().is_some_and(|r| r.is_empty()) {
        rows.remove(0);
    }
    rows
}

/// `  ⚠ message` / `  · message` rows: wrapped with a hanging indent under the
/// text, never cut (a notice's last words are often what to do next).
pub fn notice_rows(mark: &str, text: &str, hex: &str, width: usize, color: bool) -> Vec<String> {
    let room = width.saturating_sub(4).max(20);
    theme::wrap_plain(text, room)
        .into_iter()
        .enumerate()
        .map(|(i, part)| {
            let lead = if i == 0 { mark } else { " " };
            format!("  {lead} {}", theme::paint_hex(hex, &part, color))
        })
        .collect()
}

/// Layout width of scrollback blocks: the content width, one column short of
/// the terminal edge, so streamed prose shown in the live region is never
/// clipped with `…` and rows never fill the last column.
pub fn block_width() -> usize {
    theme::content_width().min(crate::input::screen_cols().saturating_sub(1)).max(20)
}

struct SubagentView {
    id: String,
    parent_id: String,
    agent_type: String,
    description: String,
    /// When it started running (reset when it leaves the queue).
    started: Instant,
    tool_uses: usize,
    tool_id: Option<String>,
    phase: crate::panel::Phase,
    /// Plain-words activity for the panel: `Reading php_uri.c`.
    activity: String,
    /// Characters of activity seen, for a token estimate until the agent
    /// reports exact counts.
    seen_chars: usize,
    tokens: Option<usize>,
    /// When its last tool returned, while no newer activity has arrived: the
    /// agent is waiting on its model again.
    tool_returned: Option<Instant>,
    /// When it finished: the panel shows ✓/✗ briefly, then collapses it.
    done_at: Option<Instant>,
    final_secs: u64,
    /// Its `● Task(…)` row was printed above one of its dialogs, at this
    /// scrollback position and width.
    header_printed: bool,
    header_seq: u64,
    header_width: usize,
    /// Started by another subagent of this view: it shows in the panel, but
    /// its finished block belongs to its parent's session, not this one.
    nested: bool,
}

/// Silence after which the status line says `waiting for model`.
const MODEL_SILENCE: Duration = Duration::from_secs(4);
/// Silence so long that the person is told how long it has lasted.
pub(crate) const LONG_SILENCE: Duration = Duration::from_secs(30);

/// How long a finished agent stays in the panel.
const DONE_LINGER: Duration = Duration::from_millis(2500);

struct ThinkingState {
    started: Instant,
    text: String,
    /// Verbose mode: chars of `text` already printed.
    printed: usize,
}

struct InteractiveUi {
    opts: RenderOptions,
    color: bool,
    turn_started: Instant,
    active_form: Option<String>,
    /// Older history is being summarized (automatic compaction).
    compacting: bool,
    /// The todo list as of this turn's last TodoWrite: later updates of the
    /// same plan print only what changed.
    last_todos: Option<serde_json::Value>,
    streamed_chars: usize,
    /// When the first output token of this turn arrived: the live rate counts
    /// from there.
    stream_started: Option<Instant>,
    /// Something was done this turn that may have changed something.
    acted: bool,
    md: Option<Markdown>,
    text_buf: String,
    /// Bytes at the start of `text_buf` already known to hold no newline.
    text_scanned: usize,
    thinking: Option<ThinkingState>,
    tools: Vec<ToolCall>,
    subagents: Vec<SubagentView>,
    /// Scheduler states that arrived before their agent's start event.
    pending_states: HashMap<String, crate::panel::Phase>,
    /// Agents that finished and left the panel this turn.
    finished_agents: usize,
    finished_agent_tools: HashSet<String>,
    prompt_active: bool,
    /// The last printed block, when it is a run of Read/search results.
    read_group: Option<ReadGroup>,
    queued_steers: usize,
    /// A model request is waiting to be retried: (reason, attempt, when).
    retry: Option<(String, u32, Instant)>,
    /// When the model last produced anything (a token, a tool call) or a
    /// tool last returned: a long silence reads `waiting for model`.
    last_activity: Instant,
    /// Where finished blocks go: the terminal (the main view) or a buffer of
    /// rows (a subagent's session view).
    sink: Sink,
    /// Replaying a recorded session: the time of the event being handled,
    /// so durations read as they did live.
    clock: Option<Instant>,
    /// What stops the work (`esc to stop` in the main view).
    stop_hint: &'static str,
    /// Replaces the verb (a queued subagent waiting for a slot).
    verb_override: Option<String>,
    /// The last printed block is a call still waiting for its result (or
    /// nothing was printed): a closing line hangs under it.
    hangs: bool,
    /// The live preview of the partial line, kept until its input changes:
    /// the live region is redrawn on every tick, and a long line or a
    /// buffered table is expensive to lay out again.
    preview_cache: Option<PreviewCache>,
    trail: crate::trail::Watch,
    /// What Meccha is at while it checks a finished goal.
    checking: Option<String>,
    /// The model has said nothing yet to what it was sent (see
    /// `AgentEvent::Reading`).
    reading: Option<Option<(u64, u64)>>,
}

/// A laid-out preview and exactly what it was laid out from.
struct PreviewCache {
    md: Markdown,
    partial: String,
    rows: Vec<String>,
}

/// The preview of `partial` under `md`, laid out again only when either
/// changed since the last call.
fn cached_preview<'a>(cache: &'a mut Option<PreviewCache>, md: &Markdown, partial: &str) -> &'a [String] {
    // A blank partial line or an unfinished table row shows the buffered
    // table alone, whatever its text: one layout serves every token of it.
    let partial = if md.preview_ignores(partial) { "" } else { partial };
    let fresh = cache.as_ref().is_some_and(|c| c.partial == partial && c.md == *md);
    if !fresh {
        *cache = Some(PreviewCache { md: md.clone(), partial: partial.to_string(), rows: md.preview(partial) });
    }
    &cache.as_ref().expect("filled above").rows
}

/// Where an [`InteractiveUi`] prints finished blocks. The main view writes
/// to the terminal's scrollback; a subagent's session view collects the very
/// same rows in a buffer the viewer draws, so both read alike.
enum Sink {
    Terminal,
    Buffer { rows: Vec<String>, seq: u64, width: usize },
}

impl InteractiveUi {
    fn new(opts: RenderOptions) -> Self {
        INTERRUPT_HANGS.store(true, Ordering::SeqCst);
        Self::with_sink(opts, Sink::Terminal)
    }

    fn with_sink(opts: RenderOptions, sink: Sink) -> Self {
        let color = opts.color;
        Self {
            opts,
            color,
            turn_started: Instant::now(),
            active_form: None,
            last_todos: None,
            compacting: false,
            streamed_chars: 0,
            stream_started: None,
            acted: false,
            md: None,
            text_buf: String::new(),
            text_scanned: 0,
            thinking: None,
            tools: Vec::new(),
            subagents: Vec::new(),
            pending_states: HashMap::new(),
            finished_agents: 0,
            finished_agent_tools: HashSet::new(),
            prompt_active: false,
            read_group: None,
            queued_steers: 0,
            retry: None,
            last_activity: Instant::now(),
            sink,
            clock: None,
            stop_hint: "esc to stop",
            verb_override: None,
            hangs: true,
            preview_cache: None,
            trail: Default::default(),
            checking: None,
            reading: None,
        }
    }

    /// Layout width: the content width, one column short of the terminal
    /// edge, so streamed prose shown in the live region is never clipped
    /// with `…` and rows never fill the last column.
    fn width(&self) -> usize {
        match &self.sink {
            Sink::Terminal => block_width(),
            Sink::Buffer { width, .. } => *width,
        }
    }

    fn on_terminal(&self) -> bool {
        matches!(self.sink, Sink::Terminal)
    }

    /// Now, or the recorded time of the event being replayed.
    fn now(&self) -> Instant {
        self.clock.unwrap_or_else(Instant::now)
    }

    fn since(&self, at: Instant) -> Duration {
        self.now().saturating_duration_since(at)
    }

    /// Write rows (each ending in `\n`) to the sink.
    fn emit(&mut self, text: &str) {
        match &mut self.sink {
            Sink::Terminal => stdout_write(text),
            Sink::Buffer { rows, seq, .. } => {
                let body = text.strip_suffix('\n').unwrap_or(text);
                rows.extend(body.split('\n').map(str::to_string));
                *seq += 1;
            }
        }
    }

    /// Counter bumped by every write: unchanged means the last printed row
    /// is still the last one, directly above the live region.
    fn seq(&self) -> u64 {
        match &self.sink {
            Sink::Terminal => crate::input::scrollback_seq(),
            Sink::Buffer { seq, .. } => *seq,
        }
    }

    /// Take back the last `rows` printed rows.
    fn retract(&mut self, rows: usize) -> bool {
        match &mut self.sink {
            Sink::Terminal => crate::input::retract_rows(rows),
            Sink::Buffer { rows: buffer, seq, .. } => {
                if rows == 0 || rows > buffer.len() {
                    return false;
                }
                buffer.truncate(buffer.len() - rows);
                *seq += 1;
                true
            }
        }
    }

    /// Rows a printed line of `visible` columns occupies (the terminal wraps
    /// long lines; a buffer keeps them as one row).
    fn rows_for(&self, visible: usize) -> usize {
        match &self.sink {
            Sink::Terminal => visible.div_ceil(theme::terminal_width().max(1)).max(1),
            Sink::Buffer { .. } => 1,
        }
    }

    fn set_hangs(&mut self, value: bool) {
        self.hangs = value;
        if self.on_terminal() {
            INTERRUPT_HANGS.store(value, Ordering::SeqCst);
        }
    }

    /// A dialog is about to draw on the terminal: clear the live region.
    fn hand_screen_to_dialog(&self) {
        if self.on_terminal() {
            crate::input::clear_bottom_line();
            crate::input::prompt_ready();
        }
    }

    fn cwd(&self) -> PathBuf {
        self.opts.cwd.clone()
    }

    /// Print a finished block, separated from the previous one by a blank line.
    fn print_block(&mut self, rows: &[String]) {
        if rows.is_empty() {
            return;
        }
        let mut text = String::from("\n");
        for row in rows {
            text.push_str(row);
            text.push('\n');
        }
        self.before_print();
        self.emit(&text);
    }

    /// Print rows that continue the previous block (no blank line).
    fn print_rows(&mut self, rows: &[String]) {
        if rows.is_empty() {
            return;
        }
        let mut text = String::new();
        for row in rows {
            text.push_str(row);
            text.push('\n');
        }
        self.before_print();
        self.emit(&text);
    }

    /// Something else is about to reach scrollback. A tool header shown above
    /// a dialog that left nothing under it (an approval) would end up with
    /// no result under it, so take it back: the call returns to the live
    /// region and prints as one block when it finishes.
    fn before_print(&mut self) {
        self.set_hangs(false);
        if self.prompt_active {
            return;
        }
        let seq = self.seq();
        if let Some(index) = self.tools.iter().position(|t| t.header_printed && t.header_seq == seq) {
            self.retract_header(index);
        }
    }

    fn retract_header(&mut self, index: usize) {
        let rows = 1 + self.rows_for(self.tools[index].header_width);
        if self.retract(rows) {
            self.tools[index].header_printed = false;
        }
    }

    /// True when the tool's header is the last line in scrollback.
    fn header_adjacent(&self, tool: &ToolCall) -> bool {
        tool.header_printed && !self.prompt_active && tool.header_seq == self.seq()
    }

    // ── Text ──

    fn feed_text(&mut self, text: &str) {
        self.end_thinking();
        if self.md.is_none() {
            self.md = Some(Markdown::new(self.width(), self.color));
        }
        self.streamed_chars += if text.is_ascii() { text.len() } else { text.chars().count() };
        self.text_buf.push_str(text);
        // Start where the last search stopped: a long partial line is not
        // scanned again for every delta.
        let mut search = self.text_scanned.min(self.text_buf.len());
        while let Some(off) = self.text_buf[search..].find('\n') {
            let pos = search + off;
            let line: String = self.text_buf.drain(..=pos).collect();
            self.text_scanned = 0;
            search = 0;
            self.emit_text_line(line.trim_end_matches('\n'));
        }
        self.text_scanned = self.text_buf.len();
    }

    /// Streamed prose is laid out at the width of the moment, so a resize
    /// mid-reply wraps the rest of it to the new width (rows printed
    /// earlier are the terminal's to reflow).
    fn sync_text_width(&mut self) {
        let width = self.width();
        if let Some(md) = self.md.as_mut() {
            md.width = width;
        }
    }

    fn emit_text_line(&mut self, line: &str) {
        self.sync_text_width();
        let Some(md) = self.md.as_mut() else { return };
        let first = md.bullet_pending;
        let rows = md.push_line(line);
        if rows.is_empty() {
            return;
        }
        if first {
            self.print_block(&rows);
        } else {
            self.print_rows(&rows);
        }
    }

    fn end_text(&mut self) {
        if self.md.is_none() {
            return;
        }
        let rest = std::mem::take(&mut self.text_buf);
        self.text_scanned = 0;
        if !rest.trim().is_empty() {
            self.emit_text_line(&rest);
        }
        self.sync_text_width();
        if let Some(mut md) = self.md.take() {
            let first = md.bullet_pending;
            let rows = md.finish();
            if first {
                self.print_block(&rows);
            } else {
                self.print_rows(&rows);
            }
        }
    }

    // ── Thinking ──

    fn feed_thinking(&mut self, text: &str) {
        if self.md.is_some() {
            self.end_text();
        }
        self.streamed_chars += if text.is_ascii() { text.len() } else { text.chars().count() };
        let verbose = self.opts.verbose;
        let now = self.now();
        let state = self.thinking.get_or_insert_with(|| ThinkingState {
            started: now,
            text: String::new(),
            printed: 0,
        });
        let fresh = state.text.is_empty() && state.printed == 0;
        state.text.push_str(text);
        if verbose {
            if fresh {
                let header = theme::style_hex(Some(theme::MUTED), None, "3", "● Thinking…", self.color);
                self.print_block(&[header]);
            }
            self.print_thinking_lines(false);
        }
    }

    /// Verbose mode: print completed thinking lines (all of them when `all`).
    fn print_thinking_lines(&mut self, all: bool) {
        let width = self.width().saturating_sub(2);
        let color = self.color;
        let Some(state) = self.thinking.as_mut() else { return };
        let pending = &state.text[state.printed..];
        let cut = if all { Some(pending.len()) } else { pending.rfind('\n').map(|p| p + 1) };
        let Some(cut) = cut else { return };
        let chunk = pending[..cut].to_string();
        state.printed += cut;
        let mut rows = Vec::new();
        for line in chunk.lines() {
            if line.trim().is_empty() {
                continue;
            }
            for part in theme::wrap_plain(line.trim_end(), width) {
                rows.push(format!("  {}", theme::style_hex(Some(theme::MUTED), None, "3", &part, color)));
            }
        }
        self.print_rows(&rows);
    }

    fn end_thinking(&mut self) {
        if self.thinking.is_none() {
            return;
        }
        if self.opts.verbose {
            self.print_thinking_lines(true);
        }
        let Some(state) = self.thinking.take() else { return };
        let secs = self.since(state.started).as_secs().max(1);
        if !self.opts.verbose && self.since(state.started) < Duration::from_secs(3) {
            // Brief thinking is not worth a line in the transcript.
            return;
        }
        let line = if self.opts.verbose {
            format!("✓ Thought for {}", short_elapsed(secs))
        } else {
            format!("✓ Thought for {} (ctrl+o to show thinking)", short_elapsed(secs))
        };
        let styled = theme::paint_hex(theme::MUTED, &line, self.color);
        if self.opts.verbose {
            self.print_rows(&[styled]);
        } else {
            self.print_block(&[styled]);
        }
    }

    // ── Tools ──

    fn header_for(&self, tool: &ToolCall, bullet: &str) -> String {
        tool_header(&tool.name, &tool.input, &self.cwd(), tool.creates, bullet, self.width(), self.color)
    }

    fn tool_start(&mut self, id: String, name: String, input: serde_json::Value) {
        self.end_thinking();
        self.end_text();
        let creates = name == "Write" && {
            let raw = input_str(&input, "file_path");
            let p = Path::new(raw);
            let full = if p.is_absolute() { p.to_path_buf() } else { self.opts.cwd.join(p) };
            !raw.is_empty() && !full.exists()
        };
        self.tools.push(ToolCall {
            id,
            name,
            input,
            started: self.now(),
            creates,
            header_printed: false,
            header_seq: 0,
            header_width: 0,
            tail: Vec::new(),
        });
    }

    /// A dialog is about to open for the newest tool: put its header in
    /// scrollback so the dialog appears under it.
    fn prompt_opening(&mut self) {
        self.end_thinking();
        self.end_text();
        if let Some(index) = self.tools.iter().rposition(|t| !t.header_printed) {
            let header = self.header_for(&self.tools[index], theme::MUTED);
            self.print_block(std::slice::from_ref(&header));
            self.set_hangs(true);
            let seq = self.seq();
            let tool = &mut self.tools[index];
            tool.header_printed = true;
            tool.header_seq = seq;
            tool.header_width = theme::visible_width(&header);
        }
        self.prompt_active = true;
        self.hand_screen_to_dialog();
    }

    fn tool_result(&mut self, id: &str, name: &str, output: &str, is_error: bool) {
        self.end_thinking();
        self.end_text();
        let mut tool = match self.tools.iter().position(|t| t.id == id) {
            Some(index) => self.tools.remove(index),
            None => ToolCall {
                id: id.to_string(),
                name: name.to_string(),
                input: serde_json::Value::Null,
                started: self.now(),
                creates: false,
                header_printed: false,
                header_seq: 0,
                header_width: 0,
                tail: Vec::new(),
            },
        };
        if self.finished_agent_tools.remove(id) {
            return;
        }
        // The spinner names the todo in progress (only after the list was
        // accepted; none in progress means no todo verb).
        if tool.name == "TodoWrite" && !is_error {
            self.active_form = current_active_form(&tool.input);
        }
        let (_, output) = split_approval_note(output);
        // The Write tool says whether it created or overwrote the file.
        if output.starts_with("Created ") {
            tool.creates = true;
        } else if output.starts_with("Overwrote ") {
            tool.creates = false;
        }
        if output.starts_with(crate::ui::USER_DENIED_PREFIX)
            || (tool.name == "AskUserQuestion"
                && (output.starts_with("User answers:") || output.starts_with("Could not get user answers:")))
        {
            // The dialog already recorded the decision under the header.
            return;
        }
        let cwd = self.cwd();
        let width = self.width();
        let progress = if tool.name == "TodoWrite" && !is_error && !self.opts.verbose {
            todo_progress_rows(self.last_todos.as_ref(), &tool.input, width, self.color)
        } else {
            None
        };
        if tool.name == "TodoWrite" && !is_error {
            self.last_todos = tool.input.get("todos").cloned();
        }
        let rows = progress.unwrap_or_else(|| {
            tool_result_block_rows(&tool.name, &tool.input, output, is_error, &cwd, width, self.opts.verbose, self.color)
        });
        let bullet = result_bullet(output, is_error);
        let header = self.header_for(&tool, bullet);
        if self.header_adjacent(&tool) {
            // The header is still the last line: repaint its bullet in place
            // and put the result under it.
            let rows_up = self.rows_for(tool.header_width);
            let mut text = format!("{header}\n");
            for row in &rows {
                text.push_str(row);
                text.push('\n');
            }
            if self.on_terminal() {
                stdout_write(&format!("\x1b[{rows_up}A\r{}{text}", crate::input::CLEAR_BELOW_SEQ));
            } else if self.retract(rows_up) {
                self.emit(&text);
            }
        } else if tool.header_printed {
            // Something was printed under the header (only a dialog's own
            // line can do that); never print the header twice.
            self.print_rows(&rows);
        } else if let Some(item) = self.groupable(&tool, is_error) {
            self.print_grouped(item, header, rows);
        } else {
            let mut block = vec![header];
            block.extend(rows);
            self.print_block(&block);
        }
    }

    /// A successful Read or search that can join a run of adjacent ones:
    /// `(is_read, label)`.
    fn groupable(&self, tool: &ToolCall, is_error: bool) -> Option<(bool, String)> {
        if self.opts.verbose {
            return None;
        }
        groupable_item(&tool.name, &tool.input, is_error, &self.cwd())
    }

    /// Print a Read/search result, merging it with the block printed just
    /// before it when that was a Read/search too and nothing came between:
    /// `● Read 11 files` / `⎿  calc.py, util.py, … (ctrl+o to expand)`.
    fn print_grouped(&mut self, item: (bool, String), header: String, rows: Vec<String>) {
        let width = if self.on_terminal() { theme::terminal_width() } else { self.width() };
        let adjacent = self
            .read_group
            .as_ref()
            .map(|g| g.seq == self.seq() && g.width == width)
            .unwrap_or(false);
        if !adjacent {
            let mut block = vec![header];
            block.extend(rows);
            self.print_block(&block);
            self.read_group = Some(ReadGroup {
                items: vec![item],
                rows: block.len() + 1,
                seq: self.seq(),
                width,
            });
            return;
        }
        let Some(mut group) = self.read_group.take() else { return };
        if !self.retract(group.rows) {
            let mut block = vec![header];
            block.extend(rows);
            self.print_block(&block);
            return;
        }
        group.items.push(item);
        let block = group_block(&group.items, self.width(), self.color);
        self.print_block(&block);
        group.rows = block.len() + 1;
        group.seq = self.seq();
        self.read_group = Some(group);
    }

    // ── Subagents ──

    fn subagent_start(&mut self, id: String, agent_type: String, description: String, parent_id: String) {
        // A resumed agent starts over.
        self.subagents.retain(|s| s.id != id);
        let nested = self.subagents.iter().any(|s| s.id == parent_id);
        let tool_id = self
            .tools
            .iter()
            .filter(|_| !nested)
            .filter(|t| t.name == "Agent" && !self.subagents.iter().any(|s| s.tool_id.as_deref() == Some(t.id.as_str())))
            .find(|t| flat(input_str(&t.input, "description")) == flat(&description))
            .or_else(|| {
                self.tools.iter().filter(|_| !nested).find(|t| {
                    t.name == "Agent"
                        && !self.subagents.iter().any(|s| s.tool_id.as_deref() == Some(t.id.as_str()))
                })
            })
            .map(|t| t.id.clone());
        // The live tree shows this call from now on; take back the header
        // printed above its approval dialog so it is not shown twice.
        if let Some(index) = tool_id.as_ref().and_then(|tid| self.tools.iter().position(|t| &t.id == tid)) {
            if self.header_adjacent(&self.tools[index]) {
                self.retract_header(index);
            }
        }
        let phase = self.pending_states.remove(&id).unwrap_or(crate::panel::Phase::Running);
        self.subagents.push(SubagentView {
            id,
            parent_id,
            agent_type,
            description,
            started: self.now(),
            tool_uses: 0,
            tool_id,
            phase,
            activity: String::new(),
            seen_chars: 0,
            tokens: None,
            tool_returned: None,
            done_at: None,
            final_secs: 0,
            header_printed: false,
            header_seq: 0,
            header_width: 0,
            nested,
        });
    }

    fn subagent_state(&mut self, id: &str, state: crate::agent::SubagentState) {
        use crate::agent::SubagentState as S;
        use crate::panel::Phase;
        let phase = match state {
            S::Queued { position } => Phase::Queued(position),
            S::Running => Phase::Running,
            S::Waiting => Phase::Waiting,
        };
        let now = self.now();
        let Some(view) = self.subagents.iter_mut().find(|s| s.id == id) else {
            self.pending_states.insert(id.to_string(), phase);
            return;
        };
        if view.done_at.is_some() {
            return;
        }
        // Time counts from when it got a slot, not from when it queued.
        if matches!(view.phase, Phase::Queued(_)) && !matches!(phase, Phase::Queued(_)) {
            view.started = now;
        }
        view.phase = phase;
    }

    fn subagent_tokens(&mut self, id: &str, tokens: u64) {
        if let Some(view) = self.subagents.iter_mut().find(|s| s.id == id) {
            view.tokens = Some(tokens as usize);
        }
    }

    fn subagent_activity(&mut self, id: &str, kind: &str, name: Option<String>, text: &str, is_error: bool) {
        if kind == "prompt" {
            self.subagent_prompt(id, text == "open");
            return;
        }
        let cwd = self.cwd();
        let now = self.now();
        let Some(view) = self.subagents.iter_mut().find(|s| s.id == id) else { return };
        view.seen_chars += text.chars().count();
        view.tool_returned = (kind == "tool_result").then_some(now);
        // An agent that reports activity holds a slot.
        if matches!(view.phase, crate::panel::Phase::Queued(_)) {
            view.phase = crate::panel::Phase::Running;
            view.started = now;
        }
        match kind {
            "writing" => view.activity = "Writing".to_string(),
            "thinking" => {
                view.activity = "Thinking".to_string();
                // Subagent output counts toward the turn's streamed tokens.
                self.streamed_chars += text.chars().count();
            }
            "tool_start" => {
                view.tool_uses += 1;
                let tool = name.as_deref().unwrap_or("Tool");
                let target = if is_path_tool(tool) { theme::display_path(text, &cwd) } else { text.to_string() };
                view.activity = crate::panel::activity_phrase(tool, &target);
            }
            "tool_result" if is_error => {
                if !view.activity.ends_with(" ✗") {
                    view.activity.push_str(" ✗");
                }
            }
            _ => {}
        }
    }

    /// A subagent's dialog opens (or closes). Its dialog must not appear out
    /// of nowhere: the first one puts the agent's `● Task(…) · type` row in
    /// scrollback above it, where the finished block later replaces it.
    fn subagent_prompt(&mut self, id: &str, open: bool) {
        if !open {
            self.prompt_active = false;
            return;
        }
        self.end_thinking();
        self.end_text();
        if let Some(index) = self.subagents.iter().position(|s| s.id == id && !s.header_printed && s.done_at.is_none()) {
            let header = self.subagent_header(&self.subagents[index], theme::MUTED);
            self.print_block(std::slice::from_ref(&header));
            let seq = self.seq();
            let view = &mut self.subagents[index];
            view.header_printed = true;
            view.header_seq = seq;
            view.header_width = theme::visible_width(&header);
        }
        self.prompt_active = true;
        self.hand_screen_to_dialog();
    }

    fn subagent_header(&self, view: &SubagentView, bullet: &str) -> String {
        let mut header = header_line(
            "Agent",
            "Task",
            &flat(&view.description),
            "",
            bullet,
            self.width().saturating_sub(theme::str_width(&view.agent_type) + 3),
            self.color,
        );
        if view.agent_type != "general-purpose" {
            header.push_str(&theme::paint_hex(theme::MUTED, &format!(" · {}", view.agent_type), self.color));
        }
        header
    }

    fn subagent_end(&mut self, id: &str, status: &str, summary: &str, duration_ms: u64, tool_calls: usize) {
        let Some(index) = self.subagents.iter().position(|s| s.id == id) else { return };
        if self.subagents[index].done_at.is_some() {
            return;
        }
        self.end_thinking();
        self.end_text();
        let view = &self.subagents[index];
        if self.retract_subagent_header(view.header_printed, view.header_seq, view.header_width) {
            self.subagents[index].header_printed = false;
        }
        let block = self.subagent_block(&self.subagents[index], status, summary, duration_ms, tool_calls);
        let now = self.now();
        let view = &mut self.subagents[index];
        // The panel shows ✓/✗ for a moment before the row collapses.
        view.done_at = Some(now);
        view.phase = crate::panel::Phase::Done { ok: status == "done" };
        view.final_secs = duration_ms / 1000;
        let uses = tool_calls.max(view.tool_uses);
        if status == "stopped" {
            view.activity = "Stopped".to_string();
        }
        let elsewhere = view.nested && !view.header_printed;
        if let Some(tool_id) = view.tool_id.clone() {
            self.tools.retain(|t| t.id != tool_id);
            self.finished_agent_tools.insert(tool_id);
        }
        if elsewhere {
            // Its parent's session shows the finished block.
            return;
        }
        self.print_block(&block);
        if status == "interrupted" && block.len() == 2 {
            self.note_interrupted_block(duration_ms, uses);
        }
    }

    /// A subagent's Task row printed above its dialogs is still the last
    /// thing in scrollback: take it back so the finished (or interrupted)
    /// block replaces it instead of repeating the header.
    fn retract_subagent_header(&mut self, printed: bool, seq: u64, width: usize) -> bool {
        if !printed || self.prompt_active || seq != self.seq() {
            return false;
        }
        let rows = 1 + self.rows_for(width);
        self.retract(rows)
    }

    /// Remember an interrupted subagent block's counts, so the turn's
    /// interrupt line can merge into its last row.
    fn note_interrupted_block(&self, duration_ms: u64, tool_calls: usize) {
        if !self.on_terminal() {
            return;
        }
        let counts = format!("({} · {})", plural(tool_calls, "tool use", "tool uses"), short_elapsed(duration_ms / 1000));
        *INTERRUPTED_AGENT_ROW.lock().unwrap() = Some((self.seq(), counts));
    }

    fn subagent_block(&self, view: &SubagentView, status: &str, summary: &str, duration_ms: u64, tool_calls: usize) -> Vec<String> {
        let uses = tool_calls.max(view.tool_uses);
        subagent_block(&view.description, &view.agent_type, status, summary, duration_ms, uses, self.width(), self.color)
    }

    // ── Notices and results ──

    /// A model request failed and waits to be retried: the status line
    /// counts down. A reply cut off midway is marked as discarded so the
    /// half-printed text above is not mistaken for the answer.
    fn retrying(&mut self, attempt: u32, delay_ms: u64, reason: &str, discarded_partial: bool) {
        if discarded_partial {
            self.end_thinking();
            self.end_text();
            let color = self.color;
            let text = format!("{reason} mid-reply · the partial reply above was discarded and will be regenerated");
            let mark = theme::paint_hex(theme::WARNING, theme::glyph::WARN, color);
            let rows = notice_rows(&mark, &text, theme::MUTED, self.width(), color);
            self.print_block(&rows);
        }
        self.retry = Some((reason.to_string(), attempt, self.now() + Duration::from_millis(delay_ms)));
    }

    /// A harness follow-up that keeps the turn going (auto-review findings,
    /// Stop hook feedback) prints as a system note, never as a prompt.
    fn followup(&mut self, message: &crate::provider::Message) {
        if message.role != "user" {
            return;
        }
        let text = message.text();
        if !text.trim_start().starts_with('<') {
            return;
        }
        let cwd = self.cwd();
        let ctx = crate::viewer::lines::RenderCtx { width: self.width().saturating_sub(2), color: self.color, cwd: &cwd, subagents: &[] };
        if let Some(rows) = crate::viewer::lines::followup_note(&text, &ctx) {
            self.end_thinking();
            self.end_text();
            let rows: Vec<String> = rows.into_iter().map(|r| format!("  {r}")).collect();
            self.print_block(&rows);
        }
    }

    fn notice(&mut self, message: &str) {
        let color = self.color;
        if let Some(text) = message.strip_prefix("Steer ▸") {
            self.end_thinking();
            self.end_text();
            let width = self.width().saturating_sub(2);
            let rows: Vec<String> = theme::wrap_plain(text.trim(), width)
                .into_iter()
                .enumerate()
                .map(|(i, part)| {
                    let lead = if i == 0 { theme::glyph::USER } else { " " };
                    theme::paint_hex(theme::MUTED, &format!("{lead} {part}"), color)
                })
                .collect();
            self.print_block(&rows);
            return;
        }
        if let Some(text) = message.strip_prefix(crate::polish::POLISHED_NOTICE) {
            // Under the steer it is about, as part of that block.
            let rows = crate::polish::polished_rows(text, self.width(), color);
            self.print_rows(&rows);
            return;
        }
        if let Some(rest) = message.strip_prefix("Steering applied") {
            // The `> steer` echo already shows what changed; just settle state.
            self.end_thinking();
            self.end_text();
            if rest.contains("stopping") {
                // The stopped tools never report a result; record them now.
                self.flush_unfinished(Some("Stopped · steering applied"));
            }
            return;
        }
        self.end_thinking();
        self.end_text();
        if message.starts_with("Citation check:") {
            let rows = citation_footer_rows(message, self.width(), self.color);
            self.print_block(&rows);
            return;
        }
        let lower = message.to_ascii_lowercase();
        let warn = ["warning", "failed", "error", "could not", "skipped", "blocked"]
            .iter()
            .any(|w| lower.contains(w));
        let mark = if warn {
            theme::paint_hex(theme::WARNING, theme::glyph::WARN, color)
        } else {
            theme::paint_hex(theme::MUTED, theme::glyph::DOT, color)
        };
        let hex = if warn { theme::TEXT } else { theme::MUTED };
        let rows = notice_rows(&mark, &flat(message), hex, self.width(), color);
        self.print_block(&rows);
    }

    fn print_result(&mut self, result: &TurnResult) {
        self.end_thinking();
        self.end_text();
        self.flush_unfinished(None);
        let color = self.color;
        if result.is_error {
            let raw = result.result.trim();
            let message = if raw.is_empty() { "The turn ended with an error".to_string() } else { friendly_error(raw) };
            // In the REPL, commands are slash commands.
            let hint = error_hint(raw)
                .or_else(|| error_hint(&message))
                .map(|_| repl_error_hint(raw).or_else(|| repl_error_hint(&message)).unwrap_or_default())
                .unwrap_or_else(|| {
                    match result.subtype.as_str() {
                        "error_max_turns" => "Send another message to continue, or raise --max-turns",
                        "error_max_budget" => "The budget was reached; raise --max-budget-usd to continue",
                        "error_during_execution" => "Check the provider connection (/model, /doctor), then try again",
                        "error_empty_response" => "The model returned nothing; try again or switch models with /model",
                        "error_repeated_tool_calls" => "Meccha stopped a repeating tool loop; rephrase or narrow the task",
                        _ => "",
                    }
                    .to_string()
                });
            // Lead with the cause and wrap it instead of cutting it off.
            let width = self.width().saturating_sub(2).max(20);
            let first_para = message.lines().next().unwrap_or("").to_string();
            let mut rows: Vec<String> = theme::wrap_plain(&first_para, width)
                .into_iter()
                .enumerate()
                .map(|(i, part)| {
                    let lead = if i == 0 {
                        theme::paint_hex(theme::ERROR, theme::glyph::BULLET, color)
                    } else {
                        " ".to_string()
                    };
                    format!("{lead} {}", theme::paint_hex(theme::ERROR, &part, color))
                })
                .collect();
            if !hint.is_empty() {
                let hint_rows = theme::hint_rows(&hint, self.width().saturating_sub(5).max(20), color);
                rows.extend(under(hint_rows, color));
            }
            self.print_block(&rows);
            return;
        }
        let secs = result.duration_ms / 1000;
        if secs >= 30 {
            // No sign of success on work that left everything as it was: the
            // answer may say otherwise.
            let line = if self.acted { format!("✓ Worked for {}", short_elapsed(secs)) } else { format!("Took {} · nothing was changed", short_elapsed(secs)) };
            let line = theme::paint_hex(theme::MUTED, &line, color);
            self.print_block(&[line]);
        }
    }

    /// Put anything still running into scrollback (interrupt or turn end) so
    /// the transcript shows what was in flight.
    fn flush_unfinished(&mut self, outcome: Option<&str>) {
        let subagents = std::mem::take(&mut self.subagents);
        // Agents that already finished printed their block.
        for view in subagents.iter().filter(|v| v.done_at.is_none() && !v.nested) {
            // Each running agent becomes a finished block, like one that ended.
            let elapsed = self.since(view.started).as_millis() as u64;
            let block = self.subagent_block(view, "interrupted", "", elapsed, view.tool_uses);
            self.retract_subagent_header(view.header_printed, view.header_seq, view.header_width);
            if let Some(tool_id) = &view.tool_id {
                self.tools.retain(|t| &t.id != tool_id);
            }
            self.print_block(&block);
            self.note_interrupted_block(elapsed, view.tool_uses);
        }
        let tools = std::mem::take(&mut self.tools);
        let mut hangs = false;
        for tool in &tools {
            let kept: Vec<String> = tool
                .tail
                .iter()
                .map(|line| theme::paint_hex(theme::MUTED, &theme::truncate_visible(line, self.width().saturating_sub(6).max(10)), self.color))
                .collect();
            if tool.header_printed {
                let adjacent = self.header_adjacent(tool);
                if adjacent && !kept.is_empty() {
                    let rows = under(kept, self.color);
                    self.print_rows(&rows);
                }
                hangs |= adjacent;
                continue;
            }
            let header = self.header_for(tool, theme::MUTED);
            if !kept.is_empty() && outcome.is_none() {
                // What the command printed before it was stopped stays, with
                // the turn's interrupt line hanging under it.
                let mut block = vec![header];
                block.extend(under(kept, self.color));
                self.print_block(&block);
                hangs = true;
                continue;
            }
            match outcome {
                Some(text) => {
                    let mut block = vec![header];
                    block.extend(under(vec![theme::paint_hex(theme::MUTED, text, self.color)], self.color));
                    self.print_block(&block);
                }
                None => {
                    self.print_block(&[header]);
                    hangs = true;
                }
            }
        }
        if hangs {
            self.set_hangs(true);
        }
    }

    // ── Live region ──

    /// What the harness or the agent says it is doing, if either does.
    fn saying(&self) -> Option<String> {
        self.checking.clone().or_else(|| self.verb_override.clone()).or_else(|| self.active_form.clone())
    }

    /// What is happening now, in plain words.
    fn doing(&self) -> String {
        let agents = self.subagents.iter().filter(|s| s.done_at.is_none()).count();
        let tools: Vec<&ToolCall> = self.tools.iter().filter(|t| t.name != "Agent").collect();
        let running = tools.len();
        if let [tool] = tools.as_slice() {
            return crate::panel::activity_phrase(&tool.name, &activity_target(&tool.name, &tool.input));
        }
        let mut verbs: Vec<String> = tools.iter().map(|t| crate::panel::activity_verb(&t.name)).collect();
        verbs.dedup();
        match verbs.as_slice() {
            [] if agents == 1 => "Working with 1 agent".to_string(),
            [] if agents > 1 => format!("Working with {agents} agents"),
            [] if self.md.is_some() => "Writing".to_string(),
            [] if self.reading.is_some() => reading_words(self.reading.flatten()),
            [] => "Thinking".to_string(),
            [verb] => verb.clone(),
            _ => format!("Running {running} tools"),
        }
    }

    /// What is being done, for the row over the prompt, and what the line
    /// under it shows.
    pub(crate) fn working(&self) -> (Working, line::State) {
        let now = self.now();
        let label = if self.compacting {
            "Compacting the conversation".to_string()
        } else if let Some((reason, _, _)) = &self.retry {
            reason.clone()
        } else {
            self.saying().unwrap_or_else(|| self.doing())
        };
        let label = label.trim_end_matches('…').trim_end_matches("...").to_string();
        let mut state = line::State::Working { since: self.turn_started };
        // The most important first.
        let mut facts: Vec<String> = Vec::new();
        if let Some((_, attempt, until)) = &self.retry {
            facts.push(format!("attempt {attempt}"));
            state = line::State::Retry { from: now, until: *until };
        } else if crate::mission::waiting_for_answer() {
            facts.push("waiting for your answer".to_string());
            state = line::State::Needs { since: now };
        } else if self.waiting_for_model() {
            // Nothing has arrived for a while: say so instead of showing a
            // token count that looks frozen.
            let quiet = self.since(self.last_activity);
            facts.push(if quiet < LONG_SILENCE { "waiting for the model".to_string() } else { format!("nothing from the model for {}", short_elapsed(quiet.as_secs())) });
        }
        // How far along the plan is, while one is open.
        if let Some(todos) = self.last_todos.as_ref().and_then(|v| v.as_array()) {
            let done = todos.iter().filter(|t| input_str(t, "status") == "completed").count();
            if done < todos.len() {
                facts.push(format!("{done} of {} done", todos.len()));
                if matches!(state, line::State::Working { .. }) {
                    state = line::State::Filled { since: self.turn_started, from: 0.0, to: done as f32 / todos.len() as f32, at: now };
                }
            }
        }
        // Read aloud, a count that runs would drown everything else.
        let tokens = self.streamed_chars / 4;
        if tokens > 0 && !crate::motion::screen_reader() {
            // The real rate: estimated tokens over the seconds since the first
            // token. Shown once there is a second to average over.
            let secs = self.stream_started.map_or(0.0, |at| self.since(at).as_secs_f64());
            let rate = if secs >= 1.0 { format!(" · {:.0} tok/s", tokens as f64 / secs) } else { String::new() };
            facts.push(format!("↓ {} tokens{rate}", theme::format_tokens(tokens)));
        }
        let working = Working {
            label,
            started: self.turn_started,
            retry: self.retry.as_ref().map(|(_, _, until)| *until),
            facts,
            // While someone speaks those keys are for their dictation.
            stop: if crate::dictate::running() { "" } else { self.stop_hint },
        };
        (working, state)
    }

    /// The model has been silent for a while with nothing else running: no
    /// token, tool call or result for `MODEL_SILENCE`, no tool or subagent
    /// at work, and no retry pending.
    fn waiting_for_model(&self) -> bool {
        self.retry.is_none()
            && self.tools.is_empty()
            && self.subagents.iter().all(|s| s.done_at.is_some())
            && self.since(self.last_activity) >= MODEL_SILENCE
    }

    fn running_tool_rows(&self, width: usize) -> Vec<String> {
        let mut rows = Vec::new();
        for tool in &self.tools {
            if tool.name == "Agent" && self.subagents.iter().any(|s| s.tool_id.as_deref() == Some(tool.id.as_str())) {
                continue;
            }
            if tool.header_printed {
                // The header sits in scrollback right above (it was shown over
                // a dialog): only its live output and elapsed time continue
                // under it, so a quiet command still shows it is running.
                if self.header_adjacent(tool) {
                    rows.extend(self.tool_live_rows(tool, width));
                }
                continue;
            }
            rows.push(String::new());
            rows.push(self.header_for(tool, theme::BRAND));
            rows.extend(self.tool_live_rows(tool, width));
        }
        rows
    }

    /// Under a running tool's header: its latest output, or `Running… (5s)`
    /// alone once it has run a while without printing anything.
    fn tool_live_rows(&self, tool: &ToolCall, width: usize) -> Vec<String> {
        // The finished result is printed once and whole.
        if crate::motion::screen_reader() {
            return Vec::new();
        }
        if !tool.tail.is_empty() {
            return self.tail_rows(tool, width);
        }
        let secs = self.since(tool.started).as_secs();
        if secs < 2 {
            return Vec::new();
        }
        under(
            vec![theme::paint_hex(theme::MUTED, &format!("Running… ({})", short_elapsed(secs)), self.color)],
            self.color,
        )
    }

    /// A running command's latest lines, dim, under its header, ending with
    /// the elapsed time once it has run a while.
    fn tail_rows(&self, tool: &ToolCall, width: usize) -> Vec<String> {
        let room = width.saturating_sub(6).max(10);
        let mut lines: Vec<String> = tool
            .tail
            .iter()
            .map(|line| theme::paint_hex(theme::MUTED, &theme::truncate_visible(line, room), self.color))
            .collect();
        let secs = self.since(tool.started).as_secs();
        if secs >= 2 {
            lines.push(theme::paint_hex(theme::MUTED, &format!("Running… ({})", short_elapsed(secs)), self.color));
        }
        under(lines, self.color)
    }

    /// The agent panel's view of the turn's subagents.
    fn panel_agents(&self) -> Vec<crate::panel::AgentRow> {
        self.subagents
            .iter()
            .map(|view| crate::panel::AgentRow {
                id: view.id.clone(),
                parent_id: view.parent_id.clone(),
                agent_type: view.agent_type.clone(),
                description: flat(&view.description),
                phase: view.phase.clone(),
                activity: match view.tool_returned {
                    Some(at) if self.since(at) >= MODEL_SILENCE => "Waiting for model".to_string(),
                    _ => view.activity.clone(),
                },
                elapsed_secs: if view.done_at.is_some() { view.final_secs } else { self.since(view.started).as_secs() },
                tokens: view.tokens.unwrap_or(view.seen_chars / 4),
                unread: false,
            })
            .collect()
    }

    /// Panel rows (blank separator first) and the target of each row.
    /// Finished agents linger briefly with ✓, then collapse into the
    /// summary count.
    fn prune_finished(&mut self) {
        let before = self.subagents.len();
        let now = self.now();
        self.subagents.retain(|s| s.done_at.map(|t| now.saturating_duration_since(t) < DONE_LINGER).unwrap_or(true));
        self.finished_agents += before - self.subagents.len();
    }

    fn panel_rows(&mut self, width: usize, budget: usize) -> crate::panel::Layout {
        self.prune_finished();
        // What needs the user (and attached daemon missions) joins the
        // turn's own agents; with neither, there is no panel.
        let mut agents = self.panel_agents();
        crate::panel::decorate_live(&mut agents);
        if agents.is_empty() {
            return crate::panel::Layout::default();
        }
        let (focused, selected) = crate::panel::focus_state();
        // Its clocks and counts run: for a screen reader only while used.
        if crate::motion::screen_reader() && !focused {
            return crate::panel::Layout::default();
        }
        let peek = crate::panel::peek_target().map(|t| {
            let rows = crate::panel::peek_rows(&t, width, self.color);
            (t, rows)
        });
        let mut layout = crate::panel::layout_with_peek(
            &agents,
            self.finished_agents,
            budget,
            width,
            selected.as_ref(),
            focused,
            self.color,
            peek.as_ref().map(|(t, rows)| (t, rows.as_slice())),
        );
        layout.rows.insert(0, String::new());
        layout.targets.insert(0, None);
        layout
    }

    fn thinking_preview(&self, width: usize) -> Vec<String> {
        if self.opts.verbose || crate::motion::screen_reader() {
            return Vec::new();
        }
        let Some(state) = self.thinking.as_ref() else { return Vec::new() };
        let tail_start = state
            .text
            .char_indices()
            .rev()
            .nth(400)
            .map(|(i, _)| i)
            .unwrap_or(0);
        let mut tail = flat(&state.text[tail_start..]);
        if tail_start > 0 {
            // Start at a word boundary, not halfway through a word.
            if let Some(space) = tail.find(' ') {
                tail = tail[space + 1..].to_string();
            }
        }
        if tail.is_empty() {
            return Vec::new();
        }
        let parts = theme::wrap_plain(&tail, width.saturating_sub(5));
        let start = parts.len().saturating_sub(2);
        let rows: Vec<String> = parts[start..]
            .iter()
            .map(|p| theme::style_hex(Some(theme::MUTED), None, "3", p, self.color))
            .collect();
        under(rows, self.color)
    }

    fn refresh_live(&mut self) {
        // Session views (the viewer) list the same agents as this panel.
        self.prune_finished();
        crate::panel::publish_agents(Some((self.panel_agents(), self.finished_agents)));
        if self.prompt_active || crate::input::dialog_active() {
            return;
        }
        // One column short of the edge: rows never fill the last column, so
        // they are never clipped with "…" or left in the pending-wrap state.
        let width = crate::input::screen_cols().saturating_sub(1).clamp(20, theme::MAX_CONTENT_WIDTH);
        let height = crate::input::terminal_height();
        let color = self.color;
        let mut rows = self.live_rows(width, height, &[]);
        let (working, state) = self.working();
        // What needs the user, here or in an attached mission: one line,
        // and they can act on it any time, mid-turn included.
        self.mission_row(width, height, &mut rows);
        let needing = crate::attention::needs_you();
        if let Some(line) = crate::attention::styled_line(&needing, chrono::Utc::now(), width.saturating_sub(2), color) {
            rows.extend((!rows.is_empty()).then(String::new));
            rows.push(line);
        }
        // The agent panel sits under the composer and gets what is left of
        // the screen, up to two fifths of it.
        let composer = crate::composer::rows();
        let room = height.saturating_sub(2 + rows.len() + composer.unwrap_or(0) + 1);
        let budget = room.min((height * 2 / 5).max(4)).max(2);
        let panel = if composer.is_some() { self.panel_rows(width, budget) } else { crate::panel::Layout::default() };
        let (focused, _) = crate::panel::focus_state();
        let hint = if focused {
            let armed = crate::panel::stop_armed().map(|id| format!("Press ctrl+x again to stop {}", crate::panel::name_of(&id)));
            armed.or(Some("arrows select · space to peek · enter to view · esc to go back".to_string()))
        } else {
            (panel.rows.len() > 2).then(|| "↓ to view agents".to_string())
        };
        let targets = panel.targets.into_iter().enumerate().filter_map(|(index, target)| Some((index, target?))).collect();
        crate::panel::publish_with(targets, panel.all);
        crate::bottom::set_live_region(rows);
        crate::bottom::set_below(panel.rows);
        crate::composer::turn(hint, focused);
        crate::composer::work(working, state);
        crate::bottom::draw();
    }

    /// The running mission, one row: its goal, trail and time.
    fn mission_row(&mut self, width: usize, height: usize, rows: &mut Vec<String>) {
        let tool = self.tools.last().map(|t| (crate::panel::activity_phrase(&t.name, &activity_target(&t.name, &t.input)), t.started));
        crate::trail::set_doing(tool.or_else(|| Some((self.saying().unwrap_or_else(|| self.doing()), self.turn_started))));
        if height < 16 {
            return;
        }
        if let Some(face) = crate::attention::session_face().filter(|f| matches!(f.stage, crate::trail::Stage::Working)) {
            let moment = self.trail.moment(&face, Instant::now());
            rows.push(String::new());
            rows.push(face.row(width, chrono::Utc::now(), moment, self.color));
        }
    }

    /// The live region above the composer, the same in every view: the
    /// partial line of prose being streamed, running tools (with a Bash
    /// command's last lines), the thinking preview, and the messages queued
    /// for the agent.
    fn live_rows(&mut self, width: usize, height: usize, queued: &[String]) -> Vec<String> {
        let color = self.color;
        self.queued_steers = queued.len();
        let mut rows: Vec<String> = Vec::new();
        self.sync_text_width();
        // A screen reader gets each paragraph once, when it is complete.
        if let Some(md) = self.md.as_ref().filter(|_| !crate::motion::screen_reader()) {
            let preview = cached_preview(&mut self.preview_cache, md, &self.text_buf);
            let max = (height / 3).max(3);
            let skip = preview.len().saturating_sub(max);
            if !preview.is_empty() && md.bullet_pending {
                rows.push(String::new());
            } else if !preview.is_empty() && md.pending_blank {
                rows.push(String::new());
            }
            rows.extend(preview.iter().skip(skip).cloned());
        }
        rows.extend(self.running_tool_rows(width));
        let thinking = self.thinking_preview(width);
        if !thinking.is_empty() {
            rows.push(String::new());
            rows.extend(thinking);
        }
        // Queued steering messages wait here, dim, until they are applied.
        for queued in queued {
            let text = format!("↳ queued: {}", flat(&crate::composer::paste::shown(queued)));
            rows.push(theme::paint_hex(theme::MUTED, &clip(&text, width.saturating_sub(2)), color));
        }
        rows
    }

    fn handle_event(&mut self, event: AgentEvent) -> bool {
        if matches!(
            event,
            AgentEvent::TextDelta(_)
                | AgentEvent::ThinkingDelta(_)
                | AgentEvent::ToolInputDelta(_)
                | AgentEvent::AssistantMessage(_)
                | AgentEvent::ToolStart { .. }
                | AgentEvent::ToolResult { .. }
                | AgentEvent::PromptActive(_)
                | AgentEvent::SubagentEnd { .. }
        ) {
            self.last_activity = self.now();
            self.reading = None;
        }
        if self.stream_started.is_none()
            && matches!(event, AgentEvent::TextDelta(_) | AgentEvent::ThinkingDelta(_) | AgentEvent::ToolInputDelta(_))
        {
            self.stream_started = Some(self.now());
        }
        if matches!(event, AgentEvent::TextDelta(_) | AgentEvent::ThinkingDelta(_) | AgentEvent::ToolStart { .. }) {
            self.checking = None;
        }
        match event {
            AgentEvent::Init { .. } | AgentEvent::AssistantMeta { .. } => {}
            AgentEvent::UserMessage(message) => self.followup(&message),
            AgentEvent::PromptActive(active) => {
                if active {
                    self.prompt_opening();
                } else {
                    self.prompt_active = false;
                    // It may be another server now.
                    self.retry = None;
                }
            }
            AgentEvent::TextDelta(text) => {
                self.retry = None;
                self.feed_text(&text)
            }
            AgentEvent::ThinkingDelta(text) => {
                self.retry = None;
                self.feed_thinking(&text)
            }
            AgentEvent::ToolInputDelta(chars) => {
                // The model is writing a tool call (a long file streams for
                // minutes): its arguments count as output tokens.
                self.retry = None;
                self.end_thinking();
                self.streamed_chars += chars;
            }
            AgentEvent::AssistantMessage(message) => {
                self.retry = None;
                self.end_thinking();
                if self.md.is_some() {
                    self.end_text();
                } else {
                    let text = message.text();
                    if !text.trim().is_empty() {
                        self.feed_text(&text);
                        self.feed_text("\n");
                        self.end_text();
                    }
                }
            }
            AgentEvent::ToolStart { id, name, input } => {
                self.retry = None;
                self.tool_start(id, name, input)
            }
            AgentEvent::ToolResult { tool_use_id, name, output, is_error } => {
                let input = self.tools.iter().find(|t| t.id == tool_use_id).map(|t| &t.input);
                let hands = |input: &serde_json::Value| (name == "Computer" && !crate::tools::computer::only_looks(input)) || (name == "Browser" && !crate::tools::browser::is_read_only(input)) || (crate::look::works(&name) && !crate::agent::only_reads(&name, input, &self.cwd()));
                let acts = !is_error && input.is_none_or(hands);
                self.acted |= acts;
                self.tool_result(&tool_use_id, &name, &output, is_error)
            }
            AgentEvent::Notice(message) => self.notice(&message),
            // The status line says it, in place; the ending says how it went.
            AgentEvent::Checking(message) => self.checking = Some(message),
            AgentEvent::Compacting => {
                self.end_thinking();
                self.end_text();
                self.compacting = true;
            }
            AgentEvent::Compacted { summarized } => {
                self.compacting = false;
                self.retry = None;
                if summarized > 0 {
                    let line = theme::paint_hex(theme::MUTED, &format!("✓ {}", compacted_text(summarized)), self.color);
                    self.print_block(&[line]);
                }
            }
            AgentEvent::Retrying { attempt, delay_ms, reason, discarded_partial, .. } => {
                self.retrying(attempt, delay_ms, &reason, discarded_partial)
            }
            AgentEvent::SubagentStart { id, agent_type, description, parent_id, .. } => {
                self.subagent_start(id, agent_type, description, parent_id)
            }
            AgentEvent::SubagentActivity { id, kind, name, text, is_error, .. } => {
                self.subagent_activity(&id, &kind, name, &text, is_error)
            }
            AgentEvent::SubagentState { id, state } => self.subagent_state(&id, state),
            // Drawn by a program that leads the session, not here.
            AgentEvent::View(_) | AgentEvent::Looking { .. } => {}
            AgentEvent::Reading(far) => {
                self.last_activity = self.now();
                self.reading = Some(far);
            }
            AgentEvent::ToolProgress { call, tail } => {
                // By its call; what names none belongs to the newest of those
                // that run one at a time.
                let of_it = self.tools.iter().rposition(|t| !call.is_empty() && t.id == call && t.name == crate::first_look::TOOL);
                let at = of_it.or_else(|| self.tools.iter().rposition(|t| matches!(t.name.as_str(), "Bash" | "Browser")));
                if let Some(tool) = at.map(|at| &mut self.tools[at]) {
                    tool.tail = tail;
                }
            }
            AgentEvent::SubagentTokens { id, tokens } => self.subagent_tokens(&id, tokens),
            AgentEvent::SubagentEnd { id, status, summary, duration_ms, tool_calls, .. } => {
                self.subagent_end(&id, &status, &summary, duration_ms, tool_calls)
            }
            AgentEvent::Result(result) => {
                self.retry = None;
                if self.on_terminal() {
                    crate::composer::finished(!result.is_error);
                }
                self.clear_live();
                self.print_result(&result);
                return true;
            }
        }
        false
    }

    fn finish(&mut self) {
        self.end_thinking();
        self.end_text();
        self.flush_unfinished(None);
        self.clear_live();
        if self.on_terminal() {
            crate::panel::publish_agents(None);
        }
    }

    /// The turn is over: what stood around the prompt goes, the prompt
    /// stays.
    fn clear_live(&self) {
        if self.on_terminal() {
            crate::bottom::set_live_region(Vec::new());
            crate::bottom::set_below(Vec::new());
            crate::bottom::draw();
        }
    }
}

/// The live region is redrawn at most this often while events stream in
/// (about 30 frames a second): a fast model sends hundreds of tokens a
/// second, and redrawing the whole region for each one costs CPU here and
/// in the terminal for no visible gain. Anything printed to scrollback is
/// drawn under at once.
const FRAME: Duration = Duration::from_millis(33);

/// How often the rows are made anew while nothing arrives: often enough for
/// their seconds. What moves has the clock of the screen.
const BEAT: Duration = Duration::from_millis(250);

async fn render_interactive_events(mut rx: UnboundedReceiver<AgentEvent>, opts: RenderOptions) {
    crate::input::begin_live_region();
    screen::configure(&opts);
    let mut ui = InteractiveUi::new(opts);
    let mut ticker = tokio::time::interval(BEAT);
    ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
    // When the live region was last drawn, whether events since then still
    // wait to be drawn, and when the last event came.
    let mut drawn_at = tokio::time::Instant::now();
    let mut pending = false;
    let mut event_at = tokio::time::Instant::now();
    loop {
        tokio::select! {
            maybe = rx.recv() => {
                match maybe {
                    Some(event) => {
                        let seq = ui.seq();
                        // The first event after a quiet spell (the reply's
                        // first token, a tool starting) shows at once; only a
                        // sustained stream waits for frames.
                        let quiet = event_at.elapsed() >= FRAME;
                        event_at = tokio::time::Instant::now();
                        if ui.handle_event(event) {
                            break;
                        }
                        // Drain whatever else is ready before redrawing.
                        let mut done = false;
                        while let Ok(event) = rx.try_recv() {
                            if ui.handle_event(event) {
                                done = true;
                                break;
                            }
                        }
                        if done {
                            break;
                        }
                        // Scrollback changed: the region under it shows what
                        // was just printed, so draw it now. Otherwise wait for
                        // the next frame.
                        if quiet || ui.seq() != seq || drawn_at.elapsed() >= FRAME {
                            ui.refresh_live();
                            drawn_at = tokio::time::Instant::now();
                            pending = false;
                        } else {
                            pending = true;
                        }
                    }
                    None => break,
                }
            }
            _ = tokio::time::sleep_until(drawn_at + FRAME), if pending => {
                ui.refresh_live();
                drawn_at = tokio::time::Instant::now();
                pending = false;
            }
            // Rows that tell the time (skipped when a frame was just drawn).
            _ = ticker.tick() => {
                if drawn_at.elapsed() >= FRAME {
                    ui.refresh_live();
                    drawn_at = tokio::time::Instant::now();
                    pending = false;
                }
            }
        }
    }
    ui.finish();
}

pub(crate) fn format_inline(text: &str, color: bool) -> String {
    render_styled(&parse_inline(text, Style::default()), color)
}

pub fn format_turn_brief(result: &TurnResult) -> String {
    format!(
        "{} turns · {:.1}s · {} in / {} out tokens · {}",
        result.num_turns,
        result.duration_ms as f64 / 1000.0,
        result.usage.input_tokens,
        result.usage.output_tokens,
        result.subtype
    )
}

// ── viewer exports ──
// Thin wrappers so the transcript viewer speaks the same grammar as scrollback.

/// Friendly verb and full target of a tool call: `("Update", "src/a.rs")`.
pub fn tool_verb_target(name: &str, input: &serde_json::Value, cwd: &Path) -> (String, String) {
    tool_label(name, input, cwd, false)
}

/// A unified diff as numbered, banded rows (never collapsed), with the
/// number of added and removed lines.
pub fn diff_rows(diff: &str, width: usize, color: bool) -> (usize, usize, Vec<String>) {
    let rows = parse_unified_diff(diff);
    let adds = rows.iter().filter(|r| matches!(r, DiffRow::Added(..))).count();
    let dels = rows.iter().filter(|r| matches!(r, DiffRow::Removed(..))).count();
    (adds, dels, render_diff(&rows, width, rows.len(), color))
}

fn split_numbered_item(text: &str) -> Option<(&str, &str)> {
    let digits = text.chars().take_while(|c| c.is_ascii_digit()).count();
    if digits == 0 || digits > 3 {
        return None;
    }
    let rest = &text[digits..];
    let body = rest.strip_prefix(". ").or_else(|| rest.strip_prefix(") "))?;
    Some((&text[..digits], body))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_citation_footer_lists_each_flagged_claim_on_its_own_row() {
        let clean = citation_footer_rows("Citation check: 2 sources cited; 1 of 1 quote found in pages fetched this session. Nothing flagged.", 120, false);
        assert_eq!(clean.len(), 1);
        assert!(clean[0].starts_with("  · Citation check: 2 sources"), "{clean:?}");
        let flagged = citation_footer_rows(
            "Citation check: 1 source cited; 0 of 1 quote found in pages fetched this session.\nFlagged (verify or drop these claims):\n- https://b.example/x: never fetched successfully (HTTP 404 via Bash (curl))",
            120,
            false,
        );
        assert_eq!(flagged.len(), 3, "{flagged:?}");
        assert!(flagged[0].starts_with("  ⚠ Citation check"), "{flagged:?}");
        assert!(flagged[2].starts_with("    - https://b.example/x: never fetched"), "{flagged:?}");
    }

    fn plain(rows: &[String]) -> Vec<String> {
        rows.iter().map(|r| r.trim_end().to_string()).collect()
    }

    #[test]
    fn recognizes_table_rows() {
        assert!(is_table_row("| A | B |"));
        assert!(!is_table_row("A | B"));
        assert!(!is_table_row("plain text"));
    }

    #[test]
    fn splits_table_cells_with_inline_code_pipes() {
        let cells = split_table_cells("| `a | b` | result |");
        assert_eq!(cells, vec!["`a | b`".to_string(), "result".to_string()]);
    }

    #[test]
    fn waiting_for_agents_shows_no_inner_names_or_markup() {
        let input = serde_json::json!({"ids": ["a1", "a2"]});
        assert_eq!(tool_label("AgentWait", &input, Path::new("/w"), false), ("Wait".into(), "2 agents".into()));
        assert_eq!(crate::panel::activity_phrase("AgentWait", &super::activity_target("AgentWait", &input)), "Waiting for 2 agents");
        assert_eq!(crate::panel::activity_phrase("AgentWait", &super::activity_target("AgentWait", &serde_json::json!({}))), "Waiting for its agents");
        let out = "<agent-report id=\"a1\" description=\"x\" status=\"done\">\nfine\n</agent-report>";
        let rows = super::tool_result_block_rows("AgentWait", &input, out, false, Path::new("/w"), 80, false, false).join("\n");
        assert!(rows.contains("1 report in") && !rows.contains("agent-report"), "{rows}");
    }

    #[test]
    fn a_queued_background_agent_says_it_waits_for_a_slot() {
        let rows = |out: &str| super::tool_result_block_rows("Agent", &serde_json::json!({}), out, false, Path::new("/w"), 80, false, false).join("\n");
        assert!(rows("Queued background agent a1 (research).\n\n[agent_id: a1]").contains("Queued · starts when a model slot frees up"));
        assert!(rows("Started background agent a1 (research).\n\n[agent_id: a1]").contains("Running in the background"));
        assert!(crate::agent::is_background_start("Queued background agent a1 (x)"));
    }

    #[test]
    fn tool_labels_use_friendly_verbs_and_relative_paths() {
        let cwd = Path::new("/work/proj");
        let input = serde_json::json!({"file_path": "/work/proj/src/a.rs"});
        assert_eq!(tool_label("Edit", &input, cwd, false), ("Update".into(), "src/a.rs".into()));
        assert_eq!(tool_label("Write", &input, cwd, true).0, "Create");
        let grep = serde_json::json!({"pattern": "fn main", "path": "/work/proj/src"});
        assert_eq!(tool_label("Grep", &grep, cwd, false), ("Search".into(), "\"fn main\" in src".into()));
        let grep = serde_json::json!({"pattern": "round|float", "glob": "*.py"});
        assert_eq!(tool_label("Grep", &grep, cwd, false), ("Search".into(), "round|float in *.py".into()));
        let glob = serde_json::json!({"pattern": "**/*.py", "path": "/work/proj"});
        assert_eq!(tool_label("Glob", &glob, cwd, false), ("Find".into(), "**/*.py".into()));
        assert_eq!(tool_label("Write", &input, cwd, false).0, "Update");
        let goal = serde_json::json!({"criteria": [{"status": "open", "text": "Render at 4K"}]});
        assert_eq!(tool_label("GoalUpdate", &goal, cwd, false), ("Update Goal".into(), String::new()));
        let agent = serde_json::json!({"description": "Audit errors"});
        assert_eq!(tool_label("Agent", &agent, cwd, false), ("Task".into(), "Audit errors".into()));
        assert_eq!(tool_label("mcp__gh__issues", &serde_json::json!({}), cwd, false).0, "gh - issues (MCP)");
        // The goal's checklist renders under the header, so it carries no target.
        let goal = serde_json::json!({"artifacts": ["a.py"], "nextSteps": ["watch"], "criteria": []});
        assert_eq!(tool_label("GoalUpdate", &goal, cwd, false), ("Update Goal".into(), String::new()));
    }

    #[test]
    fn header_keeps_file_name_when_fitting() {
        let line = header_line("Read", "Read", "a/very/long/directory/structure/file.rs", "", theme::SUCCESS, 30, false);
        assert!(line.ends_with("file.rs)"), "{line}");
        assert!(theme::str_width(&line) <= 30, "{line}");
    }

    #[test]
    fn command_line_errors_put_the_next_step_on_its_own_line() {
        let block = error_block("the daemon is not running", &[], false);
        assert_eq!(block, "  ✗ The daemon is not running\n    Start it with `meccha daemon start`\n");
        let block = error_block("No saved session in this directory", &[], false);
        assert!(block.ends_with("    Sessions from every directory: `meccha sessions list --all`\n"), "{block}");
    }

    #[test]
    fn collapse_hint_is_exact_and_skips_single_line() {
        let rows: Vec<String> = (0..5).map(|i| i.to_string()).collect();
        let out = collapse(rows.clone(), 3, false);
        assert_eq!(out.last().unwrap(), "… +2 lines (ctrl+o to expand)");
        assert_eq!(collapse(rows[..4].to_vec(), 3, false).len(), 4);
    }

    #[test]
    fn parses_unified_diff_with_line_numbers() {
        let diff = "--- before\n+++ after\n@@ -10,3 +10,3 @@\n a\n-b\n+c\n d\n";
        let rows = parse_unified_diff(diff);
        assert_eq!(
            rows,
            vec![
                DiffRow::Context(10, "a".into()),
                DiffRow::Removed(11, "b".into()),
                DiffRow::Added(11, "c".into()),
                DiffRow::Context(12, "d".into()),
            ]
        );
    }

    #[test]
    fn edit_summary_counts_changes() {
        let input = serde_json::json!({"file_path": "/w/src/a.rs"});
        let ctx = ResultCtx { name: "Edit", input: &input, cwd: Path::new("/w"), width: 80, verbose: false, color: false };
        let out = "Updated src/a.rs.\n--- before\n+++ after\n@@ -1,2 +1,3 @@\n x\n-y\n+z\n+w\n";
        let rows = edit_rows(&ctx, out);
        assert_eq!(rows[0], "Updated src/a.rs with 2 additions and 1 removal");
        assert!(rows[1].contains("1   x"), "{:?}", rows);
        assert!(rows[2].contains("2 - y"), "{:?}", rows);
    }

    #[test]
    fn edit_rows_show_new_errors_from_the_checks_and_nothing_when_clean() {
        let input = serde_json::json!({"file_path": "/w/src/a.rs"});
        let ctx = ResultCtx { name: "Edit", input: &input, cwd: Path::new("/w"), width: 80, verbose: false, color: false };
        let out = "Updated src/a.rs.\n--- before\n+++ after\n@@ -1,1 +1,1 @@\n-y\n+z\nChecks: 1 new error via rust-analyzer\nsrc/a.rs:1:1 error[E0425] cannot find value `z`";
        let rows = edit_rows(&ctx, out);
        assert_eq!(rows[rows.len() - 2], "1 new error via rust-analyzer");
        assert_eq!(rows[rows.len() - 1], "src/a.rs:1:1 error[E0425] cannot find value `z`");
        let clean = edit_rows(&ctx, "Updated src/a.rs.\n--- before\n+++ after\n@@ -1,1 +1,1 @@\n-y\n+z\nChecks: no new problems via rust-analyzer");
        assert_eq!(clean.len(), 3, "{clean:?}");
    }

    #[test]
    fn word_changes_mark_only_changed_words() {
        let (old, new) = word_changes("let x = old();", "let x = new();").unwrap();
        assert_eq!(old.len(), 1);
        assert_eq!(new.len(), 1);
        let (s, e) = new[0];
        assert_eq!(&"let x = new();"[s..e], "new");
    }

    #[test]
    fn bash_rows_flag_exit_code_and_collapse() {
        let input = serde_json::json!({"command": "x"});
        let ctx = ResultCtx { name: "Bash", input: &input, cwd: Path::new("/w"), width: 80, verbose: false, color: false };
        let out = "stdout:\n1\n2\n3\n4\n5\n6\n\nstderr:\nboom\n\nExit code: 2";
        let rows = bash_rows(&ctx, out, true);
        assert_eq!(rows[0], "Error: Exit code 2");
        // The tail (where the verdict is) stays visible; the head collapses
        // (the blank row between stdout and stderr is not output).
        assert_eq!(rows[1], "… +4 lines (ctrl+o to expand)");
        assert_eq!(rows.last().unwrap(), "boom");
    }

    #[test]
    fn a_sandboxed_result_says_so_only_when_the_sandbox_stopped_it() {
        let input = serde_json::json!({"command": "x"});
        let ctx = ResultCtx { name: "Bash", input: &input, cwd: Path::new("/w"), width: 80, verbose: false, color: false };
        let label = "workspace-write · net allowlist · landlock";
        assert_eq!(bash_rows(&ctx, &format!("stdout:\nhi\n\nExit code: 0\n[sandbox: {label}]"), false), vec!["hi"]);
        let hint = crate::tools::sandbox::denial_hint(label, "Permission denied", crate::tools::sandbox::denial_mark()).unwrap();
        let rows = bash_rows(&ctx, &format!("stderr:\nPermission denied\n\nExit code: 1\n\n{hint}\n[sandbox: {label}]"), true);
        assert_eq!(rows, vec!["Error: Exit code 1", "Permission denied", "It ran in the sandbox, which may be what stopped it"]);
        assert_eq!(crate::tools::sandbox::note_words("[sandbox (x) refused connections to a.example, b.example: add the host"), Some(Some("The sandbox refused connections to a.example, b.example".into())));
    }

    #[test]
    fn stdout_and_stderr_read_as_one_block_without_a_gap() {
        let input = serde_json::json!({"command": "x"});
        let ctx = ResultCtx { name: "Bash", input: &input, cwd: Path::new("/w"), width: 80, verbose: false, color: false };
        let rows = bash_rows(&ctx, "stdout:\nbuilding\n\nstderr:\nerror[E0425]: cannot find value x\n\nExit code: 101", true);
        assert_eq!(rows, vec!["Error: Exit code 101", "building", "error[E0425]: cannot find value x"]);
        // Blank lines the command itself printed stay.
        let rows = bash_rows(&ctx, "stdout:\na\n\nb\n\nExit code: 0", false);
        assert_eq!(rows, vec!["a", "", "b"]);
    }

    #[test]
    fn plan_tools_show_the_mode_change_not_the_models_instructions() {
        let input = serde_json::json!({});
        let ctx = |name| ResultCtx { name, input: &input, cwd: Path::new("/w"), width: 80, verbose: false, color: false };
        let rows = tool_result_rows(&ctx("EnterPlanMode"), "Plan mode is now on. Explore and produce a concrete plan. Do not edit files.", false);
        assert_eq!(rows, vec!["  ⎿  Plan mode on · no edits until the plan is approved"]);
        assert_eq!(tool_result_rows(&ctx("EnterPlanMode"), crate::account::UNASKED, false), vec!["  ⎿  Full autonomy · it plans and goes on"]);
        let approved = "Plan approved. Plan mode is off and file edits are auto-accepted. Implement the plan.";
        assert_eq!(tool_result_rows(&ctx("ExitPlanMode"), approved, false), vec!["  ⎿  Plan approved · edits run without asking"]);
        // The plan stays, and nothing is called approved that nobody was asked about.
        let input = serde_json::json!({"plan": "# Fix it\n\n1. Read `app.py`"});
        let with = ResultCtx { name: "ExitPlanMode", input: &input, cwd: Path::new("/w"), width: 80, verbose: false, color: false };
        let rows = tool_result_rows(&with, "Plan approved. Plan mode is off. You can now implement the plan.", false).join("\n");
        assert!(rows.contains("Fix it") && rows.contains("1. Read app.py"), "{rows}");
        let idle = tool_result_rows(&with, "Plan mode is not active. Continue with implementation.", false).join("\n");
        assert!(!idle.contains("approved"), "{idle}");
        let rows = tool_result_rows(&ctx("EnterPlanMode"), "Plan mode is now on. Explore and produce a concrete plan. Do not edit files.", false);
        assert!(rows.iter().all(|r| !r.contains('…')));
    }

    #[test]
    fn long_tool_errors_show_what_happened_not_a_cut_sentence() {
        let input = serde_json::json!({"file_path": "/w/app.py"});
        let ctx = ResultCtx { name: "Edit", input: &input, cwd: Path::new("/w"), width: 60, verbose: false, color: false };
        let rows = error_rows(&ctx, "old_string was not found in app.py. Read the file again and copy the text exactly, including whitespace.");
        assert_eq!(rows, vec!["Error: old_string was not found in app.py"]);
        // A short error is shown whole; one with no sentence break is cut.
        assert_eq!(error_rows(&ctx, "Permission denied. Try again."), vec!["Error: Permission denied. Try again."]);
        let long = "x".repeat(100);
        assert!(error_rows(&ctx, &long)[0].ends_with('…'));
    }

    #[test]
    fn cache_use_is_reported_only_when_the_server_reports_it() {
        let usage = |input, read, written| crate::provider::Usage {
            input_tokens: input,
            output_tokens: 10,
            cache_read_input_tokens: read,
            cache_creation_input_tokens: written,
        };
        assert_eq!(cache_line(&usage(500, 0, 0)), None);
        assert_eq!(cache_line(&usage(400, 9_200, 400)).unwrap(), "prompt cache: 9.2k of 10k input tokens reused (92%) · 400 written");
    }

    #[test]
    fn stderr_is_red_only_when_the_command_failed() {
        let input = serde_json::json!({"command": "x"});
        let ctx = ResultCtx { name: "Bash", input: &input, cwd: Path::new("/w"), width: 80, verbose: false, color: true };
        let red = theme::paint_hex(theme::ERROR, "x", true).split('x').next().unwrap().to_string();
        let ok = bash_rows(&ctx, "stderr:\nwarning: deprecated\n\nExit code: 0", false);
        assert!(!ok.iter().any(|r| r.contains(&red)), "{ok:?}");
        let failed = bash_rows(&ctx, "stderr:\nboom\n\nExit code: 1", true);
        assert!(failed.iter().all(|r| r.contains(&red)), "{failed:?}");
        // A benign non-zero exit (grep found nothing) is not an error.
        let plain = ResultCtx { color: false, ..ctx };
        assert_eq!(bash_rows(&plain, "(no output)\n\nExit code: 1", false), vec!["Exit code 1"]);
        let check = "Task bg_1 [exited 1 · 0m 02s elapsed · 945 B output]\nCommand: cd /w && python3 server.py\nOutput file: /x/bg_1.log\n\nNew output:\nOSError: [Errno 98] Address already in use";
        assert_eq!(
            bash_output_rows(&plain, check),
            vec!["exited 1 · 0m 02s elapsed · 945 B output", "OSError: [Errno 98] Address already in use"]
        );
        let idle = "Task bg_2 [running · 0m 09s elapsed · 0 B output]\nCommand: x\nOutput file: y\n\nNew output:\n(no new output since the last check)\n\nStill running. Check again.";
        assert_eq!(bash_output_rows(&plain, idle), vec!["running · 0m 09s elapsed · 0 B output"]);
    }

    #[test]
    fn bash_headers_drop_cd_into_the_working_directory() {
        let cwd = Path::new("/work/proj");
        assert_eq!(bash_display("cd /work/proj && cargo test", cwd), "cargo test");
        assert_eq!(bash_display("cd \"/work/proj/\" && git   status", cwd), "git status");
        assert_eq!(bash_display("cd '/work/proj'; ls", cwd), "ls");
        assert_eq!(bash_display("cd . && ls", cwd), "ls");
        // Another directory is part of what the command does.
        assert_eq!(bash_display("cd /tmp && ls", cwd), "cd /tmp && ls");
        assert_eq!(bash_display("cd /work/proj", cwd), "cd /work/proj");
        assert_eq!(bash_display("cd /work/projX && ls", cwd), "cd /work/projX && ls");
    }

    #[test]
    fn long_targets_show_their_start_and_the_description_on_one_row() {
        let cwd = Path::new("/work/proj");
        let long = "python3 -m pytest -q tests/test_store.py tests/test_cli.py -k 'search or overdue' --maxfail=1";
        for width in [40, 60, 80, 120] {
            let input = serde_json::json!({"command": long, "description": "Run store and CLI tests"});
            let line = tool_header("Bash", &input, cwd, false, theme::SUCCESS, width, false);
            assert!(theme::str_width(&line) <= width, "{width}: {line}");
            assert!(!line.contains('\n'));
            assert!(line.starts_with("● Bash(python3 -m py"), "{width}: {line}");
            assert_eq!(line.contains(" · Run s"), width < 100, "{width}: {line}");
            // Any tool with a description gets the same treatment.
            let mcp = serde_json::json!({"query": long, "description": "Search issues"});
            let line = tool_header("mcp__gh__search", &mcp, cwd, false, theme::SUCCESS, width, false);
            assert!(theme::str_width(&line) <= width, "{width}: {line}");
        }
        let short = serde_json::json!({"command": "ls", "description": "List files"});
        assert_eq!(tool_header("Bash", &short, cwd, false, theme::SUCCESS, 80, false), "● Bash(ls)");
    }

    #[test]
    fn search_rows_count_files_and_lines() {
        let input = serde_json::json!({"pattern": "x"});
        let ctx = ResultCtx { name: "Glob", input: &input, cwd: Path::new("/w"), width: 80, verbose: false, color: false };
        let rows = search_rows(&ctx, "a.rs\nb.rs");
        assert_eq!(plain(&rows), vec!["Found 2 files", "a.rs", "b.rs"]);
        let rows = search_rows(&ctx, "No files matched 'x'.");
        assert_eq!(rows, vec!["No files found"]);
    }

    #[test]
    fn inline_markdown_styles_and_strips_markers() {
        assert_eq!(format_inline("**bold** and `code` and *it*", false), "bold and code and it");
        assert_eq!(format_inline("snake_case_name stays", false), "snake_case_name stays");
        assert_eq!(format_inline("[docs](https://x.y)", false), "docs (https://x.y)");
        assert_eq!(format_inline("2 * 3 * 4", false), "2 * 3 * 4");
        assert!(format_inline("**b**", true).contains("\x1b[1"));
    }

    #[test]
    fn bold_closer_inside_code_is_ignored() {
        assert_eq!(format_inline("**Glob `**/*.py`** done", false), "Glob **/*.py done");
    }

    #[test]
    fn nested_list_under_number_aligns_with_text() {
        let mut md = Markdown::new(60, false);
        md.push_line("1. parent");
        let rows = md.push_line("   - child");
        assert_eq!(rows[0], "     ◦ child");
    }

    #[test]
    fn styled_wrap_keeps_bold_across_lines() {
        let chars = parse_inline("aaa **bbb ccc ddd** eee", Style::default());
        let lines = wrap_styled(&chars, 8);
        let texts: Vec<String> = lines.iter().map(|l| l.iter().map(|(c, _)| *c).collect()).collect();
        assert_eq!(texts, vec!["aaa bbb", "ccc ddd", "eee"]);
        assert!(lines[1].iter().all(|(_, s)| s.bold));
    }

    #[test]
    fn japanese_prose_continues_on_the_same_row_as_the_latin_before_it() {
        let chars = parse_inline("Unicode check: 日本語のテキストが正しく折り返されるか確認します。", Style::default());
        let lines = wrap_styled(&chars, 30);
        let texts: Vec<String> = lines.iter().map(|l| l.iter().map(|(c, _)| *c).collect()).collect();
        assert!(texts[0].starts_with("Unicode check: 日本"), "{texts:?}");
        assert!(texts.iter().all(|t| theme::str_width(t) <= 30), "{texts:?}");
        // Spaced words still wrap whole.
        let chars = parse_inline("alpha beta gamma", Style::default());
        let texts: Vec<String> = wrap_styled(&chars, 12).iter().map(|l| l.iter().map(|(c, _)| *c).collect()).collect();
        assert_eq!(texts, vec!["alpha beta", "gamma"]);
    }

    #[test]
    fn markdown_lists_hang_and_nest() {
        let mut md = Markdown::new(30, false);
        let rows = md.push_line("- first item that is long enough to wrap around");
        assert!(rows[0].starts_with("● • first"), "{rows:?}");
        assert!(rows[1].starts_with("    "), "{rows:?}");
        let rows = md.push_line("  - nested");
        assert_eq!(rows[0], "    ◦ nested");
        let rows = md.push_line("1. one");
        assert_eq!(rows[0], "  1. one");
    }

    #[test]
    fn markdown_code_blocks_and_tables() {
        let mut md = Markdown::new(60, false);
        assert!(md.push_line("```rust").is_empty());
        assert_eq!(md.push_line("fn main() {}"), vec!["●   fn main() {}"]);
        assert!(md.push_line("```").is_empty());
        let mut md = Markdown::new(60, false);
        assert!(md.push_line("| Name | 名前 |").is_empty());
        assert!(md.push_line("|---|---:|").is_empty());
        assert!(md.push_line("| a | 日本 |").is_empty());
        let rows = md.finish();
        assert_eq!(plain(&rows), vec!["● Name │ 名前", "  ─────┼─────", "  a    │ 日本"]);
    }

    #[test]
    fn table_cells_wrap_to_width() {
        let rows = vec!["| A | B |".to_string(), "| short | a much longer cell that must wrap |".to_string()];
        let out = render_table(&rows, 24, false);
        assert!(out.iter().all(|r| theme::str_width(r) <= 24), "{out:?}");
        assert!(out.len() > 3);
    }

    #[test]
    fn table_cells_wrap_between_words() {
        let raw = vec![
            "| Name | Description |".to_string(),
            "|---|---|".to_string(),
            "| repository | the place where code lives |".to_string(),
        ];
        let rows = plain(&render_table(&raw, 30, false));
        assert!(rows.iter().any(|r| r.contains("repository")), "{rows:?}");
        assert!(rows.iter().all(|r| theme::str_width(r) <= 30), "{rows:?}");
    }

    #[test]
    fn cramped_tables_become_records() {
        let raw = vec![
            "| File | Purpose | Owner | Status |".to_string(),
            "|---|---|---|---|".to_string(),
            "| src/render.rs | interactive renderer | render team | active |".to_string(),
        ];
        let rows = plain(&render_table(&raw, 24, false));
        assert_eq!(rows[0], "File: src/render.rs");
        assert!(rows.iter().any(|r| r.starts_with("Status: active")), "{rows:?}");
    }

    #[test]
    fn report_preview_drops_emphasis_markers() {
        let lines = vec!["**Assumptions:**".to_string(), "The **parser** leaks `buf` on error.".to_string()];
        assert_eq!(super::report_preview(&lines).as_deref(), Some("The parser leaks buf on error."));
    }

    #[test]
    fn report_preview_skips_filler() {
        let lines = vec![
            "I have everything I need. The parser drops the last token on EOF.".to_string(),
            "More detail".to_string(),
        ];
        assert_eq!(report_preview(&lines).unwrap(), "The parser drops the last token on EOF.");
        let lines = vec!["## Summary".to_string(), "Let me summarize.".to_string(), "Found 3 bugs in calc.py.".to_string()];
        assert_eq!(report_preview(&lines).unwrap(), "Found 3 bugs in calc.py.");
    }

    #[test]
    fn read_counts_report_partial_reads() {
        let out = "     1\ta\n     2\tb\n\n[... 198 more lines; call Read with offset=3 to continue ...]";
        assert_eq!(read_counts(out), (2, Some(200)));
        assert_eq!(read_counts("     1\ta\n     2\tb"), (2, None));
        assert_eq!(read_counts("    10\ta\n    11\tb"), (2, Some(11)));
    }

    #[test]
    fn grouped_reads_list_names() {
        let items = vec![(true, "calc.py".to_string()), (true, "util.py".to_string()), (false, "def ".to_string())];
        let rows = plain(&group_block(&items, 80, false));
        assert_eq!(rows[0], "● Read 2 files, searched 1 pattern");
        // Patterns are counted, not listed as files.
        assert_eq!(rows[1], "  ⎿  calc.py, util.py (ctrl+o to expand)");
        let searches = vec![(false, "**/*".to_string()), (false, "TODO".to_string())];
        assert_eq!(plain(&group_block(&searches, 80, false))[1], "  ⎿  **/*, TODO (ctrl+o to expand)");
    }

    fn test_ui() -> InteractiveUi {
        InteractiveUi::new(RenderOptions {
            format: OutputFormat::Text,
            include_partial: false,
            verbose: false,
            interactive: true,
            color: false,
            cwd: PathBuf::from("/w"),
        })
    }

    /// The mid-reply warning says what happens next, so it wraps instead
    /// of being cut at narrow widths.
    #[test]
    fn mid_reply_warning_wraps_instead_of_being_cut() {
        let opts = RenderOptions {
            format: OutputFormat::Text,
            include_partial: false,
            verbose: false,
            interactive: true,
            color: false,
            cwd: PathBuf::from("/w"),
        };
        let mut ui = InteractiveUi::with_sink(opts, Sink::Buffer { rows: Vec::new(), seq: 0, width: 60 });
        ui.handle_event(AgentEvent::TextDelta("Partial answer".into()));
        ui.retrying(3, 1000, "Connection lost", true);
        let Sink::Buffer { rows, .. } = &ui.sink else { unreachable!() };
        let text: String = rows.iter().map(|r| r.trim()).collect::<Vec<_>>().join(" ");
        assert!(text.contains("will be regenerated"), "{rows:#?}");
        assert!(!text.contains('…'), "{rows:#?}");
        assert!(rows.iter().all(|r| theme::visible_width(r) <= 60), "{rows:#?}");
        let warn = rows.iter().position(|r| r.contains("⚠")).unwrap();
        assert!(rows[warn + 1].starts_with("    "), "hanging indent: {rows:#?}");
    }

    /// A resize mid-reply: the lines streamed after it wrap to the new
    /// width instead of the width the reply started at.
    #[test]
    fn streamed_prose_follows_a_resize_mid_reply() {
        let opts = RenderOptions {
            format: OutputFormat::Text,
            include_partial: false,
            verbose: false,
            interactive: true,
            color: false,
            cwd: PathBuf::from("/w"),
        };
        let mut ui = InteractiveUi::with_sink(opts, Sink::Buffer { rows: Vec::new(), seq: 0, width: 100 });
        let line = "Step one touches src/mod_1.rs and explains why it matters for the overall design of the system.\n";
        ui.handle_event(AgentEvent::TextDelta(line.into()));
        if let Sink::Buffer { width, .. } = &mut ui.sink {
            *width = 50;
        }
        ui.handle_event(AgentEvent::TextDelta(line.replace("one", "two")));
        ui.handle_event(AgentEvent::TextDelta("Done.".into()));
        ui.end_text();
        let Sink::Buffer { rows, .. } = &ui.sink else { unreachable!() };
        let two = rows.iter().position(|r| r.contains("Step two")).expect("second line");
        assert!(rows[two..].iter().all(|r| theme::visible_width(r) <= 50), "{rows:#?}");
        assert!(rows[..two].iter().any(|r| theme::visible_width(r) > 50), "{rows:#?}");
    }

    /// The live preview is laid out once per change of its input, and what
    /// it shows is what a fresh layout shows, at every streamed character.
    #[test]
    fn cached_preview_matches_a_fresh_layout_at_every_step() {
        let doc = "Intro with **bold**, `code` and a [link](http://x.y) that runs long enough to wrap.\n\n\
                   | name | value |\n|------|-------|\n| one | 1 |\n| two | 2 |\n\n\
                   After the table.\n```rust\nfn main() {\n    println!(\"hi\");\n}\n```\n\
                   - item one\n  - nested *item*\n1. first\n\n> quoted\n";
        for color in [false, true] {
            let opts = RenderOptions {
                format: OutputFormat::Text,
                include_partial: false,
                verbose: false,
                interactive: true,
                color,
                cwd: PathBuf::from("/w"),
            };
            let mut ui = InteractiveUi::with_sink(opts, Sink::Buffer { rows: Vec::new(), seq: 0, width: 40 });
            let mut table_rows_seen = false;
            for ch in doc.chars() {
                ui.handle_event(AgentEvent::TextDelta(ch.to_string()));
                let Some(md) = ui.md.as_ref() else { continue };
                for _ in 0..2 {
                    let cached = cached_preview(&mut ui.preview_cache, md, &ui.text_buf).to_vec();
                    assert_eq!(cached, md.preview(&ui.text_buf), "after {:?}", ui.text_buf);
                }
                if ui.text_buf.starts_with("| t") {
                    // Every token of an unfinished table row shares one layout.
                    table_rows_seen = true;
                    assert_eq!(ui.preview_cache.as_ref().unwrap().partial, "");
                }
            }
            assert!(table_rows_seen);
        }
    }

    /// An interrupted subagent whose Task row went to scrollback above its
    /// dialog ends as one block: the row is replaced, not repeated.
    #[test]
    fn interrupted_subagent_replaces_its_dialog_header() {
        let opts = RenderOptions {
            format: OutputFormat::Text,
            include_partial: false,
            verbose: false,
            interactive: true,
            color: false,
            cwd: PathBuf::from("/w"),
        };
        for interrupt_on_dialog in [false, true] {
            let mut ui = InteractiveUi::with_sink(opts.clone(), Sink::Buffer { rows: Vec::new(), seq: 0, width: 80 });
            ui.handle_event(AgentEvent::SubagentStart {
                id: "a1".into(),
                agent_type: "code-reviewer".into(),
                description: "Review changes".into(),
                model: "m".into(),
                parent_id: String::new(),
            });
            let prompt = |text: &str| AgentEvent::SubagentActivity {
                id: "a1".into(),
                agent_type: "code-reviewer".into(),
                kind: "prompt".into(),
                name: None,
                text: text.into(),
                is_error: false,
            };
            ui.handle_event(prompt("open"));
            if !interrupt_on_dialog {
                ui.handle_event(prompt("close"));
            }
            ui.subagent_prompt("a1", false);
            ui.finish();
            let Sink::Buffer { rows, .. } = &ui.sink else { unreachable!() };
            let headers = rows.iter().filter(|r| r.contains("Task(Review changes)")).count();
            assert_eq!(headers, 1, "{rows:#?}");
            assert!(rows.iter().any(|r| r.contains("Interrupted")), "{rows:#?}");
        }
    }

    #[test]
    fn a_narrow_retry_line_keeps_its_countdown() {
        let mut ui = test_ui();
        ui.retry = Some(("Can't reach 127.0.0.1:18931 (connection refused)".into(), 3, ui.now() + std::time::Duration::from_secs(16)));
        for width in [40, 50, 60, 78, 120] {
            let line = says(&ui, width);
            assert!(theme::str_width(&line) <= width, "{width}: {line}");
            assert!(line.contains("retrying in 1"), "{width}: {line}");
        }
        assert!(says(&ui, 78).contains("Can't reach"), "{}", says(&ui, 78));
        assert!(matches!(ui.working().1, line::State::Retry { .. }));
    }

    fn says(ui: &InteractiveUi, width: usize) -> String {
        meccha_stage::clean::strip(&ui.working().0.row(width, false, Instant::now()).0)
    }

    #[test]
    fn mission_questions_and_held_calls_read_as_what_they_are_for_the_user() {
        let mut mission = crate::harness::Mission::new("Cache");
        let input = serde_json::json!({"questions": [{"question": "Which store should the cache use?", "header": "Store", "default": "SQLite", "options": [{"label": "SQLite"}, {"label": "Postgres"}]}]});
        let asked = crate::mission::ask(&mut mission, crate::mission::parse_questions(&input).unwrap(), 300, false);
        let rows = finished_tool_block("AskUserQuestion", &input, &asked, false, false, Path::new("/w"), 80, false);
        assert_eq!(rows, ["● Question", "  ⎿  Q1 Which store should the cache use? · likely SQLite in 5m"]);
        let narrow = tool_result_block_rows("AskUserQuestion", &input, &asked, false, Path::new("/w"), 50, false, false);
        assert!(narrow[0].contains("likely SQLite in 5m"), "the subject is cut, not the time: {narrow:?}");
        let push = serde_json::json!({"command": "git push"});
        let held = crate::mission::hold(&mut mission, "h1a2", "Bash", &push, "pushes to a remote", Default::default());
        let rows = finished_tool_block("Bash", &push, &held, true, false, Path::new("/w"), 80, false);
        assert_eq!(rows[1..], ["  ⎿  Held for you · pushes to a remote"]);
        assert_eq!(result_bullet(&held, true), theme::WARNING, "it waits; it did not fail");
        // Outside a mission nobody answered: what was chosen, not the
        // instructions around it.
        let out = format!("{} within 5m, so the work goes on without them.\n- Which store? \"SQLite\": 3 of 3 advisers; it is one file.\nTell them at the end.", crate::tools::UNANSWERED);
        let rows = finished_tool_block("AskUserQuestion", &input, &out, false, false, Path::new("/w"), 80, false);
        assert_eq!(rows[1..], ["  ⎿  Which store? \"SQLite\": 3 of 3 advisers; it is one file."]);
    }

    #[test]
    fn an_approval_note_is_shown_once_and_not_as_output() {
        let input = serde_json::json!({"command": "echo hi"});
        let out = format!("{} careful\n\nhi", crate::ui::USER_APPROVED_NOTE_PREFIX);
        assert_eq!(split_approval_note(&out), (Some("careful"), "hi"));
        assert_eq!(split_approval_note("hi"), (None, "hi"));
        let rows = finished_tool_block("Bash", &input, &out, false, false, Path::new("/w"), 80, false).join("\n");
        assert!(rows.contains("Approved · \"careful\"") && !rows.contains("User approved with a note"), "{rows}");
    }

    #[test]
    fn the_working_row_keeps_its_time_and_what_stops_it() {
        let mut ui = test_ui();
        ui.active_form = Some("Adding a search subcommand that filters tasks by substring and tag".into());
        ui.streamed_chars = 40_000;
        for width in [50, 60, 80, 100, 160] {
            let line = says(&ui, width);
            assert!(theme::str_width(&line) <= width, "{width}: {line}");
            assert!(line.ends_with("0s · esc to stop"), "{width}: {line}");
        }
        assert!(says(&ui, 160).contains("tokens"));
        // Too narrow for both: the elapsed time always stays.
        assert!(says(&ui, 24).contains("0s"), "{}", says(&ui, 24));
        // A plan is known progress.
        ui.last_todos = Some(serde_json::json!([{"status": "completed"}, {"status": "in_progress"}, {"status": "pending"}, {"status": "pending"}]));
        assert!(says(&ui, 160).contains("1 of 4 done"));
        assert!(matches!(ui.working().1, line::State::Filled { to, .. } if to == 0.25));
    }

    #[test]
    fn before_the_first_word_the_status_says_how_far_the_server_has_read() {
        let mut ui = test_ui();
        ui.sink = Sink::Buffer { rows: Vec::new(), seq: 0, width: 80 };
        for (event, what) in [
            (AgentEvent::Reading(None), "Reading your question"),
            (AgentEvent::Reading(Some((12_000, 15_600))), "The server is reading (12,000 of 15,600)"),
            (AgentEvent::Reading(Some((15_600, 15_600))), "Thinking"),
            (AgentEvent::Reading(Some((900, 1_600))), "The server is reading (900 of 1,600)"),
            (AgentEvent::ThinkingDelta("So".into()), "Thinking"),
        ] {
            ui.handle_event(event);
            assert_eq!(ui.working().0.label, what);
        }
    }

    #[test]
    fn the_status_says_what_is_happening() {
        let mut ui = test_ui();
        ui.sink = Sink::Buffer { rows: Vec::new(), seq: 0, width: 80 };
        let says = |ui: &InteractiveUi, what: &str| assert_eq!(ui.working().0.label, what);
        says(&ui, "Thinking");
        ui.handle_event(AgentEvent::TextDelta("It is in".into()));
        says(&ui, "Writing");
        ui.handle_event(AgentEvent::ToolStart { id: "1".into(), name: "Read".into(), input: serde_json::json!({"file_path": "a"}) });
        says(&ui, "Reading a");
        ui.handle_event(AgentEvent::ToolStart { id: "2".into(), name: "Bash".into(), input: serde_json::json!({"command": "ls"}) });
        says(&ui, "Running 2 tools");
        ui.active_form = Some("Fixing the parser".into());
        says(&ui, "Fixing the parser");
    }

    #[test]
    fn the_token_line_shows_the_rate_once_it_can_be_measured() {
        let mut ui = test_ui();
        ui.streamed_chars = 4_000;
        ui.stream_started = Some(Instant::now() - Duration::from_secs(2));
        let line = says(&ui, 160);
        assert!(line.contains("↓ 1.0k tokens · 500 tok/s"), "{line}");
        // Under a second there is nothing to average over yet.
        ui.stream_started = Some(Instant::now());
        let line = says(&ui, 160);
        assert!(line.contains("↓ 1.0k tokens") && !line.contains("tok/s"), "{line}");
    }

    #[test]
    fn silence_reads_waiting_for_model() {
        let mut ui = test_ui();
        ui.streamed_chars = 236;
        assert!(!says(&ui, 120).contains("waiting for the model"));
        ui.last_activity = Instant::now() - MODEL_SILENCE;
        assert!(says(&ui, 120).contains("waiting for the model · ↓ 59 tokens"), "{}", says(&ui, 120));
        ui.last_activity = Instant::now() - Duration::from_secs(70);
        assert!(says(&ui, 120).contains("nothing from the model for 1m 10s"), "{}", says(&ui, 120));
        // A running tool is not the model's silence.
        ui.tool_start("1".into(), "Bash".into(), serde_json::json!({"command": "sleep 9"}));
        ui.last_activity = Instant::now() - MODEL_SILENCE;
        assert!(!says(&ui, 120).contains("waiting for the model"));
    }

    #[test]
    fn grouped_reads_use_the_whole_width() {
        let items: Vec<(bool, String)> =
            ["README.md", "todo/cli.py", "todo/store.py", "tests/test_store.py", "tests/test_cli.py", "setup.cfg"]
                .iter()
                .map(|n| (true, n.to_string()))
                .collect();
        for width in [40, 60, 80, 100, 140] {
            let row = &plain(&group_block(&items, width, false))[1];
            assert!(theme::str_width(row) <= width, "{width}: {row}");
            if row.contains('…') {
                // The next name would not have fitted.
                let shown = row.matches(", ").count();
                let with_next = theme::str_width(row) + theme::str_width(&items[shown].1) + 2;
                assert!(with_next > width, "{width}: {row}");
            }
        }
        assert!(!plain(&group_block(&items, 140, false))[1].contains('…'));
    }

    #[test]
    fn todo_updates_of_the_same_plan_show_only_what_changed() {
        let list = |a: &str, b: &str, c: &str| {
            serde_json::json!({"todos": [
                {"content": "one", "status": a, "activeForm": "Doing one"},
                {"content": "two", "status": b, "activeForm": "Doing two"},
                {"content": "three", "status": c, "activeForm": "Doing three"},
            ]})
        };
        let first = list("in_progress", "pending", "pending");
        // No earlier list this turn: the whole plan prints.
        assert!(todo_progress_rows(None, &first, 80, false).is_none());
        let next = list("completed", "in_progress", "pending");
        let rows = todo_progress_rows(first.get("todos"), &next, 80, false).unwrap();
        assert_eq!(rows.len(), 3, "{rows:?}");
        assert!(rows[0].contains("☒ one"));
        assert!(rows[1].contains("◼ two"));
        assert!(rows[2].ends_with("1 of 3 done"));
        let done = list("completed", "completed", "completed");
        let rows = todo_progress_rows(next.get("todos"), &done, 80, false).unwrap();
        assert!(rows.last().unwrap().ends_with("All 3 todos done"));
        // A changed plan prints in full again.
        let replanned = serde_json::json!({"todos": [{"content": "four", "status": "pending", "activeForm": "x"}]});
        assert!(todo_progress_rows(done.get("todos"), &replanned, 80, false).is_none());
    }

    #[test]
    fn long_elapsed_times_keep_two_units() {
        assert_eq!(short_elapsed(54), "54s");
        assert_eq!(short_elapsed(252), "4m 12s");
        assert_eq!(short_elapsed(7_500), "2h 05m");
        assert_eq!(short_elapsed(3 * 86_400 + 4 * 3600 + 59), "3d 4h");
    }

    #[test]
    fn compaction_reports_count_what_was_summarized() {
        let report = "Compacted conversation (compaction 2): 16 earlier messages summarized, 4 recent kept verbatim.";
        assert_eq!(crate::agent::compacted_count(report), Some(16));
        assert_eq!(crate::agent::compacted_count("Conversation is too short to compact."), None);
    }

    #[test]
    fn sanitize_strips_control_sequences() {
        assert_eq!(sanitize("\x1b[31mred\x1b[0m"), "red");
        assert_eq!(sanitize("10%\r50%\r100%"), "100%");
        assert_eq!(sanitize("a\tb"), "a       b");
    }

    #[test]
    fn long_code_lines_wrap_instead_of_clipping() {
        let mut md = Markdown::new(40, false);
        md.push_line("```rust");
        let rows = md.push_line("    let message = \"a string that is much too long for forty columns\";");
        assert!(rows.iter().all(|r| !r.contains('…')), "{rows:?}");
        let text: String = rows.iter().map(|r| r.trim()).collect::<Vec<_>>().join(" ");
        assert!(text.contains("much too long for forty columns"), "{rows:?}");
        assert!(rows.iter().all(|r| theme::str_width(r) <= 40), "{rows:?}");
        // Continuations hang past the line's own indent.
        assert!(rows[1].starts_with("        "), "{rows:?}");
    }

    #[test]
    fn diff_fences_tint_by_sign() {
        let added = highlight_code("+ let a = 2;", "diff");
        assert!(added.iter().all(|(_, s)| s.fg == Some(theme::SUCCESS)));
        let removed = highlight_code("- let a = 1;", "diff");
        assert!(removed.iter().all(|(_, s)| s.fg == Some(theme::ERROR)));
    }

    #[test]
    fn streamed_partial_lines_close_open_spans() {
        assert_eq!(close_inline("a **bold wor"), "a **bold wor**");
        assert_eq!(close_inline("see `cargo te"), "see `cargo te`");
        assert_eq!(close_inline("an *it"), "an *it*");
        assert_eq!(close_inline("done **x** and *"), "done **x** and");
        assert_eq!(close_inline("2 * 3 = 6"), "2 * 3 = 6");
        assert_eq!(close_inline("snake_case_na"), "snake_case_na");
        assert_eq!(close_inline("[docs](https://exa"), "[docs]()");
        // The preview shows the styled text, never the bare markers.
        let md = Markdown::new(60, false);
        assert_eq!(plain(&md.preview("a **bold wor")), vec!["● a bold wor"]);
        assert!(md.preview("- ").is_empty());
        assert!(md.preview("| a | b").is_empty());
    }

    #[test]
    fn tables_wrap_header_labels_before_body_prose() {
        let rows: Vec<String> = [
            "| Name | Price per million tokens | Notes |",
            "|---|---|---|",
            "| a | $3 | a long note that would rather stay on one line |",
            "| b | $4 | another note that also wants a single line |",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let out = render_table(&rows, 66, false);
        // The header label wraps; the body rows stay one line each.
        let body: Vec<&String> = out.iter().skip_while(|r| !r.contains('┼')).skip(1).collect();
        assert_eq!(body.len(), 2, "{out:#?}");
        assert!(body[0].contains("a long note that would rather stay on one line"), "{out:#?}");
    }

    #[test]
    fn interrupted_line_matches_design() {
        assert_eq!(interrupted_line(false), "  ⎿  Interrupted · What should Meccha do instead?\n");
    }
}

