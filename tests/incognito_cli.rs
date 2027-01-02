//! Incognito with the real binary against a scripted local model: what is
//! said and noted in such a session is there while it runs and gone after
//! it, also when it is killed. Nothing leaves the machine.

use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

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
    static CALLS: AtomicUsize = AtomicUsize::new(0);
    reply(json!({"type": "tool_use", "id": format!("toolu_{}", CALLS.fetch_add(1, Ordering::SeqCst)), "name": name, "input": {}}), json!({"type": "input_json_delta", "partial_json": input.to_string()}), "tool_use")
}

fn text(said: &str) -> String {
    reply(json!({"type": "text", "text": ""}), json!({"type": "text_delta", "text": said}), "end_turn")
}

/// Serves any number of agents at once, each what `answer` has for it.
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
                send(&mut stream, &body);
            });
        }
    });
    url
}

fn request(stream: &mut TcpStream) -> String {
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
    String::from_utf8_lossy(&got).into_owned()
}

fn send(stream: &mut TcpStream, body: &str) {
    let _ = write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
}

/// A computer on which Meccha was used before.
struct Used {
    config: tempfile::TempDir,
    work: tempfile::TempDir,
}

impl Used {
    fn new(url: &str) -> Used {
        let used = Used { config: tempfile::tempdir().unwrap(), work: tempfile::tempdir().unwrap() };
        let put = |name: &str, text: &str| {
            let path = used.config.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        put("config.json", &json!({"provider": {"protocol": "anthropic", "base_url": url, "model": "test", "auth": "none"}}).to_string());
        put("MECCHA.md", "The person likes their tea green.\n");
        put("memory/INDEX.md", "- the person moves house in spring\n");
        std::fs::write(used.work.path().join("a.txt"), "there before\n").unwrap();
        used
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_meccha"));
        command.args(args).current_dir(self.work.path()).env("MECCHA_CONFIG_DIR", self.config.path());
        command.env_remove("MECCHA_SESSION_ID").env_remove("MECCHA_INCOGNITO").stdin(Stdio::null());
        command
    }

    fn files(&self) -> BTreeMap<PathBuf, Vec<u8>> {
        let all = [self.config.path(), self.work.path()].into_iter().flat_map(|dir| walkdir::WalkDir::new(dir).into_iter().flatten());
        all.map(|e| (e.path().to_path_buf(), std::fs::read(e.path()).unwrap_or_default())).collect()
    }
}

/// The folder for notes that the request names.
fn notes_of(asked: &str) -> PathBuf {
    let body: Value = serde_json::from_str(&asked[asked.find("\r\n\r\n").unwrap() + 4..]).unwrap();
    // Wherever in the request it stands.
    fn texts(value: &Value, out: &mut Vec<String>) {
        match value {
            Value::String(text) => out.push(text.clone()),
            Value::Array(all) => all.iter().for_each(|v| texts(v, out)),
            Value::Object(map) => map.values().for_each(|v| texts(v, out)),
            _ => {}
        }
    }
    let mut all = Vec::new();
    texts(&body, &mut all);
    let named = all.iter().flat_map(|text| text.lines()).find_map(|l| l.strip_prefix("Memory directory: "));
    PathBuf::from(named.expect("the request names the folder for notes"))
}

/// The folder of the whole session, above that of its settings.
fn session_of(notes: &Path) -> PathBuf {
    let at = notes.ancestors().find(|p| p.parent().and_then(Path::file_name).is_some_and(|n| n == "incognito"));
    at.expect("the notes lie in a folder of the session").to_path_buf()
}

fn goes(dir: &Path) {
    let until = Instant::now() + Duration::from_secs(40);
    while dir.exists() {
        let left = || walkdir::WalkDir::new(dir).into_iter().flatten().map(|e| e.path().to_path_buf()).collect::<Vec<_>>();
        assert!(Instant::now() < until, "still there: {:?}", left());
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn nothing_of_it_stays_but_the_files_that_were_asked_for() {
    let (seen, asked) = mpsc::channel();
    let steps = AtomicUsize::new(0);
    let url = model_for_each(move |request| {
        let _ = seen.send(request.to_string());
        match steps.fetch_add(1, Ordering::SeqCst) {
            0 => tool("Write", json!({"file_path": notes_of(request).join("notes/plan.md"), "content": "---\ndescription: the secret plan\n---\nmarzipan\n"})),
            1 => tool("Bash", json!({"command": "echo asked for > wanted.txt; echo \"$TMPDIR$TEMP\""})),
            _ => text("It is done."),
        }
    });
    let used = Used::new(&url);
    let before = used.files();
    let out = used.command(&["--incognito", "-p", "Write wanted.txt", "--dangerously-skip-permissions"]).output().unwrap();
    let said = format!("{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success() && said.contains("It is done."), "{said}");
    let all: Vec<String> = asked.try_iter().collect();
    // Set up as the person has it, and told what it is.
    assert!(all[0].contains("likes their tea green") && all[0].contains("This is an incognito session."), "{}", all[0]);
    // What was noted before is not brought into it.
    assert!(!all[0].contains("moves house"), "{}", all[0]);
    let id = session_of(&notes_of(&all[0]));
    let own_temp = format!("meccha-incognito-{}", id.file_name().unwrap().to_string_lossy());
    assert!(all.last().unwrap().contains(&own_temp), "its temporary files are its own: {}", all.last().unwrap());
    goes(&id);
    let mut after = used.files();
    let wanted = after.remove(&used.work.path().join("wanted.txt")).expect("the file that was asked for");
    assert!(String::from_utf8_lossy(&wanted).contains("asked for"));
    assert_eq!(before.keys().collect::<Vec<_>>(), after.keys().collect::<Vec<_>>());
    assert!(before == after, "nothing that was there has changed");

    // The next ordinary session knows nothing of it, and is kept as ever.
    let out = used.command(&["-p", "And now?", "--dangerously-skip-permissions"]).output().unwrap();
    assert!(out.status.success());
    let all: Vec<String> = asked.try_iter().collect();
    assert!(!all[0].contains("incognito session") && !all[0].contains("secret plan") && all[0].contains("moves house"), "{}", all[0]);
    assert!(used.config.path().join("projects").is_dir());
}

#[test]
fn it_goes_too_when_the_session_is_killed() {
    let (seen, asked) = mpsc::channel();
    let url = model_for_each(move |request| {
        let _ = seen.send(request.to_string());
        std::thread::sleep(Duration::from_secs(120));
        text("Too late.")
    });
    let used = Used::new(&url);
    let before = used.files();
    let mut child = used.command(&["--incognito", "-p", "Take your time"]).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
    let request = asked.recv_timeout(Duration::from_secs(60)).unwrap();
    let id = session_of(&notes_of(&request));
    assert!(id.join("config/projects").is_dir(), "while it runs, it has its conversation");
    child.kill().unwrap();
    child.wait().unwrap();
    goes(&id);
    assert!(before == used.files());
}

#[test]
fn it_does_not_go_on_with_a_kept_session() {
    let used = Used::new("http://127.0.0.1:9");
    let out = used.command(&["--incognito", "--continue", "-p", "Where were we?"]).output().unwrap();
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success() && said.contains("cannot be used with"), "{said}");
}
