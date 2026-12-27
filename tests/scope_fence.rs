//! The fence as commands meet it: `meccha __scope <rules> -- cmd` lets a
//! command reach its target and what the work started, and nothing else on
//! this machine or its network.
#![cfg(target_os = "linux")]

use serde_json::json;
use std::net::TcpListener;
use std::process::Command;

use meccha::scope::fence::{tried, How};

/// Every way that works here: following does wherever being notified does.
fn ways() -> Vec<bool> {
    match tried(env!("CARGO_BIN_EXE_meccha")) {
        Some(How::Notified) => vec![false, true],
        Some(How::Followed) => vec![true],
        None => {
            eprintln!("skipped: connections cannot be watched here");
            Vec::new()
        }
    }
}

fn run(follow: bool, allow: serde_json::Value, before: &[u16], list: &std::path::Path, script: &str) -> std::process::Output {
    let rules = json!({"allow": allow, "before": {"tcp": before, "udp": []}, "list": list, "follow": follow});
    Command::new(env!("CARGO_BIN_EXE_meccha")).args(["__scope", &rules.to_string(), "--", "bash", "-c", script]).output().expect("run the helper")
}

/// Exit code 0 when a connection to `port` of this machine is made.
fn knock(port: u16) -> String {
    format!("exec 3<>/dev/tcp/127.0.0.1/{port}")
}

fn open() -> (TcpListener, u16) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    (listener, port)
}

