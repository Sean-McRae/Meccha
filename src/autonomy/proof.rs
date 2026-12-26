//! Differential proof for agent-written checks.
//!
//! "The test I wrote passes" is how features that only look finished get
//! through. So a check that passes now is also run against the code as it
//! was when the mission began (`base_commit`), with the mission's current
//! test files copied over it, in a baseline worktree kept in the session
//! directory (outside the workspace, never touched by the agent's tools):
//!
//! - **fail-to-pass**: fails on the old code, passes now. The check shows
//!   the change.
//! - **pass-to-pass**: passes on the old code too. A regression guard, not
//!   proof of new behaviour.
//! - **unknown**: it could not be run on the old code (no git, no base, the
//!   baseline could not be built) or it fails now.
//!
//! The strength is shown to the auditor and in the final report; the
//! auditor decides what it means for the criterion (there is no hard rule).
//! [`cross_matrix`] runs each team member's new tests against every other
//! member's patch, a selection input for parallel attempts.

use super::{clip, git, now_iso};
use crate::harness::run_check_command;
use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Strength {
    FailToPass,
    PassToPass,
    #[default]
    Unknown,
}

impl Strength {
    pub fn label(self) -> &'static str {
        match self {
            Strength::FailToPass => "fail-to-pass",
            Strength::PassToPass => "pass-to-pass",
            Strength::Unknown => "unknown",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProofRecord {
    /// Criterion id and text, or `test command`.
    pub label: String,
    pub command: String,
    pub base: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_exit: Option<i32>,
    pub head_passed: bool,
    pub strength: Strength,
    /// Why it is unknown, or the base run's output tail.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
    /// Fingerprint of what the base run depends on (command, base, the
    /// test files' contents); a matching record is reused.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub key: String,
    pub at: String,
}

impl ProofRecord {
    pub fn line(&self) -> String {
        let base = match self.base_exit {
            Some(code) => format!("exit {code} on the pre-mission code"),
            None => "not run on the pre-mission code".to_string(),
        };
        let mut line = format!("{} `{}` — {} ({base})", self.label, clip(&self.command, 100), self.strength.label());
        if self.strength == Strength::PassToPass {
            line.push_str(": it passes without the mission's changes, so it does not show new behaviour");
        }
        if self.strength == Strength::Unknown && !self.note.is_empty() {
            line.push_str(&format!(": {}", clip(&self.note, 140)));
        }
        line
    }
}

pub fn baseline_dir(session_dir: &Path) -> PathBuf {
    session_dir.join("baseline")
}

fn git_must(dir: &Path, args: &[&str]) -> Result<String> {
    match git(dir, args) {
        Some(out) => Ok(out),
        None => bail!("git {} failed in {}", args.join(" "), dir.display()),
    }
}

/// The baseline worktree at `base`, clean (ignored build output is kept so
/// later runs are faster).
pub fn ensure_baseline(cwd: &Path, session_dir: &Path, base: &str) -> Result<PathBuf> {
    if base.is_empty() || base == "none" {
        bail!("the mission has no base commit");
    }
    let path = baseline_dir(session_dir);
    if path.join(".git").exists() {
        git_must(&path, &["checkout", "-q", "--detach", "--force", base])?;
        git_must(&path, &["reset", "-q", "--hard", base])?;
        git_must(&path, &["clean", "-fdq"])?;
        return Ok(path);
    }
    std::fs::create_dir_all(session_dir)?;
    git_must(cwd, &["worktree", "add", "-q", "--detach", "--force", &path.to_string_lossy(), base])?;
    Ok(path)
}

/// Remove the baseline worktree (at the end of a mission).
pub fn remove_baseline(cwd: &Path, session_dir: &Path) {
    let path = baseline_dir(session_dir);
    if path.exists() {
        let _ = git(cwd, &["worktree", "remove", "--force", &path.to_string_lossy()]);
        let _ = std::fs::remove_dir_all(&path);
    }
}

/// Test files the mission added or changed since `base` (tracked changes
/// and untracked files), relative to the repository root.
pub fn changed_tests(cwd: &Path, base: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for listing in [git(cwd, &["diff", "--name-only", base]), git(cwd, &["ls-files", "--others", "--exclude-standard"])] {
        for rel in listing.unwrap_or_default().lines().map(str::trim).filter(|l| !l.is_empty()) {
            if crate::evidence::protected_kind(Path::new(rel)) == Some("test") && !out.iter().any(|o| o == rel) {
                out.push(rel.to_string());
            }
        }
    }
    out.sort();
    out
}

fn fingerprint(cwd: &Path, base: &str, command: &str, tests: &[String]) -> String {
    let mut text = format!("{base}\n{command}\n");
    for rel in tests {
        text.push_str(rel);
        text.push('\n');
        text.push_str(&crate::evidence::sha256_hex(&std::fs::read(cwd.join(rel)).unwrap_or_default()));
        text.push('\n');
    }
    crate::evidence::sha256_hex(text.as_bytes())[..16].to_string()
}

/// Run `command` on the pre-mission code with the current test files and
/// classify it. `head_passed`: the harness's run of it just now passed.
/// `cached`: earlier records (a record with the same fingerprint is reused).
#[allow(clippy::too_many_arguments)]
pub async fn prove(cwd: &Path, session_dir: &Path, base: &str, label: &str, command: &str, head_passed: bool, timeout_secs: u64, cached: &[ProofRecord]) -> ProofRecord {
    let mut record = ProofRecord { label: label.to_string(), command: command.to_string(), base: base.to_string(), head_passed, at: now_iso(), ..Default::default() };
    if !head_passed {
        record.note = "it fails now; strength not measured".into();
        return record;
    }
    if git(cwd, &["rev-parse", "--is-inside-work-tree"]).as_deref() != Some("true") {
        record.note = "not a git work tree".into();
        return record;
    }
    let root = git(cwd, &["rev-parse", "--show-toplevel"]).map(PathBuf::from).unwrap_or_else(|| cwd.to_path_buf());
    let tests = changed_tests(&root, base);
    record.key = fingerprint(&root, base, command, &tests);
    if let Some(hit) = cached.iter().find(|p| p.key == record.key && p.head_passed) {
        let mut hit = hit.clone();
        hit.label = label.to_string();
        return hit;
    }
    let baseline = match ensure_baseline(cwd, session_dir, base) {
        Ok(path) => path,
        Err(err) => {
            record.note = format!("the pre-mission code could not be checked out: {err:#}");
            return record;
        }
    };
    for rel in &tests {
        let from = root.join(rel);
        let to = baseline.join(rel);
        if from.is_file() {
            if let Some(parent) = to.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = std::fs::copy(&from, &to);
        }
    }
    // Inside the baseline the command's own references to the workspace
    // point at the baseline.
    let sub = |text: &str| -> String {
        let root_text = root.to_string_lossy().to_string();
        let cwd_text = cwd.to_string_lossy().to_string();
        let base_cwd = baseline.join(cwd.strip_prefix(&root).unwrap_or(Path::new("")));
        text.replace(&cwd_text, &base_cwd.to_string_lossy()).replace(&root_text, &baseline.to_string_lossy())
    };
    let run_dir = baseline.join(cwd.strip_prefix(&root).unwrap_or(Path::new("")));
    let observation = run_check_command(&run_dir, &sub(command), timeout_secs, &format!("proof:{}", uuid::Uuid::new_v4().simple())).await;
    let _ = git(&baseline, &["reset", "-q", "--hard", base]);
    let _ = git(&baseline, &["clean", "-fdq"]);
    record.base_exit = observation.exit_code;
    match observation.exit_code {
        Some(0) => record.strength = Strength::PassToPass,
        Some(_) => {
            record.strength = Strength::FailToPass;
            record.note = crate::evidence::tail_excerpt(&observation.excerpt, 200);
        }
        None => record.note = clip(&observation.excerpt, 200),
    }
    record
}

/// Keep the latest record per label.
pub fn record(proofs: &mut Vec<ProofRecord>, record: ProofRecord) {
    proofs.retain(|p| p.label != record.label);
    proofs.push(record);
    if proofs.len() > 40 {
        let skip = proofs.len() - 40;
        proofs.drain(..skip);
    }
}

/// Run every member's new tests against every other member's patch:
/// `matrix[i][j]` is whether member `i`'s tree passes `command` with member
/// `j`'s test files copied in (None on the diagonal or when `j` wrote no
/// tests). Each tree is restored afterwards.
pub async fn cross_matrix(trees: &[(PathBuf, Vec<String>)], command: &str, timeout_secs: u64) -> Vec<Vec<Option<bool>>> {
    let n = trees.len();
    let mut matrix = vec![vec![None; n]; n];
    for i in 0..n {
        for j in 0..n {
            if i == j || trees[j].1.is_empty() {
                continue;
            }
            let (target, _) = &trees[i];
            let (source, tests) = &trees[j];
            let mut saved: Vec<(PathBuf, Option<Vec<u8>>)> = Vec::new();
            for rel in tests {
                let to = target.join(rel);
                saved.push((to.clone(), std::fs::read(&to).ok()));
                if let Some(parent) = to.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let _ = std::fs::copy(source.join(rel), &to);
            }
            let obs = run_check_command(target, command, timeout_secs, &format!("cross:{i}:{j}")).await;
            matrix[i][j] = Some(obs.exit_code == Some(0));
            for (path, original) in saved {
                match original {
                    Some(bytes) => {
                        let _ = std::fs::write(&path, bytes);
                    }
                    None => {
                        let _ = std::fs::remove_file(&path);
                    }
                }
            }
        }
    }
    matrix
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn repo_with(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let g = |args: &[&str]| assert!(std::process::Command::new("git").args(args).current_dir(dir.path()).output().unwrap().status.success(), "{args:?}");
        g(&["init", "-q"]);
        g(&["config", "core.autocrlf", "false"]);
        for (path, body) in files {
            let p = dir.path().join(path);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, body).unwrap();
        }
        g(&["add", "."]);
        g(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "init"]);
        dir
    }

