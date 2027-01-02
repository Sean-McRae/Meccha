//! Which processes a session may stop without a second thought: its own.
//! Every bash it starts looks at the processes a kill by name or number
//! would hit before it hits them (`stops.bash`). Those of others are named
//! and left alone, unless the person asked for it: the agent then quotes
//! their words, and Meccha compares the quote with what they wrote. A
//! program that sends signals by itself, or through `sudo`, is not seen.

use super::ToolContext;
use std::path::Path;

#[cfg(unix)]
const CHECK: &str = include_str!("stops.bash");
/// What a new bash reads: cheap, the check itself only when it is needed.
#[cfg(unix)]
const START: &str = r#"case ":$PATH:" in *":$MECCHA_STOPS:"*) ;; *) PATH="$MECCHA_STOPS:$PATH" ;; esac
kill() { . "$MECCHA_STOPS/check"; _meccha_stop kill "$@"; }
if [ -n "${MECCHA_BASH_ENV-}" ] && [ -r "$MECCHA_BASH_ENV" ]; then . "$MECCHA_BASH_ENV"; fi
"#;
#[cfg(unix)]
const PROGRAMS: [&str; 4] = ["kill", "pkill", "killall", "fuser"];

#[cfg(not(unix))]
fn put_in_place(_: &Path) -> std::io::Result<()> {
    Err(std::io::ErrorKind::Unsupported.into())
}

#[cfg(unix)]
fn put_in_place(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    if dir.join("start").exists() {
        return Ok(());
    }
    std::fs::create_dir_all(dir)?;
    std::fs::write(dir.join("check"), format!("#!/usr/bin/env bash\n{CHECK}"))?;
    std::fs::set_permissions(dir.join("check"), std::fs::Permissions::from_mode(0o700))?;
    for name in PROGRAMS {
        match std::os::unix::fs::symlink("check", dir.join(name)) {
            Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => return Err(e),
            _ => {}
        }
    }
    // Last and whole: another command of the session may start right now.
    let new = dir.join(format!("start.{}", uuid::Uuid::new_v4().simple()));
    std::fs::write(&new, START)?;
    std::fs::rename(new, dir.join("start"))
}

/// The environment that puts the check in a session's shells.
pub fn session_env(session_dir: &Path, session_id: &str) -> Vec<(String, String)> {
    let dir = session_dir.join("stops");
    // Without /proc nobody can tell whose a process is.
    if !Path::new("/proc/self/environ").exists() || put_in_place(&dir).is_err() {
        return Vec::new();
    }
    // Meccha may itself run in a shell of another session.
    let own = std::env::var("BASH_ENV").ok().filter(|_| std::env::var_os("MECCHA_STOPS").is_none());
    vec![
        ("MECCHA_SESSION_ID".to_string(), session_id.to_string()),
        ("MECCHA_PID".to_string(), std::process::id().to_string()),
        ("MECCHA_STOPS".to_string(), dir.display().to_string()),
        ("BASH_ENV".to_string(), dir.join("start").display().to_string()),
        ("MECCHA_BASH_ENV".to_string(), own.unwrap_or_default()),
    ]
}

/// [`session_env`] for one command, with the person's words it quotes.
pub fn env(ctx: &ToolContext, command: &str) -> Vec<(String, String)> {
    let mut env = session_env(&ctx.session_dir, &ctx.session_id);
    env.push(("MECCHA_HEARD".to_string(), heard(&ctx.state.security.user_text(), command).unwrap_or_default()));
    env
}

/// The quote a command gives for stopping something that is not the
/// session's own, when the person did write it.
fn heard(theirs: &str, command: &str) -> Option<String> {
    let quote = first_word(command.split_once("MECCHA_ASKED=")?.1);
    let plain = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    let wanted = plain(&quote);
    let edge = |c: Option<char>| !c.is_some_and(char::is_alphanumeric);
    let text = plain(theirs);
    // A few letters prove nothing, unless they are all that was said.
    let found = wanted.len() >= 8 && text.match_indices(&wanted).any(|(at, _)| edge(text[..at].chars().next_back()) && edge(text[at + wanted.len()..].chars().next()))
        || !wanted.is_empty() && theirs.lines().any(|line| plain(line) == wanted);
    found.then_some(quote)
}

/// The first word of a shell line, without its quotes.
fn first_word(line: &str) -> String {
    let mut out = String::new();
    let mut quote = None;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some('\''), c) => out.push(c),
            (None, '\'' | '"') => quote = Some(c),
            (Some(_), '\\') => match chars.next() {
                Some(next @ ('"' | '\\' | '$' | '`')) => out.push(next),
                next => {
                    out.push('\\');
                    out.extend(next);
                }
            },
            (None, '\\') => out.extend(chars.next()),
            (None, c) if c.is_whitespace() || ";|&()<>".contains(c) => break,
            (_, c) => out.push(c),
        }
    }
    out
}

/// What a finished command left running: its processes, by number.
pub fn left_running(pgid: i32) -> Option<String> {
    if !meccha_sys::proc::group_alive(pgid) {
        return None;
    }
    let mut left = among(pgid)?;
    if left.is_empty() {
        return None;
    }
    let more = left.len().saturating_sub(5);
    left.truncate(5);
    let more = if more > 0 { format!(" and {more} more") } else { String::new() };
    Some(format!("Still running, started by this command (stop by number): {}{more}{}", left.join(", "), if cfg!(windows) { ". If one of them has a window, Computer sees it and works in it, also where others cover it" } else { "" }))
}

