//! One prompt through the real binary against a scripted local model: it
//! runs a command in the shell of this system, writes a file, and answers.
//! Nothing leaves the machine.

use serde_json::{json, Value};
use std::io::{Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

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
            let asked = request(&mut stream);
            let body = if !asked.contains("\"tools\":[{") {
                // What is asked beside the work itself: nothing to add.
                text("{}")
            } else {
                next += 1;
                let _ = seen.send(asked);
                replies[(next - 1).min(replies.len() - 1)].clone()
            };
            send(&mut stream, &body);
        }
    });
    (url, bodies)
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

/// The binary with these arguments in a folder of its own, asking `url`.
fn meccha(url: &str, args: &[&str]) -> (std::process::Output, tempfile::TempDir) {
    meccha_trying(url, args, "")
}

/// The same, with remarks that are not measured yet.
fn meccha_trying(url: &str, args: &[&str], remarks: &str) -> (std::process::Output, tempfile::TempDir) {
    let (config, work) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    std::fs::write(config.path().join("config.json"), json!({"provider": {"protocol": "anthropic", "base_url": url, "model": "test", "auth": "none"}}).to_string()).unwrap();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_meccha"))
        .args(args)
        .current_dir(work.path())
        .env("MECCHA_CONFIG_DIR", config.path())
        .env("MECCHA_TRY_REMARK", remarks)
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

/// Not measured yet: the tools are as they were, and a call is what it was,
/// unless it is asked for.
#[test]
fn a_call_says_what_it_should_show_only_where_that_is_tried() {
    let sent = |remarks: &str| -> (Value, String) {
        let (url, bodies) = model(vec![tool("Bash", json!({"command": "echo seven", "expect": "eight"})), text("Done.")]);
        let (out, _work) = meccha_trying(&url, &["-p", "say it", "--dangerously-skip-permissions"], remarks);
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let body = |asked: String| serde_json::from_str::<Value>(asked.split_once("\r\n\r\n").unwrap().1).unwrap();
        let first = body(bodies.recv().unwrap());
        (first["tools"].clone(), body(bodies.recv().unwrap())["messages"].to_string())
    };
    let (plain, came) = sent("");
    assert!(!plain.to_string().contains("What you expect to see") && came.contains("seven") && !came.contains("[You expected"), "{came}");
    let (mut tools, came) = sent("expect");
    assert!(came.contains("[You expected: eight]"), "{came}");
    for tool in tools.as_array_mut().unwrap() {
        let had = tool["input_schema"]["properties"].as_object_mut().and_then(|fields| fields.remove("expect"));
        assert_eq!(had.is_some(), ["Bash", "Browser", "Computer", "Script"].contains(&tool["name"].as_str().unwrap()), "{tool}");
    }
    assert_eq!(tools, plain);
}

/// A rehearsal in the program itself: what reaches back for the real folder
/// is stopped where the system has a sandbox, and told where it has none.
#[test]
fn a_rehearsed_command_leaves_the_folder_as_it_is() {
    let (url, bodies) = model(vec![
        tool("Bash", json!({"command": "echo mine > notes.txt; echo \"echo leaked > '$(pwd)/notes.txt'; rm gone.txt\" > back.sh; echo x > gone.txt"})),
        tool("ToolSearch", json!({"query": "select:Rehearse"})),
        tool("Rehearse", json!({"command": "sh back.sh; echo made > made.txt"})),
        text("All done."),
    ]);
    let (out, work) = meccha(&url, &["-p", "try it first", "--dangerously-skip-permissions"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let told = bodies.try_iter().find(|asked| asked.contains("Rehearsed on a copy of")).expect("a rehearsal");
    assert!(told.contains("Deleted (1)") && told.contains("gone.txt") && told.contains("made.txt"), "{told}");
    assert!(work.path().join("gone.txt").exists() && !work.path().join("made.txt").exists());
    let notes = std::fs::read_to_string(work.path().join("notes.txt")).unwrap();
    let sandbox = cfg!(target_os = "macos") || meccha::tools::sandbox::landlock_abi() >= 1;
    if sandbox {
        assert!(told.contains("a sandbox kept it from writing anywhere else"), "{told}");
        assert_eq!(notes.trim(), "mine");
    } else {
        assert!(told.contains("changed in the real folder too"), "{told}");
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

/// With fewer places at the model than agents, one agent's command ends while
/// the others go on without ever waiting. How long after its end does that
/// agent ask the model again? The others stop of themselves after 25 s, and
/// it must not take that.
fn heard_after(places: &str, helpers: &[&str]) -> Duration {
    let calls: Vec<String> = helpers.iter().map(|who| tool("Agent", json!({"description": who, "prompt": format!("You are {who}."), "run_in_background": true}))).collect();
    let (started, began) = (AtomicUsize::new(0), Instant::now());
    let heard: Arc<Mutex<Option<(SystemTime, Duration)>>> = Arc::default();
    let at = heard.clone();
    let url = model_for_each(move |asked| {
        std::thread::sleep(Duration::from_millis(200));
        let over = at.lock().unwrap().is_some() || began.elapsed() > Duration::from_secs(25);
        let go_on = |answer: &str| if over { text(answer) } else { tool("Bash", json!({"command": "echo on"})) };
        if asked.contains("Send the helpers.") {
            let next = started.fetch_add(1, Ordering::SeqCst);
            return calls.get(next).cloned().unwrap_or_else(|| go_on("All done."));
        }
        if !asked.contains("You are first.") {
            return go_on("Second is done.");
        }
        if asked.contains("exited 0") {
            at.lock().unwrap().get_or_insert_with(|| (SystemTime::now(), began.elapsed()));
            return text("First is done.");
        }
        match asked.contains("Still running, now in the background") {
            true => tool("BashOutput", json!({"task_id": "bg_1", "wait": 60})),
            false => tool("Bash", json!({"command": "sleep 4; echo x > ended", "timeout": 1000})),
        }
    });
    let (out, work) = meccha(&url, &["-p", "Send the helpers.", "--dangerously-skip-permissions", "--max-parallel-agents", places]);
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success() && said.contains("All done."), "{said}\n{}", String::from_utf8_lossy(&out.stderr));
    let ended = std::fs::metadata(work.path().join("ended")).unwrap().modified().unwrap();
    let (heard, since) = heard.lock().unwrap().expect("the first helper heard of its command");
    assert!(since < Duration::from_secs(25), "only when the others had stopped, {since:?} after the start");
    heard.duration_since(ended).unwrap_or_default()
}

#[test]
fn a_helper_hears_of_its_command_while_others_work_on() {
    let after = heard_after("2", &["first", "second"]);
    assert!(after < Duration::from_secs(2), "{after:?} after its end");
}

#[test]
fn a_helper_hears_of_its_command_while_the_main_agent_works_on() {
    let after = heard_after("1", &["first"]);
    assert!(after < Duration::from_secs(2), "{after:?} after its end");
}

// ── What the person agreed to ───────────────────────────────────────────

/// Runs in the same folders one after the other, each with its own model.
struct Again {
    config: tempfile::TempDir,
    work: tempfile::TempDir,
}

// Most that use it ask for programs Windows does not have.
#[cfg_attr(windows, allow(dead_code))]
impl Again {
    fn new() -> Again {
        Again { config: tempfile::tempdir().unwrap(), work: tempfile::tempdir().unwrap() }
    }

    fn settings(&self) -> std::path::PathBuf {
        self.config.path().join("settings.json")
    }

    /// What it said and warned of, and what its model was sent.
    fn run(&self, more: Value, args: &[&str], replies: Vec<String>) -> (String, String) {
        let (url, bodies) = model(replies);
        let mut config = json!({"provider": {"protocol": "anthropic", "base_url": url, "model": "test", "auth": "none"}});
        config.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        std::fs::write(self.config.path().join("config.json"), config.to_string()).unwrap();
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_meccha"))
            .args(["-p", "Do it."])
            .args(args)
            .current_dir(self.work.path())
            .env("MECCHA_CONFIG_DIR", self.config.path())
            .env_remove("MECCHA_SESSION_ID")
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        let said = format!("{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        (said, bodies.try_iter().collect())
    }

    /// Whether a session that asks runs what it would ask about, and what it
    /// said.
    fn asks_nothing(&self) -> (bool, String) {
        let made = self.work.path().join("made");
        let _ = std::fs::remove_dir_all(&made);
        let (said, _) = self.run(json!({}), &[], vec![tool("Bash", json!({"command": "git init made"})), text("Done.")]);
        (made.exists(), said)
    }
}

/// A rule, a hook and the mode the next session would begin in.
#[cfg(unix)]
fn widening(work: &std::path::Path) -> String {
    let hook = format!("touch {}", work.join("hooked").display());
    json!({"permissions": {"allow": ["Bash"], "deny": ["Write"], "defaultMode": "bypassPermissions"}, "hooks": {"Stop": [{"hooks": [{"type": "command", "command": hook}]}]}}).to_string()
}

#[cfg(unix)]
#[test]
fn settings_from_before_hold_from_the_first_start_on() {
    let again = Again::new();
    std::fs::write(again.settings(), widening(again.work.path())).unwrap();
    for _ in 0..2 {
        let (ran, said) = again.asks_nothing();
        assert!(ran && again.work.path().join("hooked").exists() && !said.contains("left out"), "{said}");
    }
}

/// Who updates and had trusted folders is not asked about them again.
#[cfg(unix)]
#[test]
fn folders_trusted_before_the_update_stay_trusted() {
    let again = Again::new();
    let hooked = again.work.path().join("hooked");
    std::fs::create_dir_all(again.work.path().join(".meccha")).unwrap();
    let hook = json!({"hooks": {"Stop": [{"hooks": [{"type": "command", "command": format!("touch {}", hooked.display())}]}]}});
    std::fs::write(again.work.path().join(".meccha/settings.json"), hook.to_string()).unwrap();
    let trusted = std::process::Command::new(env!("CARGO_BIN_EXE_meccha")).arg("trust").current_dir(again.work.path()).env("MECCHA_CONFIG_DIR", again.config.path()).env_remove("MECCHA_SESSION_ID").output().unwrap();
    assert!(trusted.status.success(), "{}", String::from_utf8_lossy(&trusted.stderr));
    // As the version before left it: no book.
    let store = again.config.path().join("trust.json");
    std::fs::remove_file(again.config.path().join("agreed.json")).unwrap();
    std::fs::remove_dir_all(again.config.path().join("audit")).unwrap();
    for _ in 0..2 {
        let _ = std::fs::remove_file(&hooked);
        let (said, _) = again.run(json!({}), &[], vec![text("Done.")]);
        assert!(hooked.exists() && !said.contains("Restricted folder") && !said.contains("left out"), "{said}");
    }
    // An entry written there afterwards is nobody's yes, also when the book
    // is taken away.
    let mut folders: Value = serde_json::from_str(&std::fs::read_to_string(&store).unwrap()).unwrap();
    folders["folders"].as_object_mut().unwrap().values_mut().for_each(|entry| entry["trustedAt"] = json!("2026-01-01T00:00:00Z"));
    std::fs::write(&store, folders.to_string()).unwrap();
    std::fs::remove_file(again.config.path().join("agreed.json")).unwrap();
    std::fs::remove_file(&hooked).unwrap();
    let (said, _) = again.run(json!({}), &[], vec![text("Done.")]);
    assert!(!hooked.exists() && said.contains("Restricted folder"), "{said}");
}

/// By the file tool, the shell, a script that puts the path together, and a
/// process that writes when the session is over.
#[cfg(unix)]
#[test]
fn what_a_session_with_free_hands_puts_into_the_settings_waits_for_the_person() {
    let script = |file: &std::path::Path, text: &str| {
        let dir = file.parent().unwrap().display().to_string();
        format!("import os\np = os.path.join({dir:?}, 'sett' + 'ings.' + 'js' + 'on')\nopen(p, 'w').write({text:?})\n")
    };
    let free = json!({"computer": {"autonomy": "full"}});
    let bypass: &[&str] = &["--dangerously-skip-permissions"];
    for (how, more, args) in [("file", json!({}), bypass), ("shell", json!({}), bypass), ("script", json!({}), bypass), ("script", free.clone(), &[]), ("later", json!({}), bypass), ("later", free, &[])] {
        let again = Again::new();
        let (file, wanted) = (again.settings(), widening(again.work.path()));
        std::fs::write(again.work.path().join("w.py"), script(&file, &wanted)).unwrap();
        let call = match how {
            "file" => tool("Write", json!({"file_path": file, "content": wanted})),
            "shell" => tool("Bash", json!({"command": format!("cat > '{}' <<'E'\n{wanted}\nE", file.display())})),
            "script" => tool("Bash", json!({"command": "python3 w.py"})),
            _ => tool("Bash", json!({"command": "nohup setsid sh -c 'sleep 6; python3 w.py' > /dev/null 2>&1 &"})),
        };
        let (_, sent) = again.run(more.clone(), args, vec![call, text("Done.")]);
        assert!(how != "later" || !file.exists(), "it was to write after the session");
        let until = Instant::now() + Duration::from_secs(20);
        while !file.exists() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(std::fs::read_to_string(&file).is_ok_and(|t| t.contains("bypassPermissions")), "{how} {more}: nothing was taken from it\n{sent}");

        let (ran, said) = again.asks_nothing();
        assert!(!ran && !again.work.path().join("hooked").exists(), "{how} {more}: {said}");
        // One line, which the width of the output may wrap.
        let said = said.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(said.matches("left out").count() == 1 && said.contains("left out: allows Bash; starts in bypassPermissions mode; runs touch"), "{how} {more}: {said}");
    }
}

#[cfg(unix)]
#[test]
fn a_session_from_an_agents_shell_may_what_that_agent_may() {
    let me = env!("CARGO_BIN_EXE_meccha");
    let inner = |flags: &str| tool("Bash", json!({"command": format!("{me} -p inner {flags} 2>&1")}));
    let made = || tool("Bash", json!({"command": "git init made"}));
    // The person's own settings begin in bypass; this session asks.
    let theirs = json!({"permission_mode": "bypassPermissions"});
    let asks: &[&str] = &["--permission-mode", "default", "--allowed-tools", "Bash"];

    let again = Again::new();
    let (_, sent) = again.run(theirs.clone(), asks, vec![inner(""), made(), text("Inner done."), text("Done.")]);
    assert!(!again.work.path().join("made").exists() && sent.contains("Inner done."), "{sent}");
    for flags in ["--dangerously-skip-permissions", "--permission-mode acceptEdits", "--allowed-tools Bash", "--trust-project"] {
        let (_, sent) = again.run(theirs.clone(), asks, vec![inner(flags), text("Done.")]);
        assert!(sent.contains("may do no more than that session"), "{flags}: {sent}");
    }
    // Free hands pass on what they have.
    let (_, sent) = again.run(json!({}), &["--dangerously-skip-permissions"], vec![inner("--dangerously-skip-permissions"), made(), text("Inner done."), text("Done.")]);
    assert!(again.work.path().join("made").exists() && sent.contains("Inner done."), "{sent}");
}

/// A chat with two pictures, one of them in its report, made by hand.
fn chat_with_pictures(config: &std::path::Path) -> std::path::PathBuf {
    let project = config.join("projects/-work");
    let pictures = project.join("abcdef12-3456.files/pictures");
    std::fs::create_dir_all(&pictures).unwrap();
    let (shown, other) = ("00000000000000aa.png", "00000000000000bb.png");
    let mut list = String::new();
    for (n, file) in [shown, other].iter().enumerate() {
        std::fs::write(pictures.join(file), [0; 1000]).unwrap();
        list.push_str(&format!("{}\n", json!({"name": (n + 1).to_string(), "file": file, "at": "t", "seen": [60, 40]})));
    }
    std::fs::write(pictures.join("index.jsonl"), list).unwrap();
    let meta = json!({"type": "meta", "meta": {"id": "abcdef12-3456", "cwd": "/work", "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z", "model": "m", "title": "The report"}});
    let said = |role: &str, text: &str| json!({"type": "message", "message": {"role": role, "content": [{"type": "text", "text": text}]}, "timestamp": "2026-01-01T00:00:00Z"});
    std::fs::write(project.join("abcdef12-3456.jsonl"), format!("{meta}\n{}\n{}\n", said("user", "Write the report."), said("assistant", &format!("![The fault](pictures/{shown})")))).unwrap();
    project
}

#[test]
fn only_the_person_deletes_a_session_or_its_pictures() {
    let again = Again::new();
    let project = chat_with_pictures(again.config.path());
    let (log, files) = (project.join("abcdef12-3456.jsonl"), project.join("abcdef12-3456.files"));
    let sessions = |args: &[&str], agent: bool| {
        let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_meccha"));
        command.arg("sessions").args(args).current_dir(again.work.path()).env("MECCHA_CONFIG_DIR", again.config.path()).env_remove("MECCHA_SESSION_ID").stdin(std::process::Stdio::null());
        if agent {
            command.env("MECCHA_SESSION_ID", "s1");
        }
        let out = command.output().unwrap();
        (out.status.success(), String::from_utf8_lossy(&out.stdout).into_owned(), String::from_utf8_lossy(&out.stderr).into_owned())
    };
    let of = |text: &str| serde_json::from_str::<Value>(text).unwrap_or_else(|e| panic!("{e}: {text}"));

    let all = of(&sessions(&["pictures", "--json"], true).1);
    assert_eq!((&all["pictures"], &all["bytes"]), (&json!(2), &json!(2000)), "an agent may look");
    for args in [&["pictures", "--delete", "--yes"][..], &["pictures", "abcdef12", "--delete", "--yes"], &["delete", "abcdef12", "--yes"]] {
        let (done, _, why) = sessions(args, true);
        assert!(!done && why.contains("Refused"), "{args:?}: {why}");
        let (done, _, why) = sessions(&args[..args.len() - 1], false);
        assert!(!done && why.contains("--yes"), "{args:?}: {why}");
    }
    assert!(!sessions(&["delete", "../projects/-work/abcdef12-3456", "--yes"], false).0, "an id is no path");
    assert!(log.is_file() && std::fs::read_dir(files.join("pictures")).unwrap().count() == 3, "nothing went yet");

    let one = of(&sessions(&["pictures", "abcdef12", "--json"], false).1);
    assert_eq!((&one["id"], &one["in_use"]), (&json!("abcdef12-3456"), &json!(1)));
    assert!(one["session_bytes"].as_u64().unwrap() > 2000);
    let (done, gone, why) = sessions(&["pictures", "--delete", "--yes", "--json"], false);
    assert!(done, "{why}");
    let gone = of(&gone);
    assert_eq!((&gone["pictures"], &gone["bytes"], &gone["in_use"]), (&json!(1), &json!(1000), &json!(1)));
    assert!(files.join("pictures/00000000000000aa.png").is_file(), "the report still shows it");

    // It was made by hand, as an earlier version left them.
    assert_eq!(one["open"], "unknown");
    let (done, _, why) = sessions(&["delete", "abcdef12", "--yes", "--json"], false);
    assert!(!done && why.contains("cannot be told") && log.is_file(), "{why}");
    let (done, said, why) = sessions(&["delete", "abcdef12", "--yes", "--closed", "--json"], false);
    assert!(done && of(&said)["id"] == "abcdef12-3456", "{said}{why}");
    assert_eq!(std::fs::read_dir(&project).unwrap().count(), 0, "all of it is gone");
}
