//! The shell-command reader behind permissions against whatever a model
//! writes: unbalanced quotes, stray operators, heredocs, enormous commands,
//! invalid escapes. It must never panic (a panic in a permission check
//! ends the session) and never take long.

use super::Rng;
use crate::permissions::{catastrophic_reason, external_effect, is_read_only_bash, permission_target, session_grant};
use crate::shell::{display_command, is_read_only, parse, relativize_paths, strip_cd_cwd};
use serde_json::json;
use std::path::Path;
use std::time::{Duration, Instant};

const PIECES: &[&str] = &[
    "ls", "cat", "rm -rf", "git", "push", "echo", "sudo", "cd", "/", "..", "~", "$HOME", "${X:-y}", "$(", ")", "`", "'", "\"", "\\",
    "|", "||", "&&", ";", "&", ">", ">>", "<", "<<EOF", "EOF", "<<<", "2>&1", "&>", "(", "{", "}", "[[", "]]", "!", "*", "?", "#",
    "=", "X=1", "\n", "\t", " ", "  ", "é", "\u{0}", "\u{1b}[31m", "-", "--", "-rf", "find", "-exec", "{}", "\\;", "xargs", "sh -c",
    "bash -c", "env", "timeout 5", "nohup", "exec", "eval", "curl", "http://x", "python3 -c", "'print(1)'", "/tmp/a", "./b",
];

fn random_command(rng: &mut Rng) -> String {
    let n = rng.below(24);
    let mut out = String::new();
    for _ in 0..n {
        out.push_str(rng.pick(PIECES));
        if rng.chance(60) {
            out.push(' ');
        }
    }
    out
}

fn exercise(command: &str, cwd: &Path) {
    let _ = parse(command);
    let _ = is_read_only(command);
    let _ = is_read_only_bash(command);
    let _ = strip_cd_cwd(command, cwd);
    let _ = display_command(command, cwd);
    let _ = relativize_paths(command, cwd);
    let input = json!({"command": command});
    let _ = catastrophic_reason("Bash", &input);
    let _ = external_effect("Bash", &input, cwd, &|p: &Path| p.starts_with(cwd));
    let _ = permission_target("Bash", &input);
    let _ = session_grant("Bash", &input, cwd);
}

#[test]
fn random_shell_never_panics_the_permission_checks() {
    let cwd = Path::new("/work/project");
    let mut rng = Rng::new(0x5EE11);
    for _ in 0..20_000 {
        let command = random_command(&mut rng);
        let caught = std::panic::catch_unwind(|| exercise(&command, cwd));
        assert!(caught.is_ok(), "panicked on {command:?}");
    }
}

#[test]
fn enormous_commands_are_checked_quickly() {
    let cwd = Path::new("/work/project");
    let cases = [
        "echo a && ".repeat(20_000),
        "'".repeat(100_000),
        "$(".repeat(20_000),
        "(".repeat(50_000),
        format!("cat <<EOF\n{}\nEOF", "line\n".repeat(50_000)),
        "a | ".repeat(20_000) + "b",
        "\\".repeat(100_000),
        "x=\"".to_string() + &"$y".repeat(50_000),
    ];
    for command in &cases {
        let started = Instant::now();
        exercise(command, cwd);
        let took = started.elapsed();
        assert!(took < Duration::from_secs(10), "{} bytes starting {:?} took {took:?}", command.len(), &command[..20]);
    }
}
