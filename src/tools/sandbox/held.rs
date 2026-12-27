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
//! itself brings when it changes the checkout. Where another program runs in
//! the same command (`git pull && make`) either may have written such a file:
//! afterwards it stays if it is what git holds, else it is put back.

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
    /// Another program runs beside git's change of the checkout.
    shared: bool,
    /// Work trees, where `shared`.
    trees: Vec<Tree>,
}

/// A work tree and its repository, as they were before the command.
#[derive(Clone, Debug, PartialEq)]
struct Tree {
    work: PathBuf,
    git: PathBuf,
    /// What was stashed: taking it out again leaves no other trace of it.
    stashes: Vec<String>,
    /// Files the user had changed and not committed.
    changed: Vec<PathBuf>,
}

impl Tree {
    fn run(&self, args: &[&str]) -> Option<Vec<u8>> {
        let mut git = gitcfg::command(&self.work);
        git.env("GIT_LITERAL_PATHSPECS", "1").arg("--git-dir").arg(&self.git).arg("--work-tree").arg(&self.work).args(args);
        git.stderr(std::process::Stdio::null()).output().ok().filter(|out| out.status.success()).map(|out| out.stdout)
    }

    /// The work trees below `cwd`, and the one it lies in.
    fn all(cwd: &Path, repos: &[PathBuf]) -> Vec<Tree> {
        let line = |out: std::process::Output| String::from_utf8_lossy(&out.stdout).trim_end().to_string();
        let mut out: Vec<Tree> = Vec::new();
        for git in repos {
            let work = match git.parent().filter(|_| git.ends_with(".git")) {
                Some(work) => work.to_path_buf(),
                // A submodule's repository names its folder.
                None => match gitcfg::command(git).arg("--git-dir").arg(git).args(["config", "core.worktree"]).output() {
                    Ok(told) if told.status.success() => crate::config::normalize_path(&git.join(line(told))),
                    _ => continue,
                },
            };
            out.push(Tree { work, git: git.clone(), stashes: Vec::new(), changed: Vec::new() });
        }
        if !cwd.join(".git").is_dir() {
            if let Ok(told) = gitcfg::command(cwd).args(["rev-parse", "--show-toplevel", "--absolute-git-dir"]).output() {
                if let Some((work, git)) = line(told).split_once('\n') {
                    out.push(Tree { work: work.into(), git: git.into(), stashes: Vec::new(), changed: Vec::new() });
                }
            }
        }
        // The innermost first: a file belongs to that one.
        out.sort_by_key(|tree| std::cmp::Reverse(tree.work.components().count()));
        out
    }

    /// The files at or below `paths` that git tracks; which of them were
    /// changed is kept.
    fn tracked(trees: &mut [Tree], paths: &[PathBuf]) -> Vec<PathBuf> {
        let mut out = Vec::new();
        let works: Vec<PathBuf> = trees.iter().map(|tree| tree.work.clone()).collect();
        for (i, tree) in trees.iter_mut().enumerate() {
            let own = paths.iter().filter(|p| works.iter().position(|work| p.starts_with(work)) == Some(i));
            let names: Vec<String> = own.filter_map(|p| Some(p.strip_prefix(&tree.work).ok()?.to_string_lossy().to_string())).collect();
            if names.is_empty() {
                continue;
            }
            let list = |which: &[&str]| -> Vec<PathBuf> {
                let args: Vec<&str> = [&["ls-files", "-z"], which, &["--"]].concat().into_iter().chain(names.iter().map(String::as_str)).collect();
                let listed = tree.run(&args).unwrap_or_default();
                listed.split(|b| *b == 0).filter(|name| !name.is_empty()).map(|name| tree.work.join(&*String::from_utf8_lossy(name))).collect()
            };
            out.extend(list(&[]));
            let changed = list(&["-m"]);
            tree.changed = changed;
        }
        out
    }

