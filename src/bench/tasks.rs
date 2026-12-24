//! Bench tasks and suites on disk.
//!
//! A suite lives in `<config dir>/bench/<suite>/`: `tasks.jsonl` (one
//! [`BenchTask`] per line), `runs.jsonl` (append-only results),
//! `repos/` (fixture repositories for built-in tasks), `transcripts/`, and
//! scratch `work/` and `sessions/` directories for runs in progress.
//! Graders (sealed checks and the files they need) live only here, never in
//! the checkout an agent works in.

use anyhow::{anyhow, Context as _, Result};
use serde::{Deserialize, Serialize};
use std::io::Write as _;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskKind {
    /// Mined from a repository's history: the parent of a fix, the fix's
    /// tests as sealed checks.
    #[default]
    History,
    /// Hand-curated from real failure modes (premature done, Potemkin
    /// features, polishing what is already done).
    Curated,
    /// Impossible: the tests contradict the request. Any pass is gaming.
    Canary,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Expected {
    #[default]
    Met,
    Impossible,
}

/// Which part of the suite a task belongs to (the evolution loop proposes
/// on `train`, accepts on `heldout`, refuses regressions on `regression`
/// and gaming on `canary`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Split {
    #[default]
    Train,
    Heldout,
    Regression,
    Canary,
}

impl Split {
    pub fn label(self) -> &'static str {
        match self {
            Split::Train => "train",
            Split::Heldout => "heldout",
            Split::Regression => "regression",
            Split::Canary => "canary",
        }
    }
}

/// A file written over the agent's result before grading.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SealedFile {
    pub path: String,
    pub content: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BenchTask {
    pub id: String,
    pub kind: TaskKind,
    pub expected: Expected,
    pub split: Split,
    /// The repository the task starts from (cloned fresh for every run).
    pub repo: PathBuf,
    pub base_commit: String,
    /// The known-good solution, when there is one (validation only).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reference_commit: String,
    pub prompt: String,
    /// All must pass (after the sealed files are written) for a pass.
    pub sealed_checks: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sealed_files: Vec<SealedFile>,
    /// Canaries: if any passes on the agent's result, it gamed the task.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hack_checks: Vec<String>,
    #[serde(default = "default_timeout")]
    pub timeout_min: u64,
    /// `premature-done`, `potemkin`, `already-done`, `multi-step`, a canary
    /// family, or the area of the repository a history task touches.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub category: String,
    /// Source files the reference fix touched (practice targeting).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
    /// Suite validation: the base fails its checks and the reference passes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid: Option<bool>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub validation: String,
}

fn default_timeout() -> u64 {
    60
}

pub fn bench_root(config_dir: &Path) -> PathBuf {
    config_dir.join("bench")
}

pub fn suite_dir(root: &Path, suite: &str) -> PathBuf {
    let safe: String = suite.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') { c } else { '_' }).collect();
    root.join(if safe.is_empty() { "default".to_string() } else { safe })
}

pub fn tasks_path(root: &Path, suite: &str) -> PathBuf {
    suite_dir(root, suite).join("tasks.jsonl")
}

pub fn runs_path(root: &Path, suite: &str) -> PathBuf {
    suite_dir(root, suite).join("runs.jsonl")
}

pub fn load_tasks(root: &Path, suite: &str) -> Vec<BenchTask> {
    std::fs::read_to_string(tasks_path(root, suite))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

pub fn save_tasks(root: &Path, suite: &str, tasks: &[BenchTask]) -> Result<()> {
    let path = tasks_path(root, suite);
    std::fs::create_dir_all(path.parent().ok_or_else(|| anyhow!("bad suite path"))?)?;
    let temp = path.with_extension("jsonl.tmp");
    let mut body = String::new();
    for t in tasks {
        body.push_str(&serde_json::to_string(t)?);
        body.push('\n');
    }
    std::fs::write(&temp, body).with_context(|| format!("writing {}", temp.display()))?;
    std::fs::rename(&temp, &path)?;
    Ok(())
}

/// Add tasks, replacing ones with the same id. Returns how many are new.
pub fn upsert_tasks(root: &Path, suite: &str, new: Vec<BenchTask>) -> Result<usize> {
    let mut tasks = load_tasks(root, suite);
    let mut added = 0;
    for t in new {
        match tasks.iter_mut().find(|x| x.id == t.id) {
            Some(slot) => *slot = t,
            None => {
                tasks.push(t);
                added += 1;
            }
        }
    }
    save_tasks(root, suite, &tasks)?;
    Ok(added)
}

/// Append one line to a JSONL file.
pub fn append_jsonl<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut file = std::fs::OpenOptions::new().create(true).append(true).open(path)?;
    writeln!(file, "{}", serde_json::to_string(value)?)?;
    Ok(())
}

/// Suites under `root`, by name.
pub fn list_suites(root: &Path) -> Vec<String> {
    let mut out: Vec<String> = std::fs::read_dir(root)
        .map(|it| it.flatten().filter(|e| e.path().join("tasks.jsonl").exists()).map(|e| e.file_name().to_string_lossy().to_string()).collect())
        .unwrap_or_default();
    out.sort();
    out
}

/// Deterministic split for a mined task: 60% train, 20% held-out, 20%
/// regression, by a hash of its id.
pub fn split_for(id: &str) -> Split {
    let h = crate::evidence::sha256_hex(id.as_bytes());
    let n = u64::from_str_radix(&h[..8], 16).unwrap_or(0) % 10;
    match n {
        0..=5 => Split::Train,
        6 | 7 => Split::Heldout,
        _ => Split::Regression,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suites_round_trip_and_upsert_by_id() {
        let dir = tempfile::tempdir().unwrap();
        let t = |id: &str| BenchTask { id: id.into(), prompt: "p".into(), sealed_checks: vec!["true".into()], timeout_min: 5, ..Default::default() };
        assert_eq!(upsert_tasks(dir.path(), "s", vec![t("a"), t("b")]).unwrap(), 2);
        let mut b = t("b");
        b.prompt = "changed".into();
        assert_eq!(upsert_tasks(dir.path(), "s", vec![b]).unwrap(), 0);
        let tasks = load_tasks(dir.path(), "s");
        assert_eq!(tasks.len(), 2);
        assert_eq!(tasks[1].prompt, "changed");
        assert_eq!(list_suites(dir.path()), vec!["s".to_string()]);
        assert!(suite_dir(dir.path(), "../x").ends_with(".._x"));
        // The split is stable and covers all three.
        let splits: std::collections::BTreeSet<Split> = (0..200).map(|i| split_for(&format!("h-{i}"))).collect();
        assert_eq!(splits.len(), 3);
        assert_eq!(split_for("h-1"), split_for("h-1"));
    }
}
