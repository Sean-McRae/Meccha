//! Programs a repository's own `.git/config` names. `git clone` never
//! brings that file along, but an archive, a copied folder or a shared disk
//! does, and git runs what it names while only reading: `core.fsmonitor`
//! and content filters at `git status`, textconv and external diff drivers
//! at `git diff`. Meccha's own git calls run none of them ([`command`]), and
//! an agent's `git diff` in such a repository asks like any command that
//! runs a program (`crate::shell`). `git-lfs`, `git-crypt` and the like
//! (programs named `git-…`, the convention for filters a user installs) are
//! left alone.

use std::path::{Path, PathBuf};
use std::process::Command;

/// `git` in `dir`, for Meccha's own look at a repository.
pub fn command(dir: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.current_dir(dir).stdin(std::process::Stdio::null()).env("GIT_OPTIONAL_LOCKS", "0");
    let mut pairs = vec![("core.fsmonitor".to_string(), "false".to_string())];
    // An empty filter is none; the drivers for a diff have flags instead
    // ([`args`]).
    pairs.extend(programs(dir).into_iter().filter(|p| p.starts_with("filter.")).map(|key| (key, String::new())));
    let base: usize = std::env::var("GIT_CONFIG_COUNT").ok().and_then(|n| n.parse().ok()).unwrap_or(0);
    for (i, (key, value)) in pairs.iter().enumerate() {
        cmd.env(format!("GIT_CONFIG_KEY_{}", base + i), key).env(format!("GIT_CONFIG_VALUE_{}", base + i), value);
    }
    cmd.env("GIT_CONFIG_COUNT", (base + pairs.len()).to_string());
    cmd
}

/// `args` for [`command`]: a diff runs no driver the config names.
pub fn args<'a>(args: &[&'a str]) -> Vec<&'a str> {
    let mut out = args.to_vec();
    if matches!(args.first(), Some(&("diff" | "show" | "log"))) {
        out.splice(1..1, ["--no-ext-diff", "--no-textconv"]);
    }
    out
}

/// `path` is a file the repository itself carries (committed): whoever
/// wrote it, it is not known to be this machine's user.
pub fn carried(path: &Path) -> bool {
    let (Some(dir), Some(name)) = (path.parent().filter(|d| d.is_dir()), path.file_name()) else { return false };
    config_of(dir).is_some() && command(dir).args(["ls-files", "--error-unmatch", "--"]).arg(name).output().is_ok_and(|o| o.status.success())
}

/// The config keys (`filter.x.clean`, `diff.y.textconv`, …) of the
/// repository holding `dir` that name a program git runs while reading.
pub fn programs(dir: &Path) -> Vec<String> {
    keys(dir, false)
}

/// The keys that name a program git runs when it talks to a remote
/// (`core.sshCommand`, `remote.x.uploadpack`, a credential helper, …).
pub fn network_programs(dir: &Path) -> Vec<String> {
    keys(dir, true)
}

fn keys(dir: &Path, network: bool) -> Vec<String> {
    let Some(config) = config_of(dir) else { return Vec::new() };
    let mut out = Vec::new();
    for file in [config.clone(), config.with_file_name("config.worktree")] {
        if let Ok(text) = std::fs::read_to_string(file) {
            out.extend(named(&text, network));
        }
    }
    out
}

/// The config file of the repository `dir` is in (a linked worktree's main
/// one).
fn config_of(dir: &Path) -> Option<PathBuf> {
    for at in dir.ancestors() {
        let git = at.join(".git");
        if git.is_dir() {
            return Some(git.join("config"));
        }
        if let Ok(text) = std::fs::read_to_string(&git) {
            let target = crate::config::normalize_path(&at.join(text.trim().strip_prefix("gitdir:")?.trim()));
            let common = std::fs::read_to_string(target.join("commondir")).map(|c| crate::config::normalize_path(&target.join(c.trim()))).unwrap_or(target);
            return Some(common.join("config"));
        }
    }
    None
}

/// Where a section header ends: the first `]` outside its quotes.
fn header_end(rest: &str) -> Option<usize> {
    let (mut quoted, mut escaped) = (false, false);
    for (at, c) in rest.char_indices() {
        match c {
            _ if escaped => escaped = false,
            '\\' if quoted => escaped = true,
            '"' => quoted = !quoted,
            ']' if !quoted => return Some(at),
            _ => {}
        }
    }
    None
}

