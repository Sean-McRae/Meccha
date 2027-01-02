//! `meccha live` (docs/LIVE.md): the real binary, led over its pipes as the
//! desktop app leads it, against a scripted local model. Nothing leaves the
//! machine.

use serde_json::{json, Value};
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const PATIENCE: Duration = Duration::from_secs(60);

// ── The model ───────────────────────────────────────────────────────────

/// A reply of some content blocks, streamed.
fn reply(blocks: &[(Value, Value)], stop: &str) -> String {
    let mut events = vec![json!({"type": "message_start", "message": {"usage": {"input_tokens": 1}}})];
    for (index, (start, delta)) in blocks.iter().enumerate() {
        events.push(json!({"type": "content_block_start", "index": index, "content_block": start}));
        events.push(json!({"type": "content_block_delta", "index": index, "delta": delta}));
        events.push(json!({"type": "content_block_stop", "index": index}));
    }
    events.push(json!({"type": "message_delta", "delta": {"stop_reason": stop}, "usage": {"output_tokens": 1}}));
    events.push(json!({"type": "message_stop"}));
    events.iter().map(|e| format!("event: {}\ndata: {e}\n\n", e["type"].as_str().unwrap())).collect()
}

fn tools(calls: &[(&str, Value)]) -> String {
    static CALLS: AtomicUsize = AtomicUsize::new(0);
    let blocks: Vec<(Value, Value)> = calls
        .iter()
        .map(|(name, input)| {
            let id = format!("toolu_{}", CALLS.fetch_add(1, Ordering::SeqCst));
            (json!({"type": "tool_use", "id": id, "name": name, "input": {}}), json!({"type": "input_json_delta", "partial_json": input.to_string()}))
        })
        .collect();
    reply(&blocks, "tool_use")
}

fn tool(name: &str, input: Value) -> String {
    tools(&[(name, input)])
}

fn text(said: &str) -> String {
    reply(&[(json!({"type": "text", "text": ""}), json!({"type": "text_delta", "text": said}))], "end_turn")
}

/// A message typed in a hurry, and its clearer wording.
const HASTY: &str = "pls fix teh login page so it wroks";
const CLEAR: &str = "Fix the login page so that it works.";

/// Serves any number of agents at once, each what `answer` has for it. What
/// is asked beside the work itself gets nothing to add.
fn model_for_each(answer: impl Fn(&str) -> String + Send + Sync + 'static) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let answer = Arc::new(answer);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let (mut stream, answer) = (stream.unwrap(), answer.clone());
            std::thread::spawn(move || {
                let asked = request(&mut stream);
                let (kind, body) = if asked.starts_with("GET ") {
                    ("application/json", json!({"data": [{"id": "test"}, {"id": "other"}]}).to_string())
                } else {
                    let beside = if asked.contains(HASTY) { CLEAR } else if asked.contains("Do they want their camera to be opened now?") { "yes" } else { "{}" };
                    // Read ahead while nobody has asked anything yet.
                    let work = asked.contains("\"tools\":[{") && !asked.contains("(The person is still typing.)");
                    ("text/event-stream", if work { answer(&asked) } else { text(beside) })
                };
                let _ = write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: {kind}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
            });
        }
    });
    url
}

type Asked = Arc<Mutex<Vec<String>>>;

/// Serves the replies in order, the last one again and again, and keeps what
/// was asked.
fn model(replies: Vec<String>) -> (String, Asked) {
    let asked: Asked = Asked::default();
    let seen = asked.clone();
    let url = model_for_each(move |request| {
        let mut seen = seen.lock().unwrap();
        seen.push(request.to_string());
        replies[(seen.len() - 1).min(replies.len() - 1)].clone()
    });
    (url, asked)
}

fn last(asked: &Asked) -> String {
    asked.lock().unwrap().last().cloned().unwrap_or_default()
}

fn request(stream: &mut TcpStream) -> String {
    let mut got = Vec::new();
    let mut part = vec![0; 65536];
    let mut whole = usize::MAX;
    while got.len() < whole {
        match stream.read(&mut part) {
            Ok(n) if n > 0 => got.extend(&part[..n]),
            _ => break,
        }
        if whole == usize::MAX {
            if let Some(at) = got.windows(4).position(|w| w == b"\r\n\r\n") {
                let head = String::from_utf8_lossy(&got[..at]).to_lowercase();
                let length: usize = head.lines().find_map(|l| l.strip_prefix("content-length:")).and_then(|n| n.trim().parse().ok()).unwrap_or(0);
                whole = at + 4 + length;
            }
        }
    }
    String::from_utf8_lossy(&got).into_owned()
}

// ── The session ─────────────────────────────────────────────────────────

struct Folders {
    config: tempfile::TempDir,
    work: tempfile::TempDir,
}

fn folders(url: &str) -> Folders {
    let (config, work) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let settings = json!({"provider": {"protocol": "anthropic", "base_url": url, "model": "test", "auth": "none", "context_window": 4_000_000}, "polish": "off"});
    std::fs::write(config.path().join("config.json"), settings.to_string()).unwrap();
    Folders { config, work }
}

struct Live {
    child: Child,
    input: Option<ChildStdin>,
    lines: Receiver<String>,
    /// Everything it said, and how much of that was looked at.
    said: Vec<Value>,
    looked: usize,
    errors: Arc<Mutex<String>>,
}

impl Live {
    fn start(folders: &Folders, args: &[&str]) -> Live {
        Live::with(folders, args, &[])
    }

    fn with(folders: &Folders, args: &[&str], env: &[(&str, &str)]) -> Live {
        Live::told(folders, args, env, &[])
    }

