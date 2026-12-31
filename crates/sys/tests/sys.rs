//! The promises both platforms keep.

use meccha_sys::proc::SpawnGroup as _;
use meccha_sys::{clock, fs, ipc, proc};
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// A program that runs for a minute.
fn sleeper() -> Command {
    let mut command;
    if cfg!(windows) {
        command = Command::new("ping");
        command.args(["-n", "60", "127.0.0.1"]);
    } else {
        command = Command::new("sleep");
        command.arg("60");
    }
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    command
}

fn gone_soon(pid: i32) -> bool {
    let started = Instant::now();
    while proc::alive(pid) {
        if started.elapsed() > Duration::from_secs(10) {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    true
}

#[test]
fn a_lock_keeps_out_who_asks_for_it_and_nobody_else() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("kept");
    let open = || std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(&path).unwrap();
    let held = open();
    fs::lock(&held).unwrap();
    assert!(fs::try_lock(&open()).is_err());
    std::fs::write(&path, "free to write").unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "free to write");
    drop(held);
    // A program another test is just starting holds a copy for a moment.
    let started = Instant::now();
    while let Err(e) = fs::try_lock(&open()) {
        assert!(started.elapsed() < Duration::from_secs(10), "{e}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn any_number_share_a_lock_and_one_alone_is_kept_out_until_all_have_let_go() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("shared");
    let open = || std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(&path).unwrap();
    let (one, two) = (open(), open());
    fs::try_share(&one).unwrap();
    fs::try_share(&two).unwrap();
    drop(one);
    assert!(fs::try_lock(&open()).is_err());
    drop(two);
    let (alone, started) = (open(), Instant::now());
    while let Err(e) = fs::try_lock(&alone) {
        assert!(started.elapsed() < Duration::from_secs(10), "{e}");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(fs::try_share(&open()).is_err());
}

#[test]
fn a_private_folder_stays_usable_and_what_is_made_in_it_is_private() {
    let dir = tempfile::tempdir().unwrap();
    let private = dir.path().join("private");
    fs::mkdir_private(&private).unwrap();
    assert!(fs::is_private_dir(&private) && fs::owned_by_user(&private));
    let file = private.join("secret");
    std::fs::write(&file, "x").unwrap();
    fs::make_private(&file);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "x");
    assert!(!fs::is_private_dir(&file) && !fs::is_private_dir(&dir.path().join("none")));
}

#[cfg(windows)]
#[test]
fn a_file_everyone_can_read_is_closed_to_them() {
    let dir = tempfile::tempdir().unwrap();
    let list = |path: &std::path::Path| String::from_utf8_lossy(&Command::new("icacls").arg(path).output().unwrap().stdout).into_owned();
    let everyone = |path: &std::path::Path| assert!(Command::new("icacls").arg(path).args(["/grant", "*S-1-1-0:(OI)(CI)F"]).output().unwrap().status.success());
    let (folder, file) = (dir.path().join("folder"), dir.path().join("file"));
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(&file, "x").unwrap();
    everyone(&folder);
    assert!(!fs::owned_by_user(&folder));
    let before = list(&folder);
    fs::make_private(&folder);
    let after = list(&folder);
    assert_ne!(before, after);
    assert!(fs::owned_by_user(&folder) && fs::is_private_dir(&folder));
    // A file that is private already keeps its list as it is.
    let before = list(&file);
    fs::make_private(&file);
    assert_eq!(before, list(&file));
}

#[test]
fn a_file_is_replaced_while_another_program_reads_it() {
    let dir = tempfile::tempdir().unwrap();
    let (old, new) = (dir.path().join("old"), dir.path().join("new"));
    std::fs::write(&old, "old").unwrap();
    std::fs::write(&new, "new").unwrap();
    let mut reader = std::fs::File::open(&old).unwrap();
    fs::replace(&new, &old).unwrap();
    assert_eq!(std::fs::read_to_string(&old).unwrap(), "new");
    let mut text = String::new();
    reader.read_to_string(&mut text).unwrap();
    assert_eq!(text, "old");
}

#[test]
fn a_group_is_stopped_with_what_it_started() {
    // The shell starts a program of its own and tells its id.
    let mut shell = if cfg!(windows) { Command::new("powershell") } else { Command::new("sh") };
    if cfg!(windows) {
        shell.args(["-NoProfile", "-Command", "$p = Start-Process ping -ArgumentList '-n','60','127.0.0.1' -PassThru -WindowStyle Hidden; $p.Id; $p.WaitForExit()"]);
    } else {
        shell.args(["-c", "sleep 60 & echo $!; wait"]);
    }
    let mut child = shell.stdin(Stdio::null()).stdout(Stdio::piped()).spawn_group().unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap()).read_line(&mut line).unwrap();
    let inner: i32 = line.trim().parse().unwrap();
    let outer = child.id() as i32;
    assert!(proc::alive(inner) && proc::alive(outer));
    proc::kill_group(outer);
    let _ = child.wait();
    assert!(gone_soon(inner), "the inner program survived");
    // Stopping it again reaches nothing.
    proc::kill_group(outer);
}

/// The processes above this one often belong to the system.
#[cfg(target_os = "linux")]
#[test]
fn a_process_of_another_user_is_not_waited_for() {
    let began = Instant::now();
    let refused = std::fs::File::open("/proc/1/environ").is_err();
    let told = proc::variable(1, "MECCHA_SYS_TEST");
    assert!(told.is_none() && began.elapsed() < Duration::from_secs(2), "refused: {refused}, after {:?}", began.elapsed());
}

#[test]
fn a_detached_process_is_known_by_its_start_and_stopped_by_its_id() {
    let mut child = sleeper().env("MECCHA_SYS_TEST", "a value").spawn_detached().unwrap();
    let pid = child.id() as i32;
    assert!(proc::alive(pid));
    assert!(proc::start_time(pid).is_some());
    assert_eq!(proc::start_time(pid), proc::start_time(pid));
    if cfg!(any(windows, target_os = "linux")) {
        assert_eq!(proc::parent(pid), Some(std::process::id() as i32));
        assert!(proc::program(pid).is_some());
        assert_eq!(proc::variable(pid, "MECCHA_SYS_TEST").as_deref(), Some("a value"));
        assert_eq!(proc::variable(pid, "MECCHA_SYS"), None);
    }
    proc::kill_group(pid);
    let _ = child.wait();
    assert!(gone_soon(pid));
}

#[test]
fn clocks_go_forward() {
    let (boot, cpu) = (clock::since_boot().unwrap(), clock::process_cpu().unwrap());
    assert!(clock::since_boot().unwrap() >= boot && clock::process_cpu().unwrap() >= cpu);
    assert!(clock::thread_cpu().is_some());
    assert_eq!(clock::boot_id(), clock::boot_id());
    assert!(clock::boot_id().is_some_and(|id| !id.is_empty()));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_channel_carries_lines_both_ways_and_knows_its_caller() {
    use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("s");
    let mut listener = ipc::Listener::bind(&path).unwrap();
    assert!(ipc::Listener::bind(&path).is_err(), "taken");
    let server = tokio::spawn(async move {
        for _ in 0..3 {
            let stream = listener.accept().await.unwrap();
            let caller = stream.caller();
            assert!(caller.same_user, "{caller:?}");
            if cfg!(any(windows, target_os = "linux")) {
                assert_eq!(caller.pid, Some(std::process::id() as i32));
            }
            let (read, mut write) = stream.into_split();
            let mut lines = tokio::io::BufReader::new(read).lines();
            while let Some(line) = lines.next_line().await.unwrap() {
                write.write_all(format!("{line}!\n").as_bytes()).await.unwrap();
            }
        }
    });
    let long = "x".repeat(300_000);
    for _ in 0..2 {
        let (path, long) = (path.clone(), long.clone());
        tokio::task::spawn_blocking(move || {
            let mut stream = ipc::connect_blocking(&path).unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
            stream.write_all(format!("{long}\n").as_bytes()).unwrap();
            let mut line = String::new();
            BufReader::new(stream).read_line(&mut line).unwrap();
            assert_eq!(line.len(), long.len() + 2);
        })
        .await
        .unwrap();
    }
    let (read, mut write) = ipc::Stream::connect(&path).await.unwrap().into_split();
    let mut lines = tokio::io::BufReader::new(read).lines();
    for text in ["one", "two"] {
        write.write_all(format!("{text}\n").as_bytes()).await.unwrap();
        assert_eq!(lines.next_line().await.unwrap().unwrap(), format!("{text}!"));
    }
    drop((lines, write));
    tokio::time::timeout(Duration::from_secs(10), server).await.unwrap().unwrap();
    // The server is gone and its file is still there: refused, not hanging.
    assert!(path.exists());
    assert!(ipc::connect_blocking(&path).is_err());
}

#[cfg(windows)]
#[test]
fn a_silent_server_times_out() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let _inside = runtime.enter();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("s");
    let _listener = ipc::Listener::bind(&path).unwrap();
    let mut stream = ipc::connect_blocking(&path).unwrap();
    stream.set_read_timeout(Some(Duration::from_millis(100))).unwrap();
    assert_eq!(stream.read(&mut [0; 8]).unwrap_err().kind(), std::io::ErrorKind::TimedOut);
}

#[test]
fn text_of_older_console_programs_is_readable() {
    assert_eq!(meccha_sys::term::decode("caf\u{e9} \u{65e5}\n".as_bytes()), "caf\u{e9} \u{65e5}\n");
    let mixed = meccha_sys::term::decode(b"caf\xc3\xa9\ncaf\x82\n");
    assert!(mixed.starts_with("caf\u{e9}\ncaf"), "{mixed}");
}

fn output(argv: &[String]) -> (Option<i32>, String) {
    let out = meccha_sys::shell::command(argv).output().unwrap();
    (out.status.code(), String::from_utf8_lossy(&out.stdout).into_owned())
}

#[test]
fn the_shell_gets_a_command_as_it_was_written() {
    use meccha_sys::shell::{self, Language};
    let nasty = r#"a\b \\srv\x "C:\a\" "" * ~ $v `t` é漢 %PATH% ^&|<>\"#;
    for text in [nasty.to_string(), "*".into(), format!("{}{nasty}", "x y\n".repeat(12_000))] {
        let line = match shell::language() {
            Language::Bash => format!("cat <<'EOT'\n{text}\nEOT\nexit 7"),
            Language::PowerShell => format!("[Console]::Out.Write('{text}' + \"`n\")\nexit 7"),
        };
        let (code, said) = output(&shell::run(&line));
        assert_eq!(code, Some(7));
        assert_eq!(said.replace("\r\n", "\n"), format!("{text}\n"));
    }
}

#[test]
fn a_recorded_command_leaves_its_exit_code() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["it's done.exit", "done.exit"] {
        let file = dir.path().join(name);
        let line = "echo 'a \"b\" c'; exit 3";
        let (code, said) = output(&meccha_sys::shell::run_recorded(line, &file));
        assert_eq!((code, said.trim_end()), (Some(3), "a \"b\" c"));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "3");
    }
}

