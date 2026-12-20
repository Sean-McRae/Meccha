//! Event rendering for headless formats and the interactive terminal.

use crate::agent::{AgentEvent, TurnResult};
use crate::permissions::permission_target;
use crate::provider::content_blocks_to_json;
use clap::ValueEnum;
use std::io::Write;
use tokio::sync::mpsc::UnboundedReceiver;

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
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(text.as_bytes());
    let _ = out.flush();
}

fn stderr_write(text: &str) {
    let mut err = std::io::stderr().lock();
    let _ = err.write_all(text.as_bytes());
    let _ = err.flush();
}

fn paint(code: &str, text: &str, color: bool) -> String {
    if color {
        format!("\x1b[{code}m{text}\x1b[0m")
    } else {
        text.to_string()
    }
}

fn one_line(text: &str, max: usize) -> String {
    let flat = text.replace('\n', " ").replace('\r', "");
    if flat.chars().count() > max {
        format!("{}…", flat.chars().take(max).collect::<String>())
    } else {
        flat
    }
}

fn tool_result_preview(output: &str, is_error: bool, color: bool) -> String {
    let lines: Vec<&str> = output.lines().filter(|l| !l.trim().is_empty()).collect();
    if lines.is_empty() {
        return String::new();
    }
    let max_lines = 8usize;
    let mut out = String::new();
    for (i, line) in lines.iter().take(max_lines).enumerate() {
        let text = format!("  ⎿ {}\n", one_line(line, 160));
        out.push_str(&paint(if is_error { "31" } else { "2" }, &text, color));
        let _ = i;
    }
    if lines.len() > max_lines {
        out.push_str(&paint(
            "2",
            &format!("  ⎿ … +{} more lines\n", lines.len() - max_lines).to_string(),
            color,
        ));
    }
    out
}

fn emit_stream_json(value: &serde_json::Value) {
    if let Ok(line) = serde_json::to_string(value) {
        stdout_write(&format!("{line}\n"));
    }
}

/// Consume agent events and write them in the requested format. This task is
/// always spawned before `run_turn` and awaited after it, so streaming output is
/// flushed in order.
pub async fn render_events(mut rx: UnboundedReceiver<AgentEvent>, opts: RenderOptions) {
    let mut session_id = String::new();
    let mut text_started = false;
    let mut thinking_started = false;
    let mut thinking_printed = false;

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
                    OutputFormat::Text if opts.interactive => {
                        if opts.verbose {
                            stdout_write(&paint(
                                "2",
                                &format!("· session {id} · model {model} · permissions {permission_mode}\n"),
                                opts.color,
                            ));
                        }
                    }
                    _ => {}
                }
            }
            AgentEvent::TextDelta(text) => {
                match opts.format {
                    OutputFormat::StreamJson => {
                        if opts.include_partial {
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
                    OutputFormat::Text if opts.interactive => {
                        stdout_write(&text);
                        text_started = true;
                    }
                    _ => {}
                }
            }
            AgentEvent::ThinkingDelta(text) => match opts.format {
                OutputFormat::StreamJson => {
                    if opts.include_partial {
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
                OutputFormat::Text if opts.interactive && opts.verbose => {
                    if !thinking_started {
                        if text_started {
                            stdout_write("\n");
                            text_started = false;
                        }
                        stdout_write(&paint("2;3", "✻ thinking: ", opts.color));
                        thinking_started = true;
                    }
                    stdout_write(&paint("2;3", &text, opts.color));
                    thinking_printed = true;
                }
                _ => {}
            },
            AgentEvent::AssistantMessage(message) => match opts.format {
                OutputFormat::StreamJson => {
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
                OutputFormat::Text if opts.interactive => {
                    if thinking_started && thinking_printed {
                        stdout_write("\n");
                        thinking_started = false;
                        thinking_printed = false;
                    }
                    if text_started {
                        stdout_write("\n");
                        text_started = false;
                    } else {
                        let text = message.text();
                        if !text.trim().is_empty() {
                            stdout_write(&format!("{}\n", text.trim_end()));
                        }
                    }
                }
                _ => {}
            },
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
            AgentEvent::ToolStart { id: _id, name, input } => match opts.format {
                OutputFormat::Text if opts.interactive => {
                    if thinking_started && thinking_printed {
                        stdout_write("\n");
                        thinking_started = false;
                        thinking_printed = false;
                    }
                    if text_started {
                        stdout_write("\n");
                        text_started = false;
                    }
                    let target = permission_target(&name, &input);
                    let title = if target.is_empty() {
                        format!("● {name}")
                    } else {
                        format!("● {name}({})", one_line(&target, 120))
                    };
                    stdout_write(&format!("{}\n", paint("1;36", &title, opts.color)));
                }
                OutputFormat::Text if opts.verbose => {
                    let target = permission_target(&name, &input);
                    stderr_write(&format!("● {name}({})\n", one_line(&target, 120)));
                }
                _ => {}
            },
            AgentEvent::ToolResult {
                tool_use_id: _,
                name: _,
                output,
                is_error,
            } => match opts.format {
                OutputFormat::Text if opts.interactive => {
                    stdout_write(&tool_result_preview(&output, is_error, opts.color));
                }
                OutputFormat::Text if opts.verbose => {
                    let preview = one_line(&output, 240);
                    stderr_write(&format!("  ⎿ {preview}\n"));
                }
                _ => {}
            },
            AgentEvent::Notice(message) => match opts.format {
                OutputFormat::Text if opts.interactive => {
                    if thinking_started && thinking_printed {
                        stdout_write("\n");
                        thinking_started = false;
                        thinking_printed = false;
                    }
                    if text_started {
                        stdout_write("\n");
                        text_started = false;
                    }
                    stdout_write(&format!("{}\n", paint("2", &format!("· {message}"), opts.color)));
                }
                OutputFormat::Text => {
                    if opts.verbose {
                        stderr_write(&format!("· {message}\n"));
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
                    OutputFormat::Text if opts.interactive => {
                        if thinking_started && thinking_printed {
                            stdout_write("\n");
                        }
                        if text_started {
                            stdout_write("\n");
                        }
                        text_started = false;
                        thinking_started = false;
                        thinking_printed = false;
                        if result.is_error {
                            stdout_write(&format!(
                                "{}\n",
                                paint("31", &format!("Error ({}): {}", result.subtype, result.result), opts.color)
                            ));
                        }
                        let secs = result.duration_ms as f64 / 1000.0;
                        let short_id: String = result.session_id.chars().take(8).collect();
                        stdout_write(&paint(
                            "2",
                            &format!(
                                "— {} turn{} · {:.1}s · {} in / {} out tokens · session {}\n",
                                result.num_turns,
                                if result.num_turns == 1 { "" } else { "s" },
                                secs,
                                result.usage.input_tokens,
                                result.usage.output_tokens,
                                short_id
                            ),
                            opts.color,
                        ));
                    }
                    OutputFormat::Text => {
                        if result.is_error {
                            stderr_write(&format!("Error ({}): {}\n", result.subtype, result.result));
                        } else {
                            let text = result.result.trim_end();
                            if !text.is_empty() {
                                stdout_write(&format!("{text}\n"));
                            }
                        }
                    }
                    OutputFormat::Json => {
                        if let Ok(text) = serde_json::to_string_pretty(&result) {
                            stdout_write(&format!("{text}\n"));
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
