//! A shell held ready for the next command. A login shell reads the person's
//! settings before it does anything, and that takes from 50 ms to over a
//! second. So the next one is started when a command is over, while the model
//! thinks, reads them, and then waits for its command.
//!
//! Every command still has a fresh login shell of its own. It is only started
//! earlier, and one that could differ from a shell started now is not used:
//! another folder or session, changed settings, too long ago. Commands behind
//! the sandbox or the scope's fence always start their own, as the walls are
//! built for the command.

use super::ToolContext;
use meccha_sys::proc::SpawnGroup as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant, SystemTime};
use tokio::io::AsyncWriteExt as _;
use tokio::process::Child;

/// Older settings than this are read anew.
const FRESH: Duration = Duration::from_secs(300);
/// A shell reads its command from a pipe byte by byte: a longer one is
/// sooner there with a shell of its own.
const LONGEST: usize = 4096;
/// Folders a shell waits in at a time.
const MOST: usize = 2;

pub struct Ready {
    child: Child,
    of: Of,
    began: Instant,
}

/// What it was started for.
#[derive(Clone, PartialEq)]
struct Of {
    dir: PathBuf,
    /// The folder itself: one removed and made again is another.
    place: Option<(u64, u64)>,
    session: String,
    settings: Vec<Option<SystemTime>>,
}

impl Of {
    fn now(ctx: &ToolContext, dir: &Path) -> Of {
        Of { dir: dir.to_path_buf(), place: place(dir), session: ctx.session_id.clone(), settings: settings() }
    }
}

#[cfg(unix)]
fn place(dir: &Path) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt as _;
    std::fs::metadata(dir).ok().map(|m| (m.dev(), m.ino()))
}

/// There it goes to the folder when it has its command.
#[cfg(not(unix))]
fn place(_: &Path) -> Option<(u64, u64)> {
    None
}

/// When the files a login shell reads were last changed.
fn settings() -> Vec<Option<SystemTime>> {
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from).unwrap_or_default();
    let own = [".bash_profile", ".bash_login", ".profile", ".bashrc", ".bash_aliases", ".cargo/env"].map(|name| home.join(name));
    let system = ["/etc/profile", "/etc/profile.d", "/etc/bash.bashrc", "/etc/bashrc", "/etc/paths", "/etc/paths.d", "/etc/environment"].map(PathBuf::from);
    own.iter().chain(&system).map(|path| std::fs::metadata(path).and_then(|m| m.modified()).ok()).collect()
}

/// Start one for the next command in `dir`, unless one waits already.
/// Returns at once.
pub fn hold(ctx: &ToolContext, dir: &Path) {
    let Some(argv) = meccha_sys::shell::waiting() else { return };
    let (ctx, dir) = (ctx.clone(), dir.to_path_buf());
    // Starting a program takes a while too on Windows.
    tokio::task::spawn_blocking(move || {
        let of = Of::now(&ctx, &dir);
        if ctx.state.ready.lock().unwrap().iter().any(|r| r.of == of && r.began.elapsed() < FRESH / 2) {
            return;
        }
        let began = Instant::now();
        let mut command = tokio::process::Command::from(meccha_sys::shell::command(&argv));
        command
            // Windows lets nobody remove a folder a program was started in.
            .current_dir(if cfg!(windows) { std::env::temp_dir() } else { dir })
            .env("MECCHA", "1")
            .envs(super::stops::session_env(&ctx.session_dir, &ctx.session_id))
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let Ok(child) = command.spawn_group() else { return };
        let mut all = ctx.state.ready.lock().unwrap();
        all.retain(|r| r.of.dir != of.dir || r.of.session != of.session);
        all.push(Ready { child, of, began });
        if all.len() > MOST {
            all.remove(0);
        }
    });
}

/// Give `line` to a shell that waits for a command in `dir`, with `env` and
/// what it prints going to these files. `None` when there is none to use.
pub fn take(ctx: &ToolContext, dir: &Path, line: &str, env: &[(String, String)], stdout: &Path, stderr: &Path) -> Option<Child> {
    if line.len() > LONGEST {
        return None;
    }
    let of = Of::now(ctx, dir);
    let mut child = {
        let mut all = ctx.state.ready.lock().unwrap();
        let at = all.iter().position(|r| r.of.dir == of.dir && r.of.session == of.session)?;
        let ready = all.remove(at);
        if ready.of != of || ready.began.elapsed() > FRESH {
            return None;
        }
        ready.child
    };
    // Its settings may end it, as they would have before any command.
    if !matches!(child.try_wait(), Ok(None)) {
        return None;
    }
    let mut to = child.stdin.take()?;
    let mut told = told(cfg!(windows).then_some(dir), line, env, stdout, stderr)?.into_bytes();
    told.push(0);
    // It may still be reading its settings.
    tokio::spawn(async move {
        let _ = to.write_all(&told).await;
        let _ = to.shutdown().await;
    });
    Some(child)
}