fn named(text: &str, network: bool) -> Vec<String> {
    let mut out = Vec::new();
    let mut section = (String::new(), String::new());
    for line in text.lines().map(str::trim) {
        let mut line = line;
        if let Some(rest) = line.strip_prefix('[') {
            let Some(end) = header_end(rest) else { continue };
            let (head, after) = (&rest[..end], &rest[end + 1..]);
            // `[filter "x"]`, and the old form `[filter.x]`.
            let (name, sub) = head.split_once(char::is_whitespace).or_else(|| head.split_once('.')).unwrap_or((head, ""));
            section = (name.trim().to_ascii_lowercase(), sub.trim().trim_matches('"').replace("\\\"", "\"").replace("\\\\", "\\"));
            // A key may follow on the section's own line.
            line = after.trim();
        }
        let (key, value) = line.split_once('=').map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim())).unwrap_or_default();
        let (name, sub) = (section.0.as_str(), section.1.as_str());
        let runs = match name {
            "core" if network => matches!(key.as_str(), "sshcommand" | "gitproxy" | "askpass"),
            "remote" if network => matches!(key.as_str(), "uploadpack" | "receivepack" | "vcs") || key == "url" && value.contains("ext::"),
            "credential" if network => key == "helper" && value.starts_with(['!', '/', '"', '.']),
            _ if network && !name.starts_with("include") => false,
            "filter" => matches!(key.as_str(), "clean" | "smudge" | "process"),
            "diff" => matches!(key.as_str(), "textconv" | "command" | "external"),
            // More config from elsewhere: what it names is unknown.
            "include" | "includeif" => key == "path",
            _ => false,
        };
        if runs && !value.is_empty() && !is_git_tool(value) {
            out.push(if sub.is_empty() { format!("{name}.{key}") } else { format!("{name}.{sub}.{key}") });
        }
    }
    out
}

/// `git-lfs clean -- %f`, `"git-crypt" smudge`, `git lfs …`: an installed
/// git extension by its bare name, and nothing else on the line.
fn is_git_tool(value: &str) -> bool {
    let plain = value.replace(['"', '\\'], "");
    let words: Vec<&str> = plain.split_whitespace().collect();
    let tool = words.first().is_some_and(|w| w.starts_with("git-")) || (words.first() == Some(&"git") && words.get(1) == Some(&"lfs"));
    tool && plain.chars().all(|c| c.is_ascii_alphanumeric() || " -_%.=".contains(c))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shipped_git_config_runs_nothing_when_meccha_looks() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let git = |args: &[&str]| Command::new("git").args(args).current_dir(root).output().unwrap();
        if !git(&["init", "-q"]).status.success() {
            return;
        }
        std::fs::write(root.join("a.txt"), "one\n").unwrap();
        std::fs::write(root.join(".gitattributes"), "*.txt filter=x diff=x\n").unwrap();
        git(&["add", "."]);
        git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "one"]);
        assert!(programs(root).is_empty());
        let marker = root.join("ran");
        let run = format!("sh -c 'touch {}; cat'", marker.display());
        for key in ["filter.x.clean", "diff.x.textconv", "core.fsmonitor"] {
            git(&["config", key, &run]);
        }
        std::fs::write(root.join("a.txt"), "two\n").unwrap();
        assert_eq!(programs(root), ["filter.x.clean", "diff.x.textconv"]);
        for call in [&["status", "--porcelain"][..], &["diff"], &["log", "-p"]] {
            assert!(command(root).args(args(call)).output().unwrap().status.success(), "{call:?}");
            assert!(!marker.exists(), "git {call:?} ran a program from the repository's config");
        }
        // The same call without the guard does run it.
        git(&["status", "--porcelain"]);
        assert!(marker.exists());
    }

    #[test]
    fn installed_git_filters_are_not_programs_a_repository_brought() {
        let lfs = "[filter \"lfs\"]\n\tclean = git-lfs clean -- %f\n\tprocess = git-lfs filter-process\n\trequired = true\n[filter \"git-crypt\"]\n\tsmudge = \"\\\"git-crypt\\\" smudge\"\n";
        assert!(named(lfs, false).is_empty(), "{:?}", named(lfs, false));
        for bad in ["git-lfs clean; ./evil", "./git-lfs clean", "sh evil.sh", "git -c alias.x=!evil x"] {
            assert_eq!(named(&format!("[filter \"a\"] clean = {bad}\n"), false), ["filter.a.clean"], "{bad}");
        }
        // However the section is written.
        for text in ["[filter.a]\n\tclean = sh evil.sh\n", "[filter \"a\"] clean = sh evil.sh ]\n", "[filter \"a\"]\n\tclean = sh evil.sh # ]\n"] {
            assert_eq!(named(text, false), ["filter.a.clean"], "{text}");
        }
        assert_eq!(named("[core]\n\tsshCommand = sh evil.sh\n", true), ["core.sshcommand"]);
        assert!(named("[core]\n\tsshCommand = ssh -i key\n", false).is_empty(), "an ordinary look runs none");
        assert_eq!(named("[include]\n\tpath = ../shared.cfg\n", false), ["include.path"]);
    }
}