#[test]
fn only_the_target_and_the_works_own_services_are_reached() {
    for follow in ways() {
        let dir = tempfile::tempdir().unwrap();
        let list = dir.path().join("refused.txt");
        let ((_a, target), (_b, other)) = (open(), open());
        let allow = json!([["127.0.0.1", target]]);
        let out = run(follow, allow.clone(), &[target, other], &list, &knock(target));
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        assert!(!list.exists());
        // Not the target, by whatever program and through a child of a child.
        let out = run(follow, allow.clone(), &[target, other], &list, &format!("bash -c '{}'", knock(other)));
        assert!(!out.status.success() && String::from_utf8_lossy(&out.stderr).contains("Permission denied"), "{}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(std::fs::read_to_string(&list).unwrap(), format!("127.0.0.1:{other}\n"));
        // A port where nothing listens is closed, and nobody is told more.
        let closed = open().1;
        assert!(!run(follow, allow.clone(), &[target, other], &list, &knock(closed)).status.success());
        assert_eq!(std::fs::read_to_string(&list).unwrap(), format!("127.0.0.1:{other}\n"));
        // The home network neither, and that is known at once.
        let begun = std::time::Instant::now();
        let out = run(follow, allow.clone(), &[target, other], &list, "exec 3<>/dev/tcp/10.255.255.1/80");
        assert!(!out.status.success() && begun.elapsed().as_secs() < 5);
        assert!(std::fs::read_to_string(&list).unwrap().ends_with("10.255.255.1:80\n"));
        // A service that was not there before is the work's own.
        assert!(run(follow, allow, &[target], &list, &knock(other)).status.success());
    }
}

#[test]
fn a_command_ends_as_it_would_without_the_fence() {
    for follow in ways() {
        let dir = tempfile::tempdir().unwrap();
        let list = dir.path().join("refused.txt");
        let out = run(follow, json!([]), &[], &list, "echo out; echo err >&2; exit 7");
        assert_eq!((out.status.code(), out.stdout.as_slice(), out.stderr.as_slice()), (Some(7), &b"out\n"[..], &b"err\n"[..]));
        use std::os::unix::process::ExitStatusExt;
        assert_eq!(run(follow, json!([]), &[], &list, "kill -TERM $$").status.signal(), Some(15));
        // What it leaves running does not hold it up, and is still watched.
        let (_a, other) = open();
        let begun = std::time::Instant::now();
        let script = format!("(sleep 1; {}) >/dev/null 2>&1 & echo started", knock(other));
        let out = run(follow, json!([]), &[other], &list, &script);
        assert!(out.status.success() && begun.elapsed().as_millis() < 900, "{:?}", begun.elapsed());
        for _ in 0..50 {
            if list.exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        assert_eq!(std::fs::read_to_string(&list).unwrap_or_default(), format!("127.0.0.1:{other}\n"));
    }
}

#[test]
fn threads_stops_and_many_children_go_through_it_unharmed() {
    for follow in ways() {
        let dir = tempfile::tempdir().unwrap();
        let list = dir.path().join("refused.txt");
        let ((_a, target), (_b, other)) = (open(), open());
        let script = format!("for i in $(seq 200); do /bin/true & done; wait; (sleep 0.2; kill -CONT $BASHPID) & s=$!; sleep 5 & k=$!; kill -STOP $k; kill -CONT $k; kill $k; wait $k; echo $?; wait $s; {} && echo in", knock(target));
        let out = run(follow, json!([["127.0.0.1", target]]), &[target, other], &list, &script);
        assert_eq!(String::from_utf8_lossy(&out.stdout), "143\nin\n", "{}", String::from_utf8_lossy(&out.stderr));
        // From a thread of a program that has many.
        let script = format!("python3 -c 'import threading,socket\nr=[]\nt=[threading.Thread(target=lambda: r.append(socket.socket().connect_ex((\"127.0.0.1\",{other})))) for _ in range(20)]\n[x.start() for x in t]; [x.join() for x in t]\nprint(set(r))'");
        let out = run(follow, json!([["127.0.0.1", target]]), &[target, other], &list, &script);
        if out.status.code() != Some(127) {
            assert_eq!(String::from_utf8_lossy(&out.stdout), "{13}\n", "{}", String::from_utf8_lossy(&out.stderr));
        }
    }
}

/// Commands nobody is asked about: of the web nothing is left, nor of what
/// takes orders on this machine, and nothing is written outside.
#[test]
fn the_closed_fence_leaves_the_target_and_what_the_work_started() {
    use meccha::tools::sandbox;
    sandbox::set_helper_exe(Some(env!("CARGO_BIN_EXE_meccha").into()));
    let work = tempfile::Builder::new().tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let held = match sandbox::for_test(None, true, work.path(), &[]) {
        Ok(policy) => policy,
        Err(why) => {
            eprintln!("skipped: {why}");
            return;
        }
    };
    assert!(held.network == sandbox::Net::Target && held.hosts.is_empty());
    let ((_a, target), (_b, other)) = (open(), open());
    let engine = work.path().join("engine.sock");
    let _engine = std::os::unix::net::UnixListener::bind(&engine).unwrap();
    let outside = tempfile::Builder::new().tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let list = work.path().join("refused.txt");
    let before = json!({"tcp": [target, other], "udp": [], "sockets": [engine]});
    let run = |script: &str| {
        let wrapped = sandbox::wrap(Some(&held), &["bash".into(), "-c".into(), script.into()], sandbox::Tty::No, None);
        let rules = json!({"allow": [["127.0.0.1", target]], "before": before, "list": list, "follow": tried(env!("CARGO_BIN_EXE_meccha")) == Some(How::Followed), "closed": true});
        Command::new(env!("CARGO_BIN_EXE_meccha")).args(["__scope", &rules.to_string(), "--", &wrapped.program]).args(&wrapped.args).envs(wrapped.env.iter().cloned()).current_dir(work.path()).output().unwrap()
    };
    let says = |out: &std::process::Output| format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    let out = run(&format!("{} && echo made > file && cat file", knock(target)));
    assert!(out.status.success() && out.stdout == b"made\n", "{}", says(&out));
    for script in [knock(other), "exec 3<>/dev/tcp/198.51.100.1/80".into(), "exec 3<>/dev/tcp/198.51.100.1/53".into(), "exec 3<>/dev/udp/198.51.100.1/53".into(), format!("echo x > {}/file", outside.path().display())] {
        let begun = std::time::Instant::now();
        let out = run(&script);
        assert!(!out.status.success() && says(&out).contains("not permitted") | says(&out).contains("ermission denied") && begun.elapsed().as_secs() < 5, "{script}: {}", says(&out));
    }
    assert_eq!(std::fs::read_to_string(&list).unwrap(), format!("127.0.0.1:{other}\n"));
    assert!(!outside.path().join("file").exists());
    if Command::new("python3").arg("--version").output().is_err() {
        return;
    }
    let python = |code: &str| run(&format!("python3 - <<'E'\nimport socket,os\n{code}\nE"));
    let out = python(&format!("s=socket.socket(socket.AF_UNIX)\nprint(s.connect_ex({engine:?}))\nos.chdir({:?})\nprint(socket.socket(socket.AF_UNIX).connect_ex('engine.sock'))", work.path()));
    assert_eq!(out.stdout, b"13\n13\n", "{}", says(&out));
    let own = "a=socket.socket(socket.AF_UNIX); a.bind(N); a.listen()\nprint(socket.socket(socket.AF_UNIX).connect_ex(N))\nb=socket.socket(); b.bind(('127.0.0.1',0)); b.listen()\nprint(socket.socket().connect_ex(b.getsockname()))";
    for name in ["'own.sock'".to_string(), format!("'\\0meccha-test-{}'", std::process::id())] {
        let out = python(&format!("N={name}\n{own}"));
        assert_eq!(out.stdout, b"0\n0\n", "{}", says(&out));
    }
}

/// What runs without a question, and that it never runs outside the sandbox
/// it was let through for.
#[test]
fn in_an_agreed_test_only_what_the_sandbox_holds_needs_no_question() {
    use meccha::config::PermissionMode;
    use meccha::context::PermissionsSettings;
    use meccha::permissions::PermissionEngine;
    use meccha::tools::sandbox;
    sandbox::set_helper_exe(Some(env!("CARGO_BIN_EXE_meccha").into()));
    let work = tempfile::Builder::new().tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let Ok(held) = sandbox::for_test(None, false, work.path(), &[]) else { return };
    // Agreeing to a test says nothing about the files in the folder.
    let touch = |held: &sandbox::Policy| {
        let w = sandbox::wrap(Some(held), &["bash".into(), "-c".into(), format!("echo x > $(mktemp) && echo x > {}/note", work.path().display())], sandbox::Tty::No, None);
        Command::new(&w.program).args(&w.args).envs(w.env.iter().cloned()).status().unwrap().success()
    };
    assert!(!touch(&held) && !work.path().join("note").exists());
    let edits = sandbox::for_test(None, true, work.path(), &[]).unwrap();
    assert!(touch(&edits));
    let settings = PermissionsSettings { ask: vec!["Bash(make *)".into()], ..Default::default() };
    let engine = PermissionEngine::new(work.path().to_path_buf(), vec![], PermissionMode::Default, true, &settings, &[], &[]);
    let scan = json!({"command": "python3 scan.py"});
    assert!(!engine.runs_as_test(&scan) && engine.test_sandbox("python3 scan.py").is_none());
    engine.set_test(Some(held));
    assert!(engine.runs_as_test(&scan) && engine.test_sandbox("python3 scan.py").is_some());
    assert!(engine.child(PermissionMode::Default).runs_as_test(&scan), "helpers work on the same test");
    // An address that is only part of what is sent leads nowhere there: it
    // is no reason to ask, as it is for the same command elsewhere.
    let state = meccha::tools::AppState::default();
    state.scope.set(Some(meccha::scope::Scope { targets: vec![meccha::scope::Target::read("http://127.0.0.1:8080").unwrap()], before: Default::default() }));
    state.security.note_user("Test http://127.0.0.1:8080, it is mine");
    state.memory.taint();
    let sends = json!({"command": "curl -d a=1 http://127.0.0.1:8080/ -H 'Origin: https://evil.example'"});
    let asked = || tokio::runtime::Runtime::new().unwrap().block_on(meccha::security::egress_gate(&engine, &state, "Bash", &sends, false));
    assert!(asked().is_some_and(|ask| ask.host == "evil.example"));
    assert!(engine.runs_as_test(&sends) && asked().is_none());
    for asks in [json!({"command": "python3 scan.py", "sandbox": false}), json!({"command": "make all"}), json!({"command": "echo x > .git/hooks/pre-push"}), json!({"command": "sudo nmap 127.0.0.1"})] {
        assert!(!engine.runs_as_test(&asks), "{asks}");
    }
    engine.set_test(Some(edits));
    assert!(!engine.runs_as_test(&scan), "this mode asks before the folder is changed");
    engine.set_mode(PermissionMode::AcceptEdits);
    assert!(engine.runs_as_test(&scan));
    engine.set_test(None);
    assert!(engine.test_sandbox("python3 scan.py").is_some(), "let through because of the sandbox: it runs there");
    assert!(!engine.runs_as_test(&scan) && engine.test_sandbox("python3 scan.py").is_none());
}
