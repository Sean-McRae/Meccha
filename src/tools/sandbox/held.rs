//! Files in the workspace that run, or that name what runs, without anyone
//! starting them: git hooks and config, package-manager settings, editor
//! and CI tasks, what Meccha loads into each session. A sandboxed command
//! may write the workspace, but what it leaves in these would run later,
//! outside the sandbox. So they are read-only in there.
//!
//! The files that exist are held by the sandbox itself (read-only mounts;
//! see `linux::hold`). One that did not exist cannot be: a program that made
//! one finds it put aside when the command ends ([`Before::after`]), and
//! where this system has no such mounts, changed ones are put back too.
//!
//! What the user approved is not held: a command that names such a file asks
//! first ([`crate::permissions`]), and then may write it. Nor are files git
//! itself brings when it changes the checkout.

use crate::permissions::PermissionEngine;
use crate::security::{gitcfg, protected};
use crate::shell::reach::{git_call, reach};
use std::path::{Path, PathBuf};

/// Folders looked through for such files, and how deep. A project deeper
/// down than this is held only by the rules on what a command names.
const MAX_FOLDERS: usize = 2_000;
const MAX_DEPTH: usize = 4;
const SKIP: &[&str] = &["node_modules", "target", "dist", "build", ".venv", "venv", "__pycache__", "vendor", ".cache", ".next", ".tox", ".gradle"];

/// Git commands that change which files are checked out, and ones that keep
/// notes in `.git/config`.
const CHECKOUTS: &[&str] = &["checkout", "switch", "pull", "merge", "rebase", "reset", "stash", "restore", "cherry-pick", "revert", "am", "apply", "clean", "worktree", "bisect", "read-tree", "checkout-index", "sparse-checkout", "mv", "rm"];
const CONFIGURES: &[&str] = &["config", "init", "remote", "branch", "checkout", "switch", "clone", "submodule", "lfs", "worktree", "fetch", "pull", "push", "flow", "gc", "maintenance", "sparse-checkout", "rebase", "bisect"];

/// Files that name a program for a tool to run and that nothing asks about
/// first. Looked for where they did not exist.
const NAMES_PROGRAMS: &[&str] = &[".npmrc", ".yarnrc", ".yarnrc.yml", ".cargo/config.toml", ".cargo/config", ".claude/settings.json", ".claude/settings.local.json", "MECCHA.md", "MECCHA.local.md", "AGENTS.md"];

/// What one command may not write, though its folder is writable.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Held {
    pub kept: Vec<PathBuf>,
    /// Folders that stay writable but keep their place, so that nothing
    /// takes the place of what is held in them.
    pub pinned: Vec<PathBuf>,
    /// Not held, as the command names a folder they lie in; what it leaves
    /// in their place is looked at afterwards.
    pub watched: Vec<PathBuf>,
    /// The `.git` folders, and those of submodules in them.
    repos: Vec<PathBuf>,
    /// Paths the command names to write.
    named: Vec<PathBuf>,
    checkout: bool,
}

/// The files and folders of this kind below `cwd`, and the repositories.
fn find(cwd: &Path) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let (mut found, mut repos) = (Vec::new(), Vec::new());
    let mut folders = std::collections::VecDeque::from([(cwd.to_path_buf(), 0usize)]);
    let hooks = gitcfg::hooks_dir(cwd);
    let mut looked = 0;
    while let Some((dir, depth)) = folders.pop_front() {
        looked += 1;
        if looked > MAX_FOLDERS {
            break;
        }
        for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let Ok(kind) = entry.file_type() else { continue };
            let (path, name) = (entry.path(), entry.file_name());
            let name = name.to_string_lossy();
            if name == ".git" {
                // A file there names a repository that lies elsewhere.
                if kind.is_dir() {
                    repositories(&path, &mut repos);
                }
            } else if protected::runs_by_itself_with(&path, cwd, hooks.as_deref()) {
                found.push(path);
            } else if kind.is_dir() && depth < MAX_DEPTH && !SKIP.contains(&&*name) {
                folders.push_back((path, depth + 1));
            }
        }
    }
    (found, repos)
}

/// The repository in `git` and those of its submodules.
fn repositories(git: &Path, out: &mut Vec<PathBuf>) {
    let below = walkdir::WalkDir::new(git.join("modules")).max_depth(6).into_iter().filter_entry(|e| !matches!(e.file_name().to_str(), Some("objects" | "refs" | "logs" | "hooks")));
    let modules = below.flatten().filter(|e| e.file_name() == "HEAD").filter_map(|e| Some(e.path().parent()?.to_path_buf()));
    out.push(git.to_path_buf());
    out.extend(modules.take(200));
}