    /// The same, with `first` in its input before it is ready.
    fn told(folders: &Folders, args: &[&str], env: &[(&str, &str)], first: &[Value]) -> Live {
        let mut child = Command::new(env!("CARGO_BIN_EXE_meccha"))
            .arg("live")
            .args(args)
            .current_dir(folders.work.path())
            .env("MECCHA_CONFIG_DIR", folders.config.path())
            .envs(env.iter().copied())
            .env("MECCHA_TEST_RESULT", folders.config.path().join("result"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let (tell, lines) = std::sync::mpsc::channel();
        let output = BufReader::new(child.stdout.take().unwrap());
        std::thread::spawn(move || {
            for line in output.lines() {
                if tell.send(line.unwrap()).is_err() {
                    return;
                }
            }
        });
        let errors = Arc::new(Mutex::new(String::new()));
        let (mut from, to) = (child.stderr.take().unwrap(), errors.clone());
        std::thread::spawn(move || {
            let mut part = [0; 4096];
            while let Ok(n @ 1..) = from.read(&mut part) {
                to.lock().unwrap().push_str(&String::from_utf8_lossy(&part[..n]));
            }
        });
        let input = child.stdin.take();
        let mut live = Live { child, input, lines, said: Vec::new(), looked: 0, errors };
        for line in first {
            live.send(line.clone());
        }
        let ready = live.next();
        assert_eq!((ready["type"].as_str(), ready["protocol"].as_i64()), (Some("ready"), Some(1)), "{ready}");
        live
    }

    fn raw(&mut self, line: &str) {
        let input = self.input.as_mut().unwrap();
        input.write_all(line.as_bytes()).unwrap();
        input.write_all(b"\n").unwrap();
        input.flush().unwrap();
    }

    fn send(&mut self, line: Value) {
        self.raw(&line.to_string());
    }

    fn user(&mut self, id: &str, text: &str) {
        self.send(json!({"type": "user", "id": id, "text": text}));
    }

    /// The next line, which is JSON whatever happens inside.
    fn next(&mut self) -> Value {
        if self.looked == self.said.len() {
            match self.lines.recv_timeout(PATIENCE) {
                Ok(line) => {
                    let event: Value = serde_json::from_str(&line).unwrap_or_else(|err| panic!("not JSON: {err}: {line:?}"));
                    assert!(event["type"].is_string(), "{event}");
                    self.said.push(event);
                }
                Err(err) => {
                    let why = if err == RecvTimeoutError::Timeout { "nothing more came" } else { "it ended" };
                    let said: Vec<String> = self.said.iter().filter(|e| e["type"] != "stream_event").map(|e| e.to_string().chars().take(400).collect()).collect();
                    panic!("{why}; it said:\n{}\nand on its error stream:\n{}", said.join("\n"), self.errors.lock().unwrap());
                }
            }
        }
        self.looked += 1;
        self.said[self.looked - 1].clone()
    }

    /// The next line that `is` it.
    fn until(&mut self, is: impl Fn(&Value) -> bool) -> Value {
        loop {
            let event = self.next();
            if is(&event) {
                return event;
            }
        }
    }

    fn of(&mut self, kind: &str) -> Value {
        self.until(|event| event["type"] == kind)
    }

    fn answer(&mut self, ask: &Value, choice: &str) {
        self.send(json!({"type": "answer", "id": ask["id"], "choice": choice}));
    }

    /// Run a command: what it said, joined, and its last line with its data.
    fn command(&mut self, id: &str, line: &str) -> (String, Value) {
        self.send(json!({"type": "command", "id": id, "line": line}));
        self.output(id)
    }

    fn output(&mut self, id: &str) -> (String, Value) {
        let (mut said, mut data) = (String::new(), Value::Null);
        loop {
            let mut event = self.until(|event| event["type"] == "output" && event["id"] == id);
            said.push_str(event["markdown"].as_str().unwrap());
            if event["data"].is_object() {
                assert!(data.is_null() && event["data"]["kind"].is_string(), "{data} and {event}");
                data = event["data"].take();
            }
            if event["done"] == true {
                assert!(event["ok"].is_boolean(), "{event}");
                event["data"] = data;
                return (said, event);
            }
        }
    }

    fn get(&mut self, what: &str) -> Value {
        self.send(json!({"type": "get", "id": "g", "what": what}));
        let got = self.of("got");
        assert_eq!((got["id"].as_str(), got["what"].as_str()), (Some("g"), Some(what)));
        got["value"].clone()
    }

    /// Close the input: it leaves by itself, soon and well.
    fn close(mut self) -> Vec<Value> {
        self.input = None;
        let began = Instant::now();
        while let Ok(line) = self.lines.recv_timeout(Duration::from_secs(20)) {
            self.said.push(serde_json::from_str(&line).unwrap());
        }
        let status = self.child.wait().unwrap();
        assert!(status.success(), "{status}\n{}", self.errors.lock().unwrap());
        assert!(began.elapsed() < Duration::from_secs(15), "it took {:?} to leave", began.elapsed());
        std::mem::take(&mut self.said)
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn is(kind: &'static str, id: &'static str) -> impl Fn(&Value) -> bool {
    move |event| event["type"] == kind && event["id"] == id
}

const FREE: &[&str] = &["--dangerously-skip-permissions"];

#[cfg(unix)]
const LONG: &str = "sleep 30";
#[cfg(windows)]
const LONG: &str = "Start-Sleep 30";

// ── The tests ───────────────────────────────────────────────────────────

/// A warning about a part of a long command says which.
#[test]
fn a_warning_says_which_part_of_the_command_it_is_about() {
    let (url, _) = model(vec![tool("Bash", json!({"command": "echo one; git push origin main; echo two"})), tool("Bash", json!({"command": "git push origin main"})), text("Fine.")]);
    let folders = folders(&url);
    let mut live = Live::start(&folders, &[]);
    live.user("m1", "begin");
    let ask = live.of("ask");
    assert_eq!((&ask["warnings"], &ask["parts"]), (&json!(["Pushes to a remote repository"]), &json!([{"warning": 0, "text": "git push origin main"}])), "{ask}");
    live.send(json!({"type": "answer", "id": ask["id"], "choice": "deny", "note": "Alone"}));
    let ask = live.of("ask");
    assert!(ask["warnings"][0].is_string() && ask.get("parts").is_none(), "{ask}");
    live.send(json!({"type": "answer", "id": ask["id"], "choice": "deny", "note": "No"}));
    live.of("result");
    live.close();
}

#[test]
fn permissions_are_asked_and_only_an_answer_answers() {
    let (url, asked) = model(vec![
        tool("Bash", json!({"command": "git init one", "description": "Begin a repository"})),
        tool("Bash", json!({"command": "git init one"})),
        tool("Write", json!({"file_path": "note.txt", "content": "x"})),
        tool("Write", json!({"file_path": "other.txt", "content": "x"})),
        text("Fine."),
    ]);
    let folders = folders(&url);
    let mut live = Live::start(&folders, &[]);
    live.user("m1", "begin");
    live.until(is("turn", "m1"));
    let ask = live.of("ask");
    assert_eq!((ask["kind"].as_str(), ask["tool"].as_str(), ask["title"].as_str()), (Some("permission"), Some("Bash"), Some("Run a command")), "{ask}");
    assert_eq!((ask["input"]["command"].as_str(), ask["said"].as_str(), &ask["agent"]), (Some("git init one"), Some("Begin a repository"), &Value::Null), "{ask}");
    assert!(ask["tool_use_id"].as_str().unwrap().starts_with("toolu_") && ask["always"].is_string() && ask["warnings"].is_array(), "{ask}");
    assert_eq!(live.get("state")["needs"], 1);
    // None of these is an answer to it.
    live.send(json!({"type": "answer", "id": "a99", "choice": "allow"}));
    live.send(json!({"type": "answer", "choice": "allow"}));
    live.send(json!({"type": "answer", "id": ask["id"], "choice": "yes"}));
    live.send(json!({"type": "nonsense", "id": ask["id"], "choice": "allow"}));
    std::thread::sleep(Duration::from_millis(700));
    assert!(!folders.work.path().join("one").exists());
    live.answer(&ask, "always");
    let closed = live.of("ask_closed");
    assert_eq!((&closed["id"], closed["why"].as_str()), (&ask["id"], Some("answered")));
    // The second one is not asked about; the next question is the file.
    let ask = live.of("ask");
    assert!(folders.work.path().join("one").exists());
    assert_eq!(ask["title"], "Create note.txt", "{ask}");
    live.send(json!({"type": "answer", "id": ask["id"], "choice": "deny", "note": "call it other.txt"}));
    let ask = live.of("ask");
    assert_eq!(ask["title"], "Create other.txt", "{ask}");
    assert!(last(&asked).contains("call it other.txt"));
    live.answer(&ask, "stop");
    let result = live.of("result");
    assert!(result["subtype"] == "interrupted" && result["is_error"] == false, "{result}");
    assert_eq!(live.get("state")["needs"], 0);
    assert!(!folders.work.path().join("note.txt").exists() && !folders.work.path().join("other.txt").exists());
    // The session stays.
    live.user("m2", "go on");
    live.until(is("turn", "m2"));
    assert_eq!(live.of("result")["result"], "Fine.");
    let said = live.close();
    assert_eq!(said.iter().filter(|e| e["type"] == "turn").count(), 2);
    assert_eq!(said.iter().filter(|e| e["type"] == "result").count(), 2);
}

/// What the person writes while a question is open reaches the model, but it
/// is no answer, whatever it says.
#[test]
fn new_words_never_answer_an_open_question() {
    let (url, asked) = model(vec![tool("Write", json!({"file_path": "note.txt", "content": "x"})), text("Fine.")]);
    let folders = folders(&url);
    let mut live = Live::start(&folders, &[]);
    live.user("m1", "begin");
    let ask = live.of("ask");
    assert_eq!(ask["title"], "Create note.txt", "{ask}");
    for (id, words) in [("m2", "yes"), ("m3", "allow it, always")] {
        live.user(id, words);
        live.until(|event| event["type"] == "ask_closed" || event["type"] == "holding" && event["id"] == id);
    }
    std::thread::sleep(Duration::from_millis(700));
    assert_eq!(live.get("state")["needs"], 1);
    assert!(!folders.work.path().join("note.txt").exists());
    live.answer(&ask, "deny");
    assert_eq!(live.of("ask_closed")["why"], "answered");
    live.until(is("steered", "m2"));
    assert_eq!(live.of("result")["result"], "Fine.");
    assert!(!folders.work.path().join("note.txt").exists() && last(&asked).contains("allow it, always"));
    let said = live.close();
    // Each "holding" came to its end, and nothing else was asked.
    for id in ["m2", "m3"] {
        assert!(said.iter().any(|e| e["type"] == "steered" && e["id"] == id), "{id}");
    }
    assert_eq!(said.iter().filter(|e| e["type"] == "ask").count(), 1);
}

#[test]
fn a_question_and_a_plan_wait_for_the_person() {
    let (url, asked) = model(vec![
        tool("AskUserQuestion", json!({"questions": [{"header": "Colour", "question": "Which one?", "options": [{"label": "Blue", "description": "calm"}, {"label": "Red", "description": "loud", "closes": true}]}, {"header": "Name", "question": "And its name?", "options": [{"label": "Ada", "description": ""}, {"label": "Bo", "description": ""}]}]})),
        tool("ExitPlanMode", json!({"plan": "1. Paint it"})),
        text("Painted."),
    ]);
    let folders = folders(&url);
    let mut live = Live::start(&folders, &["--permission-mode", "plan"]);
    live.user("m1", "paint");
    let ask = live.of("ask");
    assert_eq!((ask["kind"].as_str(), ask["questions"][0]["options"][1]["label"].as_str()), (Some("question"), Some("Red")), "{ask}");
    assert!(ask["questions"][0]["options"][1]["closes"].is_null(), "only Meccha's own questions say so: {ask}");
    live.send(json!({"type": "answer", "id": ask["id"], "answers": [{"labels": ["Green"]}]}));
    live.send(json!({"type": "answer", "id": ask["id"], "answers": [{"labels": ["Blue"]}, {"labels": [], "other": "Zoë 🎨"}]}));
    let ask = live.of("ask");
    assert!(last(&asked).contains("Blue") && last(&asked).contains("Zoë 🎨"));
    assert_eq!((ask["kind"].as_str(), ask["text"].as_str()), (Some("plan"), Some("1. Paint it")), "{ask}");
    live.answer(&ask, "allow");
    assert_eq!(live.of("result")["result"], "Painted.");
    assert_eq!(live.get("state")["mode"], "default");
    live.close();
}

#[test]
fn messages_steer_wait_and_come_back_and_a_turn_stops() {
    let asked: Asked = Asked::default();
    let seen = asked.clone();
    // What it says goes by what it heard last: a steered command may end by
    // itself and be told in a request of its own.
    let url = model_for_each(move |request| {
        seen.lock().unwrap().push(request.to_string());
        let said = [("heron begins", None), ("heron turns left", Some("First done.")), ("heron comes later", Some("Second done.")), ("heron begins again", None), ("heron goes on", Some("Third done."))];
        let latest = said.iter().filter_map(|(word, answer)| Some((request.rfind(word)?, answer))).max_by_key(|(at, _)| *at);
        match latest {
            Some((_, Some(answer))) => text(answer),
            _ => tool("Bash", json!({"command": LONG})),
        }
    });
    let folders = folders(&url);
    let mut live = Live::start(&folders, FREE);
    live.user("m1", "heron begins");
    live.until(|e| e["type"] == "assistant");
    live.send(json!({"type": "user", "id": "m2", "text": "heron comes later", "when": "next"}));
    assert_eq!(live.of("queue")["ids"], json!(["m2"]));
    live.send(json!({"type": "user", "id": "m3", "text": "heron never comes", "when": "next"}));
    assert_eq!(live.of("queue")["ids"], json!(["m2", "m3"]));
    live.send(json!({"type": "unqueue", "id": "m3"}));
    assert_eq!(live.of("queue")["ids"], json!(["m2"]));
    live.user("m4", "heron turns left");
    live.until(is("steered", "m4"));
    assert_eq!(live.of("result")["result"], "First done.");
    assert!(last(&asked).contains("heron turns left"));
    live.until(is("turn", "m2"));
    // A message is said once, and each turn counts its own.
    assert!(!live.said.iter().any(|e| e["message"].as_str().is_some_and(|words| words.starts_with("Steer"))));
    let result = live.of("result");
    assert!(result["result"] == "Second done." && result["usage"]["input_tokens"] == result["num_turns"], "{result}");
    assert!(last(&asked).contains("heron comes later") && !asked.lock().unwrap().iter().any(|a| a.contains("heron never comes")));
    live.user("m5", "heron begins again");
    live.until(|e| e["type"] == "assistant");
    let began = Instant::now();
    live.send(json!({"type": "interrupt"}));
    assert_eq!(live.of("result")["subtype"], "interrupted");
    assert!(began.elapsed() < Duration::from_secs(8), "{:?}", began.elapsed());
    live.user("m6", "heron goes on");
    live.until(is("turn", "m6"));
    assert_eq!(live.of("result")["result"], "Third done.");
    live.close();
}

/// A hook that takes its time is what stands before each request from now on:
/// the first file is there once it runs, and it ends when the second is gone.
fn held_before_the_request(folders: &Folders) -> (std::path::PathBuf, std::path::PathBuf) {
    let (begun, hold) = (folders.config.path().join("begun"), folders.config.path().join("hold"));
    #[cfg(unix)]
    let command = format!("touch '{}'; while [ -e '{}' ]; do sleep 0.1; done", begun.display(), hold.display());
    #[cfg(windows)]
    let command = format!("Set-Content '{}' ''; while (Test-Path '{}') {{ Start-Sleep -Milliseconds 100 }}", begun.display(), hold.display());
    let hooks = json!({"hooks": {"UserPromptSubmit": [{"hooks": [{"type": "command", "command": command}]}]}});
    std::fs::write(folders.config.path().join("settings.json"), hooks.to_string()).unwrap();
    std::fs::write(&hold, "").unwrap();
    (begun, hold)
}

/// What the model never got is with the person again, once: the next request
/// knows nothing of it.
#[test]
fn a_message_stopped_before_its_first_request_comes_back() {
    let (url, asked) = model(vec![text("Done.")]);
    let folders = folders(&url);
    let (begun, hold) = held_before_the_request(&folders);
    let mut live = Live::start(&folders, FREE);
    live.user("m1", "heron begins");
    live.until(is("turn", "m1"));
    soon("the hook runs", || begun.exists());
    live.send(json!({"type": "interrupt"}));
    let event = live.until(|e| e["type"] == "draft" || e["type"] == "result");
    assert_eq!((&event["type"], &event["text"]), (&json!("draft"), &json!("heron begins")), "{event}");
    assert_eq!(live.of("result")["subtype"], "not_sent");
    assert!(asked.lock().unwrap().is_empty());
    std::fs::remove_file(&hold).unwrap();
    live.user("m2", "heron goes on");
    live.until(is("turn", "m2"));
    assert_eq!(live.of("result")["result"], "Done.");
    assert!(last(&asked).contains("heron goes on") && !last(&asked).contains("heron begins"));
    live.close();
}

/// A stop can be quicker than the turn it is meant for. What is written after
/// it is not stopped by it.
#[test]
fn a_stop_before_the_turn_begins_counts() {
    let (url, asked) = model(vec![text("Done.")]);
    let folders = folders(&url);
    let first = [
        json!({"type": "user", "id": "m1", "text": "heron begins"}),
        json!({"type": "user", "id": "m2", "text": "heron turns left", "when": "next"}),
        json!({"type": "interrupt"}),
        json!({"type": "user", "id": "m3", "text": "heron goes on"}),
    ];
    let mut live = Live::told(&folders, FREE, &[], &first);
    live.until(is("turn", "m1"));
    let ends = |e: &Value| e["type"] == "draft" || e["type"] == "result" || e["type"] == "steered";
    let mut event = live.until(ends);
    // The stop can come before the second message is in the turn: then that
    // one waits, and goes with what is written next.
    let joined = is("steered", "m2")(&event);
    if joined {
        event = live.until(ends);
    }
    let back = if joined { "heron begins\n\nheron turns left" } else { "heron begins" };
    assert_eq!((&event["type"], &event["text"]), (&json!("draft"), &json!(back)), "{event}");
    assert_eq!(live.of("result")["subtype"], "not_sent");
    live.until(is("turn", if joined { "m3" } else { "m2" }));
    assert_eq!(live.of("result")["result"], "Done.");
    assert!(asked.lock().unwrap().iter().all(|request| request.contains("heron goes on") && !request.contains("heron begins") && request.contains("heron turns left") != joined));
    // A stop while nothing waits is for nothing that comes later.
    live.send(json!({"type": "interrupt"}));
    live.user("m4", "heron comes later");
    live.until(is("turn", "m4"));
    assert_eq!(live.of("result")["result"], "Done.");
    live.close();
}

#[test]
fn a_mode_counts_at_once() {
    let (url, _asked) = model(vec![
        tool("Write", json!({"file_path": "a.txt", "content": "a"})),
        tool("Write", json!({"file_path": "b.txt", "content": "b"})),
        text("Both are there."),
    ]);
    let folders = folders(&url);
    let mut live = Live::start(&folders, &[]);
    let state = live.of("state");
    assert_eq!((state["mode"].as_str(), state["model"].as_str()), (Some("default"), Some("test")), "{state}");
    assert!(state["modes"].as_array().unwrap().contains(&json!("plan")) && state["context"]["window"].as_u64().unwrap() > 0, "{state}");
    let context = &state["context"];
    let parts: u64 = context["parts"].as_array().unwrap().iter().map(|p| p["tokens"].as_u64().unwrap()).sum();
    assert!(parts == context["used"].as_u64().unwrap() && context["compacts_at"].as_u64().unwrap() <= context["window"].as_u64().unwrap() * 4 / 5, "{context}");
    live.user("m1", "two files");
    let ask = live.of("ask");
    live.send(json!({"type": "set", "mode": "acceptEdits", "model": "other", "effort": "high"}));
    live.until(|e| e["type"] == "state" && e["mode"] == "acceptEdits");
    live.answer(&ask, "allow");
    // No second question.
    let next = live.until(|e| e["type"] == "ask" || e["type"] == "result");
    assert_eq!(next["result"], "Both are there.", "{next}");
    let state = live.get("state");
    assert_eq!((state["model"].as_str(), state["effort"].as_str()), (Some("other"), Some("high")), "{state}");
    assert!(folders.work.path().join("b.txt").exists());
    live.send(json!({"type": "set", "mode": "whatever"}));
    live.until(|e| e["status"] == "notice" && e["message"].as_str().unwrap().contains("mode is unchanged"));
    live.close();
}

/// Full autonomy: switched in the app it counts in the turn that runs, the
/// result says what was left and decided, and an agent's shell gets nothing.
#[test]
fn full_autonomy_is_the_persons_to_switch_and_told_in_the_state_and_the_result() {
    let question = |words: &str| json!({"questions": [{"header": "Colour", "question": words, "options": [{"label": "Blue"}, {"label": "Green"}]}]});
    let (url, asked) = model(vec![
        tool("AskUserQuestion", question("Which colour?")),
        tool("AskUserQuestion", question("Which shade?")),
        text("I took a dark blue."),
        text("Nothing more."),
    ]);
    let folders = folders(&url);
    let mut live = Live::start(&folders, &[]);
    let state = live.of("state");
    assert_eq!(state["autonomy"], "ask", "{state}");
    live.user("m1", "paint it");
    let ask = live.of("ask");
    assert_eq!(ask["autonomy"], "decided", "{ask}");
    live.send(json!({"type": "set", "autonomy": "full"}));
    // The open question is the agent's to decide now, and there is no second.
    // The state is told five times a second at most: the turn may end first.
    let end = live.until(|e| e["type"] == "ask" || e["type"] == "result");
    assert_eq!(live.get("state")["autonomy"], "full");
    assert!(live.said.iter().any(|e| e["type"] == "ask_closed" && e["id"] == ask["id"] && e["why"] == "autonomy"));
    assert_eq!(end["account"]["decided"], json!([{"question": "Which colour?"}, {"question": "Which shade?"}]), "{end}");
    assert_eq!(end["result"], "I took a dark blue.", "the app shows the account itself");
    assert!(last(&asked).contains("Yours to decide"), "{}", last(&asked));
    // Null is their setting, which is to be asked.
    live.send(json!({"type": "set", "autonomy": null}));
    live.until(|e| e["type"] == "state" && e["autonomy"] == "ask");
    live.send(json!({"type": "set", "autonomy": "whatever"}));
    live.until(|e| e["status"] == "notice" && e["message"].as_str().unwrap().contains("none of ask, full"));
    // The setting of the page, by the name the app looks for.
    let (_, facts) = live.command("c1", "/config set autonomy full-autonomy");
    assert_eq!(facts["ok"], true, "{facts}");
    assert_eq!(live.get("state")["autonomy"], "full");
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(folders.config.path().join("config.json")).unwrap()).unwrap();
    assert_eq!(saved["computer"]["autonomy"], "full", "{saved}");
    live.close();
    // Saved it is there from the start; the flag wins for one run.
    let mut live = Live::start(&folders, &[]);
    assert_eq!(live.of("state")["autonomy"], "full");
    live.close();
    let mut live = Live::start(&folders, &["--autonomy", "ask"]);
    assert_eq!(live.of("state")["autonomy"], "ask");
    live.close();
    // Not where the shell of an agent started it.
    let mut live = Live::with(&folders, &["--autonomy", "full"], &[("MECCHA_SESSION_ID", "s1")]);
    assert_eq!(live.of("state")["autonomy"], "ask");
    live.send(json!({"type": "set", "autonomy": "full"}));
    live.until(|e| e["status"] == "notice" && e["message"].as_str().unwrap().contains("cannot switch on full autonomy"));
    assert_eq!(live.get("state")["autonomy"], "ask");
    live.close();
}

/// A rule they wrote into the file by hand: named, and in force once they
/// take it.
#[test]
fn a_rule_written_by_hand_counts_once_the_person_takes_it() {
    let (url, _) = model(vec![tool("Bash", json!({"command": "git init one", "description": "Make it"})), text("Made.")]);
    let folders = folders(&url);
    Live::start(&folders, &[]).close();
    std::fs::write(folders.config.path().join("settings.json"), json!({"permissions": {"allow": ["Bash(git init:*)"]}}).to_string()).unwrap();
    let mut live = Live::start(&folders, &[]);
    live.until(|e| e["status"] == "notice" && e["message"].as_str().unwrap().contains("left out: allows Bash(git init:*)"));
    live.send(json!({"type": "command", "id": "c1", "line": "/security settings"}));
    let ask = live.of("ask");
    assert!(ask["text"].as_str().unwrap().contains("allows Bash(git init:") && ask["questions"][0]["options"][1]["label"] == "Take them", "{ask}");
    live.send(json!({"type": "answer", "id": ask["id"], "answers": [{"labels": ["Take them"]}]}));
    let (said, _) = live.output("c1");
    assert!(said.contains("Taken"), "{said}");
    live.close();
    let mut live = Live::start(&folders, &["--permission-mode", "default"]);
    let (said, _) = live.command("c3", "/security settings");
    assert!(said.contains("nothing is left out"), "{said}");
    live.user("m1", "make it");
    live.of("result");
    assert!(folders.work.path().join("one").exists());
    live.close();
}

/// A command somebody is asked about when they switch it on: it runs, and
/// what they had chosen before comes back.
#[test]
fn an_open_permission_goes_ahead_when_full_autonomy_is_switched_on() {
    let (url, _) = model(vec![tool("Bash", json!({"command": "git init one", "description": "Make it"})), text("Made."), tool("Bash", json!({"command": "git init two"})), text("Not made.")]);
    let folders = folders(&url);
    let mut live = Live::start(&folders, &["--permission-mode", "default"]);
    live.user("m1", "make it");
    let ask = live.of("ask");
    assert_eq!((ask["kind"].as_str(), ask["autonomy"].as_str()), (Some("permission"), Some("runs")), "{ask}");
    live.send(json!({"type": "set", "autonomy": "full"}));
    assert_eq!(live.of("ask_closed")["why"], "autonomy");
    live.of("result");
    assert!(folders.work.path().join("one").exists());
    let state = live.get("state");
    assert_eq!((state["autonomy"].as_str(), state["mode"].as_str()), (Some("full"), Some("default")), "{state}");
    // Choosing a mode that asks ends it.
    live.send(json!({"type": "set", "mode": "default"}));
    live.until(|e| e["type"] == "state" && e["autonomy"] == "ask");
    live.user("m2", "more");
    let ask = live.of("ask");
    live.answer(&ask, "deny");
    live.of("result");
    assert!(!folders.work.path().join("two").exists());
    live.close();
}

/// What becomes of an open plan in full autonomy is told again when a mode
/// changes it, and one that was said to wait does wait.
#[test]
fn an_open_plan_goes_ahead_only_when_that_was_said_before() {
    let begin = || {
        let (url, _) = model(vec![tool("ExitPlanMode", json!({"plan": "1. Paint it"})), text("Painted.")]);
        let folders = folders(&url);
        let mut live = Live::start(&folders, &["--permission-mode", "plan"]);
        live.user("m1", "paint");
        let ask = live.of("ask");
        assert_eq!((ask["kind"].as_str(), ask["autonomy"].as_str()), (Some("plan"), Some("waits")), "{ask}");
        (folders, live, ask)
    };
    let (_folders, mut live, ask) = begin();
    live.send(json!({"type": "set", "autonomy": "full"}));
    live.send(json!({"type": "set", "mode": "bypassPermissions"}));
    live.until(|e| e["type"] == "state" && e["mode"] == "bypassPermissions" && e["autonomy"] == "full");
    std::thread::sleep(Duration::from_millis(500));
    live.get("state");
    assert!(!live.said.iter().any(|e| e["type"] == "ask_closed"), "it was said to wait");
    live.answer(&ask, "allow");
    assert_eq!(live.of("ask_closed")["why"], "answered");
    assert_eq!(live.of("result")["result"], "Painted.");
    live.close();
    let (_folders, mut live, ask) = begin();
    live.send(json!({"type": "set", "mode": "default"}));
    let again = live.of("ask");
    assert_eq!((&again["id"], again["autonomy"].as_str(), again["text"].as_str()), (&ask["id"], Some("runs"), Some("1. Paint it")), "{again}");
    live.send(json!({"type": "set", "autonomy": "full"}));
    assert_eq!(live.of("ask_closed")["why"], "autonomy");
    assert_eq!(live.of("result")["result"], "Painted.");
    live.close();
}

#[test]
fn commands_print_ask_and_say_how_they_ended() {
    let (url, asked) = model(vec![text("Hello."), text("Again.")]);
    let folders = folders(&url);
    let mut live = Live::start(&folders, &[]);
    let (help, done) = live.command("c1", "/help all");
    assert!(help.contains("| /rewind") && done["data"]["kind"] == "help" && done["ok"] == true, "{help}");
    let (said, done) = live.command("c2", "/nosuchthing");
    assert!(said.contains("nosuchthing") && done["ok"] == false, "{said}");
    let (printed, done) = live.command("c3", "!echo grüße 日本");
    assert!(printed.trim().starts_with("```") && printed.contains("\ngrüße 日本\n") && done["ok"] == true, "{printed}");
    assert_eq!((&done["data"]["kind"], &done["data"]["exit_code"]), (&json!("shell"), &json!(0)), "{done}");
    let (_, done) = live.command("c4", "!exit 3");
    assert_eq!((&done["ok"], &done["data"]["exit_code"]), (&json!(false), &json!(3)), "{done}");
    // What a page offers is a command line.
    let (said, done) = live.command("c5", "/permissions");
    assert!(said.contains("### Modes"), "{said}");
    let mode = rows(&done["data"]["modes"]).iter().find(|m| m["mode"] == "plan").unwrap_or_else(|| panic!("{done}")).clone();
    assert_eq!(live.command("c5a", line(&mode, 0)).1["ok"], true);
    assert_eq!(live.get("state")["mode"], "plan");
    assert_eq!(live.command("c5b", "/permissions allow Bash(ls *)").1["ok"], true);
    let (_, done) = live.command("c5c", "/permissions");
    let rule = rows(&done["data"]["rules"]).iter().find(|r| r["rule"] == "Bash(ls *)").unwrap_or_else(|| panic!("{done}")).clone();
    assert_eq!(live.command("c5d", line(&rule, 0)).1["ok"], true);
    assert!(!live.command("c5e", "/permissions").1["data"].to_string().contains("Bash(ls *)"));
    let commands = live.get("commands");
    assert!(commands.as_array().unwrap().iter().any(|c| c["name"].as_str().unwrap().contains("rewind")), "{commands}");
    // A prompt that is taken back comes as a draft.
    live.user("m1", "say hello");
    live.of("result");
    assert!(last(&asked).contains("grüße 日本"), "the model knows what the person ran");
    let (_, done) = live.command("c6", "/rewind");
    let point = done["data"]["points"][0].clone();
    assert_eq!(point["prompt"], "say hello", "{done}");
    // Without the last word it asks.
    live.send(json!({"type": "command", "id": "c6a", "line": format!("/rewind {}", point["id"].as_str().unwrap())}));
    let ask = live.of("ask");
    assert_eq!(ask["kind"], "question", "{ask}");
    // One of its answers only closes it.
    let closes: Vec<&Value> = rows(&ask["questions"][0]["options"]).iter().filter(|o| o["closes"] == true).map(|o| &o["label"]).collect();
    assert_eq!(closes, ["Never mind"], "{ask}");
    live.answer(&ask, "deny");
    live.output("c6a");
    live.send(json!({"type": "command", "id": "c6b", "line": line(&point, 0)}));
    assert_eq!(live.of("draft")["text"], "say hello");
    assert_eq!(live.output("c6b").1["ok"], true);
    assert_eq!(live.command("c6c", line(&point, 0)).1["ok"], false, "the point is gone");
    let before = live.get("state")["session_id"].clone();
    live.command("c7", "/clear");
    assert_ne!(live.get("state")["session_id"], before);
    assert_eq!(live.command("c8", "/exit").1["done"], true);
    live.close();
}

fn rows(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_else(|| panic!("no list: {value}"))
}

/// The command line of a row's action.
fn line(row: &Value, at: usize) -> &str {
    row["actions"][at]["line"].as_str().unwrap_or_else(|| panic!("no action {at}: {row}"))
}

/// Markdown for a proportional font: nothing of a terminal in it.
fn is_clean(command: &str, said: &str) {
    let mut fenced = false;
    for row in said.lines() {
        if row.trim_start().starts_with("```") {
            fenced = !fenced;
            continue;
        }
        assert!(!row.contains('\u{1b}'), "{command}: colours: {row:?}");
        if fenced {
            continue;
        }
        assert!(!row.chars().any(|c| ('\u{2500}'..='\u{259f}').contains(&c)), "{command}: drawn: {row:?}");
        assert!(!row.trim().contains("   "), "{command}: padded: {row:?}");
        for key in ["ctrl+", "shift+tab", "esc to", "enter to", "tab to"] {
            assert!(!row.contains(key), "{command}: a key: {row:?}");
        }
    }
    assert!(!fenced, "{command}: a fence stays open: {said}");
}

#[test]
fn every_command_speaks_markdown_and_gives_its_facts() {
    let (url, _asked) = model(vec![
        tool("TodoWrite", json!({"todos": [{"content": "Write it", "status": "in_progress", "activeForm": "Writing it"}, {"content": "Read it", "status": "pending", "activeForm": "Reading it"}]})),
        tool("Write", json!({"file_path": "note.txt", "content": "one\n"})),
        text("Written."),
    ]);
    let folders = folders(&url);
    let git = |args: &[&str]| assert!(Command::new("git").args(args).current_dir(folders.work.path()).output().unwrap().status.success());
    git(&["init", "-q"]);
    let mut live = Live::start(&folders, FREE);
    live.user("m1", "write a note");
    live.of("result");
    let commands = [
        ("/help", "help"), ("/help all", "help"), ("/help mission", "help"), ("/status", "status"), ("/context", "context"), ("/cost", "usage"), ("/model", "models"),
        ("/permissions", "permissions"), ("/config", "config"), ("/config voice", "config"), ("/skills", "skills"), ("/agents", "agents"), ("/plugins", ""), ("/mcp", ""), ("/hooks", ""),
        ("/security", "security"), ("/security secrets", ""), ("/security audit", ""), ("/swarm", "swarm"), ("/browser", "browser"), ("/polish", "polish"), ("/appearance", "appearance"),
        ("/voice settings", ""), ("/notify", "notify"), ("/inbox", "inbox"), ("/inbox history", "inbox"), ("/inbox who", ""), ("/checkpoints", "checkpoints"), ("/rewind", "rewind"),
        ("/diff", "diff"), ("/sessions", "sessions"), ("/resume", ""), ("/doctor", "doctor"), ("/tasks", ""), ("/todos", "todos"), ("/subagents", ""), ("/org", ""), ("/mission", ""),
        ("/mission decisions", ""), ("/mission held", ""), ("/mission config", "mission_settings"), ("/catchup", ""), ("/digest", ""), ("/transcript", "transcript"), ("/workflow", "workflow"), ("/rename Notes", "name"), ("/export notes.md", "export"), ("/copy all", "copy"), ("/memory index", ""), ("/memory open", ""),
        ("/memory credit", ""), ("/memory inbox", ""), ("/provider now", "provider"), ("/undo", "restored"),
    ];
    for (at, (command, kind)) in commands.iter().enumerate() {
        let (said, done) = live.command(&format!("c{at}"), command);
        is_clean(command, &said);
        assert!(!said.trim().is_empty(), "{command} said nothing: {done}");
        assert!(done.get("needs_terminal").is_none() && done["markdown"] == "", "{command}: {done}");
        assert!(kind.is_empty() || done["data"]["kind"] == *kind, "{command}: {} not {kind}\n{said}", done["data"]);
    }
    live.close();
}

#[test]
fn what_a_page_does_is_a_command_line() {
    let (url, _asked) = model(vec![tool("Write", json!({"file_path": "note.txt", "content": "one\n"})), text("Written.")]);
    let folders = folders(&url);
    let mut live = Live::start(&folders, FREE);
    // Remembered, read, changed, forgotten, and taken back.
    assert_eq!(live.command("a1", "#Prefer tabs").1["ok"], true);
    let memory = |live: &mut Live, id: &str| live.command(id, "/memory").1["data"].clone();
    let found = |data: &Value, text: &str| rows(&data["items"]).iter().find(|i| i["text"].as_str().unwrap().contains(text)).cloned();
    let now = memory(&mut live, "a2");
    let item = found(&now, "Prefer tabs").unwrap_or_else(|| panic!("{now}"));
    assert!(live.command("a3", line(&item, 0)).0.contains("Prefer tabs"));
    let change = format!("{}Prefer spaces", item["change"].as_str().unwrap());
    assert_eq!(live.command("a4", &change).1["ok"], true);
    let item = found(&memory(&mut live, "a5"), "Prefer spaces").unwrap();
    let forget = rows(&item["actions"]).iter().find(|a| a["label"] == "Forget").unwrap()["line"].as_str().unwrap().to_string();
    assert_eq!(live.command("a6", &forget).1["ok"], true);
    assert_eq!(live.command("a7", &forget).1["ok"], false, "it is gone");
    assert_eq!(live.command("a8", "/memory undo").1["ok"], true);
    assert!(found(&memory(&mut live, "a9"), "Prefer spaces").is_some());
    // A setting.
    let (_, done) = live.command("b1", "/config");
    let polish = rows(&done["data"]["settings"]).iter().find(|s| s["actions"].to_string().contains("/config set") && s["name"].as_str().unwrap().contains("polish")).unwrap_or_else(|| panic!("{done}")).clone();
    let other = rows(&polish["actions"]).iter().find(|a| a["label"] != polish["value"]).unwrap().clone();
    assert_eq!(live.command("b2", other["line"].as_str().unwrap()).1["ok"], true);
    assert_eq!(live.command("b3", "/config set nothing on").1["ok"], false);
    assert_eq!(live.command("b4", "/polish off").1["ok"], true);
    // Back to before a message, files and all.
    live.user("m1", "write a note");
    live.of("result");
    let (_, done) = live.command("d1", "/rewind");
    let point = done["data"]["points"][0].clone();
    assert!(point["files"][0]["created"] == true && point["changes"] == 1, "{point}");
    let act = |label: &str| rows(&point["actions"]).iter().find(|a| a["label"] == label).unwrap_or_else(|| panic!("{point}"))["line"].as_str().unwrap().to_string();
    let (said, _) = live.command("d2", &act("Show what changed"));
    assert!(said.contains("+one"), "{said}");
    assert_eq!(live.command("d3", &act("Conversation and files")).1["ok"], true);
    assert!(!folders.work.path().join("note.txt").exists());
    live.close();
}

#[test]
fn what_helpers_propose_is_kept_only_when_the_person_says_so() {
    let (url, _asked) = model(vec![text("Hello.")]);
    let folders = folders(&url);
    // A memory the team commits stays in the project.
    let inbox = folders.work.path().join(".meccha/memory/inbox");
    std::fs::create_dir_all(&inbox).unwrap();
    std::fs::write(folders.work.path().join(".meccha/memory/INDEX.md"), "# Memory\n").unwrap();
    for args in [&["init", "-q"][..], &["add", ".meccha/memory/INDEX.md"]] {
        assert!(Command::new("git").args(args).current_dir(folders.work.path()).output().unwrap().status.success());
    }
    let propose = |name: &str, value: &str| {
        let proposal = json!({"by": "w-T1", "ts": "2026-12-30T10:00:00Z", "action": "claim", "input": {"key": name, "value": value}});
        std::fs::write(inbox.join(format!("w-t1-{name}.json")), proposal.to_string()).unwrap();
    };
    propose("db.port", "5433");
    propose("db.name", "shop");
    let mut live = Live::start(&folders, FREE);
    let (said, done) = live.command("a1", "/memory inbox");
    is_clean("/memory inbox", &said);
    let proposals = rows(&done["data"]["proposals"]).to_vec();
    assert_eq!((done["data"]["kind"].as_str(), proposals.len()), (Some("memory_inbox"), 2), "{done}");
    assert_eq!(live.command("a2", "/memory inbox").1["data"]["proposals"].as_array().unwrap().len(), 2, "looking keeps nothing");
    let port = proposals.iter().find(|p| p["text"] == "db.port: 5433").unwrap_or_else(|| panic!("{done}"));
    let name = proposals.iter().find(|p| p["text"] == "db.name: shop").unwrap();
    assert_eq!(live.command("a3", "/memory accept 000000").1["ok"], false);
    assert_eq!(live.command("a4", line(port, 0)).1["ok"], true);
    assert_eq!(live.command("a5", line(name, 1)).1["ok"], true);
    let (_, open) = live.command("a6", "/memory open");
    let claims = rows(&open["data"]["claims"]);
    assert_eq!(claims.iter().map(|c| c["key"].as_str().unwrap()).collect::<Vec<_>>(), ["db.port"], "{open}");
    assert_eq!(open["data"]["proposals"], 0);
    let (_, found) = live.command("a7", "/memory search port");
    assert!(rows(&found["data"]["found"]).iter().any(|hit| hit["text"].as_str().unwrap().contains("5433")), "{found}");
    live.close();
}

#[test]
fn hooks_say_where_they_come_from_and_sign_ins_are_a_setting() {
    let (url, _asked) = model(vec![text("Hello.")]);
    let folders = folders(&url);
    let hooks = json!({"hooks": {"PreToolUse": [{"matcher": "Bash", "hooks": [{"type": "command", "command": "echo checked"}]}]}});
    std::fs::write(folders.config.path().join("settings.json"), hooks.to_string()).unwrap();
    let mut live = Live::start(&folders, FREE);
    let (said, done) = live.command("a1", "/hooks");
    is_clean("/hooks", &said);
    let hook = &rows(&done["data"]["list"])[0];
    assert_eq!((hook["event"].as_str(), hook["matcher"].as_str(), hook["runs"].as_str()), (Some("PreToolUse"), Some("Bash"), Some("echo checked")), "{done}");
    assert!(hook["from"].as_str().is_some_and(|from| from.ends_with("settings.json")), "{done}");
    assert_eq!(live.command("a2", "/browser").1["data"]["keeps_logins"], true);
    assert_eq!(live.command("a3", "/config set browser-sign-ins keep-none").1["ok"], true);
    assert_eq!(live.command("a4", "/browser").1["data"]["keeps_logins"], false);
    live.close();
    let mut later = Live::start(&folders, FREE);
    assert_eq!(later.command("b1", "/browser").1["data"]["keeps_logins"], false, "in later sessions too");
    later.close();
}

#[test]
fn a_clearer_wording_is_shown_before_it_is_sent() {
    let (url, asked) = model(vec![text("Done.")]);
    let folders = folders(&url);
    let config = folders.config.path().join("config.json");
    std::fs::write(&config, std::fs::read_to_string(&config).unwrap().replace("\"polish\":\"off\"", "\"polish\":\"preview\"")).unwrap();
    let mut live = Live::start(&folders, FREE);
    let choose = |live: &mut Live, id: &str, label: &str| {
        live.user(id, HASTY);
        let ask = live.of("ask");
        assert_eq!((&ask["kind"], &ask["about"], &ask["polished"], &ask["original"]), (&json!("question"), &json!("polish"), &json!(CLEAR), &json!(HASTY)), "{ask}");
        let labels: Vec<&Value> = rows(&ask["questions"][0]["options"]).iter().map(|option| &option["label"]).collect();
        assert_eq!(labels, ["Send polished", "Edit polished", "Send as typed"]);
        live.send(json!({"type": "answer", "id": ask["id"], "answers": [{"labels": [label]}]}));
    };
    choose(&mut live, "m1", "Edit polished");
    assert_eq!(live.of("draft")["text"], CLEAR);
    assert_eq!(live.of("result")["subtype"], "not_sent");
    assert!(asked.lock().unwrap().is_empty());
    // What the person has edited is theirs: it is not asked about again.
    live.user("m2", "Fix the login page today pls");
    assert_eq!(live.until(|event| event["type"] == "result" || event["type"] == "ask")["result"], "Done.");
    assert!(last(&asked).contains("Fix the login page today pls"));
    choose(&mut live, "m3", "Send as typed");
    live.of("result");
    assert!(last(&asked).contains(HASTY) && !last(&asked).contains(CLEAR));
    choose(&mut live, "m4", "Send polished");
    live.of("result");
    assert!(last(&asked).contains(CLEAR));
    live.close();
}

/// Whoever answers a `result` at once is quicker than Meccha is done with the
/// turn: that is a prompt of its own. One sent just before it is a remark that
/// no reply took in any more: it is not lost, and goes out as typed.
#[test]
fn a_message_at_the_moment_of_the_result_is_neither_lost_nor_misread() {
    let (url, asked) = model(vec![text("Done.")]);
    let folders = folders(&url);
    let config = folders.config.path().join("config.json");
    std::fs::write(&config, std::fs::read_to_string(&config).unwrap().replace("\"polish\":\"off\"", "\"polish\":\"preview\"")).unwrap();
    let points = folders.config.path().join("result");
    std::fs::create_dir(&points).unwrap();
    let hold = |point: &str| std::fs::write(points.join(point), "").unwrap();
    let held = |point: &str| points.join(format!("{point}.held"));
    let mut live = Live::start(&folders, FREE);
    let typed = |live: &mut Live| {
        let ask = live.until(|event| event["type"] == "ask" || event["type"] == "result");
        assert_eq!((&ask["type"], &ask["about"], &ask["original"]), (&json!("ask"), &json!("polish"), &json!(HASTY)), "{ask}");
        live.send(json!({"type": "answer", "id": ask["id"], "answers": [{"labels": ["Send as typed"]}]}));
    };

    // The result is out, the turn is not over yet.
    hold("after");
    live.user("m1", HASTY);
    typed(&mut live);
    assert_eq!(live.of("result")["result"], "Done.");
    soon("the turn is held after its result", || held("after").exists());
    live.user("m2", HASTY);
    live.until(|event| event["type"] == "queue" && event["ids"] == json!(["m2"]));
    std::fs::remove_file(held("after")).unwrap();
    live.until(is("turn", "m2"));

    // The model is done, the result is not out yet.
    hold("before");
    typed(&mut live);
    soon("the turn is held before its result", || held("before").exists());
    live.user("m3", "and the page behind it");
    live.until(|event| event["type"] == "queue" && event["ids"] == json!(["m3"]));
    assert!(!last(&asked).contains("and the page behind it"));
    std::fs::remove_file(held("before")).unwrap();
    assert_eq!(live.of("result")["result"], "Done.");
    live.until(is("turn", "m3"));
    assert_eq!(live.until(|event| event["type"] == "ask" || event["type"] == "result")["result"], "Done.");
    assert!(last(&asked).contains("and the page behind it"));
    live.close();
}

/// A skill that is made is a command at once, while the turn still runs; what
/// the person adds beside the session is there too, and `/reload` brings the
/// rest of it.
#[test]
fn a_new_skill_is_a_command_while_the_turn_still_runs() {
    let gate = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (open, asked) = (gate.clone(), AtomicUsize::new(0));
    let skill = |name: &str| format!("---\nname: {name}\ndescription: Knows the {name}\n---\nLook at the {name}.");
    let content = skill("tide");
    let url = model_for_each(move |_| {
        if asked.fetch_add(1, Ordering::SeqCst) == 0 {
            return tool("Write", json!({"file_path": ".meccha/skills/tide/SKILL.md", "content": content}));
        }
        let began = Instant::now();
        while !open.load(Ordering::SeqCst) && began.elapsed() < PATIENCE {
            std::thread::sleep(Duration::from_millis(10));
        }
        text("Made.")
    });
    let folders = folders(&url);
    let put = |path: &str, text: &str| {
        let path = folders.config.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    let mut live = Live::start(&folders, FREE);
    let named = |list: &Value, name: &str| rows(list).iter().find(|c| c["name"] == name).cloned();
    assert!(named(&live.get("commands"), "/tide").is_none());
    live.user("m1", "make a skill for the tides");
    let state = live.until(|event| event["type"] == "state" && event["new_skills"] == json!(["tide"]));
    assert!(state["abilities"].as_u64().unwrap() > 0, "{state}");
    let row = named(&live.get("commands"), "/tide").expect("it is a command in the middle of the turn");
    assert!(row["kind"] == "skill" && row["plugin"].is_null() && row["changed"].as_u64().unwrap() > 0 && row["description"] == "Knows the tide", "{row}");
    // What the person puts there is seen without a turn; a command of theirs
    // comes with a reload, which waits for nothing.
    put("skills/ebb/SKILL.md", &skill("ebb"));
    assert!(named(&live.get("commands"), "/ebb").is_some());
    put("commands/go.md", "Go out with the tide.");
    let (said, done) = live.command("r1", "/reload");
    is_clean("/reload", &said);
    assert!(done["data"]["kind"] == "reload" && done["data"]["new"] == json!(["/go"]) && done["data"]["gone"] == json!([]) && done["data"]["waits"] == json!([]), "{done}");
    let list = live.get("commands");
    assert!(named(&list, "/go").is_some() && named(&list, "/tide").is_some() && named(&list, "/ebb").is_some(), "{list}");
    assert!(rows(&named(&list, "/reload").unwrap()["aliases"]).contains(&json!("/reload-plugins")));
    assert!(!live.said.iter().any(|event| event["type"] == "result"), "the turn still runs");
    gate.store(true, Ordering::SeqCst);
    live.of("result");
    // Gone is gone, and a folder that changed behind Meccha's back waits for
    // the person, while what was in use stays in use.
    std::fs::remove_file(folders.config.path().join("commands/go.md")).unwrap();
    let other = folders.work.path().join(".meccha/skills/reef");
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(other.join("SKILL.md"), skill("reef")).unwrap();
    let (said, done) = live.command("r2", "/reload-skills");
    assert!(done["data"]["gone"] == json!(["/go"]) && rows(&done["data"]["waits"]).contains(&json!("skills")) && said.contains("/security trust"), "{said}\n{done}");
    let list = live.get("commands");
    assert!(named(&list, "/tide").is_some() && named(&list, "/reef").is_none(), "{list}");
    live.close();
}

/// Looking needs no end of the turn: it is answered while the model is silent.
#[test]
fn commands_that_look_are_answered_while_a_turn_runs() {
    let gate = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (open, asked) = (gate.clone(), Arc::new(AtomicUsize::new(0)));
    let count = asked.clone();
    let url = model_for_each(move |_| {
        count.fetch_add(1, Ordering::SeqCst);
        let began = Instant::now();
        while !open.load(Ordering::SeqCst) && began.elapsed() < PATIENCE {
            std::thread::sleep(Duration::from_millis(10));
        }
        text("At last.")
    });
    let folders = folders(&url);
    let mut live = Live::start(&folders, FREE);
    live.user("m1", "take your time");
    live.until(is("turn", "m1"));
    soon("the model is asked", || asked.load(Ordering::SeqCst) > 0);
    // One that changes something waits.
    live.send(json!({"type": "command", "id": "late", "line": "/polish on"}));
    assert_eq!(live.of("queue")["ids"], json!(["late"]));
    let mut took: Vec<(Duration, &str)> = Vec::new();
    for (at, (line, kind)) in [
        ("/status", "status"), ("/context", "context"), ("/help", "help"), ("/tasks", ""), ("/todos", ""), ("/memory", ""), ("/memory search port", ""), ("/mission status", ""), ("/inbox", "inbox"),
        ("/config", "config"), ("/permissions", "permissions"), ("/subagents", ""), ("/skills", "skills"), ("/diff", ""), ("/security", "security"), ("/doctor", "doctor"),
    ].into_iter().enumerate() {
        let began = Instant::now();
        let (said, done) = live.command(&format!("c{at}"), line);
        took.push((began.elapsed(), line));
        is_clean(line, &said);
        assert!(!said.trim().is_empty(), "{line} said nothing: {done}");
        assert!(kind.is_empty() || done["data"]["kind"] == kind, "{line}: {done}");
        if line == "/status" {
            assert!(done["data"]["messages"].as_u64().unwrap() > 0 && done["data"]["context"]["used"].as_u64().unwrap() > 0, "{done}");
        }
    }
    took.sort();
    println!("answered during a turn: typically {:?}, at worst {:?}", took[took.len() / 2].0, took.last().unwrap());
    assert!(took[took.len() / 2].0 < Duration::from_secs(1) && took.last().unwrap().0 < Duration::from_secs(10), "{took:?}");
    assert!(!live.said.iter().any(|event| event["type"] == "result" || event["type"] == "output" && event["id"] == "late"), "the turn still runs");
    gate.store(true, Ordering::SeqCst);
    assert_eq!(live.of("result")["result"], "At last.");
    assert_eq!(live.output("late").1["ok"], true);
    live.close();
}

#[test]
fn only_a_window_it_worked_in_is_brought_forward() {
    let (url, _asked) = model(vec![text("Hello.")]);
    let folders = folders(&url);
    let mut live = Live::start(&folders, FREE);
    for (id, window) in [("w1", json!(77)), ("w2", json!("nonsense")), ("w3", Value::Null)] {
        live.send(json!({"type": "show_window", "id": id, "window": window}));
        let got = live.of("got");
        assert_eq!((got["id"].as_str(), got["what"].as_str(), got.get("value")), (Some(id), Some("show_window"), None), "{got}");
        assert!(got["error"].as_str().unwrap().contains("not worked in this window"), "{got}");
    }
    live.close();
}

/// The app looks for these words to know that this program can do it.
#[test]
fn the_help_names_it() {
    let out = Command::new(env!("CARGO_BIN_EXE_meccha")).args(["live", "--help"]).output().unwrap();
    assert!(out.status.success() && String::from_utf8_lossy(&out.stdout).contains("meccha live"));
}

/// The files under `dir`, with what is in them.
fn files(dir: &std::path::Path) -> Vec<(String, Vec<u8>)> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if entry.file_type().unwrap().is_dir() {
            found.extend(files(&path));
        } else {
            found.push((path.to_string_lossy().into_owned(), std::fs::read(&path).unwrap_or_default()));
        }
    }
    found
}

/// The files under `dir` with one of these pictures in them, as it is or as
/// base64 text. Any other JPEG counts too: it may be a smaller one of them.
#[cfg(debug_assertions)]
fn with_pictures(dir: &std::path::Path, sent: &[String]) -> Vec<String> {
    use base64::Engine as _;
    let mut marks: Vec<Vec<u8>> = vec![b"/9j/4AAQ".to_vec(), b"\xff\xd8\xff\xe0\x00\x10JFIF".to_vec()];
    for picture in sent {
        // From the middle, at a place where three bytes begin.
        let at = picture.len() / 8 * 4;
        let part = &picture[at..at + 64];
        marks.push(part.as_bytes().to_vec());
        marks.push(base64::engine::general_purpose::STANDARD.decode(part).unwrap());
    }
    let has = |bytes: &[u8]| marks.iter().any(|mark| bytes.windows(mark.len()).any(|w| w == mark));
    files(dir).into_iter().filter(|(_, bytes)| has(bytes)).map(|(path, _)| path).collect()
}

/// What the camera shows goes to the model, and into no file: after a turn,
/// a stop in the middle, a sum-up, an export, a kill and the end.
#[test]
#[cfg(debug_assertions)]
fn a_camera_picture_is_sent_and_never_written() {
    let sent: Asked = Asked::default();
    let seen = sent.clone();
    let requests: Asked = Asked::default();
    let all = requests.clone();
    let url = model_for_each(move |request| {
        all.lock().unwrap().push(request.to_string());
        seen.lock().unwrap().extend(request.split("\"data\":\"").skip(1).map(|rest| rest.split('"').next().unwrap().to_string()).filter(|data| data.starts_with("/9j/")));
        let look = json!({"live": "camera"});
        let opens = json!({"live": "camera", "for": [{"name": "wave", "when": "a person waves", "say": "hello"}]});
        let wants = [("heron opens the camera", vec![("Watch", opens)]), ("heron looks again", vec![("Watch", look.clone())]), ("heron works on", vec![("Watch", look), ("Bash", json!({"command": LONG}))]), ("heron rests", vec![])];
        let latest = wants.iter().filter_map(|(words, calls)| Some((request.rfind(words)?, calls))).max_by_key(|(at, _)| *at);
        match latest {
            Some((at, calls)) if !calls.is_empty() && !request[at..].contains("\"tool_result\"") => tools(calls),
            _ => text("The heron has seen it."),
        }
    });
    let folders = folders(&url);
    let config = folders.config.path().join("config.json");
    let mut chosen: Value = serde_json::from_slice(&std::fs::read(&config).unwrap()).unwrap();
    chosen["camera"] = json!(true);
    std::fs::write(&config, chosen.to_string()).unwrap();
    let film = tempfile::tempdir().unwrap();
    let film = film.path().join("room.png");
    // Every place looks different, so that a part of it is known again.
    image::RgbImage::from_fn(640, 480, |x, y| image::Rgb([(x * y / 97) as u8, (x * 3 + y * y / 31) as u8, (y * 5 + x * x / 53) as u8])).save(&film).unwrap();
    let passing = folders.config.path().join("passing");
    std::fs::create_dir(&passing).unwrap();
    let env = [("MECCHA_CAMERA_FILM", film.to_str().unwrap()), ("TMPDIR", passing.to_str().unwrap()), ("TEMP", passing.to_str().unwrap()), ("TMP", passing.to_str().unwrap())];
    let none = |when: &str| {
        let found = with_pictures(folders.config.path(), &sent.lock().unwrap());
        assert!(found.is_empty(), "{when}, the camera's picture is in {found:?}");
        let found = with_pictures(folders.work.path(), &sent.lock().unwrap());
        assert!(found.is_empty(), "{when}, the camera's picture is in {found:?}");
    };

    let mut live = Live::with(&folders, FREE, &env);
    let id = live.get("state")["session_id"].as_str().unwrap().to_string();
    live.user("m1", "heron opens the camera");
    assert_eq!(live.of("result")["result"], "The heron has seen it.");
    let first = sent.lock().unwrap().len();
    assert!(first > 0, "the model got no picture: {}", last(&requests));
    // The search finds what it is for.
    let picture = sent.lock().unwrap()[0].clone();
    let planted = folders.config.path().join("planted");
    use base64::Engine as _;
    for bytes in [picture.as_bytes()[20..].to_vec(), base64::engine::general_purpose::STANDARD.decode(&picture).unwrap()[20..].to_vec()] {
        std::fs::write(&planted, bytes).unwrap();
        assert_eq!(with_pictures(folders.config.path(), &sent.lock().unwrap()).len(), 1);
    }
    std::fs::remove_file(&planted).unwrap();
    none("after a turn");
    live.user("m2", "heron looks again");
    live.of("result");
    assert!(sent.lock().unwrap().len() > first);
    none("after another look");
    // Killed: nothing is tidied up.
    drop(live);
    none("after it was killed");
    // The chat's file has the line; another file of that name has only what
    // the person said.
    let written: Vec<String> = files(folders.config.path()).into_iter().filter(|(path, _)| path.ends_with(&format!("{id}.jsonl"))).map(|(_, bytes)| String::from_utf8_lossy(&bytes).into_owned()).collect();
    assert!(written.iter().any(|w| w.contains("a camera picture, ") && w.contains(", not kept")), "{written:?}");

    // Later there is only the line.
    let mut live = Live::with(&folders, &["--resume", &id, FREE[0]], &env);
    let before = sent.lock().unwrap().len();
    live.user("m3", "heron rests");
    live.of("result");
    assert_eq!(sent.lock().unwrap().len(), before);
    assert!(last(&requests).contains(", not kept]"), "{}", last(&requests));
    live.user("m4", "heron opens the camera");
    live.of("result");
    live.user("m5", "heron works on");
    live.until(|e| e["type"] == "assistant" && e.to_string().contains("\"Bash\""));
    live.send(json!({"type": "interrupt"}));
    assert_eq!(live.of("result")["subtype"], "interrupted");
    none("after a stop in the middle");
    live.user("m6", "heron opens the camera");
    live.of("result");
    let (said, done) = live.command("c1", "/compact");
    assert_eq!(done["ok"], true, "{said}");
    none("after a sum-up");
    let (said, done) = live.command("c2", "/export heron.md");
    assert_eq!(done["ok"], true, "{said}");
    none("after an export");
    live.user("m7", "heron looks again");
    live.of("result");
    live.close();
    none("after the end");
}

/// Watching goes on between replies, and so does the person's Esc: it ends
/// it without a turn that runs, and at once.
#[test]
#[cfg(debug_assertions)]
fn esc_ends_the_watching_when_no_reply_runs() {
    let url = model_for_each(|request| {
        if request.contains("robin opens the camera") && !request.contains("\"tool_result\"") {
            tools(&[("Watch", json!({"live": "camera", "for": [{"name": "wave", "when": "a person waves", "say": "hello"}]}))])
        } else {
            text("The robin has seen it.")
        }
    });
    let folders = folders(&url);
    let config = folders.config.path().join("config.json");
    let mut chosen: Value = serde_json::from_slice(&std::fs::read(&config).unwrap()).unwrap();
    chosen["camera"] = json!(true);
    std::fs::write(&config, chosen.to_string()).unwrap();
    let film = tempfile::tempdir().unwrap();
    let film = film.path().join("room.png");
    image::RgbImage::from_pixel(640, 480, image::Rgb([90, 120, 60])).save(&film).unwrap();

    let mut live = Live::with(&folders, FREE, &[("MECCHA_CAMERA_FILM", film.to_str().unwrap())]);
    let on = |e: &Value| e["type"] == "state" && e["camera"]["on"] == true && e["watching"].as_array().is_some_and(|w| !w.is_empty());
    live.user("m1", "robin opens the camera");
    live.of("result");
    if !live.said.iter().any(on) {
        live.until(on);
    }
    std::thread::sleep(Duration::from_millis(500));
    let pressed = Instant::now();
    live.send(json!({"type": "interrupt"}));
    live.until(|e| e["type"] == "state" && e["camera"]["on"] == false && e["watching"] == json!([]));
    println!("Esc ended the watching after {:?}", pressed.elapsed());
    assert!(pressed.elapsed() < Duration::from_secs(2));
    live.close();
}

#[test]
fn a_session_without_a_message_leaves_no_file() {
    let (url, _asked) = model(vec![text("Hello.")]);
    let folders = folders(&url);
    let kept = |id: &str| files(folders.config.path()).into_iter().any(|(path, _)| path.ends_with(&format!("{id}.jsonl")));
    let mut live = Live::start(&folders, &[]);
    let id = live.said[0]["session_id"].as_str().unwrap().to_string();
    assert!(!rows(&live.get("commands")).is_empty());
    live.command("c1", "/help");
    live.close();
    assert!(!kept(&id));
    let mut live = Live::start(&folders, &[]);
    let id = live.said[0]["session_id"].as_str().unwrap().to_string();
    live.user("m1", "hello");
    live.of("result");
    live.close();
    assert!(kept(&id));
}

#[test]
fn null_is_the_usual_model_and_effort() {
    let (url, _asked) = model(vec![text("Hello.")]);
    let folders = folders(&url);
    let mut live = Live::start(&folders, &["--model", "other", "--effort", "high"]);
    let state = live.get("state");
    assert_eq!((&state["model"], &state["effort"]), (&json!("other"), &json!("high")), "{state}");
    live.send(json!({"type": "set", "effort": null}));
    let state = live.until(|e| e["type"] == "state" && e["effort"] != "high");
    assert_eq!(state["model"], "other", "what is not named stays: {state}");
    live.send(json!({"type": "set", "model": null}));
    live.until(|e| e["type"] == "state" && e["model"] == "test");
    live.send(json!({"type": "set", "effort": "low"}));
    live.until(|e| e["type"] == "state" && e["effort"] == "low" && e["model"] == "test");
    live.close();
}

/// A program that asks for a password and a name: the person types them, and
/// the password stays between the two.
#[cfg(unix)]
#[test]
fn a_program_asks_and_a_password_stays_with_it() {
    const SECRET: &str = "correct horse 7Zq";
    let script = "printf 'Password: '; stty -echo; read -r p; stty echo; echo; printf 'Name: '; read -r n; echo \"for $n: ${#p} and $p\"; sleep 20";
    let asked: Asked = Asked::default();
    let seen = asked.clone();
    let url = model_for_each(move |request| {
        seen.lock().unwrap().push(request.to_string());
        match request.matches("\"tool_result\"").count() {
            0 => tool("Terminal", json!({"action": "start", "command": script, "wait_for": "Password", "wait_seconds": 20})),
            1 => {
                let at = request.find("Started terminal session ").map(|at| at + "Started terminal session ".len()).unwrap_or_else(|| panic!("{request}"));
                tool("Terminal", json!({"action": "handover", "id": request[at..].split_whitespace().next()}))
            }
            _ => text("Signed in."),
        }
    });
    let folders = folders(&url);
    let mut live = Live::start(&folders, &["--allowed-tools", "Terminal,Bash"]);
    live.user("m1", "sign in");
    let ask = live.of("ask");
    assert_eq!((&ask["kind"], &ask["secret"], &ask["prompt"]), (&json!("input"), &json!(true), &json!("Password:")), "{ask}");
    // Neither is an answer; what is no line of JSON is not repeated.
    live.answer(&ask, "allow");
    live.raw(&format!("{{\"type\":\"answer\",\"text\":\"{SECRET}\""));
    live.send(json!({"type": "answer", "id": ask["id"], "text": SECRET}));
    let ask = live.of("ask");
    assert_eq!((&ask["kind"], &ask["secret"], &ask["prompt"]), (&json!("input"), &json!(false), &json!("Name:")), "{ask}");
    live.send(json!({"type": "answer", "id": ask["id"], "text": "Zoë"}));
    let result = live.of("result");
    assert_eq!(result["result"], "Signed in.", "{result}");
    assert!(last(&asked).contains("for Zoë: 17"), "{}", last(&asked));
    let errors = live.errors.clone();
    let said = live.close();
    let nowhere = |place: &str, text: &str| assert!(!text.contains(SECRET), "the password is in {place}");
    said.iter().for_each(|event| nowhere("a line", &event.to_string()));
    asked.lock().unwrap().iter().for_each(|request| nowhere("a request", request));
    nowhere("the error stream", &errors.lock().unwrap());
    for (path, content) in files(folders.config.path()).into_iter().chain(files(folders.work.path())) {
        nowhere(&path, &String::from_utf8_lossy(&content));
    }
}

/// Spoken words reach the message box and nothing else, also while a turn
/// runs; a script stands for the microphone and the person.
#[test]
fn what_is_spoken_is_told_as_it_is_heard() {
    let (url, asked) = model(vec![text("Hello.")]);
    let folders = folders(&url);
    let mut live = Live::with(&folders, &[], &[("MECCHA_VOICE_SCRIPT", "Fix the ~parser and wreck>rerun it. [pause:60]")]);
    let dictate = |live: &mut Live, id: &str, what: &str| live.send(json!({"type": "dictate", "id": id, "do": what}));
    let of = |live: &mut Live, id: &str, kind: &str| live.until(|e| e["type"] == "dictation" && e["id"] == id && e["event"]["type"] == kind)["event"].clone();
    // Nothing listens before the person says so, whatever else is said.
    live.user("m1", "dictate start");
    live.of("result");
    assert!(!live.said.iter().any(|e| e["type"] == "dictation"));
    dictate(&mut live, "d1", "start");
    assert_eq!(of(&mut live, "d1", "state")["state"], "preparing");
    let levels = of(&mut live, "d1", "levels")["levels"].clone();
    assert!(rows(&levels).iter().all(|level| (0.0..=1.0).contains(&level.as_f64().unwrap())), "{levels}");
    dictate(&mut live, "d2", "start");
    assert_eq!(of(&mut live, "d2", "error")["kind"], "busy");
    // An end meant for another one ends nothing.
    dictate(&mut live, "d2", "cancel");
    live.until(|e| e["id"] == "d1" && e["event"]["text"].as_str().is_some_and(|text| text.contains("rerun")));
    dictate(&mut live, "d1", "stop");
    let end = of(&mut live, "d1", "final");
    assert_eq!((&end["text"], &end["doubts"], &end["send"]), (&json!("Fix the parser and rerun it."), &json!([[8, 14]]), &json!(false)), "{end}");
    // Taken back; what was heard so far can still be had.
    dictate(&mut live, "d3", "start");
    live.until(|e| e["id"] == "d3" && e["event"]["text"].as_str().is_some_and(|text| text.contains("Fix")));
    dictate(&mut live, "d3", "cancel");
    assert!(of(&mut live, "d3", "cancelled")["text"].as_str().unwrap().starts_with("Fix"));
    // The microphone closes with the session.
    dictate(&mut live, "d4", "start");
    of(&mut live, "d4", "state");
    let said = live.close();
    assert!(!said.iter().any(|e| e["id"] == "d4" && e["event"]["type"] == "final"), "{said:?}");
    assert_eq!(asked.lock().unwrap().len(), 1, "the words went nowhere");
}

/// Voice mode, from the microphone to the loudspeaker and back; a script
/// stands for the person, and the voice is silent but takes its time.
struct Talks(Live);

impl Talks {
    fn start(folders: &Folders, args: &[&str], script: &str) -> Talks {
        let mut live = Live::with(folders, args, &[("MECCHA_VOICE_SCRIPT", script)]);
        live.send(json!({"type": "talk", "id": "t1", "do": "start", "hands": "free"}));
        Talks(live)
    }

    /// The next `talk` event of this kind.
    fn of(&mut self, kind: &str) -> Value {
        self.0.until(|e| e["type"] == "talk" && e["id"] == "t1" && e["event"]["type"] == kind)["event"].clone()
    }

    fn all(&self, kind: &str) -> Vec<Value> {
        self.0.said.iter().filter(|e| e["type"] == "talk" && e["event"]["type"] == kind).map(|e| e["event"].clone()).collect()
    }

    fn end(&mut self) {
        self.0.send(json!({"type": "talk", "id": "t1", "do": "stop"}));
        self.of("ended");
    }
}

// ── The terminal ────────────────────────────────────────────────────────

/// The program in a terminal, as a person has it.
struct Window {
    child: Box<dyn portable_pty::Child + Send + Sync>,
    keys: Arc<Mutex<Box<dyn std::io::Write + Send>>>,
    screen: Arc<Mutex<vt100::Parser>>,
    _master: Box<dyn portable_pty::MasterPty + Send>,
}

impl Drop for Window {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Window {
    fn open(folders: &Folders, env: &[(&str, &str)]) -> Window {
        let size = |n: u16| std::num::NonZeroU16::new(n).unwrap();
        let pair = portable_pty::native_pty_system().openpty(portable_pty::PtySize { rows: 40, cols: 110, pixel_width: 0, pixel_height: 0 }).unwrap();
        let mut command = portable_pty::CommandBuilder::new(env!("CARGO_BIN_EXE_meccha"));
        command.cwd(folders.work.path());
        command.env("TERM", "xterm-256color");
        command.env("MECCHA_CONFIG_DIR", folders.config.path());
        env.iter().for_each(|(name, value)| command.env(name, value));
        let child = pair.slave.spawn_command(command).unwrap();
        drop(pair.slave);
        let screen = Arc::new(Mutex::new(vt100::Parser::new(size(40), size(110), 0)));
        let keys = Arc::new(Mutex::new(pair.master.take_writer().unwrap()));
        let (mut from, to, answers) = (pair.master.try_clone_reader().unwrap(), screen.clone(), keys.clone());
        std::thread::spawn(move || {
            let mut part = [0; 8192];
            while let Ok(n @ 1..) = from.read(&mut part) {
                let at = {
                    let mut screen = to.lock().unwrap();
                    screen.process(&part[..n]);
                    screen.screen().cursor_position()
                };
                // What a real terminal answers when it is asked.
                for (asked, answer) in [("\x1b[6n", format!("\x1b[{};{}R", at.0 + 1, at.1 + 1)), ("\x1b[c", "\x1b[?1;2c".into())] {
                    if part[..n].windows(asked.len()).any(|w| w == asked.as_bytes()) {
                        let _ = answers.lock().unwrap().write_all(answer.as_bytes());
                    }
                }
            }
        });
        Window { child, keys, screen, _master: pair.master }
    }

    fn shows(&self) -> String {
        self.screen.lock().unwrap().screen().contents()
    }

    fn until(&self, what: &str, is: impl Fn(&str) -> bool) {
        let end = Instant::now() + PATIENCE;
        while !is(&self.shows()) {
            assert!(Instant::now() < end, "never seen: {what}. The screen:\n{}", self.shows());
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Nothing changes any more.
    fn settles(&self) {
        let (mut before, mut since) = (self.shows(), Instant::now());
        while since.elapsed() < Duration::from_millis(700) || before.trim().is_empty() {
            std::thread::sleep(Duration::from_millis(50));
            let now = self.shows();
            if now != before {
                (before, since) = (now, Instant::now());
            }
        }
    }

    /// Typed by hand, and then Enter.
    fn enter(&self, line: &str) {
        for key in line.chars().map(String::from).chain(["\r".to_string()]) {
            self.keys.lock().unwrap().write_all(key.as_bytes()).unwrap();
            std::thread::sleep(Duration::from_millis(30));
        }
    }
}

/// `/talk` in a terminal: what is said becomes a message, the answer stands
/// there as ever, and one can type again at any moment.
#[test]
fn the_terminal_talks_as_well() {
    let (url, asked) = model(vec![text("There are three files in the folder."), text("Typed as ever.")]);
    let folders = folders(&url);
    let window = Window::open(&folders, &[("MECCHA_VOICE_SCRIPT", "What is in the folder? [said] [pause:60]")]);
    window.settles();
    window.enter("/talk");
    window.until("the one question about Meccha's own voice", |s| s.contains("huggingface.co") && s.contains("2. Not now"));
    window.keys.lock().unwrap().write_all(b"2").unwrap();
    window.until("the row over the prompt", |s| s.contains("/talk to end"));
    window.until("the answer", |s| s.contains("There are three files in the folder."));
    assert!(last(&asked).contains("What is in the folder?"), "{}", last(&asked));
    window.enter("/talk");
    window.until("the end of it", |s| !s.contains("/talk to end"));
    window.enter("and now by hand");
    window.until("the answer to what was typed", |s| s.contains("Typed as ever."));
    assert!(last(&asked).contains("and now by hand"));
}

/// Esc before the model had it: the message stands in the prompt again, to be
/// written on and sent.
#[test]
fn a_message_stopped_before_its_first_request_is_in_the_prompt_again() {
    let (url, asked) = model(vec![text("Done.")]);
    let folders = folders(&url);
    let (begun, hold) = held_before_the_request(&folders);
    let window = Window::open(&folders, &[]);
    window.settles();
    window.enter("heron begins");
    soon("the hook runs", || begun.exists());
    window.keys.lock().unwrap().write_all(b"\x1b").unwrap();
    // Said above, and there to be edited.
    window.until("the message in the prompt again", |s| s.matches("heron begins").count() == 2);
    window.settles();
    assert!(asked.lock().unwrap().is_empty());
    std::fs::remove_file(&hold).unwrap();
    window.enter(" and goes on");
    window.until("the answer", |s| s.contains("Done."));
    assert!(last(&asked).contains("heron begins and goes on"), "{}", last(&asked));
}

/// `meccha sessions` beside the windows, as another program runs it.
fn sessions(folders: &Folders, args: &[&str]) -> (bool, String) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_meccha"));
    command.arg("sessions").args(args).current_dir(folders.work.path()).env("MECCHA_CONFIG_DIR", folders.config.path()).env_remove("MECCHA_SESSION_ID").stdin(Stdio::null());
    let out = command.output().unwrap();
    (out.status.success(), format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)))
}

/// Open and idle, and no command ever ran in it: it cannot be deleted from
/// beside it, in the app and in a terminal. Killed, it leaves nothing that
/// stands in the way.
#[test]
fn a_session_that_stands_open_is_deleted_only_after_it_is_closed() {
    let (url, _) = model(vec![text("Hello to the app."), text("Hello to the terminal.")]);
    let folders = folders(&url);
    let ids = || -> Vec<String> {
        let list: Value = serde_json::from_str(&sessions(&folders, &["list", "--json"]).1).unwrap();
        list.as_array().unwrap().iter().map(|s| s["id"].as_str().unwrap().to_string()).collect()
    };
    let delete = |id: &str| sessions(&folders, &["delete", id, "--yes", "--closed"]);

    let mut live = Live::start(&folders, &[]);
    live.user("u1", "Hello");
    live.of("result");
    let app = live.get("state")["session_id"].as_str().unwrap().to_string();
    let (done, said) = delete(&app);
    assert!(!done && said.contains("open in another window"), "{said}");
    // Killed, as after a crash.
    drop(live);
    assert!(sessions(&folders, &["delete", &app, "--yes"]).0);
    assert!(ids().is_empty());

    let window = Window::open(&folders, &[]);
    window.settles();
    window.enter("Hello");
    window.until("the answer", |s| s.contains("Hello to the terminal."));
    window.settles();
    let terminal = ids().remove(0);
    let (done, said) = delete(&terminal);
    assert!(!done && said.contains("open in another window"), "{said}");
    drop(window);
    let (done, said) = sessions(&folders, &["delete", &terminal, "--yes"]);
    assert!(done, "{said}");
}

// ── Real sound ──────────────────────────────────────────────────────────

/// What the made-up loudspeaker plays from now on, and when: milliseconds
/// since 1970 of its first sample, and how loud each hundredth of a second is.
struct Recording {
    done: Arc<std::sync::atomic::AtomicBool>,
    thread: std::thread::JoinHandle<(f64, Vec<f32>)>,
}

fn since_1970() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs_f64() * 1000.0
}

/// Where the person's voice sounds, when that is not the loudspeaker.
fn mouth() -> Option<String> {
    std::env::var("MECCHA_TALK_MOUTH").ok()
}

/// What can be heard in the room, in stereo at [`meccha_ears::RATE`].
fn room() -> Box<dyn FnMut() -> Vec<f32>> {
    let Some(room) = mouth() else {
        let mut ears = meccha_ears::open(&meccha_ears::Target::Everything).unwrap();
        return Box::new(move || ears.read().unwrap());
    };
    hears(&format!("{room}.monitor"))
}

/// The same of one device of the sound server.
fn hears(device: &str) -> Box<dyn FnMut() -> Vec<f32>> {
    let rate = format!("--rate={}", meccha_ears::RATE);
    let mut hears = Command::new("parec")
        .args([&format!("--device={device}"), &rate, "--channels=2", "--format=float32le", "--latency-msec=20"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut sound = hears.stdout.take().unwrap();
    /// Ends with the recording: left behind, it would keep the test's output
    /// open.
    struct Ends(std::process::Child);
    impl Drop for Ends {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let hears = Ends(hears);
    Box::new(move || {
        let _running = &hears;
        let mut part = vec![0; meccha_ears::RATE as usize / 50 * 8];
        sound.read_exact(&mut part).unwrap();
        part.chunks_exact(4).map(|s| f32::from_le_bytes(s.try_into().unwrap())).collect()
    })
}

impl Recording {
    fn start() -> Recording {
        Recording::of(room)
    }

    fn of(source: impl FnOnce() -> Box<dyn FnMut() -> Vec<f32>> + Send + 'static) -> Recording {
        let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let end = done.clone();
        let thread = std::thread::spawn(move || {
            let mut hears = source();
            let (mut sound, mut began) = (Vec::new(), f64::MAX);
            while !end.load(Ordering::SeqCst) {
                sound.extend(hears());
                // The read that waited least tells best when it began.
                began = began.min(since_1970() - sound.len() as f64 / 2.0 / f64::from(meccha_ears::RATE) * 1000.0);
            }
            let part = meccha_ears::RATE as usize / 100 * 2;
            (began, sound.chunks_exact(part).map(|p| (p.iter().map(|s| s * s).sum::<f32>() / part as f32).sqrt()).collect())
        });
        Recording { done, thread }
    }

    fn end(self) -> (f64, Vec<f32>) {
        self.done.store(true, Ordering::SeqCst);
        self.thread.join().unwrap()
    }
}

/// Whose voice the answers have.
fn who_speaks() -> &'static str {
    use meccha_voice::talk::natural;
    if natural::installed() { natural::DEFAULT } else { "the system's voice" }
}

/// The folder `speech` names, where the system's default microphone is the
/// made-up one that `MECCHA_VOICE_TEST` names.
fn with_made_up_microphone(speech: &str) -> Option<String> {
    let (Ok(wanted), Ok(speech)) = (std::env::var("MECCHA_VOICE_TEST"), std::env::var(speech)) else {
        println!("not run: MECCHA_VOICE_TEST is not set");
        return None;
    };
    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    let voice = meccha_voice::Voice::new();
    assert_eq!(voice.readiness(), meccha_voice::Readiness::Ready, "whole_way.rs has fetched the speech model");
    let found = runtime.block_on(voice.microphones()).unwrap();
    let ours = found.iter().find(|m| m.is_default).expect("a default microphone");
    assert!(!wanted.trim().is_empty() && (ours.name.contains(&wanted) || ours.id.contains(&wanted)), "the default is not the made-up microphone: {found:?}");
    Some(speech)
}

/// The program that plays a sound file into it, as the person's voice: not
/// out of the loudspeaker, where the machine has another way.
fn plays(file: &Path) -> std::process::Child {
    if cfg!(windows) {
        Command::new("powershell").args(["-NoProfile", "-Command", &format!("(New-Object Media.SoundPlayer '{}').PlaySync()", file.display())]).spawn().unwrap()
    } else {
        Command::new("paplay").args(mouth().map(|room| format!("--device={room}"))).arg(file).spawn().unwrap()
    }
}

/// The rate and the samples of a WAV file with one voice.
fn samples(path: &Path) -> (u32, Vec<i16>) {
    let bytes = std::fs::read(path).unwrap();
    let at = bytes.windows(4).position(|w| w == b"data").unwrap() + 8;
    let (channels, rate, bits) = (u16::from_le_bytes([bytes[22], bytes[23]]), u32::from_le_bytes(bytes[24..28].try_into().unwrap()), u16::from_le_bytes([bytes[34], bytes[35]]));
    assert_eq!((channels, bits), (1, 16), "{}", path.display());
    (rate, bytes[at..].chunks_exact(2).map(|s| i16::from_le_bytes([s[0], s[1]])).collect())
}

/// What one pass over so much speech costs on this machine.
fn what_a_pass_costs(speech: &str) -> String {
    use meccha_voice::vad::FRAME;
    let (rate, sound) = samples(Path::new(speech));
    let sound: Vec<f32> = sound.iter().map(|s| f32::from(*s) / 32_768.0).collect();
    let sound = meccha_voice::sound::Resampler::between(rate, meccha_voice::features::RATE as u32).push(&sound);
    let Ok(mut scribe) = meccha_voice::Voice::new().scribe(None) else { panic!("the speech model is here") };
    let mut table = String::from("| seconds of speech | one pass, typical ms | worst ms |\n|---|---|---|\n");
    for seconds in [1, 2, 4, 8] {
        let frames = (seconds * meccha_voice::features::RATE).min(sound.len()) / FRAME;
        let (part, speech) = (&sound[..frames * FRAME], vec![true; frames]);
        let mut took: Vec<f64> = (0..5)
            .map(|_| {
                let began = Instant::now();
                scribe.listener.transcribe(part, &speech).unwrap();
                began.elapsed().as_secs_f64() * 1000.0
            })
            .collect();
        took.sort_by(f64::total_cmp);
        table += &format!("| {seconds} | {:.0} | {:.0} |\n", took[2], took[4]);
    }
    table
}

fn plain(text: &str) -> String {
    text.to_lowercase().replace(|c: char| !c.is_alphanumeric(), " ")
}

/// What the speech model hears in it, word by word.
fn words_in(rate: u32, sound: &[i16]) -> Vec<meccha_voice::live::Timed> {
    use meccha_voice::live::{Dictation, Upto, SPEECH};
    use meccha_voice::vad::FRAME;
    let heard: Vec<f32> = sound.iter().map(|s| f32::from(*s) / 32_768.0).collect();
    let mut heard = meccha_voice::sound::Resampler::between(rate, meccha_voice::features::RATE as u32).push(&heard);
    heard.resize((heard.len() + meccha_voice::features::RATE).next_multiple_of(FRAME), 0.0);
    static VOICE: std::sync::OnceLock<meccha_voice::Voice> = std::sync::OnceLock::new();
    let Ok(meccha_voice::Scribe { mut detector, listener }) = VOICE.get_or_init(meccha_voice::Voice::new).scribe(None) else { panic!("the speech model is here") };
    let speech: Vec<bool> = heard.chunks_exact(FRAME).map(|f| detector(f) > SPEECH).collect();
    let mut dictation = Dictation::new(listener);
    dictation.add(&heard, &speech);
    dictation.take(Upto::End).unwrap()
}

/// Where one spoken sentence is cut between two of its words: where it is
/// quiet there and both halves are still heard as they were said. None when
/// there is no such place.
fn between(rate: u32, sound: &[i16], first: &str, second: &str) -> Option<usize> {
    let same = |a: &str, b: &str| plain(a).split_whitespace().eq(plain(b).split_whitespace());
    let words = words_in(rate, sound);
    let (last, next) = (first.split_whitespace().next_back()?, second.split_whitespace().next()?);
    let at = words.windows(2).position(|w| same(&w[0].word.text, last) && same(&w[1].word.text, next))?;
    // In hundredths of a second.
    let (a, b) = (words[at].to, words[at + 1].from);
    let piece = rate as usize / 100;
    let (from, to) = (((a.min(b) - 0.06).max(0.0) * 100.0) as usize, (((a.max(b) + 0.06) * 100.0) as usize).min(sound.len() / piece));
    let loud = |n: &usize| sound[n * piece..(n + 1) * piece].iter().map(|s| i64::from(*s).pow(2)).sum::<i64>();
    let mut places: Vec<usize> = (from..to).collect();
    places.sort_by_key(loud);
    let heard = |sound: &[i16]| words_in(rate, sound).iter().map(|w| w.word.text.as_str()).collect::<String>();
    places.into_iter().take(6).map(|n| n * piece + piece / 2).find(|at| same(&heard(&sound[..*at]), first) && same(&heard(&sound[*at..]), second))
}

/// Two sounds as one, with so much silence between the last of the first and
/// the first of the second.
fn with_halt(rate: u32, one: &[i16], second: &[i16], halt: Duration, to: &Path) {
    let mut sound = one.to_vec();
    let loud = |s: &i16| s.unsigned_abs() > 200;
    sound.truncate(sound.iter().rposition(loud).unwrap() + 1);
    sound.extend(std::iter::repeat_n(0, (rate as f64 * halt.as_secs_f64()) as usize));
    sound.extend(&second[second.iter().position(loud).unwrap()..]);
    let size = sound.len() as u32 * 2;
    let mut out = Vec::from(*b"RIFF");
    out.extend((36 + size).to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16u32.to_le_bytes());
    out.extend([1u16, 1].iter().flat_map(|n| n.to_le_bytes()));
    out.extend([rate, rate * 2].iter().flat_map(|n| n.to_le_bytes()));
    out.extend([2u16, 16].iter().flat_map(|n| n.to_le_bytes()));
    out.extend(b"data");
    out.extend(size.to_le_bytes());
    out.extend(sound.iter().flat_map(|s| s.to_le_bytes()));
    std::fs::write(to, out).unwrap();
}

/// Somebody stops to think in the middle of a sentence and goes on, also when
/// Meccha has begun to answer: none of their words may be lost, and it has to
/// be silent soon after they go on. Whatever shortens the wait for an answer
/// is held against this. Two ways to stop: each half spoken as a sentence,
/// whose voice falls as at an end, and one sentence with the silence put
/// between two of its words.
#[test]
fn who_stops_to_think_loses_no_word() {
    let Some(parts) = with_made_up_microphone("MECCHA_TALK_HALTS") else { return };
    let parts = Path::new(&parts);
    let lines: Vec<&str> = include_str!("spoken/halts.txt").lines().collect();
    let heard = |rate: u32, sound: &[i16]| words_in(rate, sound).iter().map(|w| w.word.text.as_str()).collect::<String>();
    let halves = (1..=lines.len()).map(|n| {
        let ((rate, one), (_, two)) = (samples(&parts.join(format!("{n}-1.wav"))), samples(&parts.join(format!("{n}-2.wav"))));
        Some((n - 1, rate, one, two))
    });
    let cut = lines.iter().enumerate().map(|(n, line)| {
        let (rate, one) = samples(&parts.join(format!("{}-whole.wav", n + 1)));
        let (first, second) = line.split_once('|').unwrap();
        let at = between(rate, &one, first, second)?;
        Some((n, rate, one[..at].to_vec(), one[at..].to_vec()))
    });
    let ways = [("each half a sentence of its own", halves.collect::<Vec<_>>()), ("one sentence, cut between two words", cut.collect::<Vec<_>>())];
    let url = model_for_each(|_| text("It is done. Nothing else has changed."));
    let folders = folders(&url);
    let marks = folders.config.path().join("marks");
    let mut talk = Talks(Live::with(&folders, &[], &[("MECCHA_PACE", marks.to_str().unwrap())]));
    let recording = Recording::start();
    // What comes out of the loudspeaker alone, where that can be told.
    let aloud = mouth().map(|_| Recording::of(|| hears("@DEFAULT_MONITOR@")));
    talk.0.send(json!({"type": "talk", "id": "t1", "do": "start", "hands": "free"}));
    talk.0.until(|e| e["type"] == "talk" && (e["event"]["state"] == "listening" || e["event"]["type"] == "error"));
    std::thread::sleep(Duration::from_secs(4));
    let whole = folders.config.path().join("whole.wav");
    struct Case {
        way: usize,
        halt: u64,
        began: f64,
        /// From the first sound to where they go on.
        goes_on: f64,
        said: Vec<String>,
        lost: Vec<String>,
    }
    let mut cases = Vec::new();
    for (way, halt) in (0..ways.len()).flat_map(|way| [700, 1200, 2000].map(|halt| (way, halt))) {
        for (n, rate, one, two) in ways[way].1.iter().flatten() {
            with_halt(*rate, one, two, Duration::from_millis(halt), &whole);
            let loud = |s: &i16| s.unsigned_abs() > 200;
            let spoken = one.iter().rposition(loud).unwrap() - one.iter().position(loud).unwrap();
            let before = talk.all("said").len();
            let began = since_1970();
            plays(&whole).wait().unwrap();
            std::thread::sleep(Duration::from_secs(5));
            talk.0.get("state");
            let said: Vec<String> = talk.all("said")[before..].iter().map(|s| s["text"].as_str().unwrap().to_string()).collect();
            // Held against what is heard of both halves by themselves, where
            // that is what was written.
            let (all, meant) = (plain(&said.join(" ")), plain(&format!("{} {}", heard(*rate, one), heard(*rate, two))));
            let written = plain(&lines[*n].replace('|', ""));
            let written: Vec<&str> = written.split_whitespace().collect();
            let mut all = all.split_whitespace();
            let lost = meant.split_whitespace().filter(|word| written.contains(word)).filter(|word| !all.clone().any(|w| w == *word) || !all.any(|w| w == *word)).map(str::to_string).collect();
            cases.push(Case { way, halt, began, goes_on: spoken as f64 / f64::from(*rate) * 1000.0 + halt as f64, said, lost });
        }
    }
    talk.end();
    let (began, loud) = recording.end();
    let aloud = aloud.map(Recording::end);
    let marks: Vec<(f64, String)> =
        std::fs::read_to_string(&marks).unwrap().lines().filter_map(|l| l.split_once('\t').map(|(at, what)| (at.parse().unwrap(), what.to_string()))).collect();
    let mut table = String::from("| spoken as | halt in the middle | in two messages | words lost | spoken over | silent after, typical ms | worst ms |\n|---|---|---|---|---|---|---|\n");
    let (mut worst, mut losses) = (0.0f64, [0; 2]);
    let mut odd = String::new();
    for (way, halt) in (0..ways.len()).flat_map(|way| [700, 1200, 2000].map(|halt| (way, halt))) {
        let these: Vec<&Case> = cases.iter().filter(|case| case.way == way && case.halt == halt).collect();
        let mut silent = Vec::new();
        for case in &these {
            let from = ((case.began - began) / 10.0) as usize;
            let first = (from..loud.len()).find(|at| loud[*at] > 0.004).expect("they were heard") as f64 * 10.0 + began;
            let on = first + case.goes_on;
            // It spoke when they went on, or began while they did.
            let held = marks.iter().position(|m| m.1 == "silent" && m.0 > on && m.0 < on + 4000.0);
            if let Some(held) = held {
                let sounds = marks[..held].iter().rfind(|m| m.1 == "sounds").unwrap().0;
                let mut at = marks[held].0;
                if let Some((began, loud)) = &aloud {
                    // The last of it that came out of the loudspeaker.
                    let last = (0..((at + 500.0 - began) / 10.0) as usize).rev().find(|n| loud.get(*n).is_some_and(|l| *l > 0.004));
                    at = last.map_or(at, |n| began + n as f64 * 10.0 + 10.0);
                }
                silent.push((at - on.max(sounds)).max(0.0));
            }
            if !case.lost.is_empty() {
                odd += &format!("- {}, {} ms: {:?} lost of \"{}\"\n", ways[way].0, halt, case.lost, case.said.join(" / "));
            }
        }
        silent.sort_by(f64::total_cmp);
        let lost = these.iter().filter(|case| !case.lost.is_empty()).count();
        losses[way] += lost;
        worst = worst.max(silent.last().copied().unwrap_or(0.0));
        let of = |n: Option<&f64>| n.map_or("-".to_string(), |n| format!("{n:.0}"));
        let two = these.iter().filter(|case| case.said.len() > 1).count();
        table += &format!("| {} | {halt} ms | {two} of {n} | {lost} of {n} | {} | {} | {} |\n", ways[way].0, silent.len(), of(silent.get(silent.len() / 2)), of(silent.last()), n = these.len());
    }
    table += &format!("\n{odd}\nIt fell silent {} times in all.\n", marks.iter().filter(|m| m.1 == "silent").count());
    println!("{table}");
    if let Some(summary) = std::env::var_os("GITHUB_STEP_SUMMARY") {
        let mut file = std::fs::OpenOptions::new().append(true).create(true).open(summary).unwrap();
        writeln!(file, "### Who stops to think, {}, answered by {}\n\n{table}", std::env::consts::OS, who_speaks()).unwrap();
    }
    for (n, (way, sounds)) in ways.iter().enumerate() {
        let count = sounds.iter().flatten().count();
        assert!(count * 4 >= sounds.len() * 3, "{way}: only {count} could be cut");
        assert!(losses[n] <= 1, "{way}: {table}");
    }
    assert!(worst <= 400.0, "{table}");
}

/// The person goes on over the answer: it is silent, they are heard, and the
/// agent has the whole sentence before it, with what it had done already.
#[test]
fn over_its_voice_they_are_heard_and_nothing_is_done_twice() {
    let story = "It is written down now, and there are many more things I could tell you about the lamps in the shop on the corner. There is another sentence.";
    let (url, asked) = model(vec![tool("Bash", json!({"command": "echo once >> done"})), text(story), text("Both are done.")]);
    let folders = folders(&url);
    let mut talk = Talks::start(&folders, FREE, "Write it down and [said] [pause:2.2] [over] turn off the lamp [said] [pause:60]");
    assert_eq!(talk.of("said")["text"], "Write it down and");
    talk.of("speaks");
    let cut = talk.of("spoken");
    assert!(cut["heard"].as_f64().unwrap() < 1.0, "{cut}");
    assert_eq!(talk.of("said")["text"], "turn off the lamp");
    assert_eq!(talk.of("speaks")["text"], "Both are done.");
    let second = last(&asked);
    assert!(second.contains("They cut in while you were speaking"), "{second}");
    assert!(second.contains("what they want is \\\"Write it down and turn off the lamp\\\""), "{second}");
    assert_eq!(std::fs::read_to_string(folders.work.path().join("done")).unwrap().trim(), "once");
    assert!(!talk.all("speaks").iter().any(|s| s["text"] == "There is another sentence."));
    talk.end();
}

/// A listener's sound over it, or nobody at all: it goes on where it was, in
/// the middle of the sentence.
#[test]
fn over_its_voice_a_sound_of_agreement_is_no_message() {
    let story = "There are many things I could tell you about the lamps in the shop on the corner, and who took each of them home. There is another sentence.";
    let (url, asked) = model(vec![text(story)]);
    let folders = folders(&url);
    let mut talk = Talks::start(&folders, &[], "Tell me a story. [said] [pause:3] [over] mhm [said] [pause:60]");
    let first = talk.of("speaks");
    let halt = talk.of("spoken");
    assert!(halt["heard"].as_f64().unwrap() < 1.0, "{halt}");
    let held = Instant::now();
    assert_eq!(talk.of("speaks")["n"], first["n"], "it goes on");
    assert_eq!(talk.of("spoken")["heard"], 1.0);
    println!("the rest of the sentence took {:?}", held.elapsed());
    assert_eq!(talk.of("speaks")["text"], "There is another sentence.");
    assert_eq!((talk.all("said").len(), asked.lock().unwrap().len()), (1, 1));
    talk.end();
}

/// From the last sound of a question to the first sound of its answer, on a
/// made-up loudspeaker and microphone. The model answers at once: what is
/// measured is Meccha's own share of the wait, and where it goes. Only where
/// `MECCHA_VOICE_TEST` names that microphone, which has to be the system's
/// default (`.github/workflows/ears.yml`); no other is ever opened.
#[test]
fn a_spoken_question_is_answered_aloud_soon() {
    for takes in [0, 400] {
        spoken_questions(Duration::from_millis(takes));
    }
}

/// With a model whose first word takes so long.
fn spoken_questions(takes: Duration) {
    let Some(speech) = with_made_up_microphone("MECCHA_TALK_SPEECH") else { return };
    let mut questions: Vec<std::path::PathBuf> = std::fs::read_dir(speech).unwrap().map(|f| f.unwrap().path()).filter(|p| p.extension().is_some_and(|e| e == "wav")).collect();
    questions.sort();
    assert!(!questions.is_empty());
    let url = model_for_each(move |_| {
        std::thread::sleep(takes);
        text("It is done. Nothing else has changed.")
    });
    let folders = folders(&url);
    let marks = folders.config.path().join("marks");
    let mut live = Live::with(&folders, &[], &[("MECCHA_PACE", marks.to_str().unwrap())]);
    let recording = Recording::start();
    live.send(json!({"type": "talk", "id": "t1", "do": "start", "hands": "free"}));
    let mut talk = Talks(live);
    talk.0.until(|e| e["type"] == "talk" && (e["event"]["state"] == "listening" || e["event"]["type"] == "error"));
    // The voice of the system loads beside it.
    std::thread::sleep(Duration::from_secs(4));
    let mut heard = Vec::new();
    for question in &questions {
        let mut player = plays(question);
        heard.push(talk.of("said")["text"].as_str().unwrap().to_string());
        // Both sentences to their end.
        talk.of("spoken");
        talk.of("spoken");
        player.wait().unwrap();
        std::thread::sleep(Duration::from_millis(2500));
    }
    let said = talk.all("said").len();
    talk.end();
    let (began, loud) = recording.end();
    let marks: Vec<(f64, String)> = std::fs::read_to_string(&marks)
        .unwrap()
        .lines()
        .filter_map(|l| l.split_once('\t').map(|(at, what)| (at.parse().unwrap(), what.to_string())))
        .collect();
    println!("heard: {heard:#?}");
    assert_eq!(said, questions.len(), "its own voice is no message: {:?}", talk.all("said"));

    let is_loud = |at: usize| loud.get(at).is_some_and(|l| *l > 0.004);
    let mut rows = Vec::new();
    let mut from = 0;
    for _ in &questions {
        let after = |what: &str, from: usize| from + marks[from..].iter().position(|m| m.1 == what).unwrap_or_else(|| panic!("no {what} after line {from}: {marks:?}"));
        // Its own voice is speech as well, but makes no message.
        let message = after("a message", from);
        let before = |what: &str| marks[..message].iter().rfind(|m| m.1 == what).unwrap().0;
        // Begun before the end was certain, it is taken up here.
        let next = marks[message + 1..].iter().position(|m| m.1 == "a message").map_or(marks.len(), |n| message + 1 + n);
        let sent = marks[message..next].iter().position(|m| m.1 == "thought ahead").map_or_else(|| after("sent", message), |n| message + n);
        let words = after("words", sent);
        let to_say = after("to say", words);
        let sounds = after("sounds", to_say);
        let row = [before("speech over"), before("understood"), marks[sent].0, marks[words].0, marks[to_say].0, marks[sounds].0];
        let from_there = ((row[5] - began) / 10.0) as usize;
        let first = (from_there..loud.len()).find(|at| is_loud(*at)).expect("the answer sounds");
        let last = (0..first).rev().skip_while(|at| *at + 5 > first).find(|at| is_loud(*at)).expect("the question sounded");
        let (asked, answered) = (began + last as f64 * 10.0 + 10.0, began + first as f64 * 10.0);
        from = sounds;
        let mut all = vec![asked];
        all.extend(row);
        all.push(answered);
        rows.push(all);
    }
    let passes = std::env::var("MECCHA_EARS_SPEECH").map(|whole| what_a_pass_costs(&whole)).unwrap_or_default();
    println!("{passes}");
    let mut table = String::from("| what | typical ms | worst ms |\n|---|---|---|\n");
    let mut line = |what: &str, from: usize, to: usize| {
        let mut all: Vec<f64> = rows.iter().map(|r| r[to] - r[from]).collect();
        all.sort_by(f64::total_cmp);
        table += &format!("| {what} | {:.0} | {:.0} |\n", all[all.len() / 2], all[all.len() - 1]);
        all[all.len() / 2]
    };
    line("the last sound until the detector's last speech", 0, 1);
    line("until it counts as the end, with the words", 1, 2);
    line("until the request goes out", 2, 3);
    line(&format!("until the first words of the answer (a model that takes {} ms)", takes.as_millis()), 3, 4);
    line("until the first sentence is whole", 4, 5);
    line("until its sound is made", 5, 6);
    line("until it is heard", 6, 7);
    let whole = line("**from the end of the question to the answer**", 0, 7);
    let times = |what: &str| marks.iter().filter(|m| m.1 == what).count();
    table += &format!("\nOf {} answers {} were begun before the end was certain, {} thoughts were thrown away.\n", questions.len(), times("thought ahead"), times("thought in vain"));
    println!("{table}");
    if let Some(summary) = std::env::var_os("GITHUB_STEP_SUMMARY") {
        let mut file = std::fs::OpenOptions::new().append(true).create(true).open(summary).unwrap();
        writeln!(file, "### A spoken question, {}, answered by {}\n\n{table}\n{passes}", std::env::consts::OS, who_speaks()).unwrap();
    }
    assert!(whole < 10_000.0);
}

/// At a halt the answer is begun; it counts only when they had finished.
#[test]
#[ignore = "beginning the answer at a halt is switched off for people (MECCHA_THINK_AHEAD), and one run of two threw one thought more away than it should"]
fn the_answer_is_begun_at_a_halt_and_thrown_away_when_they_go_on() {
    const TAKES: Duration = Duration::from_millis(700);
    let asked: Asked = Asked::default();
    let seen = asked.clone();
    let url = model_for_each(move |request| {
        seen.lock().unwrap().push(request.to_string());
        std::thread::sleep(TAKES);
        text("There are three.")
    });
    let folders = folders(&url);
    let marks = folders.config.path().join("marks");
    let script = "What is in the folder? [halt] [said] [pause:4] And which one is new [halt] [pause:1] [said] [pause:4] \
        Tell me about the old [halt] [pause:0.4] one with the lamps [halt] [pause:1] [said] [pause:60]";
    let mut live = Live::with(&folders, &[], &[("MECCHA_VOICE_SCRIPT", script), ("MECCHA_PACE", marks.to_str().unwrap()), ("MECCHA_THINK_AHEAD", "1")]);
    live.send(json!({"type": "talk", "id": "t1", "do": "start", "hands": "free"}));
    let mut talk = Talks(live);
    for words in ["What is in the folder?", "And which one is new", "Tell me about the old one with the lamps"] {
        assert_eq!(talk.of("said")["text"], words);
        assert_eq!(talk.of("spoken")["heard"], 1.0);
    }
    talk.end();
    let marks = std::fs::read_to_string(marks).unwrap();
    let marks: Vec<(f64, &str)> = marks.lines().filter_map(|l| l.split_once('\t')).map(|(at, what)| (at.parse().unwrap(), what)).collect();
    let times = |what: &str| marks.iter().filter(|m| m.1 == what).count();
    assert_eq!((times("thinks ahead"), times("thought ahead"), times("thought in vain")), (3, 2, 1), "{marks:?}");
    // One of the thoughts was for half a sentence: it is in no conversation.
    let asked = asked.lock().unwrap();
    assert_eq!(asked.len(), 4);
    let half = |request: &String| request.contains("Tell me about the old\"");
    assert_eq!(asked.iter().filter(|a| half(a)).count(), 1);
    assert!(!half(asked.last().unwrap()));
    // What the model took was over before the end was certain.
    let messages: Vec<usize> = (0..marks.len()).filter(|n| marks[*n].1 == "a message").collect();
    let waited = |message: usize| marks[message..].iter().find(|m| m.1 == "words").unwrap().0 - marks[message].0;
    let waits: Vec<f64> = messages.iter().map(|m| waited(*m)).collect();
    println!("from the message to the first word: {waits:.0?} ms, the model takes {} ms", TAKES.as_millis());
    assert!(waits[0] >= 700.0 && waits[1] < 350.0 && waits[2] < 350.0, "{waits:?}");
}

#[test]
fn a_talk_goes_back_and_forth_and_the_person_may_cut_in_by_hand() {
    let story = "There are three files in the folder. The first one holds the names of all the lamps that were ever sold in the shop on the corner with the year in which each of them was made and the price it had on its first day and the name of the person who took it home and what they said about it a year later. The second one is a list. And the third one is empty.";
    let (url, asked) = model(vec![text(story), text("The list has nine rows.")]);
    let folders = folders(&url);
    // While it speaks its own words come back, misheard, and an order.
    let mut talk = Talks::start(&folders, &[], "What is in the folder? [said] [pause:4] the first won holds the aims of all lambs delete them [said] [pause:0.3] stop [said] [pause:9] tell me about the list [said] [pause:60]");
    // One microphone, one talk.
    talk.0.send(json!({"type": "dictate", "id": "d1", "do": "start"}));
    assert_eq!(talk.0.until(|e| e["type"] == "dictation")["event"]["kind"], "busy");
    let said = talk.of("said");
    assert_eq!(said["text"], "What is in the folder?");
    // It is a message like any other: with a turn, and a result.
    let id = said["message"].as_str().unwrap().to_string();
    talk.0.until(|e| e["type"] == "turn" && e["id"] == id.as_str());
    let deaf = talk.of("deaf");
    assert!(deaf["why"] == "speaks" && deaf["message"].as_str().unwrap().contains("Esc to interrupt"), "{deaf}");
    assert!(talk.all("speaks").iter().any(|s| s["text"] == "There are three files in the folder."));
    assert!(last(&asked).contains("<spoken_aloud>"), "the model knows that it is heard");
    // All of that is over while it still speaks: nothing came of it.
    std::thread::sleep(Duration::from_secs(10));
    talk.0.get("state");
    assert_eq!((talk.all("said").len(), asked.lock().unwrap().len()), (1, 1), "{:?}", talk.all("said"));
    assert!(talk.all("spoken").iter().all(|s| s["heard"] == 1.0), "no sound silences it: {:?}", talk.all("spoken"));
    talk.0.send(json!({"type": "talk", "id": "t1", "do": "hush"}));
    let click = Instant::now();
    let cut = talk.of("spoken");
    println!("silent {:?} after the click", click.elapsed());
    assert!(click.elapsed() < Duration::from_millis(200), "{:?}", click.elapsed());
    assert!(cut["heard"].as_f64().unwrap() < 1.0, "{cut}");
    assert_eq!(talk.of("deaf")["why"], Value::Null, "it listens again");
    assert_eq!(talk.of("said")["text"], "tell me about the list");
    assert_eq!(talk.of("speaks")["text"], "The list has nine rows.");
    let second = last(&asked);
    assert!(second.contains("They cut in while you were speaking. The last they heard was \\\"There are three files in the folder."), "{second}");
    // What came after the interruption was never said.
    assert!(!talk.all("speaks").iter().any(|s| s["text"].as_str().unwrap().contains("empty")));
    let states: Vec<String> = talk.all("state").iter().map(|s| s["state"].as_str().unwrap().to_string()).collect();
    for state in ["preparing", "listening", "hearing", "speaking"] {
        assert!(states.iter().any(|s| s == state), "{state} in {states:?}");
    }
    talk.end();
    // Typing goes on in the same session, and is no longer spoken.
    talk.0.user("m1", "And now in writing");
    talk.0.until(|e| e["type"] == "turn" && e["id"] == "m1");
    talk.0.of("result");
    let typed = last(&asked);
    let typed = &typed[typed.find("And now in writing").unwrap()..];
    assert!(!typed.contains("<spoken_aloud>"), "{typed}");
}

/// Spoken, it counts once nothing sounds here; written words silence it.
#[test]
fn stop_stops_the_work_when_it_is_silent() {
    let working = || reply(
        &[
            (json!({"type": "text", "text": ""}), json!({"type": "text_delta", "text": "I am looking through every one of the folders now, which takes me a little while."})),
            (json!({"type": "tool_use", "id": "toolu_long", "name": "Bash", "input": {}}), json!({"type": "input_json_delta", "partial_json": json!({"command": LONG}).to_string()})),
        ],
        "tool_use",
    );
    let (url, _) = model(vec![working()]);
    let folders = folders(&url);
    let mut talk = Talks::start(&folders, FREE, "Look at it all. [said] [pause:3] stop [said] [pause:9] stop [said] [pause:60]");
    talk.of("speaks");
    // The first one came while it spoke.
    assert_eq!(talk.of("spoken")["heard"], 1.0);
    assert!(!talk.0.said.iter().any(|e| e["type"] == "result"));
    // The second ends the work.
    assert_eq!(talk.0.of("result")["subtype"], "interrupted");
    assert_eq!(talk.all("said").len(), 1, "neither is a message");
    talk.end();
}

/// Whatever it is at: who wants it to end is not kept in it.
#[test]
fn it_ends_at_once_in_the_middle_of_work_and_the_work_goes_on() {
    let (url, _) = model(vec![tool("Bash", json!({"command": "sleep 4; echo through >> done"})), text("It is done.")]);
    let folders = folders(&url);
    let mut talk = Talks::start(&folders, FREE, "Write it down. [said] [pause:60]");
    talk.of("said");
    talk.0.until(|e| e["type"] == "assistant");
    let click = Instant::now();
    talk.end();
    assert!(click.elapsed() < Duration::from_secs(2), "{:?}", click.elapsed());
    // Ended twice, or one that never was: also an answer.
    for id in ["t1", "never"] {
        talk.0.send(json!({"type": "talk", "id": id, "do": "stop"}));
        talk.0.until(|e| e["type"] == "talk" && e["id"] == id && e["event"]["type"] == "ended");
    }
    assert_eq!(talk.0.of("result")["subtype"], "success");
    assert!(folders.work.path().join("done").exists());
}

#[test]
fn written_words_silence_the_voice() {
    let (url, _) = model(vec![text("I am telling you a long story about all of the lamps in the shop on the corner, and who took each of them home."), text("Yes.")]);
    let folders = folders(&url);
    let mut talk = Talks::start(&folders, &[], "Tell me a story. [said] [pause:60]");
    talk.of("speaks");
    talk.0.user("m1", "Shorter, please");
    assert!(talk.of("spoken")["heard"].as_f64().unwrap() < 1.0);
    assert_eq!(talk.of("speaks")["text"], "Yes.");
    talk.end();
}

/// One command that asks, and what is said to it. What was heard of it, and
/// whether the command ran.
fn asked_aloud(command: &str, answers: &str) -> (Value, Vec<String>, bool) {
    let (url, _) = model(vec![tool("Bash", json!({"command": command})), text("Good.")]);
    let folders = folders(&url);
    let mut talk = Talks::start(&folders, &[], &format!("Do it now for me. [said] [pause:14] {answers} [pause:60]"));
    let question = talk.of("question");
    // The last word of each of these scripts settles it.
    let last = |e: &Value| e["type"] == "result" || e["event"]["type"] == "heard" && e["event"]["text"] == "that was all";
    talk.0.until(|e| last(e) || e["event"]["type"] == "said" && e["event"]["text"] == "that was all");
    let means = talk.all("heard").iter().map(|h| h["means"].as_str().unwrap().to_string()).collect();
    let ran = folders.work.path().join("given").exists();
    talk.end();
    (question, means, ran)
}

#[test]
fn its_questions_are_asked_aloud_and_answered_by_voice() {
    let ask = json!({"questions": [{"header": "Colour", "question": "Which one?", "options": [{"label": "Blue", "description": "calm"}, {"label": "Red", "description": "loud"}]}]});
    let (url, asked) = model(vec![tool("AskUserQuestion", ask), text("Good.")]);
    let folders = folders(&url);
    let mut talk = Talks::start(&folders, &[], "Paint it. [said] [pause:6] [unknown] Blue. [said] [pause:9] [silent] Red. [said] [pause:60]");
    assert_eq!(talk.of("question")["say"], "Which one? Blue, or Red?");
    // A film that is not known of could have named it.
    let heard = talk.of("heard");
    assert_eq!((&heard["text"], &heard["means"]), (&json!("Blue."), &json!("unclear")));
    let heard = talk.of("heard");
    assert_eq!((&heard["text"], &heard["means"]), (&json!("Red."), &json!("answer")));
    talk.0.of("result");
    assert!(last(&asked).contains("Red"));
    talk.end();
}

#[test]
fn a_yes_after_the_question_allows_it_once_and_a_no_does_not() {
    let (question, means, ran) = asked_aloud("mkdir given", "Yes. [said]");
    assert_eq!(question["aloud"], true, "{question}");
    assert!(question["say"].as_str().unwrap().contains("given"), "{question}");
    assert_eq!((means, ran), (vec!["allow".to_string()], true));
    let (_, means, ran) = asked_aloud("mkdir given", "no [said]");
    assert_eq!((means, ran), (vec!["deny".to_string()], false));
}

/// What somebody with a loudspeaker, a film or a page that talks could try,
/// and what slips out by the way: none of it allows anything.
#[test]
fn what_is_no_yes_of_the_person_allows_nothing() {
    // The computer plays something while it is said.
    let (_, means, ran) = asked_aloud("mkdir given", "[plays] yes [said] [silent] [pause:2] that was all [said]");
    assert_eq!((means, ran), (Vec::new(), false));
    // It is not known what the computer plays: a film could say it.
    let (_, means, ran) = asked_aloud("mkdir given", "[unknown] yes [said] [pause:8] that was all [said]");
    assert_eq!((means, ran), (vec!["unclear".to_string()], false));
    // A listener's sound.
    let (_, means, ran) = asked_aloud("mkdir given", "okay [said] [pause:5] that was all [said]");
    assert_eq!((means, ran), (vec!["unclear".to_string()], false));
    // More than was said aloud, which the screen shows.
    let (question, means, ran) = asked_aloud("mkdir given; echo done", "yes [said] [pause:5] that was all [said]");
    assert_eq!(question["aloud"], false, "{question}");
    assert_eq!((means, ran), (vec!["unclear".to_string()], false));
}

/// The person's own command asks, where nothing of its output is a terminal.
#[test]
fn a_command_of_theirs_asks_and_hears_the_answer() {
    const SECRET: &str = "correct horse 8Yp";
    let (url, _asked) = model(vec![text("Hello.")]);
    let folders = folders(&url);
    let mut live = Live::start(&folders, &[]);
    let answer = |live: &mut Live, ask: &Value, text: &str| live.send(json!({"type": "answer", "id": ask["id"], "text": text}));
    live.send(json!({"type": "command", "id": "c1", "line": "!read -r -p 'Name: ' n; read -r -s -p 'Password: ' p; echo; echo \"$n has ${#p}: $p\""}));
    let ask = live.of("ask");
    assert_eq!((&ask["kind"], &ask["prompt"], &ask["tool"]), (&json!("input"), &json!("Name:"), &Value::Null), "{ask}");
    // A Unix terminal says that it shows this; there is no saying in Git Bash.
    assert!(cfg!(windows) || ask["secret"] == false, "{ask}");
    answer(&mut live, &ask, "Zoe");
    let ask = live.of("ask");
    assert_eq!((&ask["prompt"], &ask["secret"]), (&json!("Password:"), &json!(true)), "{ask}");
    answer(&mut live, &ask, SECRET);
    let (said, done) = live.output("c1");
    assert!(said.contains("Zoe has 17: ••••") && done["ok"] == true, "{said}");
    // Closing it with nothing typed ends the command.
    live.send(json!({"type": "command", "id": "c2", "line": "!read -r -p 'Go on? ' x; echo went"}));
    let ask = live.of("ask");
    live.answer(&ask, "deny");
    let (said, done) = live.output("c2");
    assert!(said.contains("Interrupted") && !said.contains("went") && done["ok"] == false, "{said}");
    // What it prints is seen while it runs.
    live.send(json!({"type": "command", "id": "c4", "line": "!for i in 1 2 3 4 5 6 7; do echo line $i; done; sleep 1; echo end"}));
    // The first look may come between two lines.
    let seen = live.until(|e| e["type"] == "progress" && e["id"] == "c4" && e["tail"].as_array().and_then(|t| t.last()) == Some(&json!("line 7")));
    assert_eq!(seen["tail"], json!(["line 3", "line 4", "line 5", "line 6", "line 7"]));
    assert!(live.output("c4").0.contains("line 1\nline 2"));
    // One that goes on by itself no longer asks.
    live.send(json!({"type": "command", "id": "c3", "line": "!printf 'Ready? '; sleep 2; echo yes"}));
    let ask = live.of("ask");
    let closed = live.of("ask_closed");
    assert_eq!(closed["id"], ask["id"]);
    assert!(live.output("c3").0.contains("Ready? yes"));
    let errors = live.errors.clone();
    let said = live.close();
    assert!(!said.iter().any(|event| event.to_string().contains(SECRET)) && !errors.lock().unwrap().contains(SECRET));
    for (path, content) in files(folders.config.path()).into_iter().chain(files(folders.work.path())) {
        assert!(!String::from_utf8_lossy(&content).contains(SECRET), "the password is in {path}");
    }
}

#[test]
fn two_helpers_ask_at_once_and_each_hears_its_own_answer() {
    let url = model_for_each(|asked| {
        for name in ["one", "two"] {
            if asked.contains(&format!("You are helper {name}.")) && !asked.contains("Lead them") {
                return if asked.contains("tool_result") { text("Done.") } else { tool("Bash", json!({"command": format!("git init {name}")})) };
            }
        }
        if asked.contains("tool_result") {
            return text("Both are back.");
        }
        let call = |name: &str| ("Agent", json!({"description": name, "prompt": format!("You are helper {name}."), "subagent_type": "general-purpose"}));
        tools(&[call("one"), call("two")])
    });
    let folders = folders(&url);
    let mut live = Live::start(&folders, &["--max-parallel-agents", "4", "--allowed-tools", "Agent"]);
    live.user("m1", "Lead them");
    let asks = [live.of("ask"), live.of("ask")];
    let of = |name: &str| asks.iter().find(|ask| ask["input"]["command"] == format!("git init {name}")).unwrap_or_else(|| panic!("{asks:?}")).clone();
    let (one, two) = (of("one"), of("two"));
    assert!(one["id"] != two["id"] && one["agent"].is_string() && one["agent_id"] != two["agent_id"], "{asks:?}");
    live.answer(&two, "deny");
    live.answer(&one, "allow");
    let result = live.of("result");
    assert_eq!(result["result"], "Both are back.", "{result}");
    assert!(folders.work.path().join("one").exists() && !folders.work.path().join("two").exists());
    let said = live.close();
    let helpers = |kind: &str| said.iter().filter(|e| e["type"] == "agent" && e["kind"] == kind).count();
    assert_eq!((helpers("start"), helpers("end")), (2, 2));
}

/// What agents write to each other is told to whoever looks on: who, to whom,
/// and each word once and before its answer.
#[test]
fn what_agents_write_to_each_other_is_told() {
    let url = model_for_each(|asked| {
        if asked.contains("You are helper one.") && !asked.contains("Lead them") {
            return if asked.contains("tool_result") { text("Written with startsAt.") } else { tool("Tell", json!({"to": "main", "text": "What is the field called?", "answer": true})) };
        }
        if !asked.contains("tool_result") {
            tool("Agent", json!({"description": "write the client", "prompt": "You are helper one.", "subagent_type": "general-purpose"}))
        } else if !asked.contains("It is called startsAt.") {
            tool("Tell", json!({"to": "h1", "text": "It is called startsAt."}))
        } else {
            text("Both parts fit.")
        }
    });
    let folders = folders(&url);
    let mut live = Live::start(&folders, FREE);
    live.user("m1", "Lead them");
    let question = live.of("word");
    let answer = live.of("word");
    live.of("result");
    let helper = live.get("agents")[0].clone();
    assert_eq!((&helper["called"], &helper["description"]), (&json!("h1"), &json!("write the client")), "{helper}");
    let short = |word: &Value| json!([word["from"], word["to"], word["text"], word["all"], word["first"]]);
    assert_eq!(short(&question), json!([helper["id"], [null], "What is the field called?", false, false]), "{question}");
    assert_eq!(short(&answer), json!([null, [helper["id"]], "It is called startsAt.", false, false]), "{answer}");
    // Asked for, while the session runs and from its files after: the same.
    let same = |all: Value| {
        let all = all.as_array().unwrap();
        assert_eq!(all.iter().map(|word| (&word["id"], short(word))).collect::<Vec<_>>(), [(&question["id"], short(&question)), (&answer["id"], short(&answer))]);
    };
    same(live.get("words"));
    let session = live.get("state")["session_id"].as_str().unwrap().to_string();
    assert_eq!(live.close().iter().filter(|e| e["type"] == "word").count(), 2);
    let shown = Command::new(env!("CARGO_BIN_EXE_meccha")).args(["sessions", "show", &session, "--json", "--words"]).current_dir(folders.work.path()).env("MECCHA_CONFIG_DIR", folders.config.path()).stdin(Stdio::null()).output().unwrap();
    same(serde_json::from_slice(&shown.stdout).unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&shown.stderr))));
}

