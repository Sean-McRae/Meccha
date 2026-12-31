//! `meccha -p` as a real process against a local mock model server: it ends
//! by itself, also when something it started never does, and at the person's
//! own limit it hands over the answer that is there. Never contacts a model
//! and never touches the real config.
#![cfg(target_os = "linux")]

use serde_json::{json, Value};
use std::io::{Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn text(said: &str) -> Value {
    json!({"type": "text", "text": said})
}

fn call(name: &str, input: Value) -> Value {
    json!({"type": "tool_use", "id": "", "name": name, "input": input})
}

/// The reply as an Anthropic-protocol server streams it.
fn stream(n: usize, block: &Value) -> String {
    let (start, delta, stop) = if block["type"] == "text" {
        (text(""), json!({"type": "text_delta", "text": block["text"]}), "end_turn")
    } else {
        (json!({"type": "tool_use", "id": format!("toolu_{n}"), "name": block["name"], "input": {}}), json!({"type": "input_json_delta", "partial_json": block["input"].to_string()}), "tool_use")
    };
    let events = [
        json!({"type": "message_start", "message": {"id": "m", "type": "message", "role": "assistant", "content": [], "usage": {"input_tokens": 1, "output_tokens": 1}}}),
        json!({"type": "content_block_start", "index": 0, "content_block": start}),
        json!({"type": "content_block_delta", "index": 0, "delta": delta}),
        json!({"type": "content_block_stop", "index": 0}),
        json!({"type": "message_delta", "delta": {"stop_reason": stop}, "usage": {"output_tokens": 1}}),
        json!({"type": "message_stop"}),
    ];
    events.iter().map(|e| format!("event: {}\ndata: {e}\n\n", e["type"].as_str().unwrap())).collect()
}

fn request(sock: &mut TcpStream) -> Option<String> {
    let (mut got, mut buf) = (Vec::new(), [0u8; 16_384]);
    loop {
        if let Some(at) = got.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&got[..at]).to_ascii_lowercase();
            let long = head.lines().find_map(|l| l.strip_prefix("content-length:")?.trim().parse::<usize>().ok()).unwrap_or(0);
            if got.len() >= at + 4 + long {
                return Some(String::from_utf8_lossy(&got[at + 4..]).into_owned());
            }
        }
        match sock.read(&mut buf) {
            Ok(n) if n > 0 => got.extend_from_slice(&buf[..n]),
            _ => return None,
        }
    }
}

/// A server that gives the working model these replies, one for each
/// request, and what it was asked.
fn model(replies: Vec<Value>) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let asked: Arc<Mutex<Vec<String>>> = Default::default();
    let seen = asked.clone();
    std::thread::spawn(move || {
        for sock in listener.incoming().flatten() {
            let (seen, replies) = (seen.clone(), replies.clone());
            std::thread::spawn(move || {
                let mut sock = sock;
                let Some(body) = request(&mut sock) else { return };
                let works = serde_json::from_str::<Value>(&body).is_ok_and(|b| b["tools"].as_array().is_some_and(|t| t.iter().any(|t| t["name"] == "Bash")));
                let reply = if works {
                    let mut seen = seen.lock().unwrap();
                    seen.push(body);
                    stream(seen.len(), replies.get(seen.len() - 1).unwrap_or(&text("One reply too many.")))
                } else {
                    stream(0, &text("{}"))
                };
                let _ = sock.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}", reply.len()).as_bytes());
            });
        }
    });
    (address, asked)
}

/// Run it, and stop it when it does not end by itself.
fn run(dir: &Path, address: &str, limit: Option<&str>) -> (Output, Duration) {
    run_at(dir, address, limit, None)
}

/// The same with this X display, or without a desktop.
fn run_at(dir: &Path, address: &str, limit: Option<&str>, display: Option<&str>) -> (Output, Duration) {
    said(dir, address, limit, display, &["make it"])
}