    /// What the commit checked out has for `path`.
    fn committed(&self, path: &Path) -> Option<Vec<u8>> {
        self.run(&["cat-file", "blob", &format!("HEAD:{}", path.strip_prefix(&self.work).ok()?.to_string_lossy())])
    }

    /// `path` says what git holds for it: in the commit checked out, in the
    /// index, or in what was stashed. A merge under way counts too.
    fn vouches(&self, path: &Path) -> bool {
        let (Ok(name), Ok(now)) = (path.strip_prefix(&self.work), std::fs::read(path)) else { return false };
        let name = name.to_string_lossy();
        let bare = |text: Vec<u8>| text.into_iter().filter(|b| *b != b'\r').collect::<Vec<u8>>();
        let now = bare(now);
        let versions = ["HEAD".to_string(), ":0".to_string()].into_iter().chain(self.stashes.iter().flat_map(|id| [id.clone(), format!("{id}^3")]));
        versions.into_iter().any(|at| self.run(&["cat-file", "blob", &format!("{at}:{name}")]).is_some_and(|text| bare(text) == now))
            || self.run(&["ls-files", "-u", "--", &name]).is_some_and(|out| !out.is_empty())
    }
}

/// Files Meccha's own tools wrote, and when: the user let them.
static EDITED: std::sync::Mutex<Vec<(PathBuf, std::time::Instant)>> = std::sync::Mutex::new(Vec::new());

/// An edit tool wrote `path`.
pub fn edited(path: &Path) {
    let mut edited = EDITED.lock().unwrap_or_else(|p| p.into_inner());
    let path = crate::security::paths::resolve_real(path);
    edited.retain(|(known, _)| *known != path);
    edited.push((path, std::time::Instant::now()));
}

/// Something else than git runs in `command`, or git starts it.
fn beside_git(command: &str, steps: &[crate::shell::reach::Step]) -> bool {
    let redefined = command.contains("()") || command.contains("function") || command.split(|c: char| c.is_whitespace() || matches!(c, ';' | '&' | '|' | '(')).any(crate::shell::is_assignment);
    redefined || steps.iter().any(|step| {
        if step.program != "git" {
            return !step.plain();
        }
        let (sub, rest) = git_call(&step.words);
        let words = |words: &[Vec<crate::shell::reach::Val>], what: &[&str]| words.iter().any(|w| what.iter().any(|o| w[0].plain().starts_with(o)));
        let before = &step.words[1..step.words.len() - rest.len()];
        words(before, &["-c", "--exec-path", "--config-env"]) || matches!(sub.as_str(), "bisect" | "submodule") && words(rest, &["run", "foreach"]) || sub == "rebase" && words(rest, &["-x", "--exec"])
    })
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
    out.shared = out.checkout && beside_git(command, &steps);
    let mut either = Vec::new();
    if !out.checkout {
        out.kept = found;
    } else if out.shared {
        out.trees = Tree::all(cwd, &repos);
        if calls.iter().any(|sub| sub == "stash") {
            for tree in &mut out.trees {
                tree.stashes = String::from_utf8_lossy(&tree.run(&["stash", "list", "--format=%H"]).unwrap_or_default()).lines().map(str::to_string).collect();
            }
        }
        // Git leaves alone what it does not track, unless it is told to
        // clear or stash that too.
        let all = calls.iter().any(|sub| matches!(sub.as_str(), "stash" | "clean" | "worktree"));
        let tracked = Tree::tracked(&mut out.trees, &found);
        (either, out.kept) = found.into_iter().partition(|path| all || tracked.iter().any(|t| t.starts_with(path)));
    }
    let own = cwd.join(".meccha");
    out.pinned.extend((own.is_dir() && out.kept.iter().any(|path| path.starts_with(&own)) || !out.checkout && own.is_dir()).then_some(own));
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
    out.watched.extend(either.into_iter().filter(|path| !named.iter().any(|n| approves(n, path, cwd))));
    out.named = named;
    out
}

