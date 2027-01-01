//! Commands that stay inside the project: what "run commands in this
//! project without asking" covers while a mission works alone. The user's
//! deny and ask rules, protected files and everything
//! [`super::external_effect`] names keep their own answer; this only says
//! whether a command that would ask just because nobody allowed it yet does
//! its work here.

use super::*;

/// Programs that act on the machine or the user's account, whatever their
/// arguments.
const MACHINE: &[&str] = &[
    "sudo", "doas", "su", "pkexec", "runas", "systemctl", "service", "launchctl", "crontab", "at", "batch", "shutdown", "reboot", "poweroff", "halt", "mount",
    "umount", "useradd", "usermod", "userdel", "groupadd", "passwd", "visudo", "chsh", "iptables", "nft", "ufw", "sysctl", "modprobe", "insmod", "mkfs", "fdisk",
    "parted", "pkill", "killall", "apt", "apt-get", "aptitude", "dpkg", "dnf", "yum", "rpm", "zypper", "pacman", "apk", "snap", "flatpak", "brew", "port",
    "winget", "choco", "scoop", "defaults", "security", "keyctl", "gpg", "ssh-keygen", "ssh-add",
    // Windows; the shells and `start` because what they run is not looked into.
    "cmd", "powershell", "pwsh", "wsl", "start", "reg", "regedit", "schtasks", "sc", "net", "netsh", "taskkill", "setx", "msiexec", "bcdedit", "diskpart", "format",
    "icacls", "takeown", "wmic", "dism", "vssadmin", "cmdkey", "rundll32", "regsvr32", "mshta", "wscript", "cscript", "certutil", "bitsadmin", "explorer",
];

/// Whether `program` acts on the machine or the user's account.
pub(crate) fn acts_on_the_machine(program: &str) -> bool {
    MACHINE.contains(&program)
}

/// Programs that write the files they name.
const WRITERS: &[&str] = &["cp", "install", "ln", "mv", "tee", "touch", "mkdir", "chmod", "chown", "chgrp", "truncate", "sed", "perl", "patch", "unlink"];

impl PermissionEngine {
    /// Does this call run a command that works inside the project?
    pub fn project_command(&self, tool: &str, input: &Value) -> bool {
        if let Some((tool, input)) = crate::tools::registry::permission_alias(tool, input) {
            return self.project_command(&tool, &input);
        }
        if tool != "Bash" || self.matching_rule(RuleKind::Ask, tool, input).is_some() {
            return false;
        }
        let command = input.get("command").and_then(Value::as_str).unwrap_or("");
        // PowerShell that the checks below cannot read is asked about.
        if meccha_sys::shell::readable(command).is_none() {
            return false;
        }
        if command.trim().is_empty() || external_effect(tool, input, &self.cwd, &|p: &Path| self.within_workspace(p)).is_some() {
            return false;
        }
        crate::shell::with_cwd(&self.cwd, || self.stays_inside(command, 0))
    }

    /// This call's answer if the user's `grants` counted for it too.
    pub fn check_with(&self, grants: Vec<SessionGrant>, tool: &str, input: &Value) -> Decision {
        let mut all = self.session_grants();
        for grant in grants {
            match grant {
                SessionGrant::BashPrefixes(prefixes) => all.extend(prefixes.into_iter().map(SessionGrant::BashPrefix)),
                SessionGrant::Programs(programs) => all.extend(programs.into_iter().map(|p| SessionGrant::Programs(vec![p]))),
                SessionGrant::Sending { tool, to } => all.extend(to.into_iter().map(|one| SessionGrant::Sending { tool: tool.clone(), to: vec![one] })),
                grant => all.push(grant),
            }
        }
        let mut with = self.child(self.chosen_mode());
        with.session_allowed = Arc::new(Mutex::new(all));
        with.check(tool, input)
    }

