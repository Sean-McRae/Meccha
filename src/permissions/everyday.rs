//! Commands of an ordinary working day, and in which modes each runs at
//! once: a guard that got stricter must not cost them questions.

use super::*;
use serde_json::json;

const EVERYDAY: &str = include_str!("everyday.txt");

/// A small project with a repository, as most commands expect.
fn project() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().canonicalize().unwrap();
    for sub in ["src", "lib", "build", ".git/hooks", ".git/info"] {
        std::fs::create_dir_all(cwd.join(sub)).unwrap();
    }
    for file in ["src/main.rs", "src/lib.rs", "Cargo.toml", "README.md", "package.json", "data.csv", "a.txt", "b.txt"] {
        std::fs::write(cwd.join(file), "x\n").unwrap();
    }
    std::fs::write(cwd.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    std::fs::write(cwd.join(".git/config"), "[core]\n\trepositoryformatversion = 0\n").unwrap();
    (dir, cwd)
}

const MODES: &[(char, PermissionMode)] = &[
    ('d', PermissionMode::Default), ('e', PermissionMode::AcceptEdits), ('p', PermissionMode::Plan), ('n', PermissionMode::DontAsk),
    ('s', PermissionMode::Sandbox), ('b', PermissionMode::BypassPermissions),
];

/// `everyday.txt` holds, before each command, the modes that ran it at once
/// when the list was made: a letter of [`MODES`] each, `-` where it asked or
/// was refused.
#[test]
fn a_working_day_asks_no_more_than_before() {
    decided_as_before(EVERYDAY);
}

/// The usual ways to install something. (A download piped into a shell was
/// refused before and is still.)
#[test]
fn installing_asks_no_more_than_before() {
    decided_as_before(INSTALLS);
}

fn decided_as_before(list: &str) {
    let (_dir, cwd) = project();
    let engines: Vec<(char, PermissionEngine)> =
        MODES.iter().map(|(letter, mode)| (*letter, PermissionEngine::new(cwd.clone(), vec![], *mode, true, &Default::default(), &[], &[]))).collect();
    let sandbox = engines[0].1.sandbox_available();
    let mut changed = String::new();
    for line in list.lines() {
        let (then, written) = line.split_once('\t').unwrap();
        let command = written.replace("\\n", "\n");
        let now: String = engines
            .iter()
            .map(|(letter, e)| match e.check("Bash", &json!({"command": command})) {
                _ if *letter == 's' && !sandbox => then.chars().nth(4).unwrap(),
                Decision::Allow => *letter,
                _ => '-',
            })
            .collect();
        if now != then {
            changed.push_str(&format!("{then} -> {now}\t{written}\n"));
        }
    }
    assert!(changed.is_empty(), "modes that run it at once, before -> now:\n{changed}");
}

const INSTALLS: &str = include_str!("installs.txt");

/// The question about a downloaded file at its first run (`fetched`): how
/// often it comes, all the commands of both lists run one after the other
/// in one session. Counted for somebody who allowed every command: anybody
/// else is asked about these as it is.
#[test]
fn downloads_are_asked_about_rarely_and_only_where_they_run() {
    for mode in [PermissionMode::Default, PermissionMode::AcceptEdits] {
        let (_dir, cwd) = project();
        let settings = PermissionsSettings { allow: vec!["Bash".into()], ..Default::default() };
        let e = PermissionEngine::new(cwd, vec![], mode, true, &settings, &[], &[]);
        let asked = |list: &str| -> Vec<String> {
            let commands = list.lines().map(|line| line.split_once('\t').unwrap().1.replace("\\n", "\n"));
            commands.filter(|command| {
                let decision = e.check("Bash", &json!({"command": command}));
                e.note_run(command);
                matches!(decision, Decision::Ask(reason) if reason.contains("came from"))
            }).collect()
        };
        assert_eq!(asked(EVERYDAY), Vec::<String>::new());
        let installs = asked(INSTALLS);
        assert_eq!(installs.len(), 3, "{installs:#?}");
        assert!(installs.iter().all(|command| command.contains("sh rustup-init.sh") || command.contains("sh get-docker.sh") || command.contains("bash Miniconda3")), "{installs:#?}");
    }
}