#[test]
fn a_program_gets_a_file_as_its_last_argument() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["two words.txt", "word.txt"] {
        let file = dir.path().join(name);
        std::fs::write(&file, "inside").unwrap();
        let (code, said) = output(&meccha_sys::shell::run_plain(&meccha_sys::shell::with_file("cat"), Some(&file)));
        assert_eq!((code, said.trim_end()), (Some(0), "inside"));
    }
}

#[cfg(windows)]
#[test]
fn paths_from_git_bash_and_from_windows_are_the_same_paths() {
    use meccha_sys::path::{canonicalize, native, settled, shown};
    use std::path::PathBuf;
    assert_eq!(native("/c/Users/x y"), PathBuf::from(r"C:\Users\x y"));
    assert_eq!(native("/tmp/a"), std::env::temp_dir().join("a"));
    assert_eq!(native("C:/a/b"), PathBuf::from("C:/a/b"));
    assert_eq!(shown(r"C:\a\b"), "C:/a/b");
    let dir = tempfile::tempdir().unwrap();
    let real = canonicalize(dir.path()).unwrap();
    assert!(!real.to_string_lossy().starts_with(r"\\?\"), "{real:?}");
    std::fs::write(real.join("Notes.txt"), "").unwrap();
    for same in ["notes.TXT", "Notes.txt. .", "Notes.txt::$DATA"] {
        assert_eq!(settled(real.join(same)), real.join("Notes.txt"), "{same}");
    }
    assert_eq!(settled(real.join("new").join("b. ")), real.join("new").join("b"));
}

#[tokio::test]
async fn a_wired_child_reads_and_answers_over_its_own_pipes() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut cmd = tokio::process::Command::new(if cfg!(windows) { "powershell" } else { "sh" });
    if cfg!(unix) {
        cmd.args(["-c", "cat <&3 >&4"]);
    }
    let (mut child, mut to_child, mut from_child) = proc::spawn_wired(&mut cmd, |cmd, reads, writes| {
        if cfg!(windows) {
            let file = |handle, how| format!("[IO.FileStream]::new([Microsoft.Win32.SafeHandles.SafeFileHandle]::new([IntPtr]{handle}, $true), '{how}')");
            cmd.args(["-NoProfile", "-Command", &format!("$r = {}; $w = {}; $r.CopyTo($w); $w.Close()", file(reads, "Read"), file(writes, "Write"))]);
        }
    })
    .unwrap();
    to_child.write_all(b"over the pipe").await.unwrap();
    drop(to_child);
    let mut got = [0; 13];
    from_child.read_exact(&mut got).await.unwrap();
    assert_eq!(&got, b"over the pipe");
    assert!(child.wait().await.unwrap().success());
}

#[cfg(windows)]
#[test]
fn a_path_to_another_computer_is_not_followed_by_itself() {
    use meccha_sys::path::{canonicalize, is_foreign, settled};
    let there = std::path::Path::new(r"\\192.0.2.1\share\file");
    assert!(is_foreign(there) && is_foreign(std::path::Path::new("//192.0.2.1/share/file")));
    assert!(!is_foreign(&std::env::temp_dir()) && !is_foreign(std::path::Path::new(r"\\?\C:\Windows")));
    // Nobody is asked: such a server would take seconds to be given up on.
    let started = Instant::now();
    assert!(canonicalize(there).is_err());
    settled(there.to_path_buf());
    assert!(started.elapsed() < Duration::from_secs(1));
}

#[test]
fn programs_of_folders_put_on_the_path_are_found() {
    let dir = tempfile::tempdir().unwrap();
    let own = dir.path().join("it's own");
    std::fs::create_dir(&own).unwrap();
    std::fs::write(own.join("mytool"), "#!/bin/sh\necho found\n").unwrap();
    std::fs::write(own.join("mytool.cmd"), "@echo found\r\n").unwrap();
    meccha_sys::fs::make_executable(&own.join("mytool")).unwrap();
    let line = format!("{}mytool", meccha_sys::shell::also_on_path(&[&own]));
    let out = meccha_sys::shell::command(&meccha_sys::shell::run(&line)).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "found", "{}", String::from_utf8_lossy(&out.stderr));
}

#[test]
fn a_program_is_found_as_soon_as_it_is_there_and_not_after_it_is_gone() {
    let dir = tempfile::tempdir().unwrap();
    let dirs = [dir.path().join("not-there"), dir.path().to_path_buf()];
    let find = || meccha_sys::path::find_program_in("mytool", &dirs);
    assert_eq!(find(), None);
    let program = dir.path().join(if cfg!(windows) { "MyTool.cmd" } else { "mytool" });
    std::fs::write(&program, "").unwrap();
    fs::make_executable(&program).unwrap();
    let soon = |there: bool| {
        let started = Instant::now();
        while find().is_some() != there {
            assert!(started.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    soon(true);
    std::fs::remove_file(&program).unwrap();
    soon(false);
}