    /// What "allow for this mission" on this call covers.
    pub fn grant_for(&self, tool: &str, input: &Value) -> SessionGrant {
        session_grant_with(tool, input, &self.cwd, self.scratch())
    }

    /// The grant for this call as it stands, and for no other.
    pub fn just_this(&self, tool: &str, input: &Value) -> SessionGrant {
        match crate::tools::registry::permission_alias(tool, input) {
            Some((tool, input)) => as_shown(&tool, &input, &self.cwd),
            None => as_shown(tool, input, &self.cwd),
        }
    }

    fn may_write_here(&self, path: &Path) -> bool {
        let path = crate::config::normalize_path(path);
        path == crate::config::normalize_path(&meccha_sys::path::native("/dev/null")) || in_temp(&path) || self.in_scratch(&path) || (self.within_workspace(&path) && self.shell_may_write(&path))
    }

    fn stays_inside(&self, command: &str, depth: usize) -> bool {
        if depth > 4 {
            return false;
        }
        // Wherever it goes and whatever it writes there, as far as that shows.
        let near = |path: &PathBuf| self.within_workspace(path) || in_temp(path) || self.in_scratch(path);
        let reach = crate::shell::reach::reach(command, &self.cwd);
        if !reach.steps.iter().all(|step| step.dirs.known && step.dirs.paths.iter().all(near)) || !reached::writes(&reach).iter().all(|(_, path)| self.may_write_here(path)) {
            return false;
        }
        let inside = match crate::shell::parse(command).map(|s| crate::shell::bind_variables(&s)) {
            Some(segments) => {
                let places = segment_places(command, &self.cwd, segments.len());
                segments.iter().zip(&places).all(|(segment, (_, targets))| self.segment_stays_inside(segment, targets))
            }
            // Not followed word by word (a loop, a here-document): no program
            // that acts on the machine, and no path outside the project.
            None => crate::shell::loose_words(command).iter().all(|word| {
                let name = word.rsplit('/').next().unwrap_or(word);
                !MACHINE.contains(&name) && !global_flag(word) && !self.leads_outside(word, &self.cwd)
            }),
        };
        inside && crate::shell::inner_commands(command).iter().all(|inner| self.stays_inside(&inner.text, depth + 1))
    }

    /// `word` names a place outside the project that is not a program or a
    /// system file that commands only read.
    fn leads_outside(&self, word: &str, dir: &Path) -> bool {
        let word = word.trim_start_matches(|c: char| matches!(c, '>' | '<' | '&' | '"' | '\'') || c.is_ascii_digit());
        if !(meccha_sys::path::is_rooted(word) || word.starts_with('~') || word.starts_with("$HOME") || word.starts_with("${HOME}") || word.split('/').any(|part| part == "..")) {
            return false;
        }
        let path = crate::config::normalize_path(&resolve_user_path(&word.replace("${HOME}", "~").replace("$HOME", "~"), dir));
        let system = meccha_sys::path::program_dirs().iter().any(|d| path.starts_with(d));
        !(system || in_temp(&path) || self.in_scratch(&path) || self.within_workspace(&path))
    }

    fn segment_stays_inside(&self, segment: &crate::shell::Segment, targets: &[Place]) -> bool {
        if without_writes_where(segment, targets, &|path| self.may_write_here(path)).writes_file() {
            return false;
        }
        let words = unwrapped(&segment.words);
        let Some(program) = words.first() else { return true };
        let program = program.rsplit('/').next().unwrap_or(program);
        let args = &words[1..];
        // `env`, `xargs`, `exec` and the like run what follows them.
        if args.iter().take(4).chain([&program.to_string()]).any(|w| MACHINE.contains(&w.rsplit('/').next().unwrap_or(w))) && (MACHINE.contains(&program) || matches!(program, "env" | "xargs" | "exec" | "command" | "nohup" | "setsid" | "builtin")) {
            return false;
        }
        if args.iter().any(|a| global_flag(a) || a == "-g" && matches!(program, "npm" | "pnpm" | "yarn" | "bun")) || (program == "cargo" && args.first().is_some_and(|a| a == "install")) {
            return false;
        }
        // One of these may write what shows only when it runs.
        !WRITERS.contains(&program) || !args.iter().any(|a| a.contains('$')) || matches!(program, "sed" | "perl") && !args.iter().any(|a| a.starts_with("-i") || a.starts_with("--in-place"))
    }
}

