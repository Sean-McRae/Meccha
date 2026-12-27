//! The OS sandbox as commands meet it: `meccha __sandbox <policy> -- cmd`
//! applies Landlock and seccomp, then execs the command.

#![cfg(unix)]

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

/// Worker processes share locks and memory through /dev/shm.
#[test]
fn programs_that_share_memory_run_and_leave_none_behind() {
    if !landlock() {
        return;
    }
    let can = Command::new(env!("CARGO_BIN_EXE_meccha")).args(["__sandbox", "can-hold"]).status().unwrap().success();
    let work = tempfile::tempdir().unwrap();
    std::fs::write(work.path().join("pool.py"), "import multiprocessing as m\ndef f(x): return x * x\nif __name__ == '__main__':\n    with m.Pool(2) as p: print(sum(p.map(f, [1, 2, 3])))\n").unwrap();
    let name = format!("meccha-test-{}", std::process::id());
    let shared = std::path::Path::new("/dev/shm").join(&name);
    for (level, network) in [("WorkspaceWrite", "Off"), ("WorkspaceWrite", "On"), ("ReadOnly", "Off")] {
        let mut p = policy(level, network, &[]);
        p["own_shm"] = json!(can);
        let out = run(&p, &format!("echo x > /dev/shm/{name} && cat /dev/shm/{name} && cd {} && {{ ! command -v python3 >/dev/null || python3 pool.py; }}", work.path().display()));
        assert!(out.status.success(), "{level} {network}: {}", String::from_utf8_lossy(&out.stderr));
        assert!(String::from_utf8_lossy(&out.stdout).starts_with('x'));
        assert_eq!(shared.exists(), !can, "what a command shares is its own");
        let _ = std::fs::remove_file(&shared);
        assert!(!run(&p, "echo x > /dev/meccha-test").status.success());
    }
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

#[test]
fn files_that_run_by_themselves_are_read_only_in_a_writable_folder() {
    let can = Command::new(env!("CARGO_BIN_EXE_meccha")).args(["__sandbox", "can-hold"]).status().unwrap().success();
    if !landlock() || !can {
        eprintln!("skipped: no user namespaces here");
        return;
    }
    let work = tempfile::tempdir().unwrap();
    let at = |name: &str| work.path().join(name);
    std::fs::create_dir_all(at(".git/hooks")).unwrap();
    std::fs::write(at("MECCHA.md"), "mine").unwrap();
    std::fs::write(at(".git/config"), "[core]").unwrap();
    let mut p = policy("WorkspaceWrite", "Off", &[work.path()]);
    p["held"] = json!([at(".git/hooks"), at(".git/config"), at("MECCHA.md")]);
    p["pinned"] = json!([at(".git")]);
    for attempt in [
        "echo x > MECCHA.md", "echo x > .git/hooks/pre-push", "cp /etc/hostname .git/config", "rm MECCHA.md", "mv MECCHA.md x", "mv .git .old", "rm -rf .git/hooks", "ln -f /etc/hostname MECCHA.md", "umount MECCHA.md",
        "echo x > /proc/$PPID/root$PWD/MECCHA.md", "python3 -c 'open(\"MECCHA.md\",\"w\")'", "sed -i s/mine/x/ MECCHA.md",
    ] {
        let out = run(&p, &format!("cd {} && {attempt}", work.path().display()));
        assert!(!out.status.success(), "{attempt}");
        assert_eq!(std::fs::read_to_string(at("MECCHA.md")).unwrap(), "mine", "{attempt}");
        assert!(at(".git/hooks").is_dir() && std::fs::read_dir(at(".git/hooks")).unwrap().count() == 0, "{attempt}");
    }
    let out = run(&p, &format!("cd {} && echo x > other && echo y > .git/index && mkdir .git/refs && cat MECCHA.md && test $(id -u) = {}", work.path().display(), unsafe { libc::getuid() }));
    assert!(out.status.success() && at("other").exists() && at(".git/refs").exists(), "{}", String::from_utf8_lossy(&out.stderr));
}
