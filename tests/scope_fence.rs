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
