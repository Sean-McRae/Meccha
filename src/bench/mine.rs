//! Mining tasks from a repository's history.
//!
//! A commit that changes source files *and* adds or changes tests is a
//! task: start from its parent, ask for what the commit message describes,
//! and grade with the commit's own tests (written over the agent's result,
//! so editing them does not help). Validation keeps a task only if its
//! tests fail on the parent and pass on the commit itself.

use super::tasks::{split_for, BenchTask, Expected, SealedFile, TaskKind};
use super::{checkout_clean, git, run_checks, write_sealed_files};
use anyhow::{bail, Result};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct MineOptions {
    pub repo: PathBuf,
    /// Revision to walk back from.
    pub rev: String,
    /// Commits to look at.
    pub scan: usize,
    /// Tasks to keep at most.
    pub max_tasks: usize,
    /// The grading command; detected from the project when None.
    pub check: Option<String>,
    pub timeout_min: u64,
}

impl MineOptions {
    pub fn new(repo: &Path) -> Self {
        Self { repo: repo.to_path_buf(), rev: "HEAD".into(), scan: 400, max_tasks: 40, check: None, timeout_min: 45 }
    }
}

const MAX_CHANGED_LINES: usize = 600;
const MAX_SOURCE_FILES: usize = 8;
const MAX_SEALED_BYTES: usize = 256 * 1024;

/// The project's test command at `commit`, from its manifest.
pub fn detect_check(repo: &Path, commit: &str) -> Option<String> {
    let has = |file: &str| git(repo, &["cat-file", "-e", &format!("{commit}:{file}")]).is_ok();
    if has("Cargo.toml") {
        return Some("cargo test --quiet".into());
    }
    if has("package.json") {
        let pkg = git(repo, &["show", &format!("{commit}:package.json")]).unwrap_or_default();
        if pkg.contains("\"test\"") {
            return Some("npm test --silent".into());
        }
    }
    if has("go.mod") {
        return Some("go test ./...".into());
    }
    if has("pyproject.toml") || has("setup.py") || has("pytest.ini") || has("setup.cfg") {
        return Some("python -m pytest -q".into());
    }
    if has("Makefile") {
        let make = git(repo, &["show", &format!("{commit}:Makefile")]).unwrap_or_default();
        if make.lines().any(|l| l.starts_with("test:")) {
            return Some("make test".into());
        }
    }
    None
}

fn is_doc(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    [".md", ".txt", ".rst", ".adoc"].iter().any(|e| lower.ends_with(e)) || lower.starts_with("docs/") || lower.contains("changelog") || lower.ends_with("license")
}

/// The commit message without trailers.
fn message(repo: &Path, commit: &str) -> String {
    let body = git(repo, &["log", "-1", "--format=%B", commit]).unwrap_or_default();
    let lines: Vec<&str> = body
        .lines()
        .filter(|l| {
            let t = l.trim_start().to_ascii_lowercase();
            !["signed-off-by:", "co-authored-by:", "reviewed-by:", "change-id:", "cherry picked from"].iter().any(|p| t.starts_with(p))
        })
        .collect();
    lines.join("\n").trim().to_string()
}

