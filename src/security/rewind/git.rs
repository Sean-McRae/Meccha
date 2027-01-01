//! What git keeps beside the files: which branch is checked out, where the
//! branches, tags and stashes point, what is staged, a merge or rebase under
//! way, its settings and hooks. A command that changed any of it gets one
//! checkpoint that puts it back as a whole.
//!
//! Commits themselves stay in git's store when nothing points at them any
//! more, so the places that point are all that has to be kept. What was
//! fetched or pushed is not undone: the other side has it. Settings with a
//! login in them are never copied.
//!
//! Git writes its index anew for a mere `git status`, so two of them are the
//! same when the same things are staged, whatever their bytes.

use super::{file_at, second_name};
use crate::tools::{Checkpoint, Reverted};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::SystemTime;

/// A larger one of the small files is not one of them.
const SMALL: u64 = 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Repo {
    /// The folder with the files, where `.git` is.
    pub top: PathBuf,
    /// Git's own folder for it, and the one it shares with other worktrees.
    pub dir: PathBuf,
    pub common: PathBuf,
}

fn line(path: &Path) -> Option<String> {
    std::fs::read_to_string(path).ok().map(|text| text.trim().to_string())
}

/// Where `text`, found in `from`, leads.
pub(crate) fn leads(from: &Path, text: &str) -> PathBuf {
    let to = meccha_sys::path::native(text);
    if to.is_absolute() { to } else { crate::config::normalize_path(&from.join(to)) }
}

impl Repo {
    /// The repository `cwd` is in.
    pub fn of(cwd: &Path) -> Option<Repo> {
        cwd.ancestors().find_map(|top| {
            let at = top.join(".git");
            let dir = if at.is_dir() { at } else { leads(top, line(&at)?.strip_prefix("gitdir:")?.trim()) };
            dir.join("HEAD").is_file().then(|| {
                let common = line(&dir.join("commondir")).map_or_else(|| dir.clone(), |to| leads(&dir, &to));
                Repo { top: top.to_path_buf(), dir, common }
            })
        })
    }

