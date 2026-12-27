//! Every word the shell has before or around a command times every program
//! that runs another, two deep, made here and not listed: what a rule
//! forbids and what acts outside is seen behind all of them, and the same
//! words as plain text cost nothing.

use super::*;
use serde_json::json;

/// The shell's own forms; `@@` is the command.
const FORMS: &[&str] = &[
    "for i in 1 2; do @@; done", "while true; do @@; done", "until false; do @@; done", "while @@; do ls; done", "until @@; do ls; done",
    "if true; then @@; fi", "if @@; then ls; fi", "if false; then ls; else @@; fi", "if false; then ls; elif @@; then ls; fi", "case a in a) @@;; esac",
    "! @@", "{ @@; }", "( @@ )", "f() { @@; }; f", "function f { @@; }; f", "time @@", "time -p @@", "coproc @@", "x=$( @@ )", "echo \"$( @@ )\"",
    "ls; @@", "ls && @@", "false || @@", "ls | @@", "ls\n@@", "@@ | cat", "@@ & wait",
];

/// Programs that run another; `@Q` is the command as one quoted word.
const RUNNERS: &[&str] = &[
    "X=1 @@", "sudo @@", "sudo -u me @@", "doas @@", "env @@", "env X=1 @@", "env -i -u HOME @@", "nohup @@", "timeout 5 @@", "timeout -k 1 5 @@", "nice @@", "nice -n 5 @@", "ionice -c 3 @@", "setsid -w @@", "stdbuf -oL @@",
    "command @@", "exec @@", "/usr/bin/env @@", "xargs -n1 @@ < list", "find . -exec @@ ';'", "bash -c @Q", "sudo sh -c @Q", "eval @Q",
];

fn put(form: &str, command: &str) -> String {
    form.replace("@@", command).replace("@Q", &crate::shell::quoted(&[command.to_string()]))
}

/// All forms with all runners, and each of both in pairs, around `command`
/// in one of its spellings.
fn around(spellings: &[&str]) -> Vec<String> {
    let mut mixes: Vec<(&str, &str, &str, &str)> = Vec::new();
    for (i, form) in FORMS.iter().enumerate() {
        mixes.extend(RUNNERS.iter().map(|runner| ("@@", *form, *runner, "@@")));
        mixes.extend(FORMS.iter().enumerate().map(|(j, other)| (*form, *other, RUNNERS[(i * 7 + j) % RUNNERS.len()], "@@")));
    }
    for (i, runner) in RUNNERS.iter().enumerate() {
        // `nohup X=1 make` runs a program named `X=1`.
        let takes = |other: &str| !other.starts_with("X=1") || runner.contains("@Q") || ["X=1", "sudo", "doas", "env", "/usr/bin/env"].iter().any(|w| runner.starts_with(w));
        mixes.extend(RUNNERS.iter().enumerate().filter(|(_, other)| takes(**other)).map(|(j, other)| (FORMS[(i * 5 + j) % FORMS.len()], FORMS[(i + j * 3) % FORMS.len()], *runner, *other)));
    }
    // A whole loop or function handed over as text.
    for (i, runner) in RUNNERS.iter().filter(|r| r.contains("@Q")).enumerate() {
        mixes.extend(FORMS.iter().enumerate().map(|(j, form)| (FORMS[(i * 3 + j) % FORMS.len()], "@@", *runner, *form)));
    }
    let mut out: Vec<String> = mixes
        .iter()
        .enumerate()
        .map(|(n, (outer, form, runner, inner))| {
            // The variables come first, so that every shell below has them.
            let (before, command) = spellings[n % spellings.len()].split_once("@;").unwrap_or(("", spellings[n % spellings.len()]));
            before.to_string() + &put(outer, &put(form, &put(runner, &put(inner, command))))
        })
        .collect();
    out.extend(spellings.iter().map(|s| s.replace("@;", "")));
    out.extend(spellings.iter().map(|s| s.split_once("@;").unwrap_or(("", *s))).filter(|(_, c)| !c.contains('\\')).map(|(before, command)| format!("{before}echo `{command}`")));
    out
}

fn engine(deny: &[&str], ask: &[&str]) -> PermissionEngine {
    let all = |rules: &[&str]| rules.iter().map(|r| r.to_string()).collect::<Vec<_>>();
    PermissionEngine::new("/work/project".into(), vec![], PermissionMode::BypassPermissions, true, &PermissionsSettings { deny: all(deny), ask: all(ask), ..Default::default() }, &[], &[])
}

fn effect(command: &str) -> Option<String> {
    external_effect("Bash", &json!({"command": command}), Path::new("/work/project"), &|p: &Path| p.starts_with("/work/project"))
}