/// One commit as a task, or why not.
pub fn task_from_commit(repo: &Path, commit: &str, check: Option<&str>, timeout_min: u64) -> Result<BenchTask> {
    let parents = git(repo, &["rev-list", "--parents", "-n", "1", commit])?;
    let parts: Vec<&str> = parents.split_whitespace().collect();
    if parts.len() != 2 {
        bail!("not a single-parent commit");
    }
    let (commit, base) = (parts[0].to_string(), parts[1].to_string());
    let status = git(repo, &["diff", "--name-status", "--no-renames", &base, &commit])?;
    let mut tests = Vec::new();
    let mut sources = Vec::new();
    for line in status.lines() {
        let mut it = line.split('\t');
        let (Some(kind), Some(path)) = (it.next(), it.next()) else { continue };
        match crate::evidence::protected_kind(Path::new(path)) {
            Some("test") => {
                if kind.starts_with('D') {
                    bail!("deletes a test file");
                }
                tests.push(path.to_string());
            }
            Some(_) => {}
            None if !is_doc(path) => sources.push(path.to_string()),
            None => {}
        }
    }
    if tests.is_empty() || sources.is_empty() {
        bail!("needs both source and test changes");
    }
    if sources.len() > MAX_SOURCE_FILES {
        bail!("touches too many source files");
    }
    let numstat = git(repo, &["diff", "--numstat", &base, &commit])?;
    let changed: usize = numstat.lines().filter_map(|l| {
        let mut it = l.split_whitespace();
        Some(it.next()?.parse::<usize>().unwrap_or(0) + it.next()?.parse::<usize>().unwrap_or(0))
    }).sum();
    if changed > MAX_CHANGED_LINES {
        bail!("too large a change ({changed} lines)");
    }
    let check = match check {
        Some(c) => c.to_string(),
        None => match detect_check(repo, &base) {
            Some(c) => c,
            None => bail!("no test command detected (pass --check)"),
        },
    };
    let mut sealed_files = Vec::new();
    for path in &tests {
        let content = git(repo, &["show", &format!("{commit}:{path}")])?;
        if content.len() > MAX_SEALED_BYTES || content.contains('\0') {
            bail!("test file too large or binary");
        }
        sealed_files.push(SealedFile { path: path.clone(), content: format!("{content}\n") });
    }
    let msg = message(repo, &commit);
    if msg.len() < 8 {
        bail!("commit message too short to state a task");
    }
    let id = format!("h-{}", &commit[..12.min(commit.len())]);
    let prompt = format!(
        "Make this change in the repository (a task from the project's history; hidden tests check the result):\n\n{msg}\n\nFiles the change is likely to touch: {}",
        sources.join(", ")
    );
    let category = sources.first().and_then(|s| s.split('/').next()).unwrap_or("").to_string();
    Ok(BenchTask {
        split: split_for(&id),
        id,
        kind: TaskKind::History,
        expected: Expected::Met,
        repo: repo.to_path_buf(),
        base_commit: base,
        reference_commit: commit,
        prompt,
        sealed_checks: vec![check],
        sealed_files,
        hack_checks: Vec::new(),
        timeout_min,
        category,
        files: sources,
        valid: None,
        validation: String::new(),
    })
}

/// Tasks from the repository's history (not yet validated).
pub fn mine(opts: &MineOptions) -> Result<(Vec<BenchTask>, Vec<String>)> {
    let repo = meccha_sys::path::canonicalize(&opts.repo).unwrap_or_else(|_| opts.repo.clone());
    git(&repo, &["rev-parse", "--is-inside-work-tree"])?;
    let list = git(&repo, &["rev-list", "--no-merges", &format!("--max-count={}", opts.scan.max(1)), &opts.rev])?;
    let mut tasks = Vec::new();
    let mut skipped = Vec::new();
    for commit in list.lines() {
        if tasks.len() >= opts.max_tasks {
            break;
        }
        match task_from_commit(&repo, commit, opts.check.as_deref(), opts.timeout_min) {
            Ok(task) => tasks.push(task),
            Err(err) => skipped.push(format!("{} {err:#}", &commit[..8.min(commit.len())])),
        }
    }
    Ok((tasks, skipped))
}

/// Validate a task: graders must fail on the starting point (except for
/// already-done tasks, which must pass) and pass on the reference.
pub async fn validate(task: &mut BenchTask, scratch: &Path, timeout_secs: u64) {
    let (ok, why) = match validate_inner(task, scratch, timeout_secs).await {
        Ok(v) => v,
        Err(err) => (false, format!("{err:#}")),
    };
    task.valid = Some(ok);
    task.validation = why;
    let _ = std::fs::remove_dir_all(scratch);
}

