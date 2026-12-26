//! Idle-time practice: when the daemon has nothing to run (and the user
//! turned `"autonomy": {"practice": true}` on), it runs a few tasks mined
//! from the project's own history, preferring ones that failed before.
//! When a task that failed earlier passes, what the passing run did is
//! proposed to the project's memory inbox (the memory layer decides what
//! becomes a lesson). Practice never changes the harness or the project:
//! every run is in a scratch checkout.

use super::mine::{mine, validate, MineOptions};
use super::run::{load_runs, run_task, Factory, RunOptions, RunRecord};
use super::tasks::{load_tasks, suite_dir, upsert_tasks, BenchTask};
use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

static RUNNING: AtomicBool = AtomicBool::new(false);

/// The daemon looks at most every ten minutes (building a runtime to read
/// the project's settings is not free).
pub fn check_due() -> bool {
    static LAST: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
    let mut last = LAST.lock().unwrap();
    if last.is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(600)) || RUNNING.load(Ordering::SeqCst) {
        return false;
    }
    *last = Some(std::time::Instant::now());
    true
}

/// The practice suite for a project directory.
pub fn suite_name(cwd: &Path) -> String {
    let name = cwd.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let hash = &crate::evidence::sha256_hex(cwd.to_string_lossy().as_bytes())[..6];
    format!("practice-{}-{hash}", crate::autonomy::profile::model_slug(&name))
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct State {
    #[serde(default)]
    last_cycle: String,
    #[serde(default)]
    mined_at: String,
    /// Runs already proposed as lessons.
    #[serde(default)]
    proposed: Vec<String>,
}

fn state_path(root: &Path, suite: &str) -> PathBuf {
    suite_dir(root, suite).join("practice.json")
}

fn load_state(root: &Path, suite: &str) -> State {
    std::fs::read_to_string(state_path(root, suite)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn save_state(root: &Path, suite: &str, state: &State) {
    let path = state_path(root, suite);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(path, serde_json::to_string_pretty(state).unwrap_or_default());
}

/// Whether a cycle is due for this project (interval since the last one).
pub fn due(root: &Path, cwd: &Path, interval_secs: u64) -> bool {
    if RUNNING.load(Ordering::SeqCst) {
        return false;
    }
    let state = load_state(root, &suite_name(cwd));
    match crate::autonomy::parse_time(&state.last_cycle) {
        Some(t) => (chrono::Utc::now() - t).num_seconds() >= interval_secs as i64,
        None => true,
    }
}

/// Which tasks to practise: ones whose last run failed first, then ones
/// never run, then the least recently run.
pub fn pick(tasks: &[BenchTask], runs: &[RunRecord], n: usize) -> Vec<BenchTask> {
    let last = |id: &str| runs.iter().rev().find(|r| r.task == id);
    let mut ranked: Vec<(u8, String, &BenchTask)> = tasks
        .iter()
        .filter(|t| t.valid == Some(true))
        .map(|t| match last(&t.id) {
            Some(r) if !r.passed => (0, r.at.clone(), t),
            None => (1, String::new(), t),
            Some(r) => (2, r.at.clone(), t),
        })
        .collect();
    ranked.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
    ranked.into_iter().take(n).map(|(_, _, t)| t.clone()).collect()
}

fn last_message(transcript: &str) -> String {
    let text = std::fs::read_to_string(transcript).unwrap_or_default();
    for line in text.lines().rev() {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else { continue };
        if v.get("role").and_then(|r| r.as_str()) != Some("assistant") {
            continue;
        }
        let parts: Vec<String> = v
            .get("content")
            .and_then(|c| c.as_array())
            .map(|a| a.iter().filter_map(|b| b.get("text").and_then(|t| t.as_str()).map(str::to_string)).collect())
            .unwrap_or_default();
        let joined = parts.join("\n");
        if !joined.trim().is_empty() {
            return crate::autonomy::clip(joined.trim(), 600);
        }
    }
    String::new()
}

/// Lessons to propose: runs that passed a task whose earlier runs failed,
/// not proposed before.
pub fn lessons(tasks: &[BenchTask], runs: &[RunRecord], proposed: &[String]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for (i, r) in runs.iter().enumerate() {
        if !r.passed || proposed.contains(&r.run) {
            continue;
        }
        let failed: Vec<&RunRecord> = runs[..i].iter().filter(|x| x.task == r.task && !x.passed).collect();
        if failed.is_empty() {
            continue;
        }
        let what = tasks.iter().find(|t| t.id == r.task).map(|t| t.prompt.lines().nth(2).unwrap_or(&t.prompt).trim().to_string()).unwrap_or_default();
        let failure = failed.last().map(|f| if f.error.is_empty() { f.grader.join("; ") } else { f.error.clone() }).unwrap_or_default();
        let passing = last_message(&r.transcript);
        let text = format!(
            "Practice on this project (measured by Meccha's bench): task {} (\"{}\") failed {} earlier run{} (last: {}) and passed on run {}. The passing run's closing message: {}",
            r.task,
            crate::autonomy::clip(&what, 160),
            failed.len(),
            if failed.len() == 1 { "" } else { "s" },
            crate::autonomy::clip(&failure, 240),
            r.run,
            if passing.is_empty() { "(none)".to_string() } else { passing }
        );
        out.push((r.run.clone(), text));
    }
    out
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct PracticeReport {
    pub suite: String,
    pub mined: usize,
    pub valid: usize,
    pub ran: Vec<RunRecord>,
    pub proposed: usize,
}

/// One practice cycle for the project at `cwd`.
pub async fn cycle(cwd: &Path, config_dir: &Path, factory: &Factory, tasks_per_cycle: usize) -> Result<PracticeReport> {
    if RUNNING.swap(true, Ordering::SeqCst) {
        return Err(anyhow!("a practice cycle is already running"));
    }
    let result = cycle_inner(cwd, config_dir, factory, tasks_per_cycle).await;
    RUNNING.store(false, Ordering::SeqCst);
    result
}

async fn cycle_inner(cwd: &Path, config_dir: &Path, factory: &Factory, tasks_per_cycle: usize) -> Result<PracticeReport> {
    let suite = suite_name(cwd);
    let mut opts = RunOptions::new(config_dir, &suite);
    opts.batch = format!("practice-{}", super::short_id());
    opts.variant = "practice".into();
    let root = opts.root.clone();
    let mut state = load_state(&root, &suite);
    state.last_cycle = crate::autonomy::now_iso();
    save_state(&root, &suite, &state);
    let mut report = PracticeReport { suite: suite.clone(), ..Default::default() };
    // Mine (again) when there is nothing valid yet or the mining is a week old.
    let stale = crate::autonomy::parse_time(&state.mined_at).is_none_or(|t| (chrono::Utc::now() - t).num_days() >= 7);
    let known: BTreeSet<String> = load_tasks(&root, &suite).into_iter().map(|t| t.id).collect();
    if stale || known.is_empty() {
        let mut m = MineOptions::new(cwd);
        m.scan = 300;
        m.max_tasks = 30;
        let (mined, _) = mine(&m)?;
        let mut fresh = Vec::new();
        for mut t in mined.into_iter().filter(|t| !known.contains(&t.id)) {
            let scratch = opts.work_root.join("validate").join(&t.id);
            validate(&mut t, &scratch, crate::harness::check_timeout_secs()).await;
            fresh.push(t);
        }
        report.mined = fresh.len();
        upsert_tasks(&root, &suite, fresh)?;
        state.mined_at = crate::autonomy::now_iso();
        save_state(&root, &suite, &state);
    }
    let tasks = load_tasks(&root, &suite);
    report.valid = tasks.iter().filter(|t| t.valid == Some(true)).count();
    let runs = load_runs(&root, &suite);
    for task in pick(&tasks, &runs, tasks_per_cycle) {
        report.ran.push(run_task(&task, &opts, factory, 1).await);
    }
    let runs = load_runs(&root, &suite);
    let memory_root = crate::memory::project_root(cwd);
    for (run, text) in lessons(&tasks, &runs, &state.proposed) {
        let proposal = crate::memory::registers::Proposal {
            by: "practice".into(),
            ts: chrono::Utc::now().to_rfc3339(),
            action: "practice".into(),
            input: serde_json::json!({"text": text, "run": run, "suite": suite}),
            trust: crate::evidence::Trust::Untrusted,
        };
        if crate::memory::registers::propose(&memory_root, &proposal).is_ok() {
            state.proposed.push(run);
            report.proposed += 1;
        }
    }
    save_state(&root, &suite, &state);
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bench::run::test_factory;
    use crate::mock_server::{MockServer, Reply};
    use serde_json::json;

    fn rec(task: &str, run: &str, passed: bool, at: &str) -> RunRecord {
        RunRecord { task: task.into(), run: run.into(), passed, at: at.into(), ..Default::default() }
    }

    #[test]
    fn practice_prefers_failed_then_new_tasks_and_proposes_a_fail_to_pass() {
        let t = |id: &str| BenchTask { id: id.into(), prompt: format!("Make this change:\n\nfix {id}"), valid: Some(true), ..Default::default() };
        let tasks = vec![t("a"), t("b"), t("c")];
        let runs = vec![rec("a", "r1", true, "2026-12-01T00:00:00Z"), rec("b", "r2", false, "2026-12-02T00:00:00Z")];
        let picked: Vec<String> = pick(&tasks, &runs, 3).into_iter().map(|t| t.id).collect();
        assert_eq!(picked, vec!["b", "c", "a"]);
        let mut runs = runs;
        runs.push(rec("b", "r3", true, "2026-12-03T00:00:00Z"));
        let l = lessons(&tasks, &runs, &[]);
        assert_eq!(l.len(), 1);
        assert_eq!(l[0].0, "r3");
        assert!(l[0].1.contains("task b (\"fix b\") failed 1 earlier run"), "{}", l[0].1);
        assert!(lessons(&tasks, &runs, &["r3".into()]).is_empty());
    }

    #[tokio::test]
    async fn a_cycle_mines_the_project_runs_a_task_and_records_it() {
        if crate::bench::test_support::no_make() {
            return;
        }
        crate::daemon::notify::silence_for_tests();
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project");
        super::super::mine::tests::history_repo(&project);
        let config = dir.path().join("config");
        let server = MockServer::start(vec![Reply::Text("I could not finish.".into())]).await;
        let report = cycle(&project, &config, &test_factory(&server.url), 1).await.unwrap();
        assert_eq!((report.mined, report.valid, report.ran.len()), (1, 1, 1), "{report:?}");
        assert!(!report.ran[0].passed);
        assert!(!due(&super::super::tasks::bench_root(&config), &project, 3600), "just ran");
        // The project itself was not touched.
        assert!(std::fs::read_to_string(project.join("calc.sh")).unwrap().contains("sub)"));
        let _ = json!({});
    }
}