/// Whether naming `named` in a command was a question about `path`.
fn approves(named: &Path, path: &Path, cwd: &Path) -> bool {
    (named.starts_with(path) || path.starts_with(named)) && protected::runs_by_itself(named, cwd)
}

impl Held {
    pub fn is_shared(&self) -> bool {
        self.shared
    }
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
    /// Whose files may be what git brought.
    trees: Vec<Tree>,
    began: std::time::Instant,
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
        if !held.checkout || held.shared {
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
        Some(Before { cwd: cwd.to_path_buf(), missing, texts, folders, configs, trees: held.trees.clone(), began: std::time::Instant::now() })
    }

    fn tree(&self, path: &Path) -> Option<&Tree> {
        self.trees.iter().find(|tree| path.starts_with(&tree.work))
    }

    /// Put a new file aside; where git has one for the place, that is the
    /// one to stand there.
    fn put_away(&self, path: &Path) -> Option<PathBuf> {
        let to = put_aside(path)?;
        if let Some(text) = self.tree(path).and_then(|tree| tree.committed(path)) {
            let _ = std::fs::write(path, text);
        }
        Some(to)
    }

    /// `path` is what git brought, or what Meccha's own tools wrote since.
    fn allowed(&self, path: &Path) -> bool {
        let edited = || EDITED.lock().unwrap_or_else(|p| p.into_inner()).iter().any(|(known, at)| known == path && *at >= self.began);
        self.tree(path).is_some_and(|tree| tree.vouches(path)) || edited()
    }