/// The same with these words, and `--continue` before them where the chat
/// goes on.
fn said(dir: &Path, address: &str, limit: Option<&str>, display: Option<&str>, words: &[&str]) -> (Output, Duration) {
    let (config, work) = (dir.join("config"), dir.join("work"));
    std::fs::create_dir_all(&config).unwrap();
    std::fs::create_dir_all(&work).unwrap();
    std::fs::write(config.join("config.json"), json!({"provider": {"protocol": "anthropic", "base_url": address, "model": "test", "auth": "none"}, "lookFirst": false}).to_string()).unwrap();
    let began = Instant::now();
    let mut child = Command::new(env!("CARGO_BIN_EXE_meccha"))
        .args(["-p", "--dangerously-skip-permissions"])
        .args(limit.iter().flat_map(|l| ["--time-limit", l]))
        .args(words)
        .current_dir(&work)
        .env("MECCHA_CONFIG_DIR", &config)
        .env("HOME", dir)
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .envs(display.map(|d| ("DISPLAY", d)))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    while child.try_wait().unwrap().is_none() {
        if began.elapsed() > Duration::from_secs(90) {
            let _ = child.kill();
            panic!("it does not end by itself: {:?}", child.wait_with_output());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    (child.wait_with_output().unwrap(), began.elapsed())
}

/// Something that never ends by itself, and whether it still runs.
const SERVER: &str = "echo $$ > server.pid; exec sleep 600";

fn still_there(dir: &Path) -> bool {
    let pid = std::fs::read_to_string(dir.join("work/server.pid")).expect("it was started");
    std::fs::read_to_string(format!("/proc/{}/cmdline", pid.trim())).is_ok_and(|line| line.contains("sleep"))
}

#[test]
fn a_run_with_a_server_left_running_ends_by_itself_after_one_word_about_it() {
    let dir = tempfile::tempdir().unwrap();
    let (address, asked) = model(vec![
        call("Bash", json!({"command": SERVER, "run_in_background": true})),
        text("The page is served on port 3000."),
        text("The server was only there to try the page and ends now."),
    ]);
    let (out, _) = run(dir.path(), &address, None);
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success() && said.contains("ends now."), "{out:?}");
    let asked = asked.lock().unwrap();
    assert_eq!(asked.len(), 3, "told once: {said}");
    assert_eq!(asked[2].matches("It ends with this run.").count(), 1);
    assert!(!still_there(dir.path()), "nothing outlives the run");
}

/// What the model is told it can load, at the end of ToolSearch's own text:
/// names alone in a small window, a line for each in a large one.
fn can_load(asked: &str, name: &str) -> bool {
    let body: Value = serde_json::from_str(asked).unwrap();
    let search = body["tools"].as_array().unwrap().iter().find(|t| t["name"] == "ToolSearch").expect("ToolSearch is always there");
    let (_, list) = search["description"].as_str().unwrap().split_once("Deferred tools").expect("a list of what waits");
    list.split(['\n', ',', ':']).any(|one| one.trim_start_matches([' ', '-']).split(' ').next() == Some(name))
}

#[test]
fn a_desktop_is_found_by_the_model_itself_and_only_where_there_is_one() {
    let dir = tempfile::tempdir().unwrap();
    let (address, asked) = model(vec![
        call("ToolSearch", json!({"query": "work a desktop program"})),
        call("Computer", json!({"action": "screenshot"})),
        text("Looked."),
    ]);
    // There is no such screen: that is what the tool finds out.
    let (out, _) = run_at(dir.path(), &address, None, Some(":77"));
    assert!(out.status.success(), "{out:?}");
    let asked = asked.lock().unwrap();
    assert_eq!(asked.len(), 3);
    assert!(asked[0].contains("Computer, where there is a desktop") && can_load(&asked[0], "Computer"), "named in the prompt and in the catalog");
    assert!(asked[1].contains("## Computer"), "loaded by what it is for");
    assert!(!asked[2].contains("Computer needs a desktop"));

    let dir = tempfile::tempdir().unwrap();
    let (address, asked) = model(vec![call("Computer", json!({"action": "screenshot"})), text("By the files, then.")]);
    let (out, _) = run_at(dir.path(), &address, None, None);
    assert!(out.status.success(), "{out:?}");
    let asked = asked.lock().unwrap();
    assert!(can_load(&asked[0], "Browser") && !can_load(&asked[0], "Computer"), "not listed on a server");
    assert!(asked[1].contains("Computer needs a desktop") && asked[1].contains("command line"));
}

/// What the person had to add the last time is there when they ask again, in
/// another chat and another process; and only then.
#[test]
fn what_was_added_the_last_time_comes_along_when_the_same_is_asked_again() {
    let dir = tempfile::tempdir().unwrap();
    let (address, asked) = model(vec![text("The plan is ready."), text("Sunday is out."), text("The plan is ready."), text("Written.")]);
    let plan = "make the plan for our kitchen this week out of the orders, which meal on which day";
    for words in [&[plan][..], &["--continue", "on sundays we are closed, leave sunday out"], &[plan], &["write a sign for the door, the oven is broken"]] {
        let (out, _) = said(dir.path(), &address, None, None, words);
        assert!(out.status.success(), "{out:?}");
    }
    let asked = asked.lock().unwrap();
    let heard: Vec<bool> = asked.iter().map(|body| body.contains("asked_before")).collect();
    assert_eq!(heard, [false, false, true, false], "{}", asked[2]);
    assert!(asked[2].contains("on sundays we are closed"));
}

#[test]
fn the_persons_limit_ends_everything_and_the_answer_is_handed_over() {
    let dir = tempfile::tempdir().unwrap();
    let answer = "The first film is film.mp4: twenty seconds, the boat goes down the gutter and out to sea, and every frame was looked at. A sharper one is being rendered now, in twice the size, and takes its place when it is done.";
    let (address, asked) = model(vec![
        call("Bash", json!({"command": SERVER, "run_in_background": true})),
        text(answer),
        call("BashOutput", json!({"task_id": "bg_1", "wait": 300})),
        text("The sharper one is not finished."),
    ]);
    let (out, took) = run(dir.path(), &address, Some("20s"));
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(took < Duration::from_secs(30), "{took:?}");
    assert!(said.contains(answer) && said.contains("The sharper one is not finished."), "{out:?}");
    assert!(asked.lock().unwrap().last().unwrap().contains("it comes after the answer you gave"));
    assert!(!still_there(dir.path()), "nothing outlives the run");
}
