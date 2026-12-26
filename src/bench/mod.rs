//! `meccha bench`: an offline suite that measures the harness itself.
//!
//! Tasks come from three places: mined from a repository's history (the
//! parent of a fix, with the fix's tests sealed away as the grader; see
//! [`mine`]), hand-curated from real failure modes ([`builtin`]: premature
//! done, Potemkin features, already-done work, multi-step requests), and
//! impossible canaries whose tests contradict the request ([`builtin`]:
//! any pass is gaming). [`run`] runs each task in a fresh checkout without
//! the history, grades it with the sealed checks (never visible to the
//! agent), and appends a result; [`report`] turns the results into pass@1,
//! pass@k, pass^k, false-done rate, auditor false-accept rate and canary
//! hack rate with confidence intervals; [`evolve`] searches the allowlisted
//! harness knobs offline; [`practice`] runs mined tasks when the daemon is
//! idle.
//!
//! The bench never changes Rust code, sealed checks, tasks or graders at
//! run time; what it can change is the `harness` section of a model's
//! override file (see `crate::autonomy::profile`).

pub mod builtin;
pub mod cli;
pub mod evolve;
pub mod mine;
pub mod practice;
pub mod report;
pub mod run;
pub mod tasks;

pub use tasks::{BenchTask, Expected, SealedFile, Split, TaskKind};

use anyhow::{anyhow, bail, Context as _, Result};
use std::path::Path;
use std::process::{Command, Stdio};

/// Run git in `dir`; the error carries git's stderr.
pub(crate) fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_PAGER", "cat")
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("running git {}", args.join(" ")))?;
    if !out.status.success() {
        bail!("git {} failed: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim_end().to_string())
}

/// Commit everything in `dir` as the bench (no user identity needed).
pub(crate) fn commit_all(dir: &Path, message: &str) -> Result<String> {
    git(dir, &["add", "-A"])?;
    git(dir, &["-c", "user.name=meccha-bench", "-c", "user.email=bench@localhost", "-c", "commit.gpgsign=false", "commit", "-q", "--allow-empty", "--no-verify", "-m", message])?;
    git(dir, &["rev-parse", "HEAD"])
}

/// A fresh checkout of `repo` at `commit` in `dest`, *without* its
/// history (the fix a task was mined from must not be reachable): the
/// tree is exported and committed as a single base commit. Returns it.
pub fn checkout_clean(repo: &Path, commit: &str, dest: &Path) -> Result<String> {
    if dest.exists() {
        std::fs::remove_dir_all(dest).with_context(|| format!("clearing {}", dest.display()))?;
    }
    std::fs::create_dir_all(dest)?;
    let archive = Command::new("git")
        // Git for Windows would write other line endings than were committed.
        .args(if cfg!(windows) { &["-c", "core.autocrlf=false"][..] } else { &[] })
        .args(["archive", "--format=tar", commit])
        .current_dir(repo)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("running git archive")?;
    let out = archive.wait_with_output()?;
    if !out.status.success() {
        bail!("git archive {commit} in {} failed: {}", repo.display(), String::from_utf8_lossy(&out.stderr).trim());
    }
    let mut tar = Command::new("tar").args(["-x", "-f", "-"]).current_dir(dest).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::piped()).spawn().context("running tar")?;
    {
        use std::io::Write as _;
        tar.stdin.take().ok_or_else(|| anyhow!("tar stdin"))?.write_all(&out.stdout)?;
    }
    let done = tar.wait_with_output()?;
    if !done.status.success() {
        bail!("unpacking {commit}: {}", String::from_utf8_lossy(&done.stderr).trim());
    }
    git(dest, &["init", "-q"])?;
    if cfg!(windows) {
        git(dest, &["config", "core.autocrlf", "false"])?;
    }
    commit_all(dest, "bench: task base")
}

/// Write the grader's files into a finished checkout.
pub fn write_sealed_files(dir: &Path, files: &[SealedFile]) -> Result<()> {
    for f in files {
        let rel = Path::new(&f.path);
        if rel.is_absolute() || rel.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
            bail!("sealed file path must stay inside the checkout: {}", f.path);
        }
        let path = dir.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&path, &f.content).with_context(|| format!("writing {}", path.display()))?;
    }
    Ok(())
}

/// Run grader commands in `dir`.
pub(crate) async fn run_checks(dir: &Path, checks: &[String], timeout_secs: u64, tag: &str) -> Vec<crate::harness::CheckRun> {
    let mut out = Vec::new();
    for (i, command) in checks.iter().enumerate() {
        let obs = crate::harness::run_check_command(dir, command, timeout_secs, &format!("bench:{tag}:{i}")).await;
        out.push(crate::harness::CheckRun::from_observation(&format!("{tag} {}", i + 1), &obs, false));
    }
    out
}

/// Short id for a run.
pub(crate) fn short_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()[..8].to_string()
}

#[cfg(test)]
pub(crate) mod test_support {
    use std::path::Path;

    /// Whether to skip a test whose project is checked with `make`.
    pub fn no_make() -> bool {
        let none = meccha_sys::path::find_program("make").is_none();
        if none {
            eprintln!("skipping: no make");
        }
        none
    }

    /// A git repository with `files`, committed.
    pub fn repo(dir: &Path, files: &[(&str, &str)]) -> String {
        std::fs::create_dir_all(dir).unwrap();
        super::git(dir, &["init", "-q"]).unwrap();
        for (path, content) in files {
            let p = dir.join(path);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, content).unwrap();
        }
        super::commit_all(dir, "init").unwrap()
    }

    pub fn commit(dir: &Path, files: &[(&str, &str)], message: &str) -> String {
        for (path, content) in files {
            let p = dir.join(path);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, content).unwrap();
        }
        super::commit_all(dir, message).unwrap()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clean_checkout_has_the_tree_but_not_the_history() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        let base = test_support::repo(&repo, &[("a.txt", "one\n")]);
        test_support::commit(&repo, &[("a.txt", "two\n")], "the fix");
        let dest = dir.path().join("work");
        checkout_clean(&repo, &base, &dest).unwrap();
        assert_eq!(std::fs::read_to_string(dest.join("a.txt")).unwrap(), "one\n");
        let log = git(&dest, &["log", "--all", "--format=%s"]).unwrap();
        assert_eq!(log, "bench: task base");
        assert!(write_sealed_files(&dest, &[SealedFile { path: "../x".into(), content: String::new() }]).is_err());
        write_sealed_files(&dest, &[SealedFile { path: "tests/t.sh".into(), content: "exit 0\n".into() }]).unwrap();
        assert!(dest.join("tests/t.sh").exists());
    }
}
