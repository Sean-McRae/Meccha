//! The OS sandbox as commands meet it: `meccha __sandbox <policy> -- cmd`
//! applies Landlock and seccomp, then execs the command.

use serde_json::json;
use std::process::Command;

fn landlock() -> bool {
    meccha::tools::sandbox::landlock_abi() >= 1
}

fn run(policy: &serde_json::Value, script: &str) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_meccha"))
        .arg("__sandbox")
        .arg(policy.to_string())
        .arg("--")
        .args(["bash", "-c", script])
        .output()
        .expect("run the helper")
}

fn policy(level: &str, network: &str, writable: &[&std::path::Path]) -> serde_json::Value {
    json!({
        "level": level,
        "network": network,
        "writable": writable.iter().map(|p| p.to_string_lossy().to_string()).collect::<Vec<_>>(),
        "hosts": [],
        "backend": {"Landlock": {"abi": meccha::tools::sandbox::landlock_abi()}},
        "auto_allow": true
    })
}

#[test]
fn workspace_write_allows_the_workspace_and_refuses_elsewhere() {
    if !landlock() {
        eprintln!("skipped: no Landlock in this kernel");
        return;
    }
    let work = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let p = policy("WorkspaceWrite", "Off", &[work.path()]);
    let inside = work.path().join("ok.txt");
    let out = run(&p, &format!("echo hi > {} && echo quiet > /dev/null && echo err > /dev/stderr && cat /etc/hostname >/dev/null", inside.display()));
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(std::fs::read_to_string(&inside).unwrap().trim(), "hi");
    let blocked = outside.path().join("no.txt");
    let out = run(&p, &format!("echo hi > {}", blocked.display()));
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("Permission denied"), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(!blocked.exists());
    // Deleting outside is refused too.
    let keep = outside.path().join("keep.txt");
    std::fs::write(&keep, "x").unwrap();
    let out = run(&p, &format!("rm -f {}", keep.display()));
    assert!(!out.status.success() && keep.exists());
}

#[test]
fn read_only_refuses_workspace_writes() {
    if !landlock() {
        return;
    }
    let work = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let p = policy("ReadOnly", "Off", &[scratch.path()]);
    let out = run(&p, &format!("echo hi > {}/x.txt", work.path().display()));
    assert!(!out.status.success());
    let out = run(&p, &format!("echo hi > {}/x.txt && ls {}", scratch.path().display(), work.path().display()));
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
}

#[test]
fn network_off_refuses_internet_sockets_but_not_files() {
    if !landlock() {
        return;
    }
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let work = tempfile::tempdir().unwrap();
    let probe = format!("exec 3<>/dev/tcp/127.0.0.1/{port} && echo connected");
    let open = run(&policy("WorkspaceWrite", "On", &[work.path()]), &probe);
    assert!(String::from_utf8_lossy(&open.stdout).contains("connected"), "net on connects: {}", String::from_utf8_lossy(&open.stderr));
    let off = run(&policy("WorkspaceWrite", "Off", &[work.path()]), &probe);
    assert!(!String::from_utf8_lossy(&off.stdout).contains("connected"));
    assert!(String::from_utf8_lossy(&off.stderr).to_ascii_lowercase().contains("not permitted"), "{}", String::from_utf8_lossy(&off.stderr));
}

#[test]
fn a_bad_policy_never_runs_the_command_unsandboxed() {
    let out = Command::new(env!("CARGO_BIN_EXE_meccha")).args(["__sandbox", "{not json", "--", "true"]).output().unwrap();
    assert_eq!(out.status.code(), Some(125));
    assert!(String::from_utf8_lossy(&out.stderr).contains("bad policy"));
}

#[test]
fn a_managed_job_is_held_by_the_same_sandbox() {
    if !landlock() {
        return;
    }
    let work = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let command = format!("printf '%s' \"it's $NOTE\" > '{}'; echo hi > '{}'", work.path().join("ok.txt").display(), outside.path().join("no.txt").display());
    let line = meccha::tools::sandbox::Wrapped {
        program: env!("CARGO_BIN_EXE_meccha").to_string(),
        args: ["__sandbox", &policy("WorkspaceWrite", "Off", &[work.path()]).to_string(), "--", "bash", "-lc", &command].map(String::from).to_vec(),
        env: vec![("NOTE".to_string(), "a 'quoted' $HOME".to_string())],
        label: Some("test".to_string()),
    }
    .shell_line();
    // The way the daemon's job wrapper runs it.
    let out = Command::new("bash").args(["-lc", &line]).output().unwrap();
    assert!(!out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(std::fs::read_to_string(work.path().join("ok.txt")).unwrap(), "it's a 'quoted' $HOME");
    assert!(!outside.path().join("no.txt").exists());
}