fn global_flag(word: &str) -> bool {
    matches!(word, "--global" | "--system")
}

pub(super) fn in_temp(path: &Path) -> bool {
    meccha_sys::path::temp_dirs().iter().any(|dir| path.starts_with(dir))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn engine(settings: &PermissionsSettings) -> PermissionEngine {
        PermissionEngine::new("/work/project".into(), vec![], PermissionMode::AcceptEdits, false, settings, &[], &[])
    }

    #[test]
    fn commands_that_work_here_are_told_from_the_rest() {
        let e = engine(&PermissionsSettings::default());
        let here = |c: &str| e.project_command("Bash", &json!({"command": c}));
        for command in [
            "cargo test", "npm test", "python3 -m unittest", "make -j4 && ./run.sh > out.log 2>&1", "cd api && npm install", "cp /usr/share/dict/words data/words.txt", "mkdir -p build",
            "for f in *.py; do python3 $f; done", "for f in *.py; do timeout 60 python3 $f; done", "curl -s https://example.com/data.json", "sed -i 's/a/b/' src/x.py", "timeout 60 pytest -q", "git commit -am wip", "rm -rf build",
        ] {
            assert!(here(command), "{command}");
        }
        for command in [
            "git push origin main", "npm publish", "sudo make install", "echo x > ~/.bashrc", "cp key ~/.ssh/id", "cd / && make", "rm -rf ~/work", "apt-get install jq", "npm install -g x",
            "cargo install ripgrep", "bash -c 'sudo id'", "for f in a; do cat $f >> ~/.profile; done", "env sudo id", "echo x > .git/hooks/pre-commit", "git config --global user.name x", "tee /etc/hosts", "ssh host ls",
            "curl -X POST https://example.com -d @data.json", "",
        ] {
            assert!(!here(command), "{command}");
        }
        assert!(!e.project_command("WebFetch", &json!({"url": "https://example.com"})));
    }

    #[test]
    fn the_users_own_ask_rules_still_ask() {
        let e = engine(&PermissionsSettings { ask: vec!["Bash(make deploy:*)".into()], ..Default::default() });
        assert!(e.project_command("Bash", &json!({"command": "make test"})));
        assert!(!e.project_command("Bash", &json!({"command": "make deploy"})));
        // A grant never outranks them either, even for that very command.
        let grant = vec![SessionGrant::BashPrefix("make test".into()), SessionGrant::BashPrefix("make deploy".into())];
        assert_eq!(e.check_with(grant.clone(), "Bash", &json!({"command": "make test"})), Decision::Allow);
        assert!(matches!(e.check_with(grant, "Bash", &json!({"command": "make deploy"})), Decision::Ask(_)));
        assert!(matches!(e.check("Bash", &json!({"command": "make test"})), Decision::Ask(_)), "it counted for that call only");
    }

    #[test]
    fn only_bypass_the_user_chose_is_theirs() {
        let e = engine(&PermissionsSettings::default());
        e.set_mode(PermissionMode::BypassPermissions);
        assert!(!e.users_bypass());
        e.set_users_mode(PermissionMode::BypassPermissions);
        assert!(e.users_bypass() && e.child(PermissionMode::BypassPermissions).users_bypass());
        assert!(!e.child(PermissionMode::Plan).users_bypass());
        e.set_mode(PermissionMode::Plan);
        e.set_mode(PermissionMode::BypassPermissions);
        assert!(!e.users_bypass(), "a tool that sets the mode never inherits the user's choice");
    }
}