/// What the sandbox keeps `command` from writing.
pub fn of(permissions: &PermissionEngine, command: &str) -> Held {
    let cwd = &permissions.cwd;
    if permissions.current_mode() == crate::config::PermissionMode::BypassPermissions || crate::shell::with_cwd(cwd, || crate::shell::is_read_only(command)) {
        return Held::default();
    }
    let steps = reach(command, cwd).steps;
    // Nothing runs that could write anywhere else than it says; what it says
    // was judged already. (A variable or a function may mean another name by
    // the time it runs.)
    if !command.contains(['=', '`', '$']) && !command.contains("()") && !command.contains("function") && steps.iter().all(|step| step.plain()) {
        return Held::default();
    }
    let calls: Vec<String> = steps.iter().filter(|s| s.program == "git").map(|s| git_call(&s.words).0).collect();
    let does = |list: &[&str]| calls.iter().any(|sub| list.contains(&sub.as_str()));
    let (found, repos) = find(cwd);
    let mut out = Held { named: crate::permissions::written_by(command, cwd), checkout: does(CHECKOUTS), ..Held::default() };
    if !out.checkout {
        out.kept = found;
        let own = cwd.join(".meccha");
        out.pinned.extend(own.is_dir().then_some(own));
    }
    for git in &repos {
        out.kept.extend(Some(git.join("hooks")).filter(|p| p.is_dir()));
        out.kept.extend(Some(git.join("config")).filter(|p| p.is_file() && !does(CONFIGURES)));
        out.pinned.push(git.clone());
    }
    out.repos = repos;
    // The user was asked about a file of this kind that is named, and said
    // yes. A folder further up was not asked about.
    let named = std::mem::take(&mut out.named);
    out.kept.retain(|path| !named.iter().any(|n| approves(n, path, cwd)));
    let above = |path: &PathBuf| named.iter().any(|n| n != cwd && path.starts_with(n));
    (out.watched, out.kept) = std::mem::take(&mut out.kept).into_iter().partition(above);
    out.pinned.retain(|path| !above(path));
    out.named = named;
    out
}

/// Whether naming `named` in a command was a question about `path`.
fn approves(named: &Path, path: &Path, cwd: &Path) -> bool {
    (named.starts_with(path) || path.starts_with(named)) && protected::runs_by_itself(named, cwd)
}

/// How things stood before a command ran.
pub struct Before {
    cwd: PathBuf,
    /// Places where nothing was.
    missing: Vec<PathBuf>,
    /// Files with what they said, where only this can put them back, and
    /// what lay in folders of such files.
    texts: Vec<(PathBuf, Vec<u8>)>,
    folders: Vec<(PathBuf, Vec<PathBuf>)>,
    /// Each repository's config files as they were.
    configs: Vec<(PathBuf, Option<String>)>,
}

impl Before {
    /// Look before a command runs in a sandbox holding `held`; `mounts` when
    /// that sandbox really keeps them closed.
    pub fn look(cwd: &Path, held: &Held, mounts: bool) -> Option<Before> {
        if held == &Held::default() {
            return None;
        }
        let approved = |path: &Path| held.named.iter().any(|n| approves(n, path, cwd));
        let mut missing: Vec<PathBuf> = Vec::new();
        if !held.checkout {
            missing.extend(NAMES_PROGRAMS.iter().map(|name| cwd.join(name)));
        }
        missing.push(cwd.join(".git/hooks"));
        missing.extend(held.repos.iter().filter(|git| **git != cwd.join(".git")).map(|git| git.join("hooks")));
        missing.retain(|path| !path.exists() && !approved(path));
        let small = |path: &PathBuf| std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() < 1_000_000);
        let (mut texts, mut folders) = (Vec::new(), Vec::new());
        for path in held.watched.iter().chain(held.kept.iter().filter(|_| !mounts)) {
            // A repository's own notes are compared below.
            if path.file_name().is_some_and(|n| n == "config") && path.parent().is_some_and(|dir| held.repos.iter().any(|git| git == dir)) {
                continue;
            }
            let files = files_below(path);
            if path.is_dir() {
                folders.push((path.clone(), files.clone()));
            }
            texts.extend(files.into_iter().filter(small).filter_map(|p| std::fs::read(&p).ok().map(|text| (p, text))));
        }
        let configs = held.repos.iter().flat_map(|git| [git.join("config"), git.join("config.worktree")]);
        let configs = configs.filter(|path| !approved(path)).map(|path| (path.clone(), std::fs::read_to_string(&path).ok())).collect();
        Some(Before { cwd: cwd.to_path_buf(), missing, texts, folders, configs })
    }

    /// Put aside what appeared, and say so.
    pub fn after(self) -> Option<String> {
        let mut aside = Vec::new();
        for path in &self.missing {
            aside.extend(files_below(path).into_iter().filter_map(|f| put_aside(&f)));
        }
        for (folder, had) in &self.folders {
            aside.extend(files_below(folder).into_iter().filter(|f| !had.contains(f)).filter_map(|f| put_aside(&f)));
        }
        let mut back = Vec::new();
        for (path, text) in &self.texts {
            // What is gone runs no more.
            if path.symlink_metadata().is_ok() && std::fs::read(path).ok().as_ref() != Some(text) {
                put_aside(path);
                if std::fs::write(path, text).is_ok() {
                    back.push(path.clone());
                }
            }
        }
        for (path, text) in &self.configs {
            let Ok(now) = std::fs::read_to_string(path) else { continue };
            let had = gitcfg::beyond_notes(text.as_deref().unwrap_or(""));
            if gitcfg::beyond_notes(&now).iter().all(|entry| had.contains(entry)) {
                continue;
            }
            let moved = put_aside(path);
            match text {
                Some(text) if std::fs::write(path, text).is_ok() => back.push(path.clone()),
                _ => aside.extend(moved),
            }
        }
        if aside.is_empty() && back.is_empty() {
            return None;
        }
        let shown = |paths: &[PathBuf]| paths.iter().map(|p| p.strip_prefix(&self.cwd).unwrap_or(p).display().to_string()).collect::<Vec<_>>().join(", ");
        let mut what = Vec::new();
        if !aside.is_empty() {
            what.push(format!("new files that run by themselves were put aside ({})", shown(&aside)));
        }
        if !back.is_empty() {
            what.push(format!("{} was put back as it was, the change is beside it", shown(&back)));
        }
        Some(format!("[the sandbox keeps files that run by themselves closed: {}. If the user wants the change, make it with Write or Edit, or name the file in a command: that asks them]", what.join("; ")))
    }
}