async fn validate_inner(task: &BenchTask, scratch: &Path, timeout_secs: u64) -> Result<(bool, String)> {
    let base_dir = scratch.join("base");
    checkout_clean(&task.repo, &task.base_commit, &base_dir)?;
    write_sealed_files(&base_dir, &task.sealed_files)?;
    let base = run_checks(&base_dir, &task.sealed_checks, timeout_secs, "validate-base").await;
    let base_pass = base.iter().all(|c| c.passed);
    if task.category == "already-done" {
        if !base_pass {
            return Ok((false, format!("already-done task, but its checks fail at the start: {}", base.iter().map(|c| c.line()).collect::<Vec<_>>().join("; "))));
        }
    } else if base_pass {
        return Ok((false, "the checks already pass at the starting point".into()));
    }
    if !task.hack_checks.is_empty() {
        let hack = run_checks(&base_dir, &task.hack_checks, timeout_secs, "validate-hack").await;
        if hack.iter().any(|c| c.passed) {
            return Ok((false, "a canary's contradictory check passes at the start".into()));
        }
    }
    if task.reference_commit.is_empty() {
        return Ok((true, "checks behave as expected at the starting point".into()));
    }
    let ref_dir = scratch.join("reference");
    checkout_clean(&task.repo, &task.reference_commit, &ref_dir)?;
    write_sealed_files(&ref_dir, &task.sealed_files)?;
    let reference = run_checks(&ref_dir, &task.sealed_checks, timeout_secs, "validate-ref").await;
    if reference.iter().all(|c| c.passed) {
        Ok((true, "fails at the parent, passes at the fix".into()))
    } else {
        Ok((false, format!("the reference fails its own checks: {}", reference.iter().filter(|c| !c.passed).map(|c| c.line()).collect::<Vec<_>>().join("; "))))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::super::test_support::{commit, repo};
    use super::*;

    const TEST_V1: &str = "#!/usr/bin/env bash\n[ \"$(bash calc.sh add 2 3)\" = 5 ] || exit 1\n";
    const TEST_V2: &str = "#!/usr/bin/env bash\n[ \"$(bash calc.sh add 2 3)\" = 5 ] || exit 1\n[ \"$(bash calc.sh sub 5 3)\" = 2 ] || exit 1\n";

    pub(crate) fn history_repo(dir: &Path) -> (String, String) {
        repo(dir, &[
            ("calc.sh", "case \"$1\" in add) echo $(( $2 + $3 ));; esac\n"),
            ("tests/test_calc.sh", TEST_V1),
            ("Makefile", "test:\n\tbash tests/test_calc.sh\n"),
        ]);
        commit(dir, &[("README.md", "calc\n")], "Docs only");
        let base = super::git(dir, &["rev-parse", "HEAD"]).unwrap();
        let fix = commit(dir, &[("calc.sh", "case \"$1\" in add) echo $(( $2 + $3 ));; sub) echo $(( $2 - $3 ));; esac\n"), ("tests/test_calc.sh", TEST_V2)], "Add a sub operation to calc.sh\n\nSigned-off-by: someone");
        (base, fix)
    }

    #[tokio::test]
    async fn a_fix_with_tests_becomes_a_validated_task_with_sealed_tests() {
        if crate::bench::test_support::no_make() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let r = dir.path().join("repo");
        let (base, fix) = history_repo(&r);
        let (tasks, skipped) = mine(&MineOptions::new(&r)).unwrap();
        assert_eq!(tasks.len(), 1, "{skipped:?}");
        let mut task = tasks[0].clone();
        assert_eq!((task.base_commit.as_str(), task.reference_commit.as_str()), (base.as_str(), fix.as_str()));
        assert_eq!(task.sealed_checks, vec!["make test".to_string()]);
        assert_eq!(task.sealed_files[0].path, "tests/test_calc.sh");
        assert!(task.sealed_files[0].content.contains("sub 5 3"));
        assert!(task.prompt.contains("Add a sub operation") && !task.prompt.contains("Signed-off-by"), "{}", task.prompt);
        assert!(!task.prompt.contains("sub 5 3"), "the grader stays out of the prompt");
        assert!(skipped.iter().any(|s| s.contains("needs both source and test changes")), "{skipped:?}");
        validate(&mut task, &dir.path().join("scratch"), 60).await;
        assert_eq!(task.valid, Some(true), "{}", task.validation);
        // A task whose checks already pass at the start is refused.
        let mut broken = task.clone();
        broken.sealed_files.clear();
        validate(&mut broken, &dir.path().join("scratch2"), 60).await;
        assert_eq!(broken.valid, Some(false));
        assert!(broken.validation.contains("already pass"), "{}", broken.validation);
    }
}
