//! One prompt through the real binary against a scripted local model: it
//! runs a command in the shell of this system, writes a file, and answers.
//! Nothing leaves the machine.

use serde_json::{json, Value};
use std::io::{Read as _, Write as _};
use std::net::TcpListener;

/// The reply of a model: one content block, streamed.
fn reply(start: Value, delta: Value, stop: &str) -> String {
    let events = [
        json!({"type": "message_start", "message": {"usage": {"input_tokens": 1}}}),
        json!({"type": "content_block_start", "index": 0, "content_block": start}),
        json!({"type": "content_block_delta", "index": 0, "delta": delta}),
        json!({"type": "content_block_stop", "index": 0}),
        json!({"type": "message_delta", "delta": {"stop_reason": stop}, "usage": {"output_tokens": 1}}),
        json!({"type": "message_stop"}),
    ];
    events.iter().map(|e| format!("event: {}\ndata: {e}\n\n", e["type"].as_str().unwrap())).collect()
}

fn tool(name: &str, input: Value) -> String {
    reply(json!({"type": "tool_use", "id": format!("toolu_{name}"), "name": name, "input": {}}), json!({"type": "input_json_delta", "partial_json": input.to_string()}), "tool_use")
}

fn text(said: &str) -> String {
    reply(json!({"type": "text", "text": ""}), json!({"type": "text_delta", "text": said}), "end_turn")
}

/// Serves the replies in order to the one who has tools, the last one again
/// and again; those requests come back over the channel.
fn model(replies: Vec<String>) -> (String, std::sync::mpsc::Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (seen, bodies) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut next = 0;
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut got = Vec::new();
            let mut part = [0; 65536];
            loop {
                let head = got.windows(4).position(|w| w == b"\r\n\r\n");
                let whole = head.is_some_and(|at| {
                    let head = String::from_utf8_lossy(&got[..at]).to_lowercase();
                    let length = head.lines().find_map(|l| l.strip_prefix("content-length:")).and_then(|n| n.trim().parse().ok()).unwrap_or(0);
                    got.len() >= at + 4 + length
                });
                if whole {
                    break;
                }
                match stream.read(&mut part) {
                    Ok(n) if n > 0 => got.extend(&part[..n]),
                    _ => break,
                }
            }
            let asked = String::from_utf8_lossy(&got).into_owned();
            let (kind, body) = if !asked.contains("\"tools\":[{") {
                // What is asked beside the work itself: nothing to add.
                ("text/event-stream", text("{}"))
            } else {
                next += 1;
                let _ = seen.send(asked);
                ("text/event-stream", replies[(next - 1).min(replies.len() - 1)].clone())
            };
            let _ = write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: {kind}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
        }
    });
    (url, bodies)
}

/// The binary with these arguments in a folder of its own, asking `url`.
fn meccha(url: &str, args: &[&str]) -> (std::process::Output, tempfile::TempDir) {
    let (config, work) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    std::fs::write(config.path().join("config.json"), json!({"provider": {"protocol": "anthropic", "base_url": url, "model": "test", "auth": "none"}}).to_string()).unwrap();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_meccha"))
        .args(args)
        .current_dir(work.path())
        .env("MECCHA_CONFIG_DIR", config.path())
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    (out, work)
}

#[test]
fn a_prompt_runs_a_command_writes_a_file_and_answers() {
    let (url, bodies) = model(vec![
        tool("Bash", json!({"command": "echo made > here.txt"})),
        tool("Write", json!({"file_path": "note.txt", "content": "one\ntwo\n"})),
        text("All done."),
    ]);
    let (out, work) = meccha(&url, &["-p", "make the files", "--dangerously-skip-permissions"]);
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success() && said.contains("All done."), "{said}\n{}", String::from_utf8_lossy(&out.stderr));
    assert!(std::fs::read(work.path().join("here.txt")).unwrap().windows(4).any(|w| w == b"made"));
    assert_eq!(std::fs::read_to_string(work.path().join("note.txt")).unwrap(), "one\ntwo\n");
    if cfg!(windows) {
        assert!(bodies.recv().unwrap().contains("- Shell: "), "the model is told which shell it has");
    }
}

/// Where the system has no sandbox, asking for that mode frees no command.
#[cfg(windows)]
#[test]
fn sandbox_mode_without_a_sandbox_says_so_and_commands_still_ask() {
    let (url, _bodies) = model(vec![tool("Bash", json!({"command": "git init made"})), text("Not allowed.")]);
    let (out, work) = meccha(&url, &["-p", "make the folder", "--permission-mode", "sandbox"]);
    let errors = String::from_utf8_lossy(&out.stderr);
    assert!(errors.contains("no sandbox on this system"), "{errors}");
    assert!(!work.path().join("made").exists(), "nobody was there to allow it");
}
