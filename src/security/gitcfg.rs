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

/// The folder in the working tree this repository runs its hooks from, when
/// its config names one (`core.hooksPath`).
pub fn hooks_dir(dir: &Path) -> Option<PathBuf> {
    let config = config_of(dir)?;
    let text = std::fs::read_to_string(&config).ok()?;
    let mut core = false;
    let mut found = None;
    for line in text.lines().map(str::trim) {
        if let Some(head) = line.strip_prefix('[') {
            core = head.split(']').next().is_some_and(|name| name.trim().eq_ignore_ascii_case("core"));
        } else if let Some((key, value)) = line.split_once('=').filter(|(key, _)| core && key.trim().eq_ignore_ascii_case("hookspath")) {
            let _ = key;
            found = Some(value.trim().trim_matches('"').to_string());
        }
    }
    let root = dir.ancestors().find(|at| at.join(".git").exists())?;
    let named = found.filter(|v| !v.is_empty())?;
    let path = crate::config::normalize_path(&root.join(named));
    // The whole project is no hooks folder.
    (path != root && path.starts_with(root)).then_some(path)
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
/// Whether `dir` lies in a git repository.
pub(crate) fn in_repository(dir: &Path) -> bool {
    config_of(dir).is_some()
}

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

/// One entry of a config file.
struct Entry {
    name: String,
    sub: String,
    key: String,
    value: String,
}

impl Entry {
    fn full(&self) -> String {
        if self.sub.is_empty() { format!("{}.{}", self.name, self.key) } else { format!("{}.{}.{}", self.name, self.sub, self.key) }
    }
}

fn entries(text: &str) -> Vec<Entry> {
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
        if line.is_empty() || line.starts_with(['#', ';']) {
            continue;
        }
        let (key, value) = line.split_once('=').unwrap_or((line, ""));
        out.push(Entry { name: section.0.clone(), sub: section.1.clone(), key: key.trim().to_ascii_lowercase(), value: value.trim().to_string() });
    }
    out
}

fn named(text: &str, network: bool) -> Vec<String> {
    let runs = |e: &Entry| {
        let (name, key, value) = (e.name.as_str(), e.key.as_str(), e.value.as_str());
        match name {
            "core" if network => matches!(key, "sshcommand" | "gitproxy" | "askpass"),
            "remote" if network => matches!(key, "uploadpack" | "receivepack" | "vcs") || key == "url" && value.contains("ext::"),
            "credential" if network => key == "helper" && value.starts_with(['!', '/', '"', '.']),
            _ if network && !name.starts_with("include") => false,
            "filter" => matches!(key, "clean" | "smudge" | "process"),
            "diff" => matches!(key, "textconv" | "command" | "external"),
            // More config from elsewhere: what it names is unknown.
            "include" | "includeif" => key == "path",
            _ => false,
        }
    };
    entries(text).iter().filter(|e| runs(e) && !e.value.is_empty() && !is_git_tool(&e.value)).map(Entry::full).collect()
}

/// The entries of a config file (`text`) that are more than the notes git
/// keeps there for itself (remotes, branches, a name): one of them may name
/// a program. What is not known to be a note counts.
pub fn beyond_notes(text: &str) -> Vec<String> {
    let note = |e: &Entry| {
        let key = e.key.as_str();
        !e.value.contains("ext::") && !e.value.starts_with(['!', '"']) && !e.value.ends_with('\\') && match e.name.as_str() {
            "user" | "author" | "committer" | "branch" | "init" | "pull" | "push" | "fetch" | "rebase" | "gc" | "maintenance" | "color" | "advice" | "index" | "pack" | "status" | "log" | "extensions" | "lfs" | "rerere" => true,
            "core" => matches!(
                key,
                "repositoryformatversion" | "filemode" | "bare" | "logallrefupdates" | "ignorecase" | "precomposeunicode" | "symlinks" | "autocrlf" | "eol" | "safecrlf" | "longpaths" | "quotepath" | "sparsecheckout" | "sparsecheckoutcone" | "abbrev" | "compression" | "untrackedcache"
            ),
            "remote" => matches!(key, "url" | "pushurl" | "fetch" | "push" | "tagopt" | "prune" | "mirror" | "promisor" | "partialclonefilter" | "gh-resolved" | "skipdefaultupdate"),
            "submodule" => matches!(key, "url" | "active" | "branch" | "ignore" | "recurse" | "fetchrecursesubmodules"),
            "merge" => e.sub.is_empty() && matches!(key, "conflictstyle" | "ff" | "autostash"),
            "diff" => e.sub.is_empty() && matches!(key, "algorithm" | "renames" | "submodule" | "context"),
            _ => false,
        }
    };
    entries(text).iter().filter(|e| !note(e) && !is_git_tool(&e.value)).map(|e| format!("{}={}", e.full(), e.value)).collect()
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
        let run = format!("sh -c 'touch {}; cat'", meccha_sys::path::shown(&marker));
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

    #[test]
    fn only_what_git_notes_for_itself_is_a_note() {
        let notes = "# x\n[core]\n\tbare = false\n\tfilemode\n[remote \"o\"]\n\turl = git@example.com:a/b\n\tfetch = +refs/heads/*:refs/remotes/o/*\n[branch \"main\"]\n\tremote = o\n[filter \"lfs\"]\n\tclean = git-lfs clean -- %f\n";
        assert!(beyond_notes(notes).is_empty(), "{:?}", beyond_notes(notes));
        for (text, named) in [
            ("[core]\nfsmonitor = touch x", "core.fsmonitor=touch x"), ("[core]\n hooksPath=tools", "core.hookspath=tools"), ("[core] pager = ./p", "core.pager=./p"), ("[alias]\nst = !x", "alias.st=!x"), ("[gpg]\nprogram = ./g", "gpg.program=./g"),
            ("[submodule \"a\"]\nupdate = !x", "submodule.a.update=!x"), ("[remote \"o\"]\nurl = ext::sh x", "remote.o.url=ext::sh x"), ("[include]\npath = ../c", "include.path=../c"), ("[merge \"m\"]\ndriver = x", "merge.m.driver=x"), ("[new]\nthing = x", "new.thing=x"),
        ] {
            assert_eq!(beyond_notes(text), [named]);
        }
    }
}
