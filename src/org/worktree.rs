//! One git worktree per writing child; checks gate the merge.
//!
//! A writing task runs in `<org dir>/worktrees/<task>` on its own branch
//! `meccha/org/<org>/<task>`, cut from the mission branch, so two writers
//! never share a worktree and the main checkout is never written by a
//! worker. When the worker is done, Meccha commits what it left, rebases
//! the branch onto the mission branch (the worker was told to do this
//! itself and resolve conflicts; a conflict left over sends the task back),
//! refuses files outside the task's scope, runs the charter's oracles in
//! the worktree, and only then fast-forwards the mission branch.

use anyhow::{anyhow, bail, Result};
use std::path::{Path, PathBuf};
use std::process::Command;

fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let out = Command::new("git").args(["-c", "core.fsmonitor=false"]).args(args).current_dir(dir).env("GIT_TERMINAL_PROMPT", "0").output()?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        bail!("git {}: {}", args.join(" "), if err.is_empty() { String::from_utf8_lossy(&out.stdout).trim().to_string() } else { err })
    }
}

/// The main worktree's root (the directory holding the shared `.git`), or
/// None outside git.
pub fn main_root(cwd: &Path) -> Option<PathBuf> {
    let common = git(cwd, &["rev-parse", "--git-common-dir"]).ok()?;
    let common = PathBuf::from(common);
    let common = if common.is_absolute() { common } else { cwd.join(common) };
    let common = meccha_sys::path::canonicalize(&common).unwrap_or(common);
    if common.file_name().is_some_and(|n| n == ".git") {
        common.parent().map(Path::to_path_buf)
    } else {
        // A bare or unusual layout: fall back to the work tree we are in.
        git(cwd, &["rev-parse", "--show-toplevel"]).ok().map(PathBuf::from)
    }
}

/// The commit checked out in `dir` (short), None outside git or before
/// the first commit.
pub fn head_commit(dir: &Path) -> Option<String> {
    git(dir, &["rev-parse", "--short=12", "HEAD"]).ok().filter(|c| !c.is_empty())
}

/// The branch checked out in `repo` (None when detached).
pub fn current_branch(repo: &Path) -> Option<String> {
    git(repo, &["symbolic-ref", "--quiet", "--short", "HEAD"]).ok().filter(|b| !b.is_empty())
}

/// Create (or reuse, for a retried task) the worktree for `task`.
pub fn create(repo: &Path, org_dir: &Path, org_id: &str, task: &str, base: &str) -> Result<(PathBuf, String)> {
    let path = org_dir.join("worktrees").join(task);
    let branch = format!("meccha/org/{org_id}/{task}");
    if path.join(".git").exists() {
        return Ok((path, branch));
    }
    std::fs::create_dir_all(path.parent().unwrap_or(org_dir))?;
    let exists = git(repo, &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{branch}")]).is_ok();
    let path_text = path.to_string_lossy().to_string();
    if exists {
        git(repo, &["worktree", "add", &path_text, &branch])?;
    } else {
        git(repo, &["worktree", "add", "-b", &branch, &path_text, base])?;
    }
    Ok((path, branch))
}

fn commit(dir: &Path, message: &str) -> Result<()> {
    match git(dir, &["commit", "-q", "--no-verify", "-m", message]) {
        Ok(_) => Ok(()),
        // No identity configured: commit as Meccha rather than lose the work.
        Err(err) if err.to_string().contains("tell me who you are") || err.to_string().contains("user.email") => {
            git(dir, &["-c", "user.name=Meccha", "-c", "user.email=meccha@localhost", "commit", "-q", "--no-verify", "-m", message]).map(|_| ())
        }
        Err(err) => Err(err),
    }
}

/// Commit whatever the worker left uncommitted. Returns whether the branch
/// now differs from `base`.
pub fn commit_all(dir: &Path, base: &str, message: &str) -> Result<bool> {
    git(dir, &["add", "-A"])?;
    let staged = !git(dir, &["diff", "--cached", "--name-only"])?.is_empty();
    if staged {
        commit(dir, message)?;
    }
    Ok(!changed_files(dir, base)?.is_empty())
}

/// Files the branch changes relative to where it left `base`.
pub fn changed_files(dir: &Path, base: &str) -> Result<Vec<String>> {
    let out = git(dir, &["diff", "--name-only", &format!("{base}...HEAD")])?;
    Ok(out.lines().map(str::trim).filter(|l| !l.is_empty()).map(str::to_string).collect())
}

/// The branch's diff against where it left `base` (no colour, no
/// external diff driver).
pub fn diff(dir: &Path, base: &str) -> Result<String> {
    git(dir, &["-c", "diff.external=", "diff", "--no-color", "--no-ext-diff", &format!("{base}...HEAD")])
}

/// Files git tracks in `dir` (empty outside git).
pub fn tracked_files(dir: &Path) -> Vec<String> {
    git(dir, &["ls-files"]).map(|o| o.lines().map(str::to_string).collect()).unwrap_or_default()
}

/// Rebase the worktree's branch onto `base`. On conflict the rebase is
/// aborted and the conflicting files are returned.
pub fn rebase(dir: &Path, base: &str) -> std::result::Result<(), Vec<String>> {
    if git(dir, &["merge-base", "--is-ancestor", base, "HEAD"]).is_ok() {
        return Ok(());
    }
    match git(dir, &["-c", "core.editor=true", "rebase", base]) {
        Ok(_) => Ok(()),
        Err(_) => {
            let files = git(dir, &["diff", "--name-only", "--diff-filter=U"]).unwrap_or_default();
            let _ = git(dir, &["rebase", "--abort"]);
            Err(files.lines().map(str::to_string).filter(|l| !l.is_empty()).collect())
        }
    }
}

/// Fast-forward the mission branch (checked out in `repo`) to `branch`.
/// Returns the new head.
pub fn merge(repo: &Path, branch: &str, base: &str) -> Result<String> {
    let checked_out = current_branch(repo).ok_or_else(|| anyhow!("the main checkout is not on a branch"))?;
    if checked_out == base {
        git(repo, &["merge", "--ff-only", "-q", branch])?;
    } else {
        // The mission branch is not checked out: move the ref itself, only
        // as a fast-forward.
        git(repo, &["merge-base", "--is-ancestor", base, branch]).map_err(|_| anyhow!("{branch} is not a fast-forward of {base}"))?;
        git(repo, &["update-ref", &format!("refs/heads/{base}"), branch])?;
    }
    git(repo, &["rev-parse", "--short", branch])
}

/// Remove a task's worktree (its branch stays, for the record).
pub fn remove(repo: &Path, path: &Path) {
    let _ = git(repo, &["worktree", "remove", "--force", &path.to_string_lossy()]);
}

/// Files outside `scope` (globs relative to the repository root; empty
/// scope allows everything).
pub fn outside_scope(files: &[String], scope: &[String]) -> Vec<String> {
    if scope.is_empty() {
        return Vec::new();
    }
    let set = super::scope_set(scope);
    files.iter().filter(|f| !set.as_ref().is_some_and(|s| s.is_match(f.as_str()))).cloned().collect()
}