#[cfg(windows)]
fn among(pgid: i32) -> Option<Vec<String>> {
    Some(meccha_sys::proc::in_group(pgid).into_iter().map(|(pid, name)| format!("{pid} `{name}`")).collect())
}

#[cfg(not(windows))]
fn among(pgid: i32) -> Option<Vec<String>> {
    let listed = std::process::Command::new("ps").args(["-A", "-o", "pid=,pgid=,stat=,args="]).output().ok()?;
    let mut left = Vec::new();
    for line in String::from_utf8_lossy(&listed.stdout).lines() {
        let mut fields = line.split_whitespace();
        let (Some(pid), Some(group), Some(state)) = (fields.next(), fields.next(), fields.next()) else { continue };
        if group == pgid.to_string() && !state.starts_with('Z') {
            left.push(format!("{pid} `{}`", super::truncate_text(&fields.collect::<Vec<_>>().join(" "), 120)));
        }
    }
    Some(left)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::{execute_tool, tests::test_context};
    use serde_json::json;

    /// A program of someone else's: cut loose from this test, which stands
    /// for Meccha, and without a trace of the session.
    struct Theirs(i32);

    impl Theirs {
        fn start(mark: &str) -> Self {
            let out = std::process::Command::new("bash")
                .args(["-c", &format!("setsid bash -c 'exec -a {mark} sleep 60' >/dev/null 2>&1 & echo $!")])
                .env_remove("MECCHA_SESSION_ID")
                .output()
                .unwrap();
            let pid: i32 = String::from_utf8_lossy(&out.stdout).trim().parse().unwrap();
            let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while !std::fs::read_to_string(format!("/proc/{pid}/cmdline")).unwrap_or_default().starts_with(mark) && std::time::Instant::now() < until {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            Theirs(pid)
        }

        fn alive(&self) -> bool {
            crate::daemon::same_process(self.0, None)
        }
    }

    impl Drop for Theirs {
        fn drop(&mut self) {
            meccha_sys::proc::kill(self.0);
        }
    }

    #[tokio::test]
    async fn a_kill_that_would_hit_others_names_them_and_waits_for_the_person() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = test_context(dir.path());
        let mark = format!("app{}", uuid::Uuid::new_v4().simple());
        let theirs = Theirs::start(&mark);
        let run = |command: String| {
            let ctx = ctx.clone();
            async move { execute_tool(&ctx, "Bash", &json!({"command": command})).await.output }
        };
        let started = run(format!("(exec -a {mark} sleep 60) >/dev/null 2>&1 & echo pid=$!; sleep 0.3")).await;
        let own = started.split("pid=").nth(1).unwrap().split_whitespace().next().unwrap().to_string();
        assert!(started.contains(&format!("stop by number): {own} ")), "{started}");
        for command in [
            format!("pkill -f '{mark}'"),
            format!("pkill -9 -ef '{mark}'"),
            format!("kill -9 {}", theirs.0),
            format!("set -eu; kill -TERM -- -{}", theirs.0),
            format!("echo {} | xargs kill", theirs.0),
            format!("bash -c 'kill $(pgrep -f {mark})'"),
        ] {
            let out = run(command.clone()).await;
            assert!(out.contains("Nothing was stopped") && out.contains(&theirs.0.to_string()), "{command}: {out}");
            assert!(theirs.alive(), "{command}");
        }
        // Its own, by the number it was told; and looking is no stopping.
        let out = run(format!("kill -0 {} && kill {own} && echo done", theirs.0)).await;
        assert!(out.contains("done"), "{out}");
        // Words the person never wrote open nothing; theirs do.
        let out = run(format!("MECCHA_ASKED='stop my hung app' kill {}", theirs.0)).await;
        assert!(out.contains("Nothing was stopped") && theirs.alive(), "{out}");
        ctx.state.security.note_user("hi, please stop my hung app, it hangs");
        let out = run(format!("MECCHA_ASKED='stop my hung app' pkill -f {mark}")).await;
        assert!(!out.contains("Nothing was stopped"), "{out}");
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert!(!theirs.alive());
    }

    #[test]
    fn only_the_persons_own_words_count() {
        let said = "Kill the old server on 3000\nand don't touch the rest\nyes";
        assert_eq!(heard(said, "MECCHA_ASKED='Kill the old  server' kill 5").as_deref(), Some("Kill the old  server"));
        assert_eq!(heard(said, "MECCHA_ASKED=\"don't touch the rest\" kill 5").as_deref(), Some("don't touch the rest"));
        assert_eq!(heard(said, "MECCHA_ASKED=yes kill 5").as_deref(), Some("yes"));
        for no in ["MECCHA_ASKED='the' kill 5", "MECCHA_ASKED='ill the old server' kill 5", "MECCHA_ASKED='kill everything' kill 5", "MECCHA_ASKED= kill 5", "kill 5"] {
            assert_eq!(heard(said, no), None, "{no}");
        }
    }
}
