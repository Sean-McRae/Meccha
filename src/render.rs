//! Event rendering for headless formats and the interactive terminal.

use crate::agent::{AgentEvent, TurnResult};
use crate::permissions::permission_target;
use crate::provider::content_blocks_to_json;
use crate::theme;
use clap::ValueEnum;
use std::collections::HashMap;
use std::io::Write;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::time::MissedTickBehavior;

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
}

fn stdout_write(text: &str) {
    crate::input::write_stdout(text);
}

fn stderr_write(text: &str) {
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
fn plain_stdout_write(text: &str) {
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(text.as_bytes());
    let _ = out.flush();
}

fn emit_stream_json(value: &serde_json::Value) {
    if let Ok(line) = serde_json::to_string(value) {
        plain_stdout_write(&format!("{line}\n"));
    }
}

/// Whether diagnostics written to stderr may use color.
pub fn stderr_color_enabled(no_color: bool) -> bool {
    use std::io::IsTerminal;
    !no_color && std::io::stderr().is_terminal() && std::env::var_os("NO_COLOR").is_none()
}

/// Rewrite raw provider/transport error text into something a person can act
/// on: the root cause first, the URL second, JSON bodies reduced to their
/// message. Display only — machine-readable outputs keep the raw text.
pub fn friendly_error(message: &str) -> String {
    let mut text = message.trim().to_string();
    for prefix in ["Provider error: ", "network error: "] {
        if let Some(rest) = text.strip_prefix(prefix) {
            text = rest.to_string();
        }
    }
    // "error sending request for url (URL): ROOT"
    if let Some(rest) = text.strip_prefix("error sending request for url (") {
        if let Some(close) = rest.find(')') {
            let url = &rest[..close];
            let root = rest[close + 1..].trim_start_matches(':').trim();
            let root = strip_os_error(root);
            return if root.is_empty() {
                format!("Could not reach {url}")
            } else {
                format!("Could not reach {url}: {}", lower_first(&root))
            };
        }
    }
    // "HTTP 401: {json}" → "HTTP 401: message"
    if let Some(rest) = text.strip_prefix("HTTP ") {
        if let Some((code, body)) = rest.split_once(": ") {
            if let Ok(value) = serde_json::from_str::<serde_json::Value>(body) {
                let msg = value
                    .pointer("/error/message")
                    .or_else(|| value.get("message"))
                    .or_else(|| value.get("error"))
                    .and_then(|v| v.as_str());
                if let Some(msg) = msg {
                    return format!("HTTP {code}: {msg}");
                }
            }
            return format!("HTTP {code}: {}", one_line(body, 200));
        }
    }
    text
}

fn capitalize(text: &str) -> String {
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

/// A next step for a known class of failure, or `None`.
pub fn error_hint(message: &str) -> Option<&'static str> {
    let m = message.to_ascii_lowercase();
    if m.contains("error sending request")
        || m.contains("could not reach")
        || m.contains("connection refused")
        || m.contains("dns error")
        || m.contains("timed out")
    {
        return Some("Is the provider running? Check it with `meccha doctor`");
    }
    if m.contains("http 401")
        || m.contains("http 403")
        || m.contains("authentication")
        || m.contains("api key")
        || m.contains("api-key")
    {
        return Some("Set a key with `meccha config set-provider --api-key-env <VAR>`");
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
    None
}

/// `✗ message` + muted detail lines + muted hint, for stderr.
pub fn error_block(message: &str, details: &[String], color: bool) -> String {
    let shown = capitalize(&friendly_error(message));
    let mut out = format!(
        "  {} {}\n",
        theme::paint_hex(theme::ERROR, theme::glyph::CROSS, color),
        shown
    );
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
        out.push_str(&format!("    {}\n", theme::paint_hex(theme::MUTED, hint, color)));
    }
    out
}

/// Consume agent events and write them in the requested format. This task is
/// always spawned before `run_turn` and awaited after it, so streaming output is
/// flushed in order.
///
/// Headless text mode writes only the final answer to stdout. With
/// `--verbose`, tool and subagent activity goes to stderr (colored when stderr
/// is a terminal), so pipes stay clean.
pub async fn render_events(mut rx: UnboundedReceiver<AgentEvent>, opts: RenderOptions) {
    if opts.format == OutputFormat::Text && opts.interactive {
        render_interactive_events(rx, opts).await;
        return;
    }
    let mut session_id = String::new();
    let mut cwd_path = std::path::PathBuf::new();
    let color = opts.color;
    let muted = |text: &str| theme::paint_hex(theme::MUTED, text, color);
    let verbose_text = opts.format == OutputFormat::Text && opts.verbose;

    while let Some(event) = rx.recv().await {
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
            AgentEvent::AssistantMessage(message) => {
                if opts.format == OutputFormat::StreamJson {
                    emit_stream_json(&serde_json::json!({
                        "type": "assistant",
                        "message": {
                            "role": "assistant",
                            "content": content_blocks_to_json(&message.content),
                        },
                        "session_id": session_id,
                        "parent_tool_use_id": null,
                    }));
                }
            }
            AgentEvent::UserMessage(message) => {
                if opts.format == OutputFormat::StreamJson {
                    // Only echo real user prompts and tool result batches; the
                    // agent emits both kinds through this event.
                    emit_stream_json(&serde_json::json!({
                        "type": "user",
                        "message": {
                            "role": "user",
                            "content": content_blocks_to_json(&message.content),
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
                        preview.push_str(&format!(" … +{extra} lines"));
                    }
                    let body = if is_error {
                        theme::paint_hex(theme::ERROR, &preview, color)
                    } else {
                        muted(&preview)
                    };
                    stderr_write(&format!("  {}  {body}\n", muted(theme::glyph::RESULT)));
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
                if verbose_text {
                    let label = name.unwrap_or_else(|| kind.clone());
                    let line = format!("{agent_type} {label}: {}", one_line(&text, 160));
                    let body = if is_error {
                        theme::paint_hex(theme::ERROR, &line, color)
                    } else {
                        muted(&line)
                    };
                    stderr_write(&format!("  {}  {body}\n", muted(theme::glyph::RESULT)));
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
            AgentEvent::Notice(message) => match opts.format {
                OutputFormat::Text => {
                    if opts.verbose {
                        stderr_write(&format!("{}\n", muted(&format!("· {message}"))));
                    }
                }
                OutputFormat::StreamJson => {
                    emit_stream_json(&serde_json::json!({
                        "type": "system",
                        "subtype": "status",
                        "status": "notice",
                        "message": message,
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
                            stderr_write(&error_block(&result.result, &details, color));
                        } else {
                            let text = result.result.trim_end();
                            if !text.is_empty() {
                                plain_stdout_write(&format!("{text}\n"));
                            }
                            if opts.verbose {
                                stderr_write(&format!(
                                    "{}\n",
                                    muted(&format!(
                                        "{} turn{} · {} · {} in / {} out tokens",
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
                        emit_stream_json(&serde_json::to_value(&result).unwrap_or(serde_json::Value::Null));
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
        assert_eq!(
            friendly_error(raw),
            "Could not reach http://127.0.0.1:9/v1/messages: connection refused"
        );
        assert!(error_hint(raw).unwrap().contains("meccha doctor"));
    }

    #[test]
    fn http_json_bodies_are_reduced_to_their_message() {
        let raw = r#"HTTP 401: {"type":"error","error":{"type":"authentication_error","message":"x-api-key header is required"}}"#;
        assert_eq!(friendly_error(raw), "HTTP 401: x-api-key header is required");
        assert!(error_hint(raw).unwrap().contains("--api-key-env"));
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
// ---------------------------------------------------------------------------

struct SubThink {
    active: bool,
    line_buf: String,
    lines: usize,
    started: Instant,
}

struct InteractiveUi {
    opts: RenderOptions,
    width: usize,
    turn_started: Instant,
    spinner_enabled: bool,
    spinner_visible: bool,
    spinner_frame: usize,
    thinking_active: bool,
    thinking_started: Option<Instant>,
    thinking_line_buf: String,
    thinking_lines: usize,
    text_active: bool,
    text_line_buf: String,
    text_prefix_pending: bool,
    text_code_lang: Option<String>,
    table_rows: Vec<String>,
    active_tools: HashMap<String, String>,
    sub_thinking: HashMap<String, SubThink>,
    sub_tags: HashMap<String, String>,
}

impl InteractiveUi {
    fn new(opts: RenderOptions) -> Self {
        Self {
            opts,
            width: theme::terminal_width(),
            turn_started: Instant::now(),
            spinner_enabled: true,
            spinner_visible: false,
            spinner_frame: 0,
            thinking_active: false,
            thinking_started: None,
            thinking_line_buf: String::new(),
            thinking_lines: 0,
            text_active: false,
            text_line_buf: String::new(),
            text_prefix_pending: true,
            text_code_lang: None,
            table_rows: Vec::new(),
            active_tools: HashMap::new(),
            sub_thinking: HashMap::new(),
            sub_tags: HashMap::new(),
        }
    }

    fn color(&self) -> bool {
        self.opts.color
    }

    fn clear_spinner(&mut self) {
        if crate::input::steer_enabled() {
            // The live composer is redrawn around each output write.
            self.spinner_visible = false;
            return;
        }
        if self.spinner_visible {
            stdout_write("\r\x1b[K");
            self.spinner_visible = false;
        }
    }

    fn compose_bottom_line(&mut self) -> Option<String> {
        let (buffer, queued) = crate::input::steer_snapshot()?;
        let color = self.color();
        let frames = ["·", "✢", "✳", "✶", "✻", "✽", "✻", "✶", "✳", "✢"];
        let glyph = frames[self.spinner_frame % frames.len()];
        self.spinner_frame = self.spinner_frame.wrapping_add(1);
        let secs = self.turn_started.elapsed().as_secs_f64();
        let verb = if secs < 2.5 {
            "Cascading thoughts"
        } else if secs < 7.0 {
            "Thinking deeper"
        } else if secs < 14.0 {
            "Weighing approaches"
        } else {
            "Working through it"
        };
        let live_glyph = if self.thinking_active || self.text_active {
            "✻"
        } else {
            glyph
        };
        let status_glyph = theme::paint_hex(theme::BRAND_BRIGHT, live_glyph, color);
        if buffer.trim().is_empty() {
            let status = if self.thinking_active {
                theme::paint_bold(theme::BRAND_BRIGHT, "✻ Thinking…", color)
            } else if self.text_active {
                theme::paint_bold(theme::BRAND_BRIGHT, "✎ Writing…", color)
            } else if self.spinner_enabled {
                format!(
                    "{} {}…",
                    status_glyph,
                    theme::paint_bold(theme::BRAND_BRIGHT, verb, color)
                )
            } else {
                format!(
                    "{} {}",
                    status_glyph,
                    theme::paint_bold(theme::BRAND_BRIGHT, "Working…", color)
                )
            };
            let queued_hint = if queued > 0 {
                format!(
                    "  {}",
                    theme::paint_hex(theme::LAVENDER, &format!("↳ {queued} steering queued"), color)
                )
            } else {
                String::new()
            };
            Some(format!(
                "  {status}{queued_hint}  {}",
                theme::paint_dim("type to steer · Esc interrupts", color)
            ))
        } else {
            let flat = buffer.replace(['\n', '\r'], " ");
            let max = self.width.saturating_sub(42).max(12);
            let count = flat.chars().count();
            let shown = if count > max {
                let tail: String = flat.chars().skip(count - max).collect();
                format!("…{tail}")
            } else {
                flat
            };
            let queued_hint = if queued > 0 {
                format!(" · {queued} queued")
            } else {
                String::new()
            };
            Some(format!(
                "  {} {} {}  {}",
                status_glyph,
                theme::paint_bold(theme::LAVENDER, "›", color),
                theme::paint_hex(theme::TEXT, &shown, color),
                theme::paint_dim(&format!("Enter sends{queued_hint} · Esc interrupts"), color)
            ))
        }
    }

    fn draw_spinner(&mut self) {
        if crate::input::steer_snapshot().is_some() {
            if let Some(line) = self.compose_bottom_line() {
                crate::input::set_bottom_line(Some(line));
                crate::input::draw_bottom_line();
            }
            return;
        }
        if !self.spinner_enabled || self.thinking_active || self.text_active {
            return;
        }
        let color = self.color();
        let frames = ["·", "✢", "✳", "✶", "✻", "✽", "✻", "✶", "✳", "✢"];
        let glyph = frames[self.spinner_frame % frames.len()];
        self.spinner_frame += 1;
        let secs = self.turn_started.elapsed().as_secs_f64();
        let verb = if secs < 2.5 {
            "Cascading thoughts"
        } else if secs < 7.0 {
            "Thinking deeper"
        } else if secs < 14.0 {
            "Weighing approaches"
        } else {
            "Working through it"
        };
        let line = format!(
            "\r\x1b[K{} {}…{}",
            theme::paint_bold(theme::BRAND_BRIGHT, glyph, color),
            theme::paint_bold(theme::BRAND_BRIGHT, verb, color),
            theme::paint_dim(&format!(" (ctrl+c / esc to interrupt · {:.1}s)", secs), color)
        );
        stdout_write(&line);
        self.spinner_visible = true;
    }

    fn start_thinking(&mut self) {
        if self.thinking_active {
            return;
        }
        if self.text_active {
            self.end_text();
        }
        self.clear_spinner();
        self.thinking_active = true;
        self.thinking_started = Some(Instant::now());
        self.thinking_line_buf.clear();
        self.thinking_lines = 0;
        self.spinner_enabled = false;
        let color = self.color();
        stdout_write(&format!(
            "\n  {} {}\n",
            theme::paint_bold(theme::BRAND_BRIGHT, "✻", color),
            theme::paint_bold(theme::BRAND_BRIGHT, "Thinking", color)
        ));
    }

    fn feed_thinking(&mut self, text: &str) {
        if !self.thinking_active {
            self.start_thinking();
        }
        self.thinking_line_buf.push_str(text);
        while let Some(pos) = self.thinking_line_buf.find('\n') {
            let line: String = self.thinking_line_buf.drain(..=pos).collect();
            let line = line.trim_end_matches(['\n', '\r']).to_string();
            self.emit_thinking_line(&line);
        }
        let avail = self.width.saturating_sub(10).max(24);
        if self.thinking_line_buf.chars().count() > avail {
            let buf = std::mem::take(&mut self.thinking_line_buf);
            let (head, tail) = match buf.rfind(' ') {
                Some(cut) => (buf[..cut].to_string(), buf[cut + 1..].to_string()),
                None => (buf, String::new()),
            };
            let wrapped = theme::wrap_plain(&head, avail);
            for line in wrapped {
                self.emit_thinking_line(&line);
            }
            self.thinking_line_buf = tail;
        }
    }

    fn emit_thinking_line(&mut self, raw: &str) {
        let color = self.color();
        let prefix = theme::paint_hex(theme::SUBTLE, "  │ ", color);
        let added = thinking_line_emit(raw, self.width, color, &prefix);
        self.thinking_lines += added;
    }

    fn end_thinking(&mut self) {
        if !self.thinking_active {
            return;
        }
        if !self.thinking_line_buf.trim().is_empty() {
            let rest = std::mem::take(&mut self.thinking_line_buf);
            self.emit_thinking_line(&rest);
        } else {
            self.thinking_line_buf.clear();
        }
        let color = self.color();
        let elapsed = self
            .thinking_started
            .take()
            .map(|s| s.elapsed().as_secs_f64())
            .unwrap_or(0.0);
        let label = if self.thinking_lines == 0 {
            "Thought complete".to_string()
        } else {
            format!("Thought for {:.1}s · {} lines", elapsed, self.thinking_lines)
        };
        stdout_write(&format!(
            "  {} {}\n",
            theme::paint_hex(theme::SUBTLE, "╰─", color),
            theme::paint_dim(&label, color)
        ));
        self.thinking_active = false;
        self.thinking_lines = 0;
    }

    fn start_text(&mut self) {
        self.clear_spinner();
        if self.thinking_active {
            self.end_thinking();
        }
        self.text_active = true;
        self.text_prefix_pending = true;
        self.text_code_lang = None;
        self.text_line_buf.clear();
        self.spinner_enabled = false;
    }

    fn assistant_prefix(&mut self) -> String {
        let color = self.color();
        if self.text_prefix_pending {
            self.text_prefix_pending = false;
            format!("{} ", theme::paint_hex(theme::BRAND_BRIGHT, "⏺", color))
        } else {
            "  ".to_string()
        }
    }

    fn feed_text(&mut self, text: &str) {
        if self.thinking_active {
            self.end_thinking();
        }
        if !self.text_active {
            self.start_text();
        }
        let color = self.color();
        let mut remaining = text;
        while let Some(pos) = remaining.find('\n') {
            let segment = &remaining[..pos];
            self.text_line_buf.push_str(segment);
            let line = std::mem::take(&mut self.text_line_buf);
            self.emit_text_line(line.trim_end_matches('\r'));
            remaining = &remaining[pos + 1..];
        }
        if !remaining.is_empty() {
            self.text_line_buf.push_str(remaining);
        }
        // Stream complete words for long plain paragraphs, keeping the
        // remaining tail buffered so nothing is lost at the wrap point.
        if self.text_code_lang.is_none() {
            let avail = self.width.saturating_sub(6).max(24);
            let trimmed_start = self.text_line_buf.trim_start();
            let marker_line = trimmed_start.starts_with('#')
                || trimmed_start.starts_with("- ")
                || trimmed_start.starts_with("* ")
                || trimmed_start.starts_with("+ ")
                || trimmed_start.starts_with("> ")
                || trimmed_start.starts_with("```")
                || trimmed_start.starts_with('|')
                || split_numbered_item(trimmed_start).is_some();
            if !marker_line {
                loop {
                    if self.text_line_buf.chars().count() <= avail {
                        break;
                    }
                    let mut cut_idx = None;
                    let mut count = 0usize;
                    for (idx, ch) in self.text_line_buf.char_indices() {
                        if count >= avail {
                            break;
                        }
                        if ch == ' ' {
                            cut_idx = Some(idx);
                        }
                        count += 1;
                    }
                    let Some(cut) = cut_idx else {
                        break;
                    };
                    if cut == 0 || self.text_line_buf[cut + 1..].trim().is_empty() {
                        break;
                    }
                    let head: String = self.text_line_buf[..cut].trim_end().to_string();
                    let tail: String = self.text_line_buf[cut + 1..].trim_start().to_string();
                    let prefix = self.assistant_prefix();
                    let rendered = format_inline(&head, color);
                    stdout_write(&format!("{prefix}{rendered}\n"));
                    self.text_line_buf = tail;
                    if self.text_line_buf.is_empty() {
                        break;
                    }
                }
            }
        }
    }

    fn emit_wrapped_part(
        &mut self,
        marker: &str,
        marker_width: usize,
        content: &str,
        mode: u8,
    ) {
        let color = self.color();
        let avail = self.width.saturating_sub(4 + marker_width).max(20);
        let parts = theme::wrap_plain(content, avail);
        for (index, part) in parts.iter().enumerate() {
            let rendered = match mode {
                1 => theme::paint_bold(theme::BRAND_BRIGHT, part, color),
                2 => theme::style_hex(Some(theme::INACTIVE), None, "3", part, color),
                _ => format_inline(part, color),
            };
            if index == 0 {
                let prefix = self.assistant_prefix();
                stdout_write(&format!("{prefix}{marker}{rendered}\n"));
            } else {
                let indent = " ".repeat(2 + marker_width);
                stdout_write(&format!("{indent}{rendered}\n"));
            }
        }
    }

    fn emit_text_line(&mut self, line: &str) {
        let color = self.color();
        if let Some(_lang) = self.text_code_lang.clone() {
            if line.trim_start().starts_with("```") {
                self.text_code_lang = None;
                stdout_write(&format!(
                    "  {}\n",
                    theme::paint_hex(theme::SUBTLE, "╰─", color)
                ));
                return;
            }
            let max = self.width.saturating_sub(8).max(24);
            let shown = one_line(line, max);
            stdout_write(&format!(
                "  {} {}\n",
                theme::paint_hex(theme::SUBTLE, "│", color),
                theme::style_hex(Some("e5e7eb"), None, "", &shown, color)
            ));
            return;
        }
        let trimmed = line.trim();
        if is_table_row(trimmed) {
            self.table_rows.push(trimmed.to_string());
            return;
        }
        if !self.table_rows.is_empty() {
            self.flush_table();
        }
        if trimmed.is_empty() {
            stdout_write("\n");
            return;
        }
        if let Some(rest) = trimmed.strip_prefix("```") {
            let lang = rest.trim().to_string();
            self.text_code_lang = Some(lang.clone());
            let prefix = self.assistant_prefix();
            let label = if lang.is_empty() { "code".to_string() } else { lang };
            let fill = self.width.saturating_sub(10 + label.chars().count());
            stdout_write(&format!(
                "{}{}\n",
                prefix,
                theme::paint_dim(
                    &format!("╭─ {label} {}", "─".repeat(fill)),
                    color
                )
            ));
            return;
        }
        if let Some(rest) = trimmed.strip_prefix('#') {
            let content = rest.trim_start_matches('#').trim_start();
            self.emit_wrapped_part("", 0, content, 1);
            return;
        }
        if let Some(rest) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
            .or_else(|| trimmed.strip_prefix("+ "))
        {
            let marker = theme::paint_hex(theme::AMBER, "• ", color);
            self.emit_wrapped_part(&marker, 2, rest, 0);
            return;
        }
        if let Some((num, rest)) = split_numbered_item(trimmed) {
            let plain_marker = format!("{num}. ");
            let width = plain_marker.chars().count();
            let marker = theme::paint_hex(theme::AMBER, &plain_marker, color);
            self.emit_wrapped_part(&marker, width, rest, 0);
            return;
        }
        if let Some(rest) = trimmed.strip_prefix("> ") {
            let marker = theme::paint_dim("│ ", color);
            self.emit_wrapped_part(&marker, 2, rest, 2);
            return;
        }
        if matches!(trimmed, "---" | "***" | "___") {
            let prefix = self.assistant_prefix();
            stdout_write(&format!(
                "{prefix}{}\n",
                theme::paint_dim(&"─".repeat(self.width.saturating_sub(4).min(60)), color)
            ));
            return;
        }
        self.emit_wrapped_part("", 0, line.trim_end(), 0);
    }

    fn end_text(&mut self) {
        if !self.text_active {
            return;
        }
        let color = self.color();
        if !self.text_line_buf.is_empty() {
            let line = std::mem::take(&mut self.text_line_buf);
            self.emit_text_line(&line);
        }
        self.flush_table();
        if self.text_code_lang.is_some() {
            self.text_code_lang = None;
            stdout_write(&format!(
                "  {}\n",
                theme::paint_hex(theme::SUBTLE, "╰─", color)
            ));
        }
        self.text_active = false;
        self.text_prefix_pending = true;
    }

    fn flush_table(&mut self) {
        if self.table_rows.is_empty() {
            return;
        }
        let color = self.color();
        let raw_lines: Vec<String> = self.table_rows.drain(..).collect();
        let mut rows: Vec<Vec<String>> = Vec::new();
        for line in raw_lines {
            let cells = split_table_cells(&line);
            let is_separator = !cells.is_empty()
                && cells.iter().all(|cell| {
                    !cell.is_empty()
                        && cell.contains('-')
                        && cell.chars().all(|ch| ch == '-' || ch == ':' || ch.is_whitespace())
                });
            if is_separator {
                continue;
            }
            rows.push(cells);
        }
        if rows.is_empty() {
            return;
        }
        let ncols = rows.iter().map(|row| row.len()).max().unwrap_or(1).max(1);
        let mut widths = vec![2usize; ncols];
        for row in &rows {
            for col in 0..ncols {
                let cell = row.get(col).map(String::as_str).unwrap_or("");
                let width = theme::visible_width(&format_inline(cell, true));
                widths[col] = widths[col].max(width.min(40));
            }
        }
        let max_total = self
            .width
            .saturating_sub(8 + 3 * ncols.saturating_sub(1))
            .max(ncols * 4);
        let mut total: usize = widths.iter().sum();
        while total > max_total {
            let mut widest = 0usize;
            let mut widest_index = 0usize;
            for (index, width) in widths.iter().enumerate() {
                if *width > widest {
                    widest = *width;
                    widest_index = index;
                }
            }
            if widest <= 4 {
                break;
            }
            widths[widest_index] -= 1;
            total -= 1;
        }
        let border = |text: &str| theme::paint_hex(theme::SUBTLE, text, color);
        for (row_index, row) in rows.iter().enumerate() {
            let mut cells: Vec<String> = Vec::with_capacity(ncols);
            for col in 0..ncols {
                let cell = row.get(col).map(String::as_str).unwrap_or("");
                let styled = if row_index == 0 {
                    theme::paint_bold(
                        theme::BRAND_BRIGHT,
                        cell.trim_matches(['*', '`']),
                        color,
                    )
                } else {
                    format_inline(cell, color)
                };
                let fitted = theme::truncate_visible(&styled, widths[col]);
                cells.push(theme::pad_visible(&fitted, widths[col]));
            }
            let prefix = if row_index == 0 {
                self.assistant_prefix()
            } else {
                "  ".to_string()
            };
            stdout_write(&format!(
                "{prefix}{}{}{}\n",
                border("│ "),
                cells.join(&border(" │ ")),
                border(" │")
            ));
            if row_index == 0 {
                let separator: Vec<String> = widths.iter().map(|w| "─".repeat(*w)).collect();
                stdout_write(&format!(
                    "  {}{}{}\n",
                    border("├─"),
                    separator.join(&border("─┼─")),
                    border("─┤")
                ));
            }
        }
    }

    fn print_tool_start(&mut self, name: &str, input: &serde_json::Value) {
        let color = self.color();
        let target = permission_target(name, input);
        let bullet = theme::paint_hex(tool_color(name), "⏺", color);
        let name_styled = theme::paint_bold(theme::TEXT, name, color);
        if target.is_empty() {
            stdout_write(&format!("{bullet} {name_styled}\n"));
        } else {
            let limit = self.width.saturating_sub(name.len() + 8).max(24);
            let shown = one_line(&target, limit);
            stdout_write(&format!(
                "{bullet} {name_styled}{}\n",
                theme::paint_dim(&format!("({shown})"), color)
            ));
        }
    }

    fn print_tool_result(&mut self, name: &str, output: &str, is_error: bool) {
        let color = self.color();
        let verbose = self.opts.verbose;
        let out = output.trim_end();
        if out.is_empty() {
            stdout_write(&format!(
                "  {}  {}\n",
                theme::paint_hex(theme::SUBTLE, "⎿", color),
                theme::paint_dim("(no output)", color)
            ));
            return;
        }
        if is_error {
            let lines: Vec<&str> = out.lines().collect();
            let max = if verbose { 12 } else { 4 };
            for (i, line) in lines.iter().take(max).enumerate() {
                let prefix = if i == 0 {
                    format!("  {}  ", theme::paint_hex(theme::ERROR, "⎿", color))
                } else {
                    "     ".to_string()
                };
                let shown = one_line(line, self.width.saturating_sub(8).max(24));
                stdout_write(&format!(
                    "{prefix}{}\n",
                    theme::paint_hex(theme::ERROR, &shown, color)
                ));
            }
            if lines.len() > max {
                stdout_write(&format!(
                    "     {}\n",
                    theme::paint_dim(&format!("… +{} lines", lines.len() - max), color)
                ));
            }
            return;
        }
        match name {
            "TodoWrite" => self.print_todo_result(out),
            "Edit" | "MultiEdit" | "NotebookEdit" => self.print_edit_result(out),
            "Bash" => self.print_bash_result(out),
            "Agent" => self.print_agent_result(out),
            "WebSearch" => self.print_web_search_result(out),
            "WebFetch" => self.print_web_fetch_result(out),
            "Glob" => self.print_paths_result("paths", out),
            "Grep" => self.print_grep_result(out),
            "Skill" => self.print_skill_result(out),
            "TaskCreate" | "TaskGet" | "TaskList" | "TaskUpdate" => self.print_task_result(out),
            "GoalUpdate" => self.print_goal_result(out),
            _ => self.print_generic_result(name, out),
        }
    }

    fn print_web_search_result(&mut self, out: &str) {
        let color = self.color();
        let verbose = self.opts.verbose;
        let mut query = String::new();
        let mut results: Vec<(String, String, String)> = Vec::new();
        for raw in out.lines() {
            let line = raw.trim();
            if line.is_empty() {
                continue;
            }
            if let Some(q) = line.strip_prefix("Search results for: ") {
                query = q.trim().to_string();
                continue;
            }
            if let Some((_num, rest)) = split_numbered_item(line) {
                results.push((rest.to_string(), String::new(), String::new()));
                continue;
            }
            if let Some(last) = results.last_mut() {
                if last.1.is_empty() && (line.starts_with("http://") || line.starts_with("https://")) {
                    last.1 = line.to_string();
                } else if last.2.is_empty() {
                    last.2 = line.to_string();
                } else {
                    last.2.push(' ');
                    last.2.push_str(line);
                }
            }
        }
        if results.is_empty() {
            self.print_generic_result("WebSearch", out);
            return;
        }
        let q_limit = self.width.saturating_sub(32).max(20);
        let header = if query.is_empty() {
            format!("{} results", results.len())
        } else {
            format!("{} results · \"{}\"", results.len(), one_line(&query, q_limit))
        };
        stdout_write(&format!(
            "  {}  {}\n",
            theme::paint_hex(theme::SUBTLE, "⎿", color),
            theme::paint_hex(theme::BRAND_BRIGHT, &header, color)
        ));
        let max = if verbose { 8 } else { 4 };
        let title_limit = self.width.saturating_sub(12).max(24);
        let url_limit = self.width.saturating_sub(14).max(24);
        let snippet_width = self.width.saturating_sub(13).max(24);
        for (index, (title, url, snippet)) in results.iter().take(max).enumerate() {
            stdout_write(&format!(
                "     {} {}\n",
                theme::paint_hex(theme::AMBER, &format!("{:>2}.", index + 1), color),
                theme::paint_hex(theme::TEXT, &one_line(title, title_limit), color)
            ));
            if !url.is_empty() {
                stdout_write(&format!(
                    "        {}\n",
                    theme::paint_dim(&one_line(url, url_limit), color)
                ));
            }
            if !snippet.is_empty() {
                for part in theme::wrap_plain(snippet, snippet_width).into_iter().take(2) {
                    stdout_write(&format!(
                        "        {}\n",
                        theme::paint_dim(&part, color)
                    ));
                }
            }
        }
        if results.len() > max {
            stdout_write(&format!(
                "     {}\n",
                theme::paint_dim(
                    &format!("… +{} more results (use --verbose for more)", results.len() - max),
                    color
                )
            ));
        }
    }

    fn print_web_fetch_result(&mut self, out: &str) {
        let color = self.color();
        let verbose = self.opts.verbose;
        let mut url = String::new();
        let mut content_type = String::new();
        let mut title: Option<String> = None;
        let mut prompt = String::new();
        let mut in_body = false;
        let mut body_lines: Vec<String> = Vec::new();
        let mut body_chars = 0usize;
        for raw in out.lines() {
            let line = raw.trim_end();
            if !in_body {
                if line.trim().is_empty() {
                    in_body = true;
                    continue;
                }
                if let Some(rest) = line.strip_prefix("URL: ") {
                    url = rest.trim().to_string();
                    continue;
                }
                if let Some(rest) = line.strip_prefix("Content-Type: ") {
                    content_type = rest.trim().to_string();
                    continue;
                }
                if let Some(rest) = line.strip_prefix("Title: ") {
                    let t = rest.trim();
                    if !t.is_empty() {
                        title = Some(t.to_string());
                    }
                    continue;
                }
                if let Some(rest) = line.strip_prefix("Prompt: ") {
                    prompt = rest.trim().to_string();
                    continue;
                }
                in_body = true;
            }
            if in_body {
                body_chars += raw.chars().count() + 1;
                let trimmed = line.trim();
                if !trimmed.is_empty() {
                    body_lines.push(trimmed.to_string());
                }
            }
        }
        let short_url = url
            .trim_start_matches("https://")
            .trim_start_matches("http://")
            .trim_end_matches('/');
        let url_limit = self.width.saturating_sub(34).max(20);
        let mime = content_type
            .split(';')
            .next()
            .unwrap_or("")
            .trim();
        let meta = match (mime.is_empty(), body_chars) {
            (true, 0) => String::new(),
            (true, n) => format!("{} chars", theme::format_number(n)),
            (false, 0) => mime.to_string(),
            (false, n) => format!("{mime} · {} chars", theme::format_number(n)),
        };
        let header = if short_url.is_empty() {
            "Fetched page".to_string()
        } else if meta.is_empty() {
            format!("Fetched {}", one_line(short_url, url_limit))
        } else {
            format!("Fetched {} · {meta}", one_line(short_url, url_limit))
        };
        stdout_write(&format!(
            "  {}  {}\n",
            theme::paint_hex(theme::SUBTLE, "⎿", color),
            theme::paint_hex(theme::BRAND_BRIGHT, &header, color)
        ));
        if let Some(t) = &title {
            let title_limit = self.width.saturating_sub(8).max(24);
            stdout_write(&format!(
                "     {}\n",
                theme::paint_bold(theme::TEXT, &one_line(t, title_limit), color)
            ));
        }
        if verbose && !prompt.is_empty() {
            let prompt_limit = self.width.saturating_sub(16).max(20);
            stdout_write(&format!(
                "     {} {}\n",
                theme::paint_dim("prompt:", color),
                theme::paint_dim(&one_line(&prompt, prompt_limit), color)
            ));
        }
        let title_prefix = title
            .as_ref()
            .map(|t| t.chars().take(24).collect::<String>().to_lowercase());
        let filtered: Vec<&String> = body_lines
            .iter()
            .filter(|line| {
                let lower = line.to_lowercase();
                match &title_prefix {
                    Some(prefix) if prefix.len() > 8 => !lower.starts_with(prefix),
                    _ => true,
                }
            })
            .collect();
        if filtered.is_empty() {
            stdout_write(&format!(
                "     {}\n",
                theme::paint_dim("(no readable text)", color)
            ));
            return;
        }
        let max = if verbose { 12 } else { 3 };
        let line_limit = self.width.saturating_sub(8).max(24);
        for line in filtered.iter().take(max) {
            stdout_write(&format!(
                "     {}\n",
                theme::paint_dim(&one_line(line, line_limit), color)
            ));
        }
        if filtered.len() > max {
            stdout_write(&format!(
                "     {}\n",
                theme::paint_dim(
                    &format!("… +{} lines (use --verbose for more)", filtered.len() - max),
                    color
                )
            ));
        }
    }

    fn print_paths_result(&mut self, noun: &str, out: &str) {
        let color = self.color();
        let verbose = self.opts.verbose;
        let lines: Vec<&str> = out.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
        if lines.is_empty() {
            return;
        }
        if lines.len() == 1 && lines[0].to_ascii_lowercase().starts_with("no ") {
            stdout_write(&format!(
                "  {}  {}\n",
                theme::paint_hex(theme::SUBTLE, "⎿", color),
                theme::paint_dim(lines[0], color)
            ));
            return;
        }
        stdout_write(&format!(
            "  {}  {}\n",
            theme::paint_hex(theme::SUBTLE, "⎿", color),
            theme::paint_hex(theme::BRAND_BRIGHT, &format!("{} {noun}", lines.len()), color)
        ));
        let max = if verbose { 16 } else { 6 };
        let limit = self.width.saturating_sub(8).max(24);
        for line in lines.iter().take(max) {
            stdout_write(&format!(
                "     {}\n",
                theme::paint_hex(theme::BRAND_BRIGHT, &one_line(line, limit), color)
            ));
        }
        if lines.len() > max {
            stdout_write(&format!(
                "     {}\n",
                theme::paint_dim(
                    &format!("… +{} more (use --verbose for more)", lines.len() - max),
                    color
                )
            ));
        }
    }

    fn print_grep_result(&mut self, out: &str) {
        let color = self.color();
        let verbose = self.opts.verbose;
        let lines: Vec<&str> = out.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
        if lines.is_empty() {
            return;
        }
        if lines.len() == 1 && lines[0].to_ascii_lowercase().starts_with("no ") {
            stdout_write(&format!(
                "  {}  {}\n",
                theme::paint_hex(theme::SUBTLE, "⎿", color),
                theme::paint_dim(lines[0], color)
            ));
            return;
        }
        stdout_write(&format!(
            "  {}  {}\n",
            theme::paint_hex(theme::SUBTLE, "⎿", color),
            theme::paint_hex(theme::BRAND_BRIGHT, &format!("{} matches", lines.len()), color)
        ));
        let max = if verbose { 16 } else { 6 };
        let limit = self.width.saturating_sub(10).max(24);
        for line in lines.iter().take(max) {
            let mut parts = line.splitn(3, ':');
            let first = parts.next().unwrap_or("");
            let second = parts.next().unwrap_or("");
            if second.parse::<usize>().is_ok() {
                let path = one_line(first, limit / 2);
                if let Some(rest) = parts.next() {
                    let shown = one_line(rest, limit.saturating_sub(path.chars().count() + second.len() + 4));
                    stdout_write(&format!(
                        "     {}{}{} {}\n",
                        theme::paint_hex(theme::BRAND_BRIGHT, &path, color),
                        theme::paint_hex(theme::MUTED, ":", color),
                        theme::paint_hex(theme::AMBER, second, color),
                        theme::paint_dim(&shown, color)
                    ));
                } else {
                    stdout_write(&format!(
                        "     {}{}{}\n",
                        theme::paint_hex(theme::BRAND_BRIGHT, &path, color),
                        theme::paint_hex(theme::MUTED, ":", color),
                        theme::paint_hex(theme::AMBER, second, color)
                    ));
                }
            } else {
                stdout_write(&format!(
                    "     {}\n",
                    theme::paint_hex(theme::BRAND_BRIGHT, &one_line(line, limit), color)
                ));
            }
        }
        if lines.len() > max {
            stdout_write(&format!(
                "     {}\n",
                theme::paint_dim(
                    &format!("… +{} more (use --verbose for more)", lines.len() - max),
                    color
                )
            ));
        }
    }

    fn print_task_result(&mut self, out: &str) {
        let color = self.color();
        let lines: Vec<&str> = out
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect();
        if lines.is_empty() {
            return;
        }
        let bullet = theme::paint_hex(theme::SUBTLE, "⎿", color);
        // TaskList: every line starts with "- <id> [status] <subject>".
        if lines.iter().all(|line| line.starts_with("- ")) {
            let noun = if lines.len() == 1 { "task" } else { "tasks" };
            stdout_write(&format!(
                "  {bullet}  {}\n",
                theme::paint_hex(theme::BRAND_BRIGHT, &format!("{} {noun}", lines.len()), color)
            ));
            let max = if self.opts.verbose { 20 } else { 8 };
            let limit = self.width.saturating_sub(10).max(24);
            for line in lines.iter().take(max) {
                let rest = line.strip_prefix("- ").unwrap_or(line);
                let (id, status, subject) = split_task_line(rest);
                let (mark, col) = match status {
                    "completed" => ("☒", theme::SUCCESS),
                    "in_progress" | "running" => ("◐", theme::AMBER),
                    "stopped" | "failed" => ("✗", theme::ERROR),
                    _ => ("☐", theme::MUTED),
                };
                stdout_write(&format!(
                    "     {} {} {}\n",
                    theme::paint_hex(col, mark, color),
                    theme::paint_hex(theme::AMBER, id, color),
                    theme::paint_hex(theme::TEXT, &one_line(subject, limit), color)
                ));
            }
            if lines.len() > max {
                stdout_write(&format!(
                    "     {}\n",
                    theme::paint_dim(
                        &format!("… +{} more tasks (use --verbose for more)", lines.len() - max),
                        color
                    )
                ));
            }
            return;
        }
        // Created/Updated lines include a JSON body after the first line.
        if let Some(rest) = lines[0].strip_prefix("Created task ") {
            let (id, subject) = rest.split_once(": ").unwrap_or((rest, ""));
            stdout_write(&format!(
                "  {bullet}  {} {} · {}\n",
                theme::paint_hex(theme::AMBER, id, color),
                theme::paint_dim("created", color),
                theme::paint_hex(theme::TEXT, &one_line(subject, self.width.saturating_sub(18).max(24)), color)
            ));
            return;
        }
        if let Some(rest) = lines[0].strip_prefix("Updated task ") {
            let id = rest.trim_end_matches('.');
            stdout_write(&format!(
                "  {bullet}  {} {} updated\n",
                theme::paint_dim("task", color),
                theme::paint_hex(theme::AMBER, id, color)
            ));
            return;
        }
        // TaskGet returns the task as pretty JSON.
        if lines[0].starts_with('{') {
            if let Ok(value) = serde_json::from_str::<serde_json::Value>(out) {
                let id = value.get("id").and_then(|v| v.as_str()).unwrap_or("?");
                let status = value.get("status").and_then(|v| v.as_str()).unwrap_or("pending");
                let subject = value.get("subject").and_then(|v| v.as_str()).unwrap_or("");
                let description = value.get("description").and_then(|v| v.as_str()).unwrap_or("");
                stdout_write(&format!(
                    "  {bullet}  {} {} {}\n",
                    theme::paint_hex(theme::AMBER, id, color),
                    theme::paint_dim(&format!("[{status}]"), color),
                    theme::paint_hex(theme::TEXT, &one_line(subject, self.width.saturating_sub(20).max(24)), color)
                ));
                if !description.is_empty() {
                    let width = self.width.saturating_sub(8).max(24);
                    for part in theme::wrap_plain(description, width).into_iter().take(4) {
                        stdout_write(&format!("     {}\n", theme::paint_dim(&part, color)));
                    }
                }
                return;
            }
        }
        self.print_generic_result("Task", out);
    }

    fn print_goal_result(&mut self, out: &str) {
        let color = self.color();
        let verbose = self.opts.verbose;
        let lines: Vec<&str> = out
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .collect();
        if lines.is_empty() {
            return;
        }
        let max = if verbose { 30 } else { 12 };
        let limit = self.width.saturating_sub(8).max(24);
        for (index, line) in lines.iter().take(max).enumerate() {
            let prefix = if index == 0 {
                format!("  {}  ", theme::paint_hex(theme::SUBTLE, "⎿", color))
            } else {
                "     ".to_string()
            };
            if let Some(rest) = line.strip_prefix("Mission: ") {
                stdout_write(&format!(
                    "{prefix}{} {}\n",
                    theme::paint_dim("mission", color),
                    theme::paint_bold(theme::BRAND_BRIGHT, &one_line(rest, limit), color)
                ));
                continue;
            }
            if let Some(rest) = line.strip_prefix("Status: ") {
                let col = if rest.starts_with("done") {
                    theme::SUCCESS
                } else if rest.starts_with("blocked") {
                    theme::ERROR
                } else {
                    theme::AMBER
                };
                stdout_write(&format!(
                    "{prefix}{} {}\n",
                    theme::paint_dim("status", color),
                    theme::paint_hex(col, &one_line(rest, limit), color)
                ));
                continue;
            }
            if line.ends_with(':') && !line.starts_with('[') && !line.starts_with('-') {
                stdout_write(&format!(
                    "{prefix}{}\n",
                    theme::paint_hex(theme::LAVENDER, line, color)
                ));
                continue;
            }
            if let Some(rest) = line.strip_prefix("[done]") {
                stdout_write(&format!(
                    "{prefix}{} {}\n",
                    theme::paint_hex(theme::SUCCESS, "✓", color),
                    theme::paint_dim(&one_line(rest.trim(), limit), color)
                ));
                continue;
            }
            if let Some(rest) = line.strip_prefix("[in_progress]") {
                stdout_write(&format!(
                    "{prefix}{} {}\n",
                    theme::paint_hex(theme::AMBER, "◐", color),
                    theme::paint_hex(theme::TEXT, &one_line(rest.trim(), limit), color)
                ));
                continue;
            }
            if let Some(rest) = line.strip_prefix("[blocked]") {
                stdout_write(&format!(
                    "{prefix}{} {}\n",
                    theme::paint_hex(theme::ERROR, "✗", color),
                    theme::paint_hex(theme::ERROR, &one_line(rest.trim(), limit), color)
                ));
                continue;
            }
            if let Some(rest) = line.strip_prefix("[pending]") {
                stdout_write(&format!(
                    "{prefix}{} {}\n",
                    theme::paint_hex(theme::MUTED, "☐", color),
                    theme::paint_dim(&one_line(rest.trim(), limit), color)
                ));
                continue;
            }
            stdout_write(&format!(
                "{prefix}{}\n",
                theme::paint_dim(&one_line(line, limit), color)
            ));
        }
        if lines.len() > max {
            stdout_write(&format!(
                "     {}\n",
                theme::paint_dim(
                    &format!("… +{} lines (use --verbose for more)", lines.len() - max),
                    color
                )
            ));
        }
    }

    fn print_skill_result(&mut self, out: &str) {
        let color = self.color();
        let first = out.lines().next().unwrap_or("");
        let name = first
            .strip_prefix("<skill_content name=\"")
            .and_then(|rest| rest.split('"').next());
        let Some(name) = name else {
            self.print_generic_result("Skill", out);
            return;
        };
        stdout_write(&format!(
            "  {}  {} {}\n",
            theme::paint_hex(theme::SUBTLE, "⎿", color),
            theme::paint_hex(theme::LAVENDER, &format!("Skill \"{name}\""), color),
            theme::paint_dim("loaded · instructions added to context", color)
        ));
    }

    fn print_generic_result(&mut self, name: &str, out: &str) {
        let color = self.color();
        let verbose = self.opts.verbose;
        let lines: Vec<&str> = out.lines().filter(|l| !l.trim().is_empty()).collect();
        if lines.is_empty() {
            return;
        }
        let max = if verbose { 14 } else { 4 };
        for (i, line) in lines.iter().take(max).enumerate() {
            let prefix = if i == 0 {
                format!("  {}  ", theme::paint_hex(theme::SUBTLE, "⎿", color))
            } else {
                "     ".to_string()
            };
            if name == "Read" {
                if let Some((num, rest)) = line.split_once('\t') {
                    let max_len = self.width.saturating_sub(14).max(20);
                    stdout_write(&format!(
                        "{prefix}{} {}\n",
                        theme::paint_hex(theme::SUBTLE, &format!("{:>4}", num), color),
                        theme::paint_dim(&one_line(rest, max_len), color)
                    ));
                    continue;
                }
            }
            let max_len = self.width.saturating_sub(8).max(24);
            stdout_write(&format!(
                "{prefix}{}\n",
                theme::paint_dim(&one_line(line, max_len), color)
            ));
        }
        if lines.len() > max {
            stdout_write(&format!(
                "     {}\n",
                theme::paint_dim(
                    &format!("… +{} lines (use --verbose for more)", lines.len() - max),
                    color
                )
            ));
        }
    }

    fn print_todo_result(&mut self, out: &str) {
        let color = self.color();
        let mut lines = out.lines();
        let header = lines.next().unwrap_or("Updated todos");
        stdout_write(&format!(
            "  {}  {}\n",
            theme::paint_hex(theme::SUBTLE, "⎿", color),
            theme::paint_hex(theme::BRAND_BRIGHT, header, color)
        ));
        for line in lines {
            let trimmed = line.trim();
            let (mark, rest) = if let Some(rest) = trimmed.strip_prefix("[x] ") {
                (theme::paint_hex(theme::SUCCESS, "☒", color), rest)
            } else if let Some(rest) = trimmed.strip_prefix("[~] ") {
                (theme::paint_hex(theme::AMBER, "◐", color), rest)
            } else if let Some(rest) = trimmed.strip_prefix("[ ] ") {
                (theme::paint_hex(theme::MUTED, "☐", color), rest)
            } else {
                continue;
            };
            stdout_write(&format!(
                "     {mark} {}\n",
                theme::paint_hex(theme::TEXT, rest, color)
            ));
        }
    }

    fn print_edit_result(&mut self, out: &str) {
        let color = self.color();
        let verbose = self.opts.verbose;
        let mut lines = out.lines();
        let summary = lines.next().unwrap_or("Updated file.");
        stdout_write(&format!(
            "  {}  {}\n",
            theme::paint_hex(theme::SUBTLE, "⎿", color),
            theme::paint_hex(theme::BRAND_BRIGHT, summary, color)
        ));
        let max = if verbose { 40 } else { 14 };
        let mut shown = 0usize;
        let mut skipped = 0usize;
        for line in lines {
            if line.starts_with("--- ") || line.starts_with("+++ ") {
                continue;
            }
            if shown >= max {
                skipped += 1;
                continue;
            }
            let max_len = self.width.saturating_sub(9).max(20);
            if let Some(rest) = line.strip_prefix('+') {
                let text = one_line(&format!("+ {rest}"), max_len);
                stdout_write(&format!(
                    "     {}\n",
                    theme::style_hex(Some("bbf7d0"), Some(theme::DIFF_ADD_BG), "", &text, color)
                ));
                shown += 1;
            } else if let Some(rest) = line.strip_prefix('-') {
                let text = one_line(&format!("- {rest}"), max_len);
                stdout_write(&format!(
                    "     {}\n",
                    theme::style_hex(Some("fecdd3"), Some(theme::DIFF_DEL_BG), "", &text, color)
                ));
                shown += 1;
            } else if line.starts_with("@@") {
                let text = one_line(line, max_len);
                stdout_write(&format!(
                    "     {}\n",
                    theme::paint_dim(&text, color)
                ));
                shown += 1;
            } else {
                let text = one_line(line, max_len);
                stdout_write(&format!(
                    "     {}\n",
                    theme::paint_dim(&text, color)
                ));
                shown += 1;
            }
        }
        if skipped > 0 {
            stdout_write(&format!(
                "     {}\n",
                theme::paint_dim(&format!("… +{skipped} diff lines (use --verbose for more)"), color)
            ));
        }
    }

    fn print_bash_result(&mut self, out: &str) {
        let color = self.color();
        let verbose = self.opts.verbose;
        let mut lines: Vec<&str> = Vec::new();
        let mut stderr_mode = false;
        let mut exit_line: Option<String> = None;
        for line in out.lines() {
            match line.trim() {
                "stdout:" => {
                    stderr_mode = false;
                    continue;
                }
                "stderr:" => {
                    stderr_mode = true;
                    continue;
                }
                _ => {}
            }
            if line.starts_with("Exit code:") {
                exit_line = Some(line.trim().to_string());
                continue;
            }
            lines.push(line);
        }
        let max = if verbose { 24 } else { 8 };
        let mut printed = 0usize;
        for line in &lines {
            if printed >= max {
                break;
            }
            if line.trim().is_empty() && printed == 0 {
                continue;
            }
            let prefix = if printed == 0 {
                format!("  {}  ", theme::paint_hex(theme::SUBTLE, "⎿", color))
            } else {
                "     ".to_string()
            };
            let shown = one_line(line, self.width.saturating_sub(8).max(24));
            let styled = if stderr_mode {
                theme::paint_hex(theme::ERROR, &shown, color)
            } else {
                theme::paint_dim(&shown, color)
            };
            stdout_write(&format!("{prefix}{styled}\n"));
            printed += 1;
        }
        if lines.len() > max {
            stdout_write(&format!(
                "     {}\n",
                theme::paint_dim(&format!("… +{} lines", lines.len() - max), color)
            ));
        }
        if let Some(exit) = exit_line {
            let is_ok = exit.ends_with(" 0");
            let col = if is_ok { theme::MUTED } else { theme::ERROR };
            stdout_write(&format!("     {}\n", theme::paint_hex(col, &exit, color)));
        }
    }

    fn print_agent_result(&mut self, _out: &str) {
        let color = self.color();
        stdout_write(&format!(
            "  {}  {}\n",
            theme::paint_hex(theme::SUBTLE, "⎿", color),
            theme::paint_dim("report saved · inspect with /subagents", color)
        ));
    }

    fn ensure_sub_tag(&mut self, id: &str, agent_type: &str) -> String {
        self.sub_tags
            .entry(id.to_string())
            .or_insert_with(|| format!("{}·{}", agent_type, short_id(id)))
            .clone()
    }

    fn print_subagent_start(&mut self, id: &str, agent_type: &str, description: &str, model: &str) {
        let color = self.color();
        let tag = self.ensure_sub_tag(id, agent_type);
        let short = short_id(id);
        let desc = one_line(description, self.width.saturating_sub(36).max(20));
        stdout_write(&format!(
            "\n  {} {} {} {} {}\n",
            theme::paint_hex(theme::SUBTLE, "╭─", color),
            theme::paint_hex(theme::LAVENDER, "◆", color),
            theme::paint_bold(theme::LAVENDER, agent_type, color),
            theme::paint_hex(theme::TEXT, &desc, color),
            theme::paint_dim(&format!("· {tag} · {short} · model {model}"), color)
        ));
        self.spinner_enabled = false;
    }

    fn flush_subagent_thinking(&mut self, id: &str) {
        let Some(entry) = self.sub_thinking.remove(id) else {
            return;
        };
        if !entry.line_buf.trim().is_empty() {
            let color = self.color();
            let tag = self
                .sub_tags
                .get(id)
                .cloned()
                .unwrap_or_else(|| short_id(id));
            let prefix = format!(
                "  {} {} {} ",
                theme::paint_hex(theme::SUBTLE, "│", color),
                theme::paint_hex(theme::LAVENDER, &format!("[{tag}]"), color),
                theme::paint_hex(theme::SUBTLE, "│", color)
            );
            thinking_line_emit(&entry.line_buf, self.width, color, &prefix);
        }
    }

    fn feed_subagent_thinking(&mut self, id: &str, _agent_type: &str, tag: &str, text: &str) {
        let color = self.color();
        let first = {
            let entry = self.sub_thinking.entry(id.to_string()).or_insert_with(|| SubThink {
                active: false,
                line_buf: String::new(),
                lines: 0,
                started: Instant::now(),
            });
            if !entry.active {
                entry.active = true;
                entry.started = Instant::now();
                entry.lines = 0;
                true
            } else {
                false
            }
        };
        let tag_styled = theme::paint_hex(theme::LAVENDER, &format!("[{tag}]"), color);
        if first {
            stdout_write(&format!(
                "  {} {} {} {}\n",
                theme::paint_hex(theme::SUBTLE, "│", color),
                tag_styled,
                theme::paint_hex(theme::BRAND, "✻", color),
                theme::paint_bold(theme::BRAND_BRIGHT, "Thinking", color)
            ));
        }
        let prefix = format!(
            "  {} {} {} ",
            theme::paint_hex(theme::SUBTLE, "│", color),
            tag_styled,
            theme::paint_hex(theme::SUBTLE, "│", color)
        );
        let mut complete_lines = Vec::new();
        {
            let entry = self.sub_thinking.get_mut(id).unwrap();
            entry.line_buf.push_str(text);
            while let Some(pos) = entry.line_buf.find('\n') {
                let line: String = entry.line_buf.drain(..=pos).collect();
                complete_lines.push(line.trim_end_matches(['\n', '\r']).to_string());
            }
            let avail = self.width.saturating_sub(30).max(20);
            if entry.line_buf.chars().count() > avail {
                let buf = std::mem::take(&mut entry.line_buf);
                let (head, tail) = match buf.rfind(' ') {
                    Some(cut) => (buf[..cut].to_string(), buf[cut + 1..].to_string()),
                    None => (buf, String::new()),
                };
                for line in theme::wrap_plain(&head, avail) {
                    complete_lines.push(line);
                }
                entry.line_buf = tail;
            }
        }
        let added: usize = complete_lines
            .iter()
            .map(|line| thinking_line_emit(line, self.width, color, &prefix))
            .sum();
        if added > 0 {
            if let Some(entry) = self.sub_thinking.get_mut(id) {
                entry.lines += added;
            }
        }
    }

    fn print_subagent_activity(
        &mut self,
        id: &str,
        agent_type: &str,
        kind: &str,
        name: Option<String>,
        text: &str,
        is_error: bool,
    ) {
        let tag = self.ensure_sub_tag(id, agent_type);
        let color = self.color();
        if kind == "thinking" {
            self.feed_subagent_thinking(id, agent_type, &tag, text);
            return;
        }
        self.flush_subagent_thinking(id);
        let rail = theme::paint_hex(theme::SUBTLE, "  │ ", color);
        let tag_styled = theme::paint_hex(theme::LAVENDER, &format!("[{tag}]"), color);
        match kind {
            "tool_start" => {
                let name = name.unwrap_or_else(|| "Tool".to_string());
                let target = one_line(text, self.width.saturating_sub(28).max(20));
                let name_styled = theme::paint_bold(theme::TEXT, &name, color);
                if target.is_empty() {
                    stdout_write(&format!(
                        "{rail}{tag_styled} {} {name_styled}\n",
                        theme::paint_hex(tool_color(&name), "⏺", color)
                    ));
                } else {
                    stdout_write(&format!(
                        "{rail}{tag_styled} {} {name_styled}{}\n",
                        theme::paint_hex(tool_color(&name), "⏺", color),
                        theme::paint_dim(&format!("({target})"), color)
                    ));
                }
            }
            "tool_result" => {
                let preview = one_line(text.trim(), self.width.saturating_sub(32).max(20));
                let prefix = if is_error {
                    theme::paint_hex(theme::ERROR, "⎿", color)
                } else {
                    theme::paint_hex(theme::SUBTLE, "⎿", color)
                };
                let shown = if is_error {
                    theme::paint_hex(theme::ERROR, &preview, color)
                } else {
                    theme::paint_dim(&preview, color)
                };
                stdout_write(&format!("{rail}{tag_styled}   {prefix} {shown}\n"));
            }
            "notice" => {
                let shown = one_line(text, self.width.saturating_sub(28).max(20));
                stdout_write(&format!(
                    "{rail}{tag_styled} {} {}\n",
                    theme::paint_hex(theme::SUBTLE, "·", color),
                    theme::paint_dim(&shown, color)
                ));
            }
            _ => {}
        }
    }

    fn print_subagent_end(
        &mut self,
        id: &str,
        agent_type: &str,
        _description: &str,
        status: &str,
        summary: &str,
        duration_ms: u64,
        turns: usize,
        tool_calls: usize,
    ) {
        self.flush_subagent_thinking(id);
        self.sub_tags.remove(id);
        let color = self.color();
        let ok = status == "done";
        let icon = if ok { "✓" } else { "✗" };
        let icon_col = if ok { theme::SUCCESS } else { theme::ERROR };
        let secs = duration_ms as f64 / 1000.0;
        let short = short_id(id);
        stdout_write(&format!(
            "  {} {} {} {}\n",
            theme::paint_hex(theme::SUBTLE, "╰─", color),
            theme::paint_hex(icon_col, icon, color),
            theme::paint_bold(theme::LAVENDER, agent_type, color),
            theme::paint_dim(
                &format!(
                    "{status} · {turns} turns · {tool_calls} tools · {secs:.1}s · inspect: /subagents {short}"
                ),
                color
            )
        ));
        if let Some(first) = summary.lines().find(|l| !l.trim().is_empty()) {
            let limit = self.width.saturating_sub(12).max(24);
            stdout_write(&format!(
                "     {} {}\n",
                theme::paint_hex(theme::SUBTLE, "⎿", color),
                theme::paint_dim(&one_line(first.trim(), limit), color)
            ));
        }
        self.spinner_enabled = true;
    }

    fn print_result(&mut self, result: &TurnResult) {
        self.end_thinking();
        self.end_text();
        self.clear_spinner();
        let color = self.color();
        if result.is_error {
            let msg = one_line(&result.result, self.width.saturating_sub(20).max(24));
            stdout_write(&format!(
                "  {} {}\n",
                theme::paint_bold(theme::ERROR, "✗ Error", color),
                theme::paint_hex(
                    theme::ERROR,
                    &format!("({}) {msg}", result.subtype),
                    color
                )
            ));
        }
        let secs = result.duration_ms as f64 / 1000.0;
        let short: String = result.session_id.chars().take(8).collect();
        let turns = format!(
            "{} turn{}",
            result.num_turns,
            if result.num_turns == 1 { "" } else { "s" }
        );
        stdout_write(&format!(
            "\n  {} {}  {}  {}\n",
            theme::paint_hex(theme::SUBTLE, "─", color),
            theme::paint_dim(&turns, color),
            theme::paint_dim(&format!("{secs:.1}s"), color),
            theme::paint_dim(
                &format!(
                    "{} in / {} out tokens · session {short}",
                    result.usage.input_tokens, result.usage.output_tokens
                ),
                color
            )
        ));
        self.spinner_enabled = false;
    }

    fn handle_event(&mut self, event: AgentEvent) -> bool {
        match event {
            AgentEvent::Init { .. } => {}
            AgentEvent::PromptActive(active) => {
                if active {
                    self.clear_spinner();
                    crate::input::clear_bottom_line();
                    self.spinner_enabled = false;
                } else {
                    self.spinner_enabled = true;
                }
            }
            AgentEvent::TextDelta(text) => {
                self.feed_text(&text);
            }
            AgentEvent::ThinkingDelta(text) => {
                if self.text_active {
                    self.end_text();
                }
                if !self.thinking_active {
                    self.start_thinking();
                }
                self.feed_thinking(&text);
            }
            AgentEvent::AssistantMessage(message) => {
                if self.thinking_active {
                    self.end_thinking();
                }
                if self.text_active {
                    self.end_text();
                } else {
                    let text = message.text();
                    if !text.trim().is_empty() {
                        self.feed_text(&text);
                        self.end_text();
                    }
                }
                self.spinner_enabled = true;
            }
            AgentEvent::UserMessage(_) => {
                if self.thinking_active {
                    self.end_thinking();
                }
                if self.text_active {
                    self.end_text();
                }
            }
            AgentEvent::ToolStart { id, name, input } => {
                self.end_thinking();
                self.end_text();
                self.clear_spinner();
                self.spinner_enabled = false;
                self.active_tools.insert(id, name.clone());
                self.print_tool_start(&name, &input);
            }
            AgentEvent::ToolResult {
                tool_use_id,
                name,
                output,
                is_error,
            } => {
                self.clear_spinner();
                self.end_thinking();
                self.end_text();
                self.active_tools.remove(&tool_use_id);
                self.print_tool_result(&name, &output, is_error);
                self.spinner_enabled = true;
            }
            AgentEvent::Notice(message) => {
                if message.starts_with("Steering applied") {
                    if self.thinking_active {
                        self.end_thinking();
                    }
                    if self.text_active {
                        self.end_text();
                    }
                }
                self.clear_spinner();
                let color = self.color();
                let is_warn = message.to_ascii_lowercase().contains("warning")
                    || message.to_ascii_lowercase().contains("error");
                let shown = one_line(&message, self.width.saturating_sub(6).max(24));
                let styled = if message.starts_with("Steer ▸") {
                    let text = message.trim_start_matches("Steer ▸").trim();
                    format!(
                        "{} {}",
                        theme::paint_hex(theme::LAVENDER, "↳ steering:", color),
                        theme::paint_hex(theme::TEXT, &one_line(text, self.width.saturating_sub(20).max(24)), color)
                    )
                } else if is_warn {
                    theme::paint_hex(theme::WARNING, &format!("· {shown}"), color)
                } else {
                    theme::paint_dim(&format!("· {shown}"), color)
                };
                stdout_write(&format!("  {styled}\n"));
                self.spinner_enabled = true;
            }
            AgentEvent::SubagentStart {
                id,
                agent_type,
                description,
                model,
                parent_id: _,
            } => {
                self.print_subagent_start(&id, &agent_type, &description, &model);
            }
            AgentEvent::SubagentActivity {
                id,
                agent_type,
                kind,
                name,
                text,
                is_error,
            } => {
                self.print_subagent_activity(&id, &agent_type, &kind, name, &text, is_error);
            }
            AgentEvent::SubagentEnd {
                id,
                agent_type,
                description,
                status,
                summary,
                duration_ms,
                turns,
                tool_calls,
            } => {
                self.print_subagent_end(
                    &id,
                    &agent_type,
                    &description,
                    &status,
                    &summary,
                    duration_ms,
                    turns,
                    tool_calls,
                );
            }
            AgentEvent::Result(result) => {
                crate::input::set_bottom_line(None);
                crate::input::clear_bottom_line();
                self.print_result(&result);
                return true;
            }
        }
        false
    }

    fn finish(&mut self) {
        self.clear_spinner();
        self.end_thinking();
        self.end_text();
        let ids: Vec<String> = self.sub_thinking.keys().cloned().collect();
        for id in ids {
            self.flush_subagent_thinking(&id);
        }
        crate::input::clear_bottom_line();
    }
}

fn short_id(id: &str) -> String {
    let tail = id
        .rsplit(['-', '_'])
        .find(|part| !part.is_empty())
        .unwrap_or(id);
    tail.chars().take(6).collect()
}

fn tool_color(name: &str) -> &'static str {
    match name {
        "Bash" | "BashOutput" | "TaskStop" => theme::AMBER,
        "Write" | "Edit" | "MultiEdit" | "NotebookEdit" => theme::AMBER,
        "Read" | "Glob" | "Grep" => theme::BRAND_BRIGHT,
        "Agent" | "Skill" => theme::LAVENDER,
        "WebFetch" | "WebSearch" => theme::MAGENTA,
        _ => theme::BRAND,
    }
}

fn split_task_line(rest: &str) -> (&str, &str, &str) {
    if let Some((id, after)) = rest.split_once(' ') {
        let after = after.trim_start();
        if let Some(after) = after.strip_prefix('[') {
            if let Some((status, subject)) = after.split_once(']') {
                return (id, status.trim(), subject.trim());
            }
        }
    }
    (rest, "pending", "")
}

fn split_numbered_item(text: &str) -> Option<(&str, &str)> {
    let digits = text.chars().take_while(|c| c.is_ascii_digit()).count();
    if digits == 0 {
        return None;
    }
    let rest = &text[digits..];
    let body = rest
        .strip_prefix(". ")
        .or_else(|| rest.strip_prefix(") "))?;
    Some((&text[..digits], body))
}

fn thinking_line_emit(raw: &str, width: usize, color: bool, prefix: &str) -> usize {
    let trimmed = raw.trim_end();
    if trimmed.trim().is_empty() {
        return 0;
    }
    let leading = trimmed.chars().take_while(|c| c.is_whitespace()).count();
    let stripped = trimmed.trim_start();
    let mut content = stripped;
    let mut is_item = false;
    for marker in ["- ", "* ", "+ ", "• "] {
        if let Some(rest) = content.strip_prefix(marker) {
            content = rest;
            is_item = true;
            break;
        }
    }
    if !is_item {
        if let Some((_num, rest)) = split_numbered_item(content) {
            content = rest;
            is_item = true;
        }
    }
    let depth = (leading / 2) + if is_item { 1 } else { 0 };
    let avail = width.saturating_sub(10 + depth.min(4) * 2).max(20);
    let wrapped = theme::wrap_plain(content, avail);
    let mut count = 0usize;
    for (idx, part) in wrapped.iter().enumerate() {
        let mut line = String::new();
        line.push_str(prefix);
        line.push_str(&"  ".repeat(depth.min(4)));
        if is_item && idx == 0 {
            line.push_str(&theme::paint_hex(theme::BRAND, "◆ ", color));
        } else if idx > 0 {
            line.push_str("  ");
        }
        line.push_str(&theme::style_hex(
            Some(theme::INACTIVE),
            None,
            "3",
            part,
            color,
        ));
        line.push('\n');
        stdout_write(&line);
        count += 1;
    }
    count
}

pub(crate) fn format_inline(text: &str, color: bool) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::new();
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i] == '`' {
            if let Some(rel_end) = chars[i + 1..].iter().position(|c| *c == '`') {
                let end = i + 1 + rel_end;
                let inner: String = chars[i + 1..end].iter().collect();
                out.push_str(&theme::style_hex(
                    Some(theme::AMBER),
                    None,
                    "1",
                    &inner,
                    color,
                ));
                i = end + 1;
                continue;
            }
        }
        if i + 1 < chars.len() && chars[i] == '*' && chars[i + 1] == '*' {
            if let Some(rel_end) = chars[i + 2..]
                .windows(2)
                .position(|pair| pair == ['*', '*'])
            {
                let end = i + 2 + rel_end;
                let inner: String = chars[i + 2..end].iter().collect();
                out.push_str(&theme::style_hex(
                    Some(theme::TEXT),
                    None,
                    "1",
                    &inner,
                    color,
                ));
                i = end + 2;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

async fn render_interactive_events(mut rx: UnboundedReceiver<AgentEvent>, opts: RenderOptions) {
    let mut ui = InteractiveUi::new(opts);
    let mut ticker = tokio::time::interval(Duration::from_millis(120));
    ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            maybe = rx.recv() => {
                match maybe {
                    Some(event) => {
                        ui.clear_spinner();
                        if ui.handle_event(event) {
                            break;
                        }
                    }
                    None => break,
                }
            }
            _ = ticker.tick() => {
                ui.draw_spinner();
            }
        }
    }
    ui.finish();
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

#[cfg(test)]
mod tests {
    use super::*;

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
        let cells = split_table_cells("| A | B |");
        assert_eq!(cells, vec!["A".to_string(), "B".to_string()]);
    }
}