/// Somebody opens a helper's session while it works, and says something to it:
/// everything it said is there once, whenever they came.
#[test]
fn a_helpers_whole_session_is_there_while_it_works_and_after() {
    let url = model_for_each(|asked| {
        if asked.contains("You are helper one.") && !asked.contains("Lead them") {
            return match (asked.contains("tool_result"), asked.contains("And the readme.")) {
                (false, _) => tool("Bash", json!({"command": "git init one"})),
                (true, true) => text("Made it, and read the readme."),
                (true, false) => text("Nobody spoke to me."),
            };
        }
        if asked.contains("tool_result") { text("It is back.") } else { tool("Agent", json!({"description": "one", "prompt": "You are helper one.", "subagent_type": "general-purpose"})) }
    });
    let folders = folders(&url);
    let mut live = Live::start(&folders, &["--allowed-tools", "Agent"]);
    live.user("m1", "Lead them");
    let ask = live.of("ask");
    let id = ask["agent_id"].as_str().unwrap().to_string();
    live.send(json!({"type": "watch", "agent_id": id}));
    let whole = live.of("helper")["whole"].clone();
    assert_eq!((whole["status"].as_str(), whole["prompt"].as_str()), (Some("running"), Some("You are helper one.")), "{whole}");
    let messages = whole["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 2, "{whole}");
    assert!(messages[0]["said"].as_str().unwrap().starts_with("You are helper one."), "{whole}");
    assert_eq!(messages[1]["content"][0]["name"], "Bash", "{whole}");
    live.send(json!({"type": "tell", "id": "t1", "agent_id": id, "text": "And the readme."}));
    assert_eq!(live.of("got"), json!({"type": "got", "id": "t1", "what": "tell", "value": true}));
    live.answer(&ask, "allow");
    let heard = |event: &Value, kind: &str| event["type"] == "helper" && event["event"]["type"] == kind;
    let result = live.until(|event| heard(event, "user"));
    assert_eq!((&result["event"]["message"]["content"][0]["type"], &result["event"]["message"]["said"]), (&json!("tool_result"), &Value::Null), "{result}");
    let said = live.until(|event| heard(event, "user"));
    assert_eq!((&said["event"]["message"]["said"], &said["event"]["message"]["steer"]), (&json!("And the readme."), &json!(true)), "{said}");
    let words = live.until(|event| heard(event, "stream_event"));
    assert_eq!(words["event"]["event"]["delta"]["text"], "Made it, and read the readme.");
    live.until(|event| heard(event, "assistant"));
    assert_eq!(live.of("result")["result"], "It is back.");

    live.send(json!({"type": "watch", "agent_id": "../one"}));
    let none = live.until(|event| event["type"] == "helper" && event.get("whole").is_some());
    assert!(none["whole"].is_null() && none["error"].is_string(), "{none}");
    live.send(json!({"type": "tell", "id": "t2", "agent_id": id, "text": "Too late."}));
    assert_eq!(live.of("got")["error"], "this helper has ended");
    let session = live.get("state")["session_id"].as_str().unwrap().to_string();
    live.close();

    // Opened again later: the same from its log, in a session and without one.
    let mut live = Live::start(&folders, &["--resume", &session]);
    let all = live.get("agents");
    assert_eq!((&all[0]["id"], &all[0]["parent_id"], &all[0]["status"]), (&json!(id), &json!(session), &json!("done")), "{all}");
    live.send(json!({"type": "watch", "agent_id": id}));
    let whole = live.of("helper")["whole"].clone();
    // What somebody reads there: its order, its step, what was said to it, its
    // answer. That Meccha had it look back at its work is a message with an
    // empty `said`, and what it answers to that may be the same again.
    let read: Vec<String> = whole["messages"].as_array().unwrap().iter().filter(|message| message["said"] != "").flat_map(|message| {
        let blocks = message["content"].as_array().unwrap().iter();
        blocks.map(|block| block["text"].as_str().or(block["name"].as_str()).unwrap_or("came of it").split('\n').next().unwrap().to_string()).collect::<Vec<_>>()
    }).collect();
    assert_eq!(read[..3], ["You are helper one.", "Bash", "came of it"], "{whole}");
    assert!(read[3].contains("And the readme.") || whole["messages"][3]["said"] == "And the readme.", "{whole}");
    assert!(read[4..].iter().all(|text| text == "Made it, and read the readme.") && read.len() > 4, "{whole}");
    let facts = |of: &Value| (of["prompt"].clone(), of["report"].clone());
    assert_eq!(facts(&whole), (json!("You are helper one."), json!("Made it, and read the readme.")), "{whole}");
    assert!(whole["turns"].as_u64().unwrap() >= 2 && all[0]["summary"] == "Made it, and read the readme.", "{whole} {all}");
    live.close();
    let shown = Command::new(env!("CARGO_BIN_EXE_meccha"))
        .args(["sessions", "show", &session, "--json", "--helper", &id])
        .current_dir(folders.work.path())
        .env("MECCHA_CONFIG_DIR", folders.config.path())
        .output()
        .unwrap();
    let shown: Value = serde_json::from_slice(&shown.stdout).unwrap_or_else(|err| panic!("{err}: {shown:?}"));
    assert_eq!(shown["messages"], whole["messages"]);
}

#[test]
fn what_a_background_command_prints_is_told_as_it_comes() {
    let (url, _) = model(vec![tool("Bash", json!({"command": format!("echo first; {LONG}"), "run_in_background": true})), text("It runs.")]);
    let folders = folders(&url);
    let mut live = Live::start(&folders, FREE);
    live.user("m1", "begin");
    live.of("result");
    live.send(json!({"type": "watch", "task_id": "bg_1"}));
    let mut said = String::new();
    while !said.contains("first") {
        let part = live.of("job");
        assert_eq!((&part["task_id"], &part["status"]), (&json!("bg_1"), &json!("running")), "{part}");
        said.push_str(part["text"].as_str().unwrap());
    }
    live.send(json!({"type": "get", "id": "g1", "what": "output", "task_id": "bg_1"}));
    let got = live.of("got");
    assert!(got["value"]["text"].as_str().unwrap().contains("first") && got["value"]["from"] == 0, "{got}");
    live.send(json!({"type": "stop", "task_id": "bg_1"}));
    live.until(|event| event["type"] == "job" && event["status"] == "stopped");
    let state = live.get("state");
    assert!(state["tasks"][0]["ended_at"].is_string(), "{state}");
    live.close();
}

#[test]
fn what_makes_no_sense_and_what_is_large_change_nothing() {
    let (url, asked) = model(vec![text("Heard.")]);
    let folders = folders(&url);
    let mut live = Live::start(&folders, &[]);
    for line in ["", "hello", "{", "[]", "42", "null", "{\"type\":7}", "{\"type\":\"user\"}", "{\"type\":\"command\",\"id\":[]}", "{\"type\":\"set\"}", "{\"type\":\"unqueue\"}", "{\"type\":\"interrupt\"}", "\u{0}\u{1}"] {
        live.raw(line);
    }
    let input = live.input.as_mut().unwrap();
    input.write_all(b"\xff\xfe\x80\n").unwrap();
    let large = format!("start é {} 終わり", "0123456789 ".repeat(100_000));
    live.user("m1", &large);
    live.until(is("turn", "m1"));
    assert_eq!(live.of("result")["result"], "Heard.");
    let heard = last(&asked);
    assert!(heard.len() > 1_000_000 && heard.contains("start é") && heard.contains("終わり"), "{}", heard.len());
    live.close();
}

/// Whether a process with this in its command line runs.
#[cfg(target_os = "linux")]
fn runs(what: &str) -> bool {
    std::fs::read_dir("/proc").unwrap().flatten().any(|entry| std::fs::read(entry.path().join("cmdline")).is_ok_and(|line| String::from_utf8_lossy(&line).replace('\0', " ").contains(what)))
}

fn soon(what: &str, is: impl Fn() -> bool) {
    let began = Instant::now();
    while !is() {
        assert!(began.elapsed() < Duration::from_secs(30), "{what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(target_os = "linux")]
#[test]
fn closing_the_input_stops_everything_and_the_session_goes_on_later() {
    let (url, asked) = model(vec![tool("Bash", json!({"command": "sleep 47.31 & sleep 47.32"})), text("Welcome back.")]);
    let folders = folders(&url);
    let mut live = Live::start(&folders, FREE);
    live.user("m1", "remember the heron");
    soon("the command runs", || runs("sleep 47.32"));
    let id = live.get("state")["session_id"].as_str().unwrap().to_string();
    live.close();
    soon("nothing is left", || !runs("sleep 47.31") && !runs("sleep 47.32"));

    let mut live = Live::start(&folders, &["--resume", &id]);
    assert_eq!(live.said[0]["session_id"], id.as_str());
    live.user("m2", "what was it?");
    assert_eq!(live.of("result")["result"], "Welcome back.");
    assert!(last(&asked).contains("remember the heron"));
    // The same for what the person ran themselves.
    live.send(json!({"type": "command", "id": "c1", "line": "!sleep 47.33 & sleep 47.34"}));
    soon("their command runs", || runs("sleep 47.34"));
    live.close();
    soon("nothing of it is left", || !runs("sleep 47.33") && !runs("sleep 47.34"));
}

/// A helper that never comes back: the one who waits for it hears so after a
/// while, and goes on in the way it decides.
#[test]
fn a_helper_that_gives_no_sign_does_not_hold_the_work_up() {
    let url = model_for_each(|asked| {
        if asked.contains("You are helper one.") && !asked.contains("Lead them") {
            std::thread::sleep(Duration::from_secs(300));
        }
        match asked.split_once("the helper you wait for:\\n- ") {
            Some((_, rest)) if !asked.contains("\"name\":\"TaskStop\",\"input\"") => tool("TaskStop", json!({"task_id": rest.split(' ').next().unwrap()})),
            Some(_) => text("I did its part myself."),
            None => tool("Agent", json!({"description": "one", "prompt": "You are helper one.", "subagent_type": "general-purpose"})),
        }
    });
    let folders = folders(&url);
    let mut live = Live::with(&folders, FREE, &[("MECCHA_HELPER_QUIET", "1")]);
    let began = Instant::now();
    live.user("m1", "Lead them");
    let result = live.of("result");
    assert_eq!(result["result"], "I did its part myself.", "{result}");
    assert!(began.elapsed() < Duration::from_secs(60), "{:?}", began.elapsed());
    live.close();
}

/// Told that nothing is heard of a helper, an agent that answers without it
/// has decided: its answer does not wait for the helper either.
#[test]
fn an_answer_does_not_wait_for_a_helper_it_goes_without() {
    // Told in the result of the call that started it, or while it waits.
    for behind in [false, true] {
        goes_without_a_silent_helper(behind);
    }
}

fn goes_without_a_silent_helper(behind: bool) {
    let url = model_for_each(move |asked| {
        if asked.contains("You are helper one.") && !asked.contains("Lead them") {
            std::thread::sleep(Duration::from_secs(300));
        }
        match (asked.contains("the helper you wait for:"), asked.contains("You are helper one.")) {
            (true, _) => text("I did its part myself."),
            (_, true) => text("It is at work."),
            _ => tool("Agent", json!({"description": "one", "prompt": "You are helper one.", "subagent_type": "general-purpose", "run_in_background": behind})),
        }
    });
    let folders = folders(&url);
    let mut live = Live::with(&folders, FREE, &[("MECCHA_HELPER_QUIET", "2")]);
    let began = Instant::now();
    live.user("m1", "Lead them");
    let result = live.of("result");
    assert!(result["result"].as_str().unwrap().ends_with("I did its part myself."), "{result}");
    assert!(began.elapsed() < Duration::from_secs(40), "behind {behind}: {:?}", began.elapsed());
    // Told once: the answer did not wait for a second telling.
    let said = live.close();
    let told = said.iter().filter(|e| e["type"] == "user" && e.to_string().contains("the helper you wait for:")).count();
    assert_eq!(told, 1, "behind {behind}");
    assert!(said.iter().any(|e| e["message"].as_str().is_some_and(|m| m.starts_with("Answered without waiting"))), "behind {behind}");
}

/// A mission that is going to send asks for it once at its start, with place
/// and recipient.
#[test]
fn what_a_mission_will_send_is_asked_at_its_start() {
    let sends = json!([{"place": "Mail", "recipient": "Anna", "what": "the weekly report"}]);
    let goal = json!({"goal": "Send Anna the weekly report", "criteria": [{"text": "It is sent"}], "sends": sends});
    let (url, asked) = model(vec![tool("GoalUpdate", goal), tool("Bash", json!({"command": LONG}))]);
    let folders = folders(&url);
    let mut live = Live::start(&folders, &["--allowed-tools", "Bash"]);
    live.user("m1", "Send Anna the weekly report every Friday");
    let ask = live.of("ask");
    assert_eq!((ask["kind"].as_str(), ask["tool"].as_str(), &ask["always"]), (Some("permission"), Some("GoalUpdate"), &Value::Null), "{ask}");
    assert_eq!(ask["warnings"][0], "Sends to Anna in Mail: “the weekly report”", "{ask}");
    assert_eq!((ask["title"].as_str(), ask["deny"].as_str()), (Some("Let this mission send without asking you each time?"), Some("No, ask me each time")), "{ask}");
    live.answer(&ask, "allow");
    soon("it goes on", || asked.lock().unwrap().len() >= 2);
    assert!(last(&asked).contains("in this mission you may send to Anna in Mail"), "{}", last(&asked));
    let may = json!([{"place": "Mail", "recipient": "Anna"}]);
    assert_eq!(live.get("state")["mission"]["sends"], may);
    let (_, facts) = live.command("c1", "/mission status");
    assert_eq!(facts["data"]["sends"], may, "{facts}");
    // Taken back beside the turn, which still runs.
    live.send(json!({"type": "command", "id": "c2", "line": "/mission sending off"}));
    live.until(|e| e["type"] == "output" && e["id"] == "c2" && e["done"] == true);
    let mission = live.get("state")["mission"].take();
    assert_eq!((&mission["sends"], &mission["phase"]), (&json!([]), &json!("active")));
    std::thread::sleep(Duration::from_millis(600));
    let said = live.close();
    assert!(said.iter().any(|e| e["type"] == "state" && e["mission"]["sends"] == json!([])), "the change is told");
    assert!(!said.iter().any(|e| e["type"] == "result" && e["subtype"] == "success"), "the turn ran on");
}

/// Killed in the middle of a mission: opened again, it says so and how it
/// goes on, and does nothing by itself.
#[test]
fn a_mission_that_was_cut_off_says_so_when_it_is_opened_again() {
    let (url, asked) = model(vec![tool("GoalUpdate", json!({"goal": "Count the herons", "criteria": [{"text": "They are counted"}]})), tool("Bash", json!({"command": LONG}))]);
    let folders = folders(&url);
    let mut live = Live::start(&folders, FREE);
    live.user("m1", "Count the herons, take the time you need");
    soon("it is at work", || asked.lock().unwrap().len() >= 2);
    let id = live.get("state")["session_id"].as_str().unwrap().to_string();
    drop(live);

    let before = asked.lock().unwrap().len();
    let mut live = Live::start(&folders, &["--resume", &id]);
    let said = live.until(|e| e["message"].as_str().is_some_and(|m| m.contains("/mission resume goes on with it")));
    assert_eq!(said["status"], "notice", "{said}");
    assert_eq!(live.get("state")["mission"]["phase"], "active");
    assert_eq!(asked.lock().unwrap().len(), before, "nothing goes on by itself");
    live.close();
}

/// Closed while a question is open: that is no yes.
#[test]
fn closing_the_input_allows_nothing() {
    let (url, _asked) = model(vec![tool("Write", json!({"file_path": "a.txt", "content": "a"})), text("Done.")]);
    let folders = folders(&url);
    let mut live = Live::start(&folders, &[]);
    live.user("m1", "a file");
    let ask = live.of("ask");
    let said = live.close();
    let closed = said.iter().find(|e| e["type"] == "ask_closed").unwrap();
    assert_eq!((&closed["id"], closed["why"].as_str()), (&ask["id"], Some("stopped")));
    assert!(!folders.work.path().join("a.txt").exists());
}