    fn git(&self, args: &[&str], index: Option<&Path>, input: Option<&str>) -> Result<Vec<u8>, String> {
        let mut git = Command::new("git");
        // No program the repository names is started by this.
        git.args(["-c", "core.fsmonitor=false", "-c", "core.hooksPath=/dev/null"]).arg(format!("--git-dir={}", self.dir.display())).args(args);
        for name in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_COMMON_DIR", "GIT_OBJECT_DIRECTORY", "GIT_NAMESPACE"] {
            git.env_remove(name);
        }
        git.envs([("GIT_COMMITTER_NAME", "Meccha"), ("GIT_COMMITTER_EMAIL", "meccha@localhost"), ("GIT_TERMINAL_PROMPT", "0")]);
        git.envs(index.map(|path| ("GIT_INDEX_FILE", path)));
        git.current_dir(&self.top).stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() }).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = git.spawn().map_err(|e| format!("git: {e}"))?;
        if let (Some(mut stdin), Some(text)) = (child.stdin.take(), input) {
            let _ = stdin.write_all(text.as_bytes());
        }
        let out = child.wait_with_output().map_err(|e| format!("git: {e}"))?;
        if out.status.success() { Ok(out.stdout) } else { Err(String::from_utf8_lossy(&out.stderr).trim().to_string()) }
    }

    /// What `index` has staged, as one word; empty when there is none.
    fn staged(&self, index: &Path) -> String {
        if !index.exists() {
            return String::new();
        }
        let listed = self.git(&["ls-files", "--stage", "-z"], Some(index), None).ok().or_else(|| std::fs::read(index).ok());
        crate::evidence::sha256_hex(&listed.unwrap_or_default())
    }

    /// What is staged now.
    pub fn staged_now(&self) -> String {
        self.staged(&self.dir.join("index"))
    }

    /// The small files that are part of its state, each with a name that
    /// holds in both of git's folders.
    fn small(&self) -> Vec<(String, PathBuf)> {
        let mut out: Vec<(String, PathBuf)> = Vec::new();
        let names = |dir: &Path| -> Vec<(String, PathBuf)> { std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| (e.file_name().to_string_lossy().into_owned(), e.path())).collect() };
        let state = |name: &str| name.ends_with("_HEAD") && !matches!(name, "FETCH_HEAD" | "ORIG_HEAD") || ["MERGE_", "AUTO_MERGE", "BISECT_", "SQUASH_MSG", "config.worktree"].iter().any(|n| name.starts_with(n));
        for (name, path) in names(&self.dir) {
            if state(&name) {
                out.push((format!("own/{name}"), path));
            } else if matches!(name.as_str(), "rebase-merge" | "rebase-apply" | "sequencer") {
                for entry in walkdir::WalkDir::new(&path).into_iter().flatten().filter(|e| e.file_type().is_file()) {
                    let rel = entry.path().strip_prefix(&self.dir).unwrap_or(entry.path()).to_string_lossy().replace('\\', "/");
                    out.push((format!("own/{rel}"), entry.into_path()));
                }
            }
        }
        for folder in ["info", "hooks"] {
            out.extend(names(&self.common.join(folder)).into_iter().filter(|(name, _)| !name.ends_with(".sample")).map(|(name, path)| (format!("shared/{folder}/{name}"), path)));
        }
        for name in ["config", "shallow", "logs/refs/stash"] {
            out.push((format!("shared/{name}"), self.common.join(name)));
        }
        out.retain(|(name, path)| !name.ends_with(".lock") && file_at(path).is_some_and(|m| m.is_file() && m.len() <= SMALL));
        out
    }

    fn place(&self, name: &str) -> PathBuf {
        match name.split_once('/') {
            Some(("own", rest)) => self.dir.join(rest),
            Some((_, rest)) => self.common.join(rest),
            None => self.dir.join(name),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct State {
    /// `ref: refs/heads/main`, or a commit.
    pub head: String,
    pub refs: BTreeMap<String, String>,
    /// Where the branches of other repositories were last seen.
    #[serde(skip)]
    pub remotes: BTreeMap<String, String>,
    /// The small files, each as base64.
    pub files: BTreeMap<String, String>,
    /// Those no copy is made of, each by its content's hash.
    #[serde(skip)]
    private: BTreeMap<String, String>,
}

/// Whether git's settings hold a login: `https://token@host`, a header.
fn holds_a_login(text: &str) -> bool {
    let login = |rest: &str| rest.split(['/', '"', '\n']).next().is_some_and(|host| host.contains('@'));
    text.to_ascii_lowercase().contains("extraheader") || text.match_indices("http").any(|(at, _)| text[at..].split_once("://").is_some_and(|(kind, rest)| kind.len() <= 5 && login(rest)))
}

impl State {
    /// `None` where git keeps them in a way that is not read here.
    pub fn read(repo: &Repo) -> Option<State> {
        if repo.common.join("reftable").is_dir() {
            return None;
        }
        let mut out = State { head: line(&repo.dir.join("HEAD"))?, ..Default::default() };
        let mut all: BTreeMap<String, String> = BTreeMap::new();
        for entry in std::fs::read_to_string(repo.common.join("packed-refs")).unwrap_or_default().lines().filter(|l| !l.starts_with(['#', '^'])) {
            if let Some((at, name)) = entry.split_once(' ') {
                all.insert(name.to_string(), at.to_string());
            }
        }
        let own = (repo.dir != repo.common).then_some(&repo.dir);
        for dir in std::iter::once(&repo.common).chain(own) {
            for entry in walkdir::WalkDir::new(dir.join("refs")).into_iter().flatten().filter(|e| e.file_type().is_file()) {
                let name = entry.path().strip_prefix(dir).unwrap_or(entry.path()).to_string_lossy().replace('\\', "/");
                if let Some(at) = line(entry.path()).filter(|at| !at.is_empty() && !name.ends_with(".lock")) {
                    all.insert(name, at);
                }
            }
        }
        (out.remotes, out.refs) = all.into_iter().partition(|(name, _)| name.starts_with("refs/remotes/"));
        for (name, path) in repo.small() {
            let Ok(bytes) = std::fs::read(&path) else { continue };
            if holds_a_login(&String::from_utf8_lossy(&bytes)) {
                out.private.insert(name, crate::evidence::sha256_hex(&bytes));
            } else {
                out.files.insert(name, STANDARD.encode(bytes));
            }
        }
        Some(out)
    }

    /// The commit that is checked out.
    fn commit(&self) -> Option<&String> {
        match self.head.strip_prefix("ref: ") {
            Some(name) => self.refs.get(name),
            None => Some(&self.head),
        }
    }

    fn branch(&self) -> &str {
        self.head.strip_prefix("ref: ").map_or(&self.head, |name| name.trim_start_matches("refs/heads/"))
    }
}

/// The names of what differs.
fn moved<'a>(was: &'a BTreeMap<String, String>, is: &'a BTreeMap<String, String>) -> Vec<&'a String> {
    let mut out: Vec<&String> = was.keys().chain(is.keys()).filter(|name| was.get(*name) != is.get(*name)).collect();
    out.sort();
    out.dedup();
    out
}

fn short(commit: &str) -> &str {
    commit.get(..8).unwrap_or(commit)
}

/// What changed in git between the two, a line each.
pub fn told(repo: &Repo, was: &State, is: &State) -> Vec<String> {
    let mut out = Vec::new();
    if was.head != is.head {
        out.push(format!("checked out: {} instead of {}", short_branch(is), short_branch(was)));
    }
    for name in moved(&was.refs, &is.refs) {
        let called = match name.strip_prefix("refs/") {
            Some("stash") => "the newest stash".to_string(),
            Some(rest) => rest.replacen("heads/", "branch ", 1).replacen("tags/", "tag ", 1),
            None => name.clone(),
        };
        out.push(match (was.refs.get(name), is.refs.get(name)) {
            (Some(a), Some(b)) => {
                let counted = repo.git(&["rev-list", "--left-right", "--count", &format!("{a}...{b}"), "--"], None, None).ok();
                let counted = counted.and_then(|out| String::from_utf8_lossy(&out).split_whitespace().map(|n| n.parse::<u64>().ok()).collect::<Option<Vec<u64>>>());
                let how = match counted.as_deref() {
                    Some([gone, new]) => format!(": {gone} commit{} no longer on it, {new} new", if *gone == 1 { "" } else { "s" }),
                    _ => String::new(),
                };
                format!("{called} moved from {} to {}{how}", short(a), short(b))
            }
            (Some(a), None) => format!("{called} deleted (it was at {})", short(a)),
            (None, Some(b)) => format!("{called} new, at {}", short(b)),
            (None, None) => continue,
        });
    }
    let files: Vec<&str> = moved(&was.files, &is.files).into_iter().chain(moved(&was.private, &is.private)).map(|name| name.split_once('/').map_or(name.as_str(), |(_, rest)| rest)).collect();
    if !files.is_empty() {
        out.push(format!("in .git: {}", files.join(", ")));
    }
    out
}

fn short_branch(state: &State) -> &str {
    if state.head.starts_with("ref: ") { state.branch() } else { short(&state.head) }
}

/// Git as it was before a command.
pub struct Before {
    pub repo: Repo,
    state: State,
    /// The index under a second name (git never writes into the old one).
    index: Option<(PathBuf, u64, Option<SystemTime>)>,
}

/// What a checkpoint of git holds.
#[derive(Serialize, Deserialize)]
struct Record {
    repo: Repo,
    before: State,
    after: State,
    /// What was staged changed; the index from before, if there was one.
    restage: bool,
    index: Option<String>,
    staged_after: String,
}

pub fn before(cwd: &Path, links: &Path) -> Option<Before> {
    let repo = Repo::of(cwd)?;
    let state = State::read(&repo)?;
    let path = repo.dir.join("index");
    let index = file_at(&path).and_then(|meta| {
        let kept = second_name(&path, &meta, links).or_else(|| {
            std::fs::create_dir_all(links).ok()?;
            let copy = links.join(uuid::Uuid::new_v4().simple().to_string());
            std::fs::copy(&path, &copy).ok().map(|_| copy)
        })?;
        Some((kept, meta.len(), meta.modified().ok()))
    });
    Some(Before { repo, state, index })
}

/// What a command did to git.
#[derive(Default)]
pub struct After {
    /// Git's own folder is no longer there.
    pub gone: bool,
    /// The content of a checkpoint that takes it back.
    pub record: Option<Vec<u8>>,
    /// What that does not bring back.
    pub rest: Vec<String>,
}

impl Before {
    /// Whether `command` is out to delete git's own folder or a part of it,
    /// so that its files have to be kept too.
    pub fn is_deleted_by(&self, command: &str, cwd: &Path) -> bool {
        use crate::shell::reach::Act;
        let real = crate::security::paths::resolve_real(&self.repo.dir);
        let meets = |path: &PathBuf| real.starts_with(path) || path.starts_with(&real);
        crate::shell::reach::reach(command, cwd).steps.iter().flat_map(|step| step.touches()).any(|(act, place)| act == Act::DeleteTree && place.paths.iter().chain(&place.contents).any(meets))
    }

    pub fn after(self) -> After {
        let out = self.compared();
        // Of a folder that is gone it may be the copy that comes back.
        if let Some((kept, ..)) = self.index.as_ref().filter(|_| !out.gone) {
            let _ = std::fs::remove_file(kept);
        }
        out
    }

    fn compared(&self) -> After {
        let mut out = After::default();
        let Some(now) = State::read(&self.repo) else {
            out.gone = !self.repo.dir.join("HEAD").exists();
            return out;
        };
        let path = self.repo.dir.join("index");
        let meta = file_at(&path);
        let same = match (&self.index, &meta) {
            (Some((_, len, modified)), Some(meta)) => *len == meta.len() && *modified == meta.modified().ok(),
            (None, None) => true,
            _ => false,
        };
        let mut staged = None;
        let restage = !same && {
            let was = self.index.as_ref().map(|(kept, ..)| self.repo.staged(kept)).unwrap_or_default();
            was != *staged.insert(self.repo.staged_now())
        };
        if self.state.remotes != now.remotes {
            out.rest.push("what was fetched from another repository or pushed to it: that stays as it is there".to_string());
        }
        for name in moved(&self.state.private, &now.private) {
            out.rest.push(format!("{} of git: a login is in it, and no copy is made of those", name.trim_start_matches("shared/")));
        }
        if !restage && self.state.head == now.head && self.state.refs == now.refs && self.state.files == now.files {
            return out;
        }
        let index = self.index.as_ref().filter(|_| restage).and_then(|(kept, ..)| std::fs::read(kept).ok()).map(|bytes| STANDARD.encode(bytes));
        let staged_after = staged.unwrap_or_else(|| self.repo.staged_now());
        let record = Record { repo: self.repo.clone(), before: self.state.clone(), after: now, restage, index, staged_after };
        out.record = serde_json::to_vec(&record).ok();
        out
    }
}

/// Whether the commit that is checked out is another one after the change.
pub fn other_commit(record: &[u8]) -> bool {
    serde_json::from_slice::<Record>(record).is_ok_and(|r| r.before.commit() != r.after.commit())
}

/// Put git back as `checkpoint` has it. What somebody did in git since is
/// left as it is, all of it, unless `force` is set; then it is kept beside.
pub fn restore(checkpoint: &Checkpoint, replaced: &Path, force: bool, copies: &mut Vec<(PathBuf, PathBuf)>) -> anyhow::Result<Reverted> {
    let path = checkpoint.path.clone();
    let record = checkpoint.backup.as_ref().and_then(|b| std::fs::read(b).ok()).and_then(|bytes| serde_json::from_slice::<Record>(&bytes).ok());
    let Some(Record { repo, before, after, restage, index, staged_after }) = record else {
        return Ok(Reverted::Lost(path, "the copy from before is gone".into()));
    };
    let Some(now) = State::read(&repo) else {
        return Ok(Reverted::Lost(path, "there is no repository here any more".into()));
    };
    let (refs, files) = (moved(&before.refs, &after.refs), moved(&before.files, &after.files));
    let untouched = now.head == after.head
        && now.commit() == after.commit()
        && repo.staged_now() == staged_after
        && refs.iter().all(|name| now.refs.get(*name) == after.refs.get(*name))
        && files.iter().all(|name| now.files.get(*name) == after.files.get(*name));
    let index_path = repo.dir.join("index");
    if !untouched {
        if !force {
            return Ok(Reverted::Kept(path));
        }
        std::fs::create_dir_all(replaced)?;
        let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S%3f");
        let list = replaced.join(format!("{stamp}-git.txt"));
        let lines: Vec<String> = now.refs.iter().map(|(name, at)| format!("{at} {name}")).collect();
        std::fs::write(&list, format!("HEAD {}\n{}\n", now.head, lines.join("\n")))?;
        if index_path.exists() {
            std::fs::copy(&index_path, replaced.join(format!("{stamp}-git-index")))?;
        }
        copies.push((path.clone(), list));
    }
    // All or none, and only from where they were just seen.
    let steps: String = refs
        .iter()
        .filter_map(|name| match (before.refs.get(*name), now.refs.get(*name)) {
            (Some(to), Some(from)) if to != from => Some(format!("update {name} {to} {from}\n")),
            (Some(to), None) => Some(format!("create {name} {to}\n")),
            (None, Some(from)) => Some(format!("delete {name} {from}\n")),
            _ => None,
        })
        .collect();
    let head = |to: &str| match to.strip_prefix("ref: ") {
        Some(name) => repo.git(&["symbolic-ref", "-m", "undone in Meccha", "HEAD", name], None, None),
        None => repo.git(&["update-ref", "--no-deref", "-m", "undone in Meccha", "HEAD", to], None, None),
    };
    let done = if steps.is_empty() { Ok(Vec::new()) } else { repo.git(&["update-ref", "-m", "undone in Meccha", "--stdin"], None, Some(&steps)) };
    if let Err(why) = done.and_then(|_| if now.head == before.head { Ok(Vec::new()) } else { head(&before.head) }) {
        return Ok(Reverted::Lost(path, format!("git did not take it back ({why})")));
    }
    if restage {
        match index {
            Some(text) => {
                // As git itself does it: nobody else writes it meanwhile.
                let lock = repo.dir.join("index.lock");
                let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&lock).map_err(|e| anyhow::anyhow!("git is at work in {}: {e}", repo.top.display()))?;
                file.write_all(&STANDARD.decode(text)?)?;
                drop(file);
                meccha_sys::fs::replace(&lock, &index_path)?;
            }
            None => {
                let _ = std::fs::remove_file(&index_path);
            }
        }
    }
    for name in files {
        let at = repo.place(name);
        match before.files.get(name) {
            Some(text) => {
                if let Some(parent) = at.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                let made = !at.exists();
                std::fs::write(&at, STANDARD.decode(text)?)?;
                if made && name.starts_with("shared/hooks/") {
                    let _ = meccha_sys::fs::make_executable(&at);
                }
            }
            None => {
                let _ = std::fs::remove_file(&at);
                // A merge or rebase is under way as long as its folder is there.
                let own = at.ancestors().skip(1).take_while(|d| *d != repo.dir && *d != repo.common);
                let _ = own.take_while(|d| std::fs::remove_dir(d).is_ok()).count();
            }
        }
    }
    Ok(Reverted::Restored(path))
}

#[cfg(test)]
pub(crate) mod tests {
    use serde_json::json;
    use std::path::Path;

    /// The repository of a test, with one commit.
    pub(crate) fn repository() -> Option<(tempfile::TempDir, crate::tools::ToolContext)> {
        crate::code::find_executable("git").or_else(|| {
            eprintln!("skipped: no git");
            None
        })?;
        let dir = tempfile::tempdir().unwrap();
        let work = dir.path().join("work");
        std::fs::create_dir_all(&work).unwrap();
        git(&work, &["init", "-q", "-b", "main"]);
        for (name, value) in [("user.name", "Me"), ("user.email", "me@localhost"), ("core.autocrlf", "false"), ("commit.gpgsign", "false")] {
            git(&work, &["config", name, value]);
        }
        // What the test's own Meccha keeps is no part of the project.
        std::fs::create_dir_all(work.join(".git/info")).unwrap();
        std::fs::write(work.join(".git/info/exclude"), ".meccha-test/\n").unwrap();
        std::fs::write(work.join("a.txt"), "one\n").unwrap();
        std::fs::write(work.join("b.txt"), "one\n").unwrap();
        git(&work, &["add", "."]);
        git(&work, &["commit", "-qm", "first"]);
        let mut ctx = crate::tools::tests::test_context(&work);
        (ctx.session_dir, ctx.config_dir) = (dir.path().join("session"), dir.path().join("config"));
        Some((dir, ctx))
    }

    pub(crate) fn git(dir: &Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git").args(args).current_dir(dir).output().unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim_end().to_string()
    }

    async fn bash(ctx: &crate::tools::ToolContext, command: &str) {
        let out = crate::tools::execute_tool(ctx, "Bash", &json!({"command": command})).await;
        assert!(!out.is_error, "{command}: {}", out.output);
    }

    /// Everything a person would look at to see whether git is as it was.
    fn looks(work: &Path) -> String {
        [&["status", "--porcelain=v1", "-b"][..], &["for-each-ref"], &["diff", "--cached"], &["diff"], &["stash", "list"], &["config", "--list", "--local"]].iter().map(|args| git(work, args) + "\n").collect()
    }

    #[tokio::test]
    async fn what_a_command_did_to_branches_commits_and_the_index_is_taken_back() {
        let Some((_dir, ctx)) = repository() else { return };
        let work = ctx.cwd.clone();
        git(&work, &["branch", "side"]);
        std::fs::write(work.join("a.txt"), "two\n").unwrap();
        git(&work, &["commit", "-qam", "second"]);
        // Something staged and something not, which a reset throws away.
        std::fs::write(work.join("a.txt"), "three\n").unwrap();
        git(&work, &["add", "a.txt"]);
        std::fs::write(work.join("b.txt"), "not staged\n").unwrap();
        let was = looks(&work);
        for command in [
            "git reset -q --hard HEAD~1",
            "git commit -qam third",
            "git stash -q",
            "git branch -q -D side && git tag v1 && git config alias.x status",
            "git checkout -q -f side && git add a.txt && git commit -q --allow-empty -m there",
            "git commit -q --amend -m other",
        ] {
            bash(&ctx, command).await;
            assert_ne!(looks(&work), was, "{command} changed nothing");
            // Looking at it writes the index anew, and is no change.
            git(&work, &["status"]);
            let undone = crate::tools::rewind_checkpoints(&ctx, 99).unwrap();
            assert!(undone.kept().is_empty() && undone.lost().is_empty(), "{command}: {undone}");
            assert_eq!(looks(&work), was, "{command}: {undone}");
        }
        git(&work, &["fsck", "--strict"]);
    }

    #[tokio::test]
    async fn a_merge_that_was_given_up_and_a_deleted_repository_come_back() {
        let Some((_dir, ctx)) = repository() else { return };
        let work = ctx.cwd.clone();
        git(&work, &["checkout", "-qb", "side"]);
        std::fs::write(work.join("a.txt"), "theirs\n").unwrap();
        git(&work, &["commit", "-qam", "theirs"]);
        git(&work, &["checkout", "-q", "main"]);
        std::fs::write(work.join("a.txt"), "ours\n").unwrap();
        git(&work, &["commit", "-qam", "ours"]);
        let merge = std::process::Command::new("git").args(["merge", "-q", "side"]).current_dir(&work).output().unwrap();
        assert!(!merge.status.success(), "a conflict was wanted");
        std::fs::write(work.join("a.txt"), "half of it solved\n").unwrap();
        let was = looks(&work);
        bash(&ctx, "git merge --abort").await;
        let undone = crate::tools::rewind_checkpoints(&ctx, 99).unwrap();
        assert!(undone.lost().is_empty(), "{undone}");
        assert_eq!(looks(&work), was);
        assert!(work.join(".git/MERGE_HEAD").exists());
        // The whole history, packed so that `refs` is an empty folder.
        git(&work, &["add", "."]);
        git(&work, &["commit", "-qm", "merged"]);
        git(&work, &["pack-refs", "--all"]);
        let was = looks(&work);
        bash(&ctx, "rm -rf .git a.txt").await;
        assert!(!work.join(".git").exists());
        let undone = crate::tools::rewind_checkpoints(&ctx, 9_999).unwrap();
        assert!(undone.lost().is_empty(), "{undone}");
        assert_eq!(looks(&work), was);
        git(&work, &["fsck", "--strict"]);
    }

    // What the person did in git since is theirs.
    #[tokio::test]
    async fn a_commit_of_the_person_is_never_undone_with_it() {
        let Some((_dir, ctx)) = repository() else { return };
        let work = ctx.cwd.clone();
        bash(&ctx, "echo two > a.txt && git commit -qam agent").await;
        std::fs::write(work.join("mine.txt"), "mine\n").unwrap();
        git(&work, &["add", "mine.txt"]);
        git(&work, &["commit", "-qm", "mine"]);
        let was = git(&work, &["log", "--format=%H"]);
        let undone = crate::tools::rewind_checkpoints(&ctx, 99).unwrap();
        assert_eq!(undone.kept(), [work.join(".git")], "{undone}");
        assert_eq!(git(&work, &["log", "--format=%H"]), was);
        assert!(git(&work, &["show", "HEAD:mine.txt"]) == "mine" && work.join("mine.txt").exists());
        // Something they only staged counts as well.
        bash(&ctx, "git commit -q --allow-empty -m again").await;
        std::fs::write(work.join("staged.txt"), "staged\n").unwrap();
        git(&work, &["add", "staged.txt"]);
        let undone = crate::tools::undo_last_checkpoint(&ctx, false).unwrap();
        assert_eq!(undone.kept(), [work.join(".git")], "{undone}");
        // Asked for all the same, where it was is written down.
        let undone = crate::tools::undo_last_checkpoint(&ctx, true).unwrap();
        let (_, copy) = undone.copies.first().expect("a copy");
        assert!(std::fs::read_to_string(copy).unwrap().contains("refs/heads/main"));
        assert_eq!(git(&work, &["log", "--format=%H"]), was);
    }

    #[tokio::test]
    async fn what_was_pushed_stays_and_a_login_is_never_copied() {
        let Some((dir, ctx)) = repository() else { return };
        let work = ctx.cwd.clone();
        git(dir.path(), &["init", "-q", "--bare", "far.git"]);
        git(&work, &["remote", "add", "far", "../far.git"]);
        git(&work, &["remote", "add", "web", "https://SECRETTOKEN@example.invalid/x.git"]);
        bash(&ctx, "git push -q far main && git config alias.y log").await;
        let undone = crate::tools::rewind_checkpoints(&ctx, 99).unwrap();
        let lost = undone.lost();
        assert!(lost.iter().any(|(_, why)| why.contains("pushed")) && lost.iter().any(|(_, why)| why.contains("login")), "{undone}");
        let kept = walkdir::WalkDir::new(&ctx.session_dir).into_iter().flatten().filter(|e| e.file_type().is_file());
        for file in kept {
            let text = std::fs::read(file.path()).unwrap();
            assert!(!String::from_utf8_lossy(&text).contains("SECRETTOKEN"), "{}", file.path().display());
        }
    }

    // What every command that may change something waits for.
    #[test]
    fn a_look_at_git_costs_an_ordinary_command_next_to_nothing() {
        let Some((_dir, ctx)) = repository() else { return };
        let work = ctx.cwd.clone();
        for n in 0..2_000 {
            std::fs::create_dir_all(work.join(format!("d{}", n % 40))).unwrap();
            std::fs::write(work.join(format!("d{}/f{n}.txt", n % 40)), format!("{n}\n")).unwrap();
        }
        git(&work, &["add", "."]);
        git(&work, &["commit", "-qm", "many"]);
        for n in 0..200 {
            git(&work, &["update-ref", &format!("refs/heads/topic-{n}"), "HEAD"]);
        }
        let links = ctx.session_dir.join("rewind/links-x");
        let took = |look: &dyn Fn()| {
            let mut all: Vec<std::time::Duration> = (0..15).map(|_| { let began = std::time::Instant::now(); look(); began.elapsed() }).collect();
            all.sort();
            all[all.len() / 2]
        };
        let git_alone = took(&|| drop(super::before(&work, &links).unwrap().after()));
        let whole = took(&|| {
            crate::security::rewind::before_bash(&ctx, &json!({"command": "make"}));
            crate::security::rewind::after_bash(&ctx);
        });
        println!("2000 files, 200 branches: git's part {git_alone:?}, all that undoing costs a command {whole:?}");
        assert!(git_alone < std::time::Duration::from_millis(150), "{git_alone:?}");
    }
}
