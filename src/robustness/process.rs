//! The shell and file tools against what real systems do: gigabytes of
//! output, binary and non-UTF-8 bytes, processes that ignore SIGTERM or
//! leave their group, a working directory that disappears, symlink loops,
//! unreadable files, devices and pipes, huge files, CRLF and Latin-1 text,
//! and a disk that fills during a write.

use crate::durable::inject;
use crate::tools::execute_tool;
use crate::tools::tests::test_context;
use serde_json::json;
use std::path::Path;
use std::time::{Duration, Instant};

fn alive(pid: i32) -> bool {
    #[cfg(windows)]
    return meccha_sys::proc::alive(pid);
    #[cfg(not(windows))]
    {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
        !stat.is_empty() && stat.rsplit(')').next().map(|r| !r.trim_start().starts_with('Z')).unwrap_or(false)
    }
}

fn read_pid(path: &Path) -> i32 {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(pid) = std::fs::read_to_string(path).ok().and_then(|t| t.trim().parse().ok()) {
            return pid;
        }
        assert!(Instant::now() < deadline, "no pid in {}", path.display());
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Writes a process's number to a file. (Git Bash counts its processes its
/// own way and tells Windows' number too.)
pub(crate) fn says_pid(of: &str, file: &Path) -> String {
    let file = meccha_sys::path::shown(file);
    if cfg!(windows) { format!("cat /proc/{of}/winpid > {file}") } else { format!("echo {of} > {file}") }
}

/// Run `call` until its command has written a pid to `path`, then drop it, as
/// an interrupt does. The pid.
pub(crate) async fn abandon_once_running(call: impl std::future::Future<Output = crate::tools::ToolOutcome>, path: &Path) -> i32 {
    let started = async {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            if let Some(pid) = std::fs::read_to_string(path).ok().and_then(|t| t.trim().parse().ok()) {
                return pid;
            }
            assert!(Instant::now() < deadline, "no pid in {}", path.display());
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::select! {
        out = call => panic!("the command ended by itself: {}", out.output),
        pid = started => pid,
    }
}

/// Wait until `pid` is gone, failing after `secs`. Only for processes this
/// test started.
pub(crate) fn gone_within(pid: i32, secs: u64) {
    let deadline = Instant::now() + Duration::from_secs(secs);
    while alive(pid) {
        if Instant::now() > deadline {
            // Do not leave it behind for the rest of the suite.
            meccha_sys::proc::kill(pid);
            panic!("process {pid} survived");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[tokio::test]
async fn gigabytes_of_output_stay_on_disk_and_out_of_memory_and_context() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = test_context(dir.path());
    let started = Instant::now();
    // 64 MiB of short lines.
    let out = execute_tool(&ctx, "Bash", &json!({"command": "yes 'a line of output' | head -c 67108864"})).await;
    assert!(!out.is_error, "{}", &out.output[..out.output.len().min(500)]);
    assert!(out.output.len() < 200_000, "{} bytes inline", out.output.len());
    assert!(out.output.contains("saved to"), "{}", &out.output[out.output.len().saturating_sub(800)..]);
    assert!(started.elapsed() < Duration::from_secs(60));
}

#[tokio::test]
async fn binary_and_non_utf8_output_is_reported_not_choked_on() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = test_context(dir.path());
    let out = execute_tool(&ctx, "Bash", &json!({"command": "head -c 300000 /dev/urandom; printf 'caf\\xe9\\n' >&2; exit 3"})).await;
    assert!(out.is_error);
    assert!(out.output.contains("Exit code: 3"), "{}", &out.output[out.output.len().saturating_sub(300)..]);
    assert!(out.output.len() < 200_000);
    // It is a valid string that serializes for the provider.
    assert!(serde_json::to_string(&out.output).is_ok());
}

#[tokio::test]
async fn a_timed_out_command_is_stopped_even_when_it_ignores_sigterm() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = test_context(dir.path());
    let pidfile = dir.path().join("child.pid");
    let escaped = dir.path().join("escaped.pid");
    let command = format!(
        "trap '' TERM; sleep 600 & {}; {} bash -c 'trap \"\" TERM HUP; {}; sleep 600' & wait",
        says_pid("$!", &pidfile),
        // Git Bash has none; `nohup` is the nearest to it.
        if cfg!(windows) { "nohup" } else { "setsid" },
        says_pid("$$", &escaped)
    );
    let started = Instant::now();
    let out = execute_tool(&ctx, "Bash", &json!({"command": command, "timeout": 1500})).await;
    assert!(out.is_error);
    assert!(out.output.contains("timed out"), "{}", out.output);
    // Stopped at its timeout, not after the 600 s it asked for.
    assert!(started.elapsed() < Duration::from_secs(60));
    let (child, escaped) = (read_pid(&pidfile), read_pid(&escaped));
    // SIGTERM is ignored by both; SIGKILL follows shortly.
    gone_within(child, 10);
    gone_within(escaped, 10);
}

#[tokio::test]
async fn an_interrupted_command_takes_its_sigterm_ignoring_children_along() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = test_context(dir.path());
    let pidfile = dir.path().join("child.pid");
    let command = format!("trap '' TERM INT HUP; sleep 600 & {}; wait", says_pid("$!", &pidfile));
    let input = json!({"command": command});
    // The user presses Esc while it runs: the call's future is dropped.
    let pid = abandon_once_running(execute_tool(&ctx, "Bash", &input), &pidfile).await;
    gone_within(pid, 10);
}

#[tokio::test]
async fn a_working_directory_that_vanished_still_runs_commands_and_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path().join("work/sub");
    std::fs::create_dir_all(&work).unwrap();
    let mut ctx = test_context(&work);
    ctx.session_dir = dir.path().join("session");
    std::fs::remove_dir_all(dir.path().join("work")).unwrap();
    std::fs::write(dir.path().join("keep.txt"), "mine").unwrap();
    // Relative paths must not reach the missing directory's surroundings.
    // (The memory episode log recreates the directory after this call; see
    // the robustness report.)
    let out = execute_tool(&ctx, "Bash", &json!({"command": "rm -f keep.txt; touch made-here; echo ran"})).await;
    assert!(!out.is_error && out.output.contains("ran") && out.output.contains("no longer exists"), "{}", out.output);
    assert!(dir.path().join("keep.txt").exists() && !dir.path().join("made-here").exists());
    let out = execute_tool(&ctx, "Bash", &json!({"command": format!("mkdir -p {} && echo recovered", meccha_sys::path::shown(&work))})).await;
    assert!(!out.is_error && out.output.contains("recovered"), "{}", out.output);
    // Recreated: back to normal.
    let out = execute_tool(&ctx, "Bash", &json!({"command": if cfg!(windows) { "pwd -W" } else { "pwd" }})).await;
    assert!(out.output.contains(&meccha_sys::path::shown(&work)) && !out.output.contains("no longer exists"), "{}", out.output);
}

