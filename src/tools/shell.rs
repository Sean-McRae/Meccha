//! Bash tool with timeout, truncation, saved overflow, and background tasks.

use super::{truncate_text, BackgroundTask, ToolContext, ToolOutcome};
use serde_json::Value;
use std::fs;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::process::Command;

/// Lines of a running command shown live (and kept when it is interrupted).
const LIVE_TAIL_LINES: usize = 5;
/// Bytes of recent combined output kept to compute the live tail.
const LIVE_TAIL_BYTES: usize = 8 * 1024;

/// Output of the foreground command the main agent is running, for the tool
/// result when the user interrupts it.
static PARTIAL_OUTPUT: Mutex<Option<String>> = Mutex::new(None);

/// Take what the interrupted foreground command had printed (its last lines).
pub fn take_partial_output() -> Option<String> {
    PARTIAL_OUTPUT.lock().unwrap().take()
}

/// The last `max` non-empty lines of raw terminal output: carriage returns
/// keep only the text after them (progress bars), ANSI escapes are dropped.
pub(crate) fn output_tail(bytes: &[u8], max: usize) -> Vec<String> {
    let text = String::from_utf8_lossy(bytes);
    let mut lines: Vec<String> = text
        .split('\n')
        .map(|line| {
            let line = line.trim_end_matches('\r');
            let line = line.rsplit('\r').next().unwrap_or("");
            strip_escapes(line).replace('\t', "    ").trim_end().to_string()
        })
        .filter(|line| !line.trim().is_empty())
        .collect();
    let skip = lines.len().saturating_sub(max);
    lines.drain(..skip);
    lines
}

fn strip_escapes(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for c in chars.by_ref() {
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                }
            }
            continue;
        }
        if !ch.is_control() {
            out.push(ch);
        }
    }
    out
}

fn benign_exit_one(command: &str) -> bool {
    let cleaned = command.replace("2>/dev/null", "");
    let words: Vec<&str> = cleaned.split_whitespace().collect();
    let first = words.first().copied().unwrap_or("");
    if matches!(first, "grep" | "egrep" | "fgrep" | "rg" | "find" | "diff" | "test" | "[") {
        return true;
    }
    if first == "git" && matches!(words.get(1).copied(), Some("diff") | Some("grep")) {
        return true;
    }
    false
}

fn save_full_output(ctx: &ToolContext, output: &str) -> Option<std::path::PathBuf> {
    let dir = ctx.session_dir.join("tool-output");
    fs::create_dir_all(&dir).ok()?;
    let path = dir.join(format!("{}.txt", uuid::Uuid::new_v4().simple()));
    fs::write(&path, output).ok()?;
    Some(path)
}

fn format_process_output(
    ctx: &ToolContext,
    command: &str,
    stdout: &str,
    stderr: &str,
    exit_code: Option<i32>,
) -> ToolOutcome {
    let mut parts = Vec::new();
    let stdout = stdout.trim_end();
    let stderr = stderr.trim_end();
    if !stdout.is_empty() {
        parts.push(format!("stdout:\n{stdout}"));
    }
    if !stderr.is_empty() {
        parts.push(format!("stderr:\n{stderr}"));
    }
    if parts.is_empty() {
        parts.push("(no output)".to_string());
    }
    if let Some(code) = exit_code {
        parts.push(format!("Exit code: {code}"));
    }
    let joined = parts.join("\n\n");
    let is_error = match exit_code {
        Some(0) => false,
        Some(1) if benign_exit_one(command) => false,
        Some(_) | None => true,
    };
    let combined_for_save = format!("$ {command}\n\n{joined}\n");
    let output = if joined.chars().count() > 30_000 {
        if let Some(path) = save_full_output(ctx, &combined_for_save) {
            format!(
                "{}\n\n[full output saved to {}]",
                truncate_text(&joined, 24_000),
                path.display()
            )
        } else {
            truncate_text(&joined, 30_000)
        }
    } else {
        joined
    };
    ToolOutcome {
        output,
        is_error,
    }
}

