//! `meccha live` (docs/LIVE.md): the real binary, led over its pipes as the
//! desktop app leads it, against a scripted local model. Nothing leaves the
//! machine.

use serde_json::{json, Value};
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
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
                let body = if asked.contains("\"tools\":[{") { answer(&asked) } else { text("{}") };
                let _ = write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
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
        let mut child = Command::new(env!("CARGO_BIN_EXE_meccha"))
            .arg("live")
            .args(args)
            .current_dir(folders.work.path())
            .env("MECCHA_CONFIG_DIR", folders.config.path())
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

    /// Run a command: what it printed, and its last line.
    fn command(&mut self, id: &str, line: &str) -> (String, Value) {
        self.send(json!({"type": "command", "id": id, "line": line}));
        self.output(id)
    }

    fn output(&mut self, id: &str) -> (String, Value) {
        let mut printed = String::new();
        loop {
            let event = self.until(|event| event["type"] == "output" && event["id"] == id);
            printed.push_str(event["text"].as_str().unwrap());
            if event["done"] == true {
                return (printed, event);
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
    assert_eq!(result["subtype"], "interrupted", "{result}");
    assert!(!folders.work.path().join("note.txt").exists() && !folders.work.path().join("other.txt").exists());
    // The session stays.
    live.user("m2", "go on");
    live.until(is("turn", "m2"));
    assert_eq!(live.of("result")["result"], "Fine.");
    let said = live.close();
    assert_eq!(said.iter().filter(|e| e["type"] == "turn").count(), 2);
    assert_eq!(said.iter().filter(|e| e["type"] == "result").count(), 2);
}

#[test]
fn a_question_and_a_plan_wait_for_the_person() {
    let (url, asked) = model(vec![
        tool("AskUserQuestion", json!({"questions": [{"header": "Colour", "question": "Which one?", "options": [{"label": "Blue", "description": "calm"}, {"label": "Red", "description": "loud"}]}, {"header": "Name", "question": "And its name?", "options": [{"label": "Ada", "description": ""}, {"label": "Bo", "description": ""}]}]})),
        tool("ExitPlanMode", json!({"plan": "1. Paint it"})),
        text("Painted."),
    ]);
    let folders = folders(&url);
    let mut live = Live::start(&folders, &["--permission-mode", "plan"]);
    live.user("m1", "paint");
    let ask = live.of("ask");
    assert_eq!((ask["kind"].as_str(), ask["questions"][0]["options"][1]["label"].as_str()), (Some("question"), Some("Red")), "{ask}");
    live.send(json!({"type": "answer", "id": ask["id"], "answers": [{"labels": ["Green"]}]}));
    live.send(json!({"type": "answer", "id": ask["id"], "answers": [{"labels": ["Blue"]}, {"labels": [], "other": "Zoë 🎨"}]}));
    let ask = live.of("ask");
    assert!(last(&asked).contains("Blue") && last(&asked).contains("Zoë 🎨"));
    assert_eq!((ask["kind"].as_str(), ask["text"].as_str()), (Some("plan"), Some("1. Paint it")), "{ask}");
    live.answer(&ask, "allow");
    live.until(|e| e["type"] == "state" && e["mode"] == "default");
    assert_eq!(live.of("result")["result"], "Painted.");
    live.close();
}

#[test]
fn messages_steer_wait_and_come_back_and_a_turn_stops() {
    let (url, asked) = model(vec![
        tool("Bash", json!({"command": LONG})),
        text("First done."),
        text("Second done."),
        tool("Bash", json!({"command": LONG})),
        text("Third done."),
    ]);
    let folders = folders(&url);
    let mut live = Live::start(&folders, FREE);
    live.user("m1", "work");
    live.until(|e| e["type"] == "assistant");
    live.send(json!({"type": "user", "id": "m2", "text": "after that", "when": "next"}));
    assert_eq!(live.of("queue")["ids"], json!(["m2"]));
    live.send(json!({"type": "user", "id": "m3", "text": "and this", "when": "next"}));
    assert_eq!(live.of("queue")["ids"], json!(["m2", "m3"]));
    live.send(json!({"type": "unqueue", "id": "m3"}));
    assert_eq!(live.of("queue")["ids"], json!(["m2"]));
    live.user("m4", "steer to the left");
    live.until(is("steered", "m4"));
    assert_eq!(live.of("result")["result"], "First done.");
    assert!(last(&asked).contains("steer to the left"));
    live.until(is("turn", "m2"));
    assert_eq!(live.of("result")["result"], "Second done.");
    assert!(last(&asked).contains("after that") && !last(&asked).contains("and this"));
    live.user("m5", "work again");
    live.until(|e| e["type"] == "assistant");
    let began = Instant::now();
    live.send(json!({"type": "interrupt"}));
    assert_eq!(live.of("result")["subtype"], "interrupted");
    assert!(began.elapsed() < Duration::from_secs(8), "{:?}", began.elapsed());
    live.user("m6", "go on");
    live.until(is("turn", "m6"));
    assert_eq!(live.of("result")["result"], "Third done.");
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

#[test]
fn commands_print_ask_and_say_how_they_ended() {
    let (url, asked) = model(vec![text("Hello."), text("Again.")]);
    let folders = folders(&url);
    let mut live = Live::start(&folders, &[]);
    let (help, done) = live.command("c1", "/help");
    assert!(help.contains("/rewind") && help.contains("\u{1b}[") && done["ok"] == true, "{help}");
    let (said, done) = live.command("c2", "/nosuchthing");
    assert!(said.contains("nosuchthing") && done["ok"] == false, "{said}");
    let (printed, done) = live.command("c3", "!echo grüße 日本");
    assert!(printed.contains("grüße 日本") && done["ok"] == true, "{printed}");
    assert!(live.command("c4", "/voice").1["needs_terminal"] == true);
    // One that lets you choose asks.
    live.send(json!({"type": "command", "id": "c5", "line": "/permissions"}));
    let ask = live.of("ask");
    assert_eq!(ask["kind"], "question", "{ask}");
    let first = ask["questions"][0]["options"][0]["label"].clone();
    live.send(json!({"type": "answer", "id": ask["id"], "answers": [{"labels": [first]}]}));
    let ask = live.of("ask");
    let plan = ask["questions"][0]["options"].as_array().unwrap().iter().find(|o| o["label"] == "plan").unwrap_or_else(|| panic!("{ask}"))["label"].clone();
    live.send(json!({"type": "answer", "id": ask["id"], "answers": [{"labels": [plan]}]}));
    assert_eq!(live.output("c5").1["ok"], true);
    assert_eq!(live.get("state")["mode"], "plan");
    let commands = live.get("commands");
    assert!(commands.as_array().unwrap().iter().any(|c| c["name"].as_str().unwrap().contains("rewind")), "{commands}");
    // A prompt that is taken back comes as a draft.
    live.user("m1", "say hello");
    live.of("result");
    assert!(last(&asked).contains("grüße 日本"), "the model knows what the person ran");
    live.send(json!({"type": "command", "id": "c6", "line": "/rewind"}));
    let mut drafted = false;
    loop {
        let event = live.until(|e| matches!(e["type"].as_str(), Some("ask" | "draft" | "output")));
        match event["type"].as_str() {
            Some("ask") => {
                let first = event["questions"][0]["options"][0]["label"].clone();
                live.send(json!({"type": "answer", "id": event["id"], "answers": [{"labels": [first]}]}));
            }
            Some("draft") => {
                assert_eq!(event["text"], "say hello");
                drafted = true;
            }
            _ if event["done"] == true => break,
            _ => {}
        }
    }
    assert!(drafted);
    let before = live.get("state")["session_id"].clone();
    live.command("c7", "/clear");
    assert_ne!(live.get("state")["session_id"], before);
    assert_eq!(live.command("c8", "/exit").1["done"], true);
    live.close();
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
    let mut live = Live::start(&folders, &["--max-parallel-agents", "4"]);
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

#[cfg(target_os = "linux")]
fn soon(what: &str, is: impl Fn() -> bool) {
    let began = Instant::now();
    while !is() {
        assert!(began.elapsed() < Duration::from_secs(10), "{what}");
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