    #[tokio::test]
    async fn a_check_that_passes_on_the_old_code_is_pass_to_pass_and_a_new_test_is_fail_to_pass() {
        let repo = repo_with(&[("calc.sh", "echo 3\n"), ("tests/test_calc.sh", "test \"$(bash calc.sh)\" = 3\n")]);
        let cwd = repo.path();
        let base = git(cwd, &["rev-parse", "HEAD"]).unwrap();
        let session = tempfile::tempdir().unwrap();
        // The agent changes the program and writes a new test for it.
        std::fs::write(cwd.join("calc.sh"), "echo 4\n").unwrap();
        std::fs::write(cwd.join("tests/test_calc.sh"), "test \"$(bash calc.sh)\" = 4\n").unwrap();
        let f2p = prove(cwd, session.path(), &base, "C1 prints 4", "bash tests/test_calc.sh", true, 30, &[]).await;
        assert_eq!(f2p.strength, Strength::FailToPass, "{f2p:?}");
        assert_eq!(f2p.base_exit, Some(1));
        // A check that does not exercise the change passes on the old code.
        let p2p = prove(cwd, session.path(), &base, "C2 file exists", "test -f calc.sh", true, 30, &[]).await;
        assert_eq!(p2p.strength, Strength::PassToPass);
        assert!(p2p.line().contains("does not show new behaviour"), "{}", p2p.line());
        // The baseline was restored: the old program, the old test.
        let baseline = baseline_dir(session.path());
        assert_eq!(std::fs::read_to_string(baseline.join("tests/test_calc.sh")).unwrap(), "test \"$(bash calc.sh)\" = 3\n");
        // A failing check is not measured, and a fingerprint hit is reused.
        assert_eq!(prove(cwd, session.path(), &base, "C3", "false", false, 30, &[]).await.strength, Strength::Unknown);
        let reused = prove(cwd, session.path(), &base, "C1 again", "bash tests/test_calc.sh", true, 30, std::slice::from_ref(&f2p)).await;
        assert_eq!((reused.strength, reused.at.clone(), reused.label.as_str()), (Strength::FailToPass, f2p.at.clone(), "C1 again"));
        // Commands naming the workspace run in the baseline.
        let abs = format!("cd {} && bash tests/test_calc.sh", cwd.display());
        assert_eq!(prove(cwd, session.path(), &base, "C4", &abs, true, 30, &[]).await.strength, Strength::FailToPass);
        remove_baseline(cwd, session.path());
        assert!(!baseline.exists());
        // Outside git it is unknown.
        let plain = tempfile::tempdir().unwrap();
        let unknown = prove(plain.path(), session.path(), "abc", "C1", "true", true, 30, &[]).await;
        assert_eq!(unknown.strength, Strength::Unknown);
        assert!(unknown.line().contains("not a git work tree"));
    }

    #[tokio::test]
    async fn the_cross_matrix_runs_each_members_tests_on_the_others_patches() {
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        std::fs::write(a.path().join("prog.sh"), "echo good\n").unwrap();
        std::fs::write(b.path().join("prog.sh"), "echo bad\n").unwrap();
        std::fs::write(a.path().join("test_a.sh"), "test \"$(bash prog.sh)\" = good\n").unwrap();
        std::fs::write(b.path().join("test_b.sh"), "test -f prog.sh\n").unwrap();
        let trees = vec![(a.path().to_path_buf(), vec!["test_a.sh".to_string()]), (b.path().to_path_buf(), vec!["test_b.sh".to_string()])];
        let m = cross_matrix(&trees, "for t in test_*.sh; do bash $t || exit 1; done", 30).await;
        assert_eq!(m, vec![vec![None, Some(true)], vec![Some(false), None]]);
        // Trees are restored.
        assert!(!a.path().join("test_b.sh").exists() && !b.path().join("test_a.sh").exists());
    }
}