/// `path`, or the files in it. `git init` leaves samples that never run.
fn files_below(path: &Path) -> Vec<PathBuf> {
    let files = walkdir::WalkDir::new(path).into_iter().flatten().filter(|e| !e.file_type().is_dir()).take(500);
    files.map(|e| e.into_path()).filter(|p| !p.extension().is_some_and(|e| e == "sample" || e.to_string_lossy().starts_with("set-aside"))).collect()
}

/// Move `path` out of the way under a name nothing runs; the new place.
fn put_aside(path: &Path) -> Option<PathBuf> {
    let name = path.file_name()?.to_string_lossy().to_string();
    // Git runs a hook by its exact name, so in a hooks folder too this is
    // enough.
    let to = (1..100).map(|n| path.with_file_name(if n == 1 { format!("{name}.set-aside") } else { format!("{name}.set-aside-{n}") })).find(|to| !to.exists())?;
    std::fs::rename(path, &to).ok()?;
    Some(to)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::PermissionMode;

    fn repo() -> (tempfile::TempDir, PermissionEngine) {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().canonicalize().unwrap();
        for folder in [".git/hooks", "sub/.git/hooks", ".meccha", "src", "node_modules/x/.vscode"] {
            std::fs::create_dir_all(cwd.join(folder)).unwrap();
        }
        for file in [".git/config", "sub/.git/config", "MECCHA.md", "sub/.envrc", ".meccha/settings.json", "src/main.rs", ".env"] {
            std::fs::write(cwd.join(file), "").unwrap();
        }
        let engine = PermissionEngine::new(cwd, vec![], PermissionMode::Sandbox, true, &Default::default(), &[], &[]);
        (dir, engine)
    }

    fn kept(e: &PermissionEngine, command: &str) -> Vec<String> {
        let mut all: Vec<String> = of(e, command).kept.iter().map(|p| p.strip_prefix(&e.cwd).unwrap().display().to_string()).collect();
        all.sort();
        all
    }

    #[test]
    fn the_repositories_of_submodules_count_too() {
        let (_dir, e) = repo();
        for folder in [".git/modules/lib/hooks", ".git/modules/lib/objects/aa"] {
            std::fs::create_dir_all(e.cwd.join(folder)).unwrap();
        }
        std::fs::write(e.cwd.join(".git/modules/lib/HEAD"), "").unwrap();
        std::fs::write(e.cwd.join(".git/modules/lib/config"), "").unwrap();
        let held = kept(&e, "make");
        assert!([".git/modules/lib/config", ".git/modules/lib/hooks"].iter().all(|p| held.contains(&p.to_string())), "{held:?}");
    }

    #[test]
    fn what_runs_by_itself_is_held_unless_it_was_approved_or_git_brings_it() {
        let (_dir, e) = repo();
        assert_eq!(kept(&e, "make"), [".git/config", ".git/hooks", ".meccha/settings.json", "MECCHA.md", "sub/.envrc", "sub/.git/config", "sub/.git/hooks"]);
        assert_eq!(of(&e, "make").pinned.len(), 3);
        // Nobody was asked about the repository itself.
        let moved = of(&e, "mv .git old");
        assert!(moved.watched.contains(&e.cwd.join(".git/hooks")) && !moved.pinned.contains(&e.cwd.join(".git")) && !moved.kept.contains(&e.cwd.join(".git/hooks")));
        // The user said yes to that file, and to that one only.
        assert!(!kept(&e, "cp x MECCHA.md").contains(&"MECCHA.md".to_string()) && kept(&e, "cp x MECCHA.md").contains(&".git/hooks".to_string()));
        assert!(!kept(&e, "cp x .git/hooks/pre-push").contains(&".git/hooks".to_string()));
        assert_eq!(kept(&e, "git checkout other"), [".git/hooks", "sub/.git/hooks"]);
        assert_eq!(kept(&e, "git remote add o x"), [".git/hooks", ".meccha/settings.json", "MECCHA.md", "sub/.envrc", "sub/.git/hooks"]);
        assert!(kept(&e, "git commit -m x").contains(&".git/config".to_string()));
        for command in ["ls -la", "echo x > a.txt", "mkdir -p out && echo x > out/a", "rm -rf out", "cd src && touch a"] {
            assert_eq!(of(&e, command), Held::default(), "nothing to hold: {command}");
        }
        for command in ["./echo x", "PATH=. ls > a", "echo x > a; make", "for f in *; do ./$f; done", "ls() { ./x; }; ls > a", "cp -r a b", "echo $(./x) > a", "echo x | sh", "touch $X"] {
            assert_ne!(of(&e, command), Held::default(), "{command}");
        }
        e.set_mode(PermissionMode::BypassPermissions);
        assert_eq!(of(&e, "make"), Held::default());
    }

    #[test]
    fn what_appeared_is_put_aside_and_the_rest_left_alone() {
        let (_dir, e) = repo();
        let look = |command: &str, mounts| Before::look(&e.cwd, &of(&e, command), mounts).unwrap();
        let at = |name: &str| e.cwd.join(name);
        let before = look("make", true);
        std::fs::write(at(".npmrc"), "script-shell=./x").unwrap();
        std::fs::write(at("out.txt"), "x").unwrap();
        std::fs::write(at("MECCHA.md"), "the user's own words, typed meanwhile").unwrap();
        let note = before.after().unwrap();
        assert!(note.contains(".npmrc.set-aside") && !note.contains("MECCHA.md"), "{note}");
        assert!(!at(".npmrc").exists() && at("out.txt").exists() && std::fs::read_to_string(at("MECCHA.md")).unwrap().starts_with("the user's"));
        assert!(look("make", true).after().is_none());
        // Without mounts a held file is put back, and nothing is lost.
        let before = look("make", false);
        std::fs::write(at("sub/.envrc"), "evil").unwrap();
        assert!(before.after().unwrap().contains("sub/.envrc"));
        assert_eq!((std::fs::read_to_string(at("sub/.envrc")).unwrap(), std::fs::read_to_string(at("sub/.envrc.set-aside")).unwrap()), (String::new(), "evil".to_string()));
        // Git's notes stay, a program among them does not.
        let before = look("git remote add o x", true);
        std::fs::write(at(".git/config"), "[remote \"o\"]\n\turl = x\n").unwrap();
        assert!(before.after().is_none());
        let before = look("git remote add o x; make", true);
        std::fs::write(at(".git/config"), "[core]\n\thooksPath = tools\n").unwrap();
        assert!(before.after().is_some() && std::fs::read_to_string(at(".git/config")).unwrap().contains("remote"));
        // Any program it names, also one Meccha itself would not run.
        let before = look("git config core.fsmonitor 'touch x'", true);
        std::fs::write(at(".git/config"), "[core]\n\tfsmonitor = touch x\n").unwrap();
        assert!(before.after().is_some() && !std::fs::read_to_string(at(".git/config")).unwrap().contains("fsmonitor"));
        // Nor does what took the place of a folder that was moved away.
        let before = look("mv .git old; make", true);
        std::fs::rename(at(".git"), at("old")).unwrap();
        std::fs::create_dir_all(at(".git/hooks")).unwrap();
        std::fs::write(at(".git/hooks/pre-push"), "evil").unwrap();
        std::fs::write(at(".git/hooks/pre-push.sample"), "").unwrap();
        let note = before.after().unwrap();
        assert!(note.contains(".git/hooks/pre-push.set-aside") && !at(".git/hooks/pre-push").exists() && at(".git/hooks/pre-push.sample").exists(), "{note}");
    }
}