// ── File tools ─────────────────────────────────────────────────────────────

/// Run a file tool on a blocking thread with a deadline, so a tool that
/// hangs fails the test instead of the suite.
#[cfg(unix)]
async fn bounded(ctx: &crate::tools::ToolContext, name: &str, input: serde_json::Value) -> crate::tools::ToolOutcome {
    let (ctx, name) = (ctx.clone(), name.to_string());
    let task = tokio::spawn(async move { execute_tool(&ctx, &name, &input).await });
    tokio::time::timeout(Duration::from_secs(20), task).await.expect("the tool hung").unwrap()
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn devices_and_pipes_are_refused_instead_of_hanging_or_exhausting_memory() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = test_context(dir.path());
    let fifo = dir.path().join("pipe");
    let path = std::ffi::CString::new(fifo.display().to_string()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
    for target in [fifo.display().to_string(), "/dev/zero".to_string(), "/dev/urandom".to_string()] {
        let out = bounded(&ctx, "Read", json!({"file_path": target})).await;
        assert!(out.is_error && out.output.contains("not a regular file"), "{target}: {}", out.output);
    }
    // Nor may anything look into it before the tool refuses it, also not where
    // a file of that name is worth a remark.
    let skill = dir.path().join("SKILL.md");
    let path = std::ffi::CString::new(skill.display().to_string()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
    for target in [&fifo, &skill] {
        ctx.state.read_files.lock().unwrap().insert(target.clone());
        for (tool, input) in [("Write", json!({"content": "x"})), ("Edit", json!({"old_string": "a", "new_string": "b"}))] {
            let mut input = input;
            input["file_path"] = json!(target.display().to_string());
            let out = bounded(&ctx, tool, input).await;
            assert!(out.is_error, "{tool}: {}", out.output);
        }
    }
    let out = bounded(&ctx, "Write", json!({"file_path": fifo.display().to_string(), "content": "x"})).await;
    assert!(out.is_error && out.output.contains("not a regular file"), "{}", out.output);
    // /proc files say they are empty but are not.
    let out = bounded(&ctx, "Read", json!({"file_path": "/proc/self/status"})).await;
    assert!(!out.is_error && out.output.contains("Name:"), "{}", out.output);
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn symlink_loops_and_unreadable_entries_never_stop_a_search() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir_all(root.join("src/deep")).unwrap();
    std::fs::write(root.join("src/deep/lib.rs"), "fn needle() {}\n").unwrap();
    std::os::unix::fs::symlink(root.join("src"), root.join("src/deep/loop")).unwrap();
    std::os::unix::fs::symlink(root.join("b"), root.join("a")).unwrap();
    std::os::unix::fs::symlink(root.join("a"), root.join("b")).unwrap();
    std::os::unix::fs::symlink(".", root.join("self")).unwrap();
    std::fs::create_dir_all(root.join("locked")).unwrap();
    std::fs::write(root.join("locked/secret.rs"), "fn needle() {}\n").unwrap();
    std::fs::write(root.join("unreadable.rs"), "fn needle() {}\n").unwrap();
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(root.join("locked"), std::fs::Permissions::from_mode(0o000)).unwrap();
    std::fs::set_permissions(root.join("unreadable.rs"), std::fs::Permissions::from_mode(0o000)).unwrap();
    let ctx = test_context(root);
    let grep = bounded(&ctx, "Grep", json!({"pattern": "needle"})).await;
    assert!(grep.output.contains("src/deep/lib.rs"), "{}", grep.output);
    let glob = bounded(&ctx, "Glob", json!({"pattern": "**/*.rs"})).await;
    assert!(glob.output.contains("src/deep/lib.rs"), "{}", glob.output);
    let read = bounded(&ctx, "Read", json!({"file_path": root.join("a").display().to_string()})).await;
    assert!(read.is_error, "{}", read.output);
    // SAFETY: geteuid has no failure mode.
    if unsafe { libc::geteuid() } != 0 {
        let read = bounded(&ctx, "Read", json!({"file_path": root.join("unreadable.rs").display().to_string()})).await;
        assert!(read.is_error && read.output.to_lowercase().contains("permission denied"), "{}", read.output);
    }
    std::fs::set_permissions(root.join("locked"), std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[tokio::test]
async fn a_huge_file_that_is_not_text_is_refused_without_being_read() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = test_context(dir.path());
    let big = dir.path().join("big.log");
    // Sparse: 40 GB that takes no space.
    std::fs::File::create(&big).unwrap().set_len(40 << 30).unwrap();
    // Reading it would cost many seconds of copying zeros.
    let cpu = super::CpuTimer::start();
    let out = execute_tool(&ctx, "Read", &json!({"file_path": big.display().to_string()})).await;
    assert!(out.is_error && out.output.contains("more than this machine has memory for"), "{}", out.output);
    assert!(cpu.spent() < Duration::from_secs(2), "{:?}", cpu.spent());
}

#[tokio::test]
async fn edits_copied_from_a_crlf_file_match_and_keep_its_line_endings() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = test_context(dir.path());
    let file = dir.path().join("win.txt");
    std::fs::write(&file, "one\r\ntwo\r\nthree\r\n").unwrap();
    let path = file.display().to_string();
    // What Read shows (no \r), copied into old_string.
    let read = execute_tool(&ctx, "Read", &json!({"file_path": path})).await;
    assert!(read.output.contains("one") && !read.output.contains('\r'));
    let out = execute_tool(&ctx, "Edit", &json!({"file_path": path, "old_string": "one\ntwo", "new_string": "uno\ndos\ndos"})).await;
    assert!(!out.is_error, "{}", out.output);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "uno\r\ndos\r\ndos\r\nthree\r\n");
    let out = execute_tool(
        &ctx,
        "MultiEdit",
        &json!({"file_path": path, "edits": [{"old_string": "dos\ndos", "new_string": "two"}, {"old_string": "two\nthree", "new_string": "2\n3"}]}),
    )
    .await;
    assert!(!out.is_error, "{}", out.output);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "uno\r\n2\r\n3\r\n");
}

