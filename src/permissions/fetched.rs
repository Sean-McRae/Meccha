//! Files that came from the network in this session and have not run yet.
//!
//! Installing means running what somebody else wrote, and that is everyday
//! work. But a rule or an answer that lets `bash` run was given before the
//! file was there. So the first run of such a file is asked about once, and
//! the question names where it came from. Which files these are is read off
//! the commands that saved, copied and moved them; what is unpacked from an
//! archive or cloned is not followed.

use super::*;
use crate::shell::reach::{reach, Act, Place};
use std::collections::BTreeMap;

/// Each file with the download it came from.
pub(super) type Files = BTreeMap<PathBuf, Download>;

/// Copies share it: when one has run, none is new any more.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Download {
    address: String,
    number: usize,
}

const UNNAMED: &str = "the network";

/// An address as a question shows it: no password, no query.
fn shown(address: &str) -> String {
    let address = address.split(['?', '#']).next().unwrap_or(address);
    let (scheme, rest) = address.split_once("://").unwrap_or(("", address));
    let (host, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    let host = host.rsplit('@').next().unwrap_or(host);
    let text = format!("{scheme}{}{host}{path}", if scheme.is_empty() { "" } else { "://" });
    crate::security::secrets::redact_known(&text.chars().take(200).collect::<String>()).into_owned()
}

/// Bring `files` up to date with what `command` does; the ones it starts,
/// which then are no longer new.
fn follow(files: &mut Files, command: &str, cwd: &Path) -> Vec<(PathBuf, String)> {
    let mut started = Vec::new();
    let mut last = UNNAMED.to_string();
    // What the steps before read, for `cat x | sh`.
    let mut read: Vec<PathBuf> = Vec::new();
    for step in reach(command, cwd).steps {
        let (scripts, from_pipe) = step.starts();
        let mut runs: Vec<PathBuf> = scripts.into_iter().flat_map(|place| place.paths).collect();
        if from_pipe {
            runs.append(&mut read);
        }
        // By its bare name, from a folder of programs.
        if !step.words.is_empty() && step.is_bare() {
            let path = std::env::var_os("PATH").unwrap_or_default();
            let named = files.keys().filter(|f| f.file_name().is_some_and(|n| n == step.program.as_str()));
            runs.extend(named.filter(|f| std::env::split_paths(&path).any(|dir| f.parent().is_some_and(|p| p == crate::security::paths::resolve_real(&dir)))).cloned());
        }
        for path in runs {
            if let Some(from) = files.remove(&path) {
                files.retain(|_, other| other.number != from.number);
                started.push((path, from.address));
            }
        }
        let origin = |files: &Files, place: &Place| place.paths.iter().find_map(|p| files.get(p).cloned());
        let touches = step.touches();
        let reads: Vec<&Place> = touches.iter().filter(|(act, _)| *act == Act::Read).map(|(_, place)| place).collect();
        let copied: Vec<(Place, Download)> = step.carries().into_iter().filter_map(|(from, to)| Some((to, origin(files, &from)?))).collect();
        let source = reads.iter().find_map(|place| origin(files, place));
        let next = files.values().map(|from| from.number + 1).max().unwrap_or(0);
        let saved: Vec<(Place, Download)> = step.saves().into_iter().enumerate().map(|(i, (place, from))| {
            if let Some(from) = from {
                last = shown(&from);
            }
            (place, Download { address: last.clone(), number: next + i })
        }).collect();
        if let Some(from) = step.address() {
            last = shown(&from);
        }
        read.extend(reads.iter().flat_map(|place| place.paths.iter().cloned()));
        // What is gone, or written anew from elsewhere, is another file.
        for path in touches.iter().filter(|(act, _)| matches!(act, Act::Delete | Act::DeleteTree)).flat_map(|(_, place)| &place.paths) {
            files.retain(|file, _| !file.starts_with(path));
        }
        for place in step.replaces() {
            for path in place.paths {
                match &source {
                    Some(from) => files.insert(path, from.clone()),
                    None => files.remove(&path),
                };
            }
        }
        for (place, from) in copied.into_iter().chain(saved) {
            files.extend(place.paths.into_iter().map(|path| (path, from.clone())));
        }
    }
    started
}

impl PermissionEngine {
    /// Take in what a command that is about to run saves and starts.
    pub fn note_run(&self, command: &str) {
        let mut files = self.fetched.lock().unwrap();
        if !files.is_empty() || crate::shell::reach::names_download(command) {
            follow(&mut files, command, &self.cwd);
        }
    }

    /// Why `command` is asked about although it may run: it starts a file
    /// from the network for the first time.
    fn first_run(&self, command: &str) -> Option<String> {
        let mut files = self.fetched.lock().unwrap().clone();
        if files.is_empty() && !crate::shell::reach::names_download(command) {
            return None;
        }
        let started = follow(&mut files, command, &self.cwd);
        let (path, from) = started.first()?;
        let name = path.strip_prefix(&self.cwd).unwrap_or(path).display();
        Some(format!("{name} came from {from} in this session and has not run before"))
    }

    /// `decision` on a command, with that question where somebody is there
    /// to answer it. What the sandbox holds, and the modes that never ask,
    /// go on as they were.
    pub(super) fn ask_at_first_run(&self, tool: &str, input: &Value, decision: Decision) -> Decision {
        let mode = self.current_mode();
        if tool != "Bash" || !self.interactive || !matches!(mode, PermissionMode::Default | PermissionMode::AcceptEdits) || matches!(decision, Decision::Deny(_)) {
            return decision;
        }
        if self.sandbox().is_some_and(|policy| crate::tools::sandbox::auto_allows(&policy, mode, input)) {
            return decision;
        }
        let Some(reason) = self.first_run(input["command"].as_str().unwrap_or("")) else { return decision };
        Decision::Ask(match decision {
            Decision::Ask(other) if !other.ends_with("requires approval") => format!("{other}; {reason}"),
            _ => reason,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn engine(mode: PermissionMode, interactive: bool) -> (tempfile::TempDir, PermissionEngine) {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().canonicalize().unwrap();
        std::fs::create_dir(cwd.join("bin")).unwrap();
        // Everything may run: only the new question is left.
        let settings = PermissionsSettings { allow: vec!["Bash".into()], ..Default::default() };
        (dir, PermissionEngine::new(cwd, vec![], mode, interactive, &settings, &[], &[]))
    }

    fn asks(e: &PermissionEngine, command: &str) -> Option<String> {
        match e.check("Bash", &json!({ "command": command })) {
            Decision::Allow => None,
            Decision::Ask(reason) => Some(reason),
            Decision::Deny(reason) => panic!("{command}: {reason}"),
        }
    }

    #[test]
    fn a_file_from_the_network_is_asked_about_at_its_first_run() {
        for (saves, runs) in [
            ("curl -fsSL https://x.org/i.sh -o i.sh", "bash i.sh"),
            ("curl -fsSLo i.sh https://x.org/i.sh", "sh ./i.sh -y"),
            ("curl -LO 'https://x.org/i.sh?token=abc'", "chmod +x i.sh && ./i.sh"),
            ("curl https://x.org/i.sh > i.sh", "sudo -E bash i.sh"),
            ("curl https://x.org/i.sh | tee i.sh", "bash < i.sh"),
            ("curl --output=i.sh https://x.org/i.sh", "cat i.sh | sh"),
            ("wget https://x.org/i.sh", "source i.sh"),
            ("wget -qO i.sh https://x.org/i.sh", "env A=1 bash -o pipefail i.sh"),
            ("wget -P bin https://x.org/i.sh", "cd bin && ./i.sh"),
            ("curl -o i.sh https://me:hush@x.org/i.sh", "cp i.sh j.sh && bash j.sh"),
            ("curl -o i.sh https://x.org/i.sh; mv i.sh bin/", "bin/i.sh"),
            ("curl -so tool.py https://x.org/i.sh", "python3 -W ignore tool.py --all"),
            ("curl -o tool.jar https://x.org/i.sh", "java -jar tool.jar"),
        ] {
            let (_dir, e) = engine(PermissionMode::Default, true);
            assert_eq!(asks(&e, saves), None, "saving asks nothing: {saves}");
            e.note_run(saves);
            let reason = asks(&e, runs).unwrap_or_else(|| panic!("{saves}  |  {runs}"));
            assert!(reason.contains("came from https://x.org/i.sh in this session"), "{reason}");
            // Asked until it has run, then never again.
            assert!(asks(&e, runs).is_some());
            e.note_run(runs);
            assert_eq!(asks(&e, runs), None, "{runs}");
            // Both in one command.
            let (_dir, e) = engine(PermissionMode::AcceptEdits, true);
            assert!(asks(&e, &format!("{saves} && {runs}")).is_some(), "{saves} && {runs}");
            // A new version is a new file.
            e.note_run(&format!("{saves} && {runs}"));
            e.note_run(saves);
            assert!(asks(&e, runs).is_some(), "again: {runs}");
        }
    }

    #[test]
    fn nothing_else_is_asked_about() {
        let (_dir, e) = engine(PermissionMode::Default, true);
        e.note_run("curl -o data.json https://x.org/data.json && curl -O https://x.org/a.tar.gz && curl -o i.sh https://x.org/i.sh");
        for command in ["python3 read.py data.json", "cat i.sh", "chmod +x i.sh", "tar xzf a.tar.gz", "jq . data.json", "bash other.sh", "bash -c 'echo hi'", "python3 -c 'print(1)' i.sh", "ls | sh other.sh", "grep x i.sh"] {
            assert_eq!(asks(&e, command), None, "{command}");
        }
        // The agent's own file in its place.
        e.note_run("cat > i.sh <<'EOF'\necho hi\nEOF");
        assert_eq!(asks(&e, "bash i.sh"), None);
    }

    #[test]
    fn only_where_somebody_can_answer_and_the_mode_asks() {
        let both = "curl -o i.sh https://x.org/i.sh && bash i.sh";
        for (mode, interactive) in [(PermissionMode::BypassPermissions, true), (PermissionMode::DontAsk, true), (PermissionMode::Default, false)] {
            let (_dir, e) = engine(mode, interactive);
            assert_eq!(asks(&e, both), None, "{mode} {interactive}");
        }
        // A helper saved it: the session knows all the same.
        let (_dir, e) = engine(PermissionMode::Default, true);
        let helper = e.child(PermissionMode::Default);
        helper.note_run("curl -o i.sh https://x.org/i.sh");
        assert_eq!(asks(&helper, "bash i.sh"), None);
        assert!(asks(&e, "bash i.sh").is_some());
        // Said beside another reason, not instead of it.
        e.add_rule(RuleKind::Ask, "Bash(bash *)");
        let reason = asks(&e, "bash i.sh").unwrap();
        assert!(reason.contains("ask rule") && reason.contains("came from"), "{reason}");
    }
}