pub async fn run_bash(ctx: &ToolContext, input: &Value) -> ToolOutcome {
    let Some(command) = input.get("command").and_then(|v| v.as_str()) else {
        return ToolOutcome::err("Bash requires 'command' as a string.");
    };
    if command.trim().is_empty() {
        return ToolOutcome::err("Bash command must not be empty.");
    }
    let timeout_ms = input
        .get("timeout")
        .and_then(|v| v.as_u64())
        .unwrap_or(120_000)
        .clamp(1_000, 600_000);
    let run_in_background = input
        .get("run_in_background")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    if run_in_background {
        let id_num = ctx
            .state
            .next_background_id
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let id = format!("bg_{id_num}");
        let out_dir = ctx.session_dir.join("background");
        if let Err(err) = fs::create_dir_all(&out_dir) {
            return ToolOutcome::err(format!("Cannot create background output directory: {err}"));
        }
        let output_path = out_dir.join(format!("{id}.log"));
        let log_file = match fs::File::create(&output_path) {
            Ok(f) => f,
            Err(err) => return ToolOutcome::err(format!("Cannot create background log: {err}")),
        };
        let stderr_file = match log_file.try_clone() {
            Ok(f) => f,
            Err(err) => return ToolOutcome::err(format!("Cannot clone background log handle: {err}")),
        };
        let child = Command::new("bash")
            .arg("-lc")
            .arg(command)
            .current_dir(&ctx.cwd)
            .env("MECCHA", "1")
            .env("MECCHA_SESSION_ID", &ctx.session_id)
            .stdin(Stdio::null())
            .stdout(Stdio::from(log_file))
            .stderr(Stdio::from(stderr_file))
            .spawn();
        let child = match child {
            Ok(c) => c,
            Err(err) => return ToolOutcome::err(format!("Failed to start background command: {err}")),
        };
        let child_slot = Arc::new(Mutex::new(Some(child)));
        let status = Arc::new(Mutex::new("running".to_string()));
        let waiter_slot = child_slot.clone();
        let waiter_status = status.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_millis(150)).await;
                let mut guard = waiter_slot.lock().unwrap();
                let done = if let Some(child) = guard.as_mut() {
                    match child.try_wait() {
                        Ok(Some(st)) => {
                            let code = st.code().unwrap_or(-1);
                            *waiter_status.lock().unwrap() = format!("exited {code}");
                            true
                        }
                        Ok(None) => false,
                        Err(err) => {
                            *waiter_status.lock().unwrap() = format!("error: {err}");
                            true
                        }
                    }
                } else {
                    true
                };
                drop(guard);
                if done {
                    break;
                }
            }
        });
        let task = BackgroundTask {
            id: id.clone(),
            command: command.to_string(),
            output_path: output_path.clone(),
            child: child_slot,
            status,
            started_at: chrono::Utc::now().to_rfc3339(),
        };
        ctx.state.background.lock().unwrap().insert(id.clone(), task);
        return ToolOutcome::ok(format!(
            "Command started in the background.\nTask ID: {id}\nOutput: {}\nRead the output file with Read, or stop it with TaskStop(task_id=\"{id}\").",
            output_path.display()
        ));
    }

    let mut command_builder = Command::new("bash");
    command_builder
        .arg("-lc")
        .arg(command)
        .current_dir(&ctx.cwd)
        .env("MECCHA", "1")
        .env("MECCHA_SESSION_ID", &ctx.session_id)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = match command_builder.spawn() {
        Ok(c) => c,
        Err(err) => return ToolOutcome::err(format!("Failed to start bash: {err}")),
    };
    // Stream both pipes so the user sees the command's latest lines while it
    // runs (main agent only), and so an interrupt keeps what it printed.
    let live = ctx.event_tx.clone();
    let mut out_pipe = child.stdout.take();
    let mut err_pipe = child.stderr.take();
    let (mut stdout, mut stderr, mut recent) = (Vec::new(), Vec::new(), Vec::new());
    let (mut out_buf, mut err_buf) = ([0u8; 8192], [0u8; 8192]);
    let mut status = None;
    let mut exited_at: Option<tokio::time::Instant> = None;
    let deadline = tokio::time::Instant::now() + Duration::from_millis(timeout_ms);
    let mut tick = tokio::time::interval(Duration::from_millis(250));
    let mut shown: Vec<String> = Vec::new();
    if live.is_some() {
        *PARTIAL_OUTPUT.lock().unwrap() = None;
    }
    let record = |recent: &mut Vec<u8>, chunk: &[u8]| {
        recent.extend_from_slice(chunk);
        if recent.len() > LIVE_TAIL_BYTES {
            recent.drain(..recent.len() - LIVE_TAIL_BYTES);
        }
    };
    loop {
        if out_pipe.is_none() && err_pipe.is_none() && status.is_some() {
            break;
        }
        // A background grandchild can hold the pipes open after the command
        // itself exits: stop reading shortly after the exit.
        let grace = exited_at.map(|at| at + Duration::from_secs(2));
        tokio::select! {
            read = async { out_pipe.as_mut().unwrap().read(&mut out_buf).await }, if out_pipe.is_some() => match read {
                Ok(0) | Err(_) => out_pipe = None,
                Ok(n) => {
                    stdout.extend_from_slice(&out_buf[..n]);
                    record(&mut recent, &out_buf[..n]);
                }
            },
            read = async { err_pipe.as_mut().unwrap().read(&mut err_buf).await }, if err_pipe.is_some() => match read {
                Ok(0) | Err(_) => err_pipe = None,
                Ok(n) => {
                    stderr.extend_from_slice(&err_buf[..n]);
                    record(&mut recent, &err_buf[..n]);
                }
            },
            exit = child.wait(), if status.is_none() => {
                status = Some(exit);
                exited_at = Some(tokio::time::Instant::now());
            }
            _ = tick.tick(), if live.is_some() => {
                let tail = output_tail(&recent, LIVE_TAIL_LINES);
                if tail != shown {
                    *PARTIAL_OUTPUT.lock().unwrap() = Some(tail.join("\n"));
                    if let Some(tx) = &live {
                        let _ = tx.send(crate::agent::AgentEvent::ToolProgress { tail: tail.clone() });
                    }
                    shown = tail;
                }
            }
            _ = async { tokio::time::sleep_until(grace.unwrap()).await }, if grace.is_some() => {
                out_pipe = None;
                err_pipe = None;
            }
            _ = tokio::time::sleep_until(deadline) => {
                let _ = child.start_kill();
                if live.is_some() {
                    *PARTIAL_OUTPUT.lock().unwrap() = None;
                }
                return ToolOutcome::err(format!(
                    "Command timed out after {} seconds and was terminated.",
                    timeout_ms / 1000
                ));
            }
        }
    }
    if live.is_some() {
        *PARTIAL_OUTPUT.lock().unwrap() = None;
    }
    match status {
        Some(Ok(exit)) => {
            let stdout = String::from_utf8_lossy(&stdout);
            let stderr = String::from_utf8_lossy(&stderr);
            format_process_output(ctx, command, &stdout, &stderr, exit.code())
        }
        Some(Err(err)) => ToolOutcome::err(format!("Command failed to run: {err}")),
        None => ToolOutcome::err("Command failed to run.".to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::execute_tool;
    use crate::tools::tests::test_context;
    use serde_json::json;

    #[test]
    fn live_tail_keeps_last_lines_and_progress_bar_state() {
        let raw = b"one\ntwo\n\nthree\n10%\r50%\r90%\n\x1b[32mgreen\x1b[0m\n";
        assert_eq!(output_tail(raw, 3), vec!["three", "90%", "green"]);
        assert!(output_tail(b"", 5).is_empty());
    }

    #[tokio::test]
    async fn streamed_output_is_complete() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = test_context(dir.path());
        let out = execute_tool(&ctx, "Bash", &json!({"command": "for i in 1 2 3; do echo line$i; echo err$i >&2; done"})).await;
        assert!(out.output.contains("line3") && out.output.contains("err3"), "{}", out.output);
    }

    #[tokio::test]
    async fn bash_runs_and_reports_exit_code() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = test_context(dir.path());
        let out = execute_tool(&ctx, "Bash", &json!({"command": "printf 'hi' && pwd"})).await;
        assert!(!out.is_error, "{}", out.output);
        assert!(out.output.contains("hi"));
        let fail = execute_tool(&ctx, "Bash", &json!({"command": "exit 3"})).await;
        assert!(fail.is_error);
        assert!(fail.output.contains("Exit code: 3"));
        let grep = execute_tool(&ctx, "Bash", &json!({"command": "grep nomatch /dev/null"})).await;
        assert!(!grep.is_error, "{}", grep.output);
    }

    #[tokio::test]
    async fn background_task_can_be_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = test_context(dir.path());
        let started = execute_tool(&ctx, "Bash", &json!({"command": "sleep 5", "run_in_background": true})).await;
        assert!(!started.is_error, "{}", started.output);
        assert!(started.output.contains("bg_1"), "{}", started.output);
        tokio::time::sleep(Duration::from_millis(200)).await;
        let listed = crate::tools::list_background_tasks(&ctx.state);
        assert!(listed.contains("bg_1"));
        let stopped = execute_tool(&ctx, "TaskStop", &json!({"task_id": "bg_1"})).await;
        assert!(!stopped.is_error, "{}", stopped.output);
        assert!(stopped.output.contains("Stopped"));
    }
}