#[tokio::test]
async fn a_latin1_file_can_be_edited_and_its_other_bytes_are_kept() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = test_context(dir.path());
    let file = dir.path().join("legacy.c");
    std::fs::write(&file, b"/* caf\xe9 */\nint x = 1;\n").unwrap();
    let path = file.display().to_string();
    let read = execute_tool(&ctx, "Read", &json!({"file_path": path})).await;
    assert!(read.output.contains("not valid UTF-8"), "{}", read.output);
    let out = execute_tool(&ctx, "Edit", &json!({"file_path": path, "old_string": "int x = 1;", "new_string": "int x = 2;"})).await;
    assert!(!out.is_error, "{}", out.output);
    assert_eq!(std::fs::read(&file).unwrap(), b"/* caf\xe9 */\nint x = 2;\n");
    // Copying the replacement character Read shows matches nothing, and says why.
    let out = execute_tool(&ctx, "Edit", &json!({"file_path": path, "old_string": "caf\u{FFFD}", "new_string": "cafe"})).await;
    assert!(out.is_error && out.output.contains("not valid UTF-8"), "{}", out.output);
    assert_eq!(std::fs::read(&file).unwrap(), b"/* caf\xe9 */\nint x = 2;\n");
}

#[tokio::test]
async fn a_disk_that_fills_during_a_write_leaves_the_file_as_it_was() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = test_context(dir.path());
    let work = dir.path().join("work");
    std::fs::create_dir_all(&work).unwrap();
    ctx.session_dir = dir.path().join("session");
    let file = work.join("main.rs");
    let original = "fn main() {\n    println!(\"hello\");\n}\n";
    std::fs::write(&file, original).unwrap();
    let path = file.display().to_string();
    let _ = execute_tool(&ctx, "Read", &json!({"file_path": path})).await;
    let _full = inject::fail_writes_under(&work);
    let edit = execute_tool(&ctx, "Edit", &json!({"file_path": path, "old_string": "hello", "new_string": "goodbye"})).await;
    assert!(edit.is_error && edit.output.contains("left as it was"), "{}", edit.output);
    let write = execute_tool(&ctx, "Write", &json!({"file_path": path, "content": "x".repeat(10_000)})).await;
    assert!(write.is_error, "{}", write.output);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), original);
    let names: Vec<_> = std::fs::read_dir(&work).unwrap().flatten().map(|e| e.file_name()).collect();
    assert_eq!(names.len(), 1, "no temporary files left: {names:?}");
}