/// What the shell is told: all on the first line, so that the lines of the
/// command keep their numbers.
fn told(dir: Option<&Path>, line: &str, env: &[(String, String)], stdout: &Path, stderr: &Path) -> Option<String> {
    let quoted = |text: &str| format!("'{}'", text.replace('\'', r"'\''"));
    let path = |path: &Path| quoted(&meccha_sys::path::shown(path));
    let named = |name: &str| name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') && !name.starts_with(|c: char| c.is_ascii_digit());
    if line.contains('\0') || env.iter().any(|(name, value)| !named(name) || value.contains(['\0', '\n'])) {
        return None;
    }
    let mut out = format!("exec >>{} 2>>{};", path(stdout), path(stderr));
    if let Some(dir) = dir {
        out.push_str(&format!("cd -- {} || exit 1;unset OLDPWD;", path(dir)));
    }
    for (name, value) in env {
        out.push_str(&format!("export {name}={};", quoted(value)));
    }
    out.push_str(line);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    async fn bash(ctx: &ToolContext, command: &str) -> String {
        let out = crate::tools::execute_tool(ctx, "Bash", &json!({"command": command})).await;
        out.output.replace('\r', "")
    }

    /// Until one waits: when it was started, to tell it from the next.
    async fn waits(ctx: &ToolContext) -> Option<u32> {
        for _ in 0..12_000 {
            if let Some(ready) = ctx.state.ready.lock().unwrap().last() {
                return ready.child.id();
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("none is held");
    }

    #[tokio::test]
    async fn a_command_in_a_shell_held_ready_does_what_it_does_in_one_of_its_own() {
        if meccha_sys::shell::waiting().is_none() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let ctx = crate::tools::tests::test_context(dir.path());
        for command in [
            "pwd; echo \"$0 $# $- ${m-unset} ${OLDPWD-unset}\"",
            "echo out; echo err >&2; exit 3",
            "read -r line; echo \"nothing comes: $?\"",
            "# a comment first\nfalse\necho \"line $LINENO, $?\"",
            "cat <<'EOT'\n$HOME `x` 'it''s' \"\\\\\" é漢\nEOT",
            "no-such-program-here",
            "shopt login_shell; env | grep -c '^MECCHA_SESSION_ID='",
            "set -e; false; echo not here",
            "trap 'echo the end' EXIT; (exit 4)",
        ] {
            ctx.state.ready.lock().unwrap().clear();
            let own = bash(&ctx, command).await;
            let pid = waits(&ctx).await;
            let ready = bash(&ctx, command).await;
            assert_eq!(own, ready, "{command}");
            assert_ne!(waits(&ctx).await, pid, "it was used, and the next one waits: {command}");
        }
    }

    #[tokio::test]
    async fn one_that_could_differ_is_not_used() {
        if meccha_sys::shell::waiting().is_none() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let ctx = crate::tools::tests::test_context(dir.path());
        let (out, err) = (dir.path().join("o"), dir.path().join("e"));
        let take = |ctx: &ToolContext, dir: &Path, line: &str| take(ctx, dir, line, &[], &out, &err).is_some();
        let hold_one = || async {
            hold(&ctx, dir.path());
            waits(&ctx).await;
        };
        hold_one().await;
        assert!(!take(&ctx, Path::new("/"), "true"), "another folder");
        assert!(!take(&ctx, dir.path(), &"x".repeat(LONGEST + 1)), "too long");
        assert!(take(&ctx, dir.path(), "true"));
        assert!(!take(&ctx, dir.path(), "true"), "each serves once");
        hold_one().await;
        ctx.state.ready.lock().unwrap()[0].of.settings[0] = Some(SystemTime::UNIX_EPOCH);
        assert!(!take(&ctx, dir.path(), "true"), "changed settings");
        hold_one().await;
        ctx.state.ready.lock().unwrap()[0].child.start_kill().unwrap();
        while matches!(ctx.state.ready.lock().unwrap()[0].child.try_wait(), Ok(None)) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(!take(&ctx, dir.path(), "true"), "it ended");
    }
}