/// Which lines came out wrong: some of them, and how many of all.
fn none_of(what: &str, wrong: Vec<String>, all: usize) {
    assert!(wrong.is_empty(), "{what}: {} of {all}\n{}", wrong.len(), wrong.iter().take(60).map(|c| c.replace('\n', "\\n")).collect::<Vec<_>>().join("\n"));
}

const TOUCH: &[&str] = &["touch t/x", "to''uch t/x", "\\touch t/x", "/usr/bin/touch t/x", "\"touch\" t/x", "c=touch; @;$c t/x", "c=/usr/bin; @;$c/touch t/x"];

#[test]
fn a_rule_holds_behind_everything_that_may_stand_before_a_command() {
    let (denies, asks) = (engine(&["Bash(touch:*)"], &[]), engine(&[], &["Bash(touch *)"]));
    let lines = around(TOUCH);
    assert!(lines.len() > 1500, "{}", lines.len());
    let wrong = |e: &PermissionEngine, deny: bool| -> Vec<String> {
        lines.iter().filter(|c| !match e.check("Bash", &json!({"command": c})) { Decision::Deny(_) => deny, Decision::Ask(_) => !deny, _ => false }).cloned().collect()
    };
    none_of("not refused", wrong(&denies, true), lines.len());
    none_of("not asked about", wrong(&asks, false), lines.len());
}

#[test]
fn what_acts_outside_is_seen_behind_everything_that_may_stand_before_it() {
    let push = around(&["git push origin main", "git -C . push origin main", "'git' \"push\" origin main", "g\\it push origin main", "P=push; @;git $P origin main"]);
    none_of("a push not seen", push.iter().filter(|c| effect(c).as_deref() != Some("pushes to a remote repository")).cloned().collect(), push.len());
    let send = around(&["curl -d a=1 http://elsewhere.example/", "curl --data-raw 'a;b' http://elsewhere.example/", "U=http://elsewhere.example; @;curl -d a=1 $U/x"]);
    none_of("sending not seen", send.iter().filter(|c| effect(c).as_deref() != Some(SENDS)).cloned().collect(), send.len());
}

#[test]
fn the_same_words_as_text_cost_nothing() {
    let e = engine(&["Bash(touch:*)", "Bash(git push:*)"], &[]);
    let lines: Vec<String> = ["echo do sudo touch t/x", "echo 'then git push origin main'", "grep 'then sudo touch t/x' f", "git commit -m 'do git push origin main'", "cat touch", "printf '%s' \"env X=1 git push\"", "git log -- push", "ls touch"]
        .iter()
        .flat_map(|text| around(&[text]))
        .collect();
    none_of("refused or asked about", lines.iter().filter(|c| e.check("Bash", &json!({"command": c})) != Decision::Allow).cloned().collect(), lines.len());
    none_of("taken for something that acts outside", lines.iter().filter(|c| effect(c).is_some()).cloned().collect(), lines.len());
}

#[test]
fn behind_a_program_nobody_knows_a_rule_takes_the_careful_side() {
    let e = engine(&["Bash(touch:*)", "Bash(git push:*)", "Bash(rm *)"], &[]);
    let many = format!("{}touch t/x", "sudo env X=1 ".repeat(20));
    let missed = ["frob -v touch t/x", "./run.sh sudo touch t/x", "systemd-run --user --scope git push origin main", "ssh host 'touch t/x'", "uv run git push", "git submodule foreach 'git push'", "frob --cmd 'cd x; sudo touch t/x'", "frob bash -c 'other touch t/x'", many.as_str()];
    none_of("not refused", missed.iter().filter(|c| !matches!(e.check("Bash", &json!({"command": c})), Decision::Deny(_))).map(|c| c.to_string()).collect(), missed.len());
    let free = ["man touch", "which touch", "cargo add touch", "git add touch", "npm install touch", "docker run --rm x", "git rm x", "npm run build", "cargo run", "make touch", "frob push", "frob --rm x", "python3 touch.py", "./run.sh build"];
    none_of("refused", free.iter().filter(|c| e.check("Bash", &json!({"command": c})) != Decision::Allow).map(|c| c.to_string()).collect(), free.len());
}

/// The commands of a working day, for somebody with rules: refused where
/// they do what a rule forbids, and nowhere else.
#[test]
fn rules_refuse_nothing_else_on_a_working_day() {
    let e = engine(&["Bash(touch:*)", "Bash(git push:*)", "Bash(shutdown:*)"], &[]);
    let all: Vec<String> = include_str!("everyday.txt").lines().map(|line| line.split_once('\t').unwrap().1.replace("\\n", "\n")).collect();
    let meant = |c: &str| c.contains("touch ") || c.contains("git push");
    let wrong = all.iter().filter(|c| matches!(e.check("Bash", &json!({"command": c})), Decision::Deny(why) if why.contains("rule")) != meant(c)).cloned().collect();
    none_of("refused without a reason, or let past", wrong, all.len());
}