#[cfg(unix)]
#[tokio::test]
async fn edits_keep_permissions_symlinks_and_hard_links() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = test_context(dir.path());
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
    let script = dir.path().join("run.sh");
    std::fs::write(&script, "echo one\n").unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o750)).unwrap();
    let link = dir.path().join("link.sh");
    std::os::unix::fs::symlink(&script, &link).unwrap();
    let out = execute_tool(&ctx, "Edit", &json!({"file_path": link.display().to_string(), "old_string": "one", "new_string": "two"})).await;
    assert!(!out.is_error, "{}", out.output);
    assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink(), "the link is still a link");
    assert_eq!(std::fs::read_to_string(&script).unwrap(), "echo two\n");
    assert_eq!(std::fs::metadata(&script).unwrap().permissions().mode() & 0o777, 0o750);
    let hard = dir.path().join("hard.sh");
    std::fs::hard_link(&script, &hard).unwrap();
    let out = execute_tool(&ctx, "Edit", &json!({"file_path": hard.display().to_string(), "old_string": "two", "new_string": "three"})).await;
    assert!(!out.is_error, "{}", out.output);
    assert_eq!(std::fs::read_to_string(&script).unwrap(), "echo three\n", "both names see the edit");
    assert_eq!(std::fs::metadata(&script).unwrap().ino(), std::fs::metadata(&hard).unwrap().ino());
}