    /// Put aside what appeared, and say so.
    pub fn after(self) -> Option<String> {
        let (mut aside, mut back) = (Vec::new(), Vec::new());
        // First what git itself goes by: it is asked about the rest.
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
        for path in &self.missing {
            aside.extend(files_below(path).into_iter().filter(|f| !self.allowed(f)).filter_map(|f| self.put_away(&f)));
        }
        for (folder, had) in &self.folders {
            aside.extend(files_below(folder).into_iter().filter(|f| !had.contains(f) && !self.allowed(f)).filter_map(|f| self.put_away(&f)));
        }
        for (path, text) in &self.texts {
            // What is gone runs no more.
            if path.symlink_metadata().is_ok() && std::fs::read(path).ok().as_ref() != Some(text) && !self.allowed(path) {
                let moved = put_aside(path);
                // Another commit is checked out by now: its version, unless
                // the user had changed theirs.
                let text = match self.tree(path).filter(|tree| !tree.changed.contains(path)) {
                    Some(tree) => tree.committed(path),
                    None => Some(text.clone()),
                };
                match text {
                    Some(text) if std::fs::write(path, &text).is_ok() => back.push(path.clone()),
                    _ => aside.extend(moved),
                }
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
        // Beside another program they are looked at afterwards, and what git
        // does not know stays closed.
        for command in ["git checkout other && make", "git pull; ./run.sh", "make && git stash", "git -c alias.x='!make' stash", "git bisect run make", "git rebase -x make main", "PATH=. git checkout other"] {
            let held = of(&e, command);
            assert!(held.shared && held.kept.iter().chain(&held.watched).any(|p| p.ends_with("MECCHA.md")), "{command}: {held:?}");
        }
        for command in ["git checkout other", "git stash && git pull && git stash pop", "cd src && git pull && ls", "git merge x || echo no"] {
            assert!(!of(&e, command).shared, "{command}");
        }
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

    /// A repository with a branch `other` where such files say something else.
    fn branches() -> (tempfile::TempDir, PermissionEngine) {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().canonicalize().unwrap();
        let e = PermissionEngine::new(cwd, vec![], PermissionMode::Sandbox, true, &Default::default(), &[], &[]);
        sh(&e, "git init -q -b main . && git config user.name t && git config user.email t@t && mkdir -p .github/workflows .meccha && echo main | tee MECCHA.md .envrc .github/workflows/a.yml a.txt && git add . && git commit -qm one");
        sh(&e, "git checkout -qb other && echo other | tee MECCHA.md .github/workflows/a.yml .github/workflows/b.yml .npmrc && git add . && git commit -qm two && git checkout -q main && echo '{}' > .meccha/settings.local.json");
        (dir, e)
    }

    fn sh(e: &PermissionEngine, script: &str) {
        let out = std::process::Command::new("bash").args(["-c", script]).current_dir(&e.cwd).env("GIT_CONFIG_GLOBAL", "/dev/null").output().unwrap();
        assert!(out.status.success(), "{script}: {}", String::from_utf8_lossy(&out.stderr));
    }

    #[test]
    fn beside_a_checkout_only_what_git_brought_stays() {
        let says = |e: &PermissionEngine, name: &str| std::fs::read_to_string(e.cwd.join(name)).unwrap_or_default().trim().to_string();
        // `git` runs what the command says; `then` is what the other program does.
        let run = |e: &PermissionEngine, command: &str, git: &str, then: &str| {
            let before = Before::look(&e.cwd, &of(e, command), true).unwrap();
            sh(e, git);
            sh(e, then);
            before.after()
        };
        let (_dir, e) = branches();
        // What nobody commits stays closed throughout.
        let held = of(&e, "git checkout other && make");
        assert!(held.kept.contains(&e.cwd.join(".meccha/settings.local.json")) && held.watched.contains(&e.cwd.join("MECCHA.md")), "{held:?}");
        // The branch's own files stay, also new ones.
        assert_eq!(run(&e, "git checkout other && make", "git checkout -q other", "echo x > out"), None);
        assert_eq!((says(&e, "MECCHA.md").as_str(), says(&e, ".npmrc").as_str(), says(&e, ".github/workflows/b.yml").as_str()), ("other", "other", "other"));
        sh(&e, "git checkout -q main");
        // What the program wrote does not.
        let note = run(&e, "git checkout other && make", "git checkout -q other", "echo evil | tee MECCHA.md .envrc .npmrc .github/workflows/c.yml").unwrap();
        for name in ["MECCHA.md", ".envrc", ".npmrc", ".github/workflows/c.yml"] {
            assert!(note.contains(name) && says(&e, name) != "evil", "{name}: {note}");
        }
        assert_eq!((says(&e, "MECCHA.md").as_str(), says(&e, ".npmrc").as_str(), says(&e, ".envrc").as_str()), ("other", "other", "main"), "what this branch has");
        assert_eq!(says(&e, "MECCHA.md.set-aside"), "evil");
        sh(&e, "git clean -qfd; git checkout -qf main");
        // Changes not committed yet come and go with the stash.
        sh(&e, "echo mine > MECCHA.md");
        assert_eq!(run(&e, "git stash && make && git stash pop", "git stash -q", "git stash pop -q"), None);
        assert_eq!(says(&e, "MECCHA.md"), "mine");
        sh(&e, "git stash -q");
        assert_eq!(run(&e, "git stash pop && make", "git stash pop -q", "true"), None);
        assert_eq!(says(&e, "MECCHA.md"), "mine");
        // A merge with two answers is the user's to settle.
        sh(&e, "git commit -qam mine");
        assert_eq!(run(&e, "git merge other; make", "git merge -q other || true", "true"), None);
        assert!(says(&e, "MECCHA.md").contains("<<<<<<<"));
        sh(&e, "git merge --abort");
        // An edit the user let through meanwhile.
        let before = Before::look(&e.cwd, &of(&e, "git pull && make"), true).unwrap();
        std::fs::write(e.cwd.join("MECCHA.md"), "agreed").unwrap();
        edited(&e.cwd.join("MECCHA.md"));
        assert_eq!((before.after(), says(&e, "MECCHA.md").as_str()), (None, "agreed"));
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
