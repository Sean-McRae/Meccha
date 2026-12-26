//! Long jobs (training runs, renders, simulations) as managed objects. In the
//! daemon, `Bash(run_in_background=true)` starts the command detached from
//! Meccha's own lifetime: its own process group, output in a log file, and
//! a record of PID, process group, start time and command in
//! `<session>/jobs/<id>.json`. A small shell wrapper writes the exit code to
//! a file when the command ends, so the exit is known even after the daemon
//! restarted and is no longer the job's parent. A job's exit is a wake-up
//! condition; no tokens are spent while it runs.

use crate::tools::{AppState, BackgroundTask};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct JobRecord {
    pub id: String,
    pub command: String,
    #[serde(default)]
    pub description: String,
    pub pid: i32,
    pub pgid: i32,
    /// `/proc` start time (clock ticks since boot), to tell the job from a
    /// later process that reused its PID.
    #[serde(default)]
    pub start_time: Option<u64>,
    pub started_at: String,
    pub log: PathBuf,
    pub exit_file: PathBuf,
    pub cwd: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JobState {
    Running,
    /// The wrapper recorded the exit code.
    Exited(i32),
    /// The process is gone and left no exit code (stopped, or killed with
    /// its wrapper).
    Gone,
}

impl JobState {
    pub fn label(&self) -> String {
        match self {
            JobState::Running => "running".to_string(),
            JobState::Exited(code) => format!("exited {code}"),
            JobState::Gone => "ended (no exit code recorded)".to_string(),
        }
    }
}

pub fn jobs_dir(session_dir: &Path) -> PathBuf {
    session_dir.join("jobs")
}

pub fn record_path(session_dir: &Path, id: &str) -> PathBuf {
    jobs_dir(session_dir).join(format!("{id}.json"))
}

pub fn save(session_dir: &Path, record: &JobRecord) -> anyhow::Result<()> {
    super::write_durable(&record_path(session_dir, &record.id), &serde_json::to_vec_pretty(record)?)
}

pub fn load(session_dir: &Path, id: &str) -> Option<JobRecord> {
    super::read_durable(&record_path(session_dir, id))
}

pub fn all(session_dir: &Path) -> Vec<JobRecord> {
    let Ok(entries) = std::fs::read_dir(jobs_dir(session_dir)) else { return Vec::new() };
    let mut out: Vec<JobRecord> = entries
        .flatten()
        .filter(|e| e.path().extension().and_then(|x| x.to_str()) == Some("json"))
        .filter_map(|e| super::read_durable(&e.path()))
        .collect();
    out.sort_by(|a, b| a.started_at.cmp(&b.started_at));
    out
}

pub fn state(record: &JobRecord) -> JobState {
    if let Some(code) = std::fs::read_to_string(&record.exit_file).ok().and_then(|t| t.trim().parse().ok()) {
        return JobState::Exited(code);
    }
    if super::same_process(record.pid, record.start_time) {
        JobState::Running
    } else {
        JobState::Gone
    }
}

/// The wrapper: run the command in a login shell, then write its exit code
/// atomically. The command and the path are passed as arguments, never
/// spliced into the script.
const WRAPPER: &str = r#"bash -lc "$1"; code=$?; printf '%s' "$code" > "$2.tmp" && mv -f "$2.tmp" "$2"; exit $code"#;

/// Start `command` as a managed job: own process group, not stopped when
/// Meccha exits, exit code recorded. Returns the child (its waiter keeps the
/// in-process status current while this process lives) and the record. `run`
/// is what runs in its place when a sandbox holds it.
#[allow(clippy::too_many_arguments)]
pub fn spawn_managed(
    session_dir: &Path,
    cwd: &Path,
    session_id: &str,
    id: &str,
    command: &str,
    run: Option<&str>,
    description: &str,
    log: &Path,
) -> std::io::Result<(tokio::process::Child, JobRecord)> {
    let log_file = std::fs::File::create(log)?;
    let err_file = log_file.try_clone()?;
    let exit_file = jobs_dir(session_dir).join(format!("{id}.exit"));
    std::fs::create_dir_all(jobs_dir(session_dir))?;
    let _ = std::fs::remove_file(&exit_file);
    let child = tokio::process::Command::new("bash")
        .arg("-c")
        .arg(WRAPPER)
        .arg("meccha-job")
        .arg(run.unwrap_or(command))
        .arg(&exit_file)
        .current_dir(cwd)
        .env("MECCHA", "1")
        .env("MECCHA_SESSION_ID", session_id)
        .env("MECCHA_JOB_ID", id)
        .envs(crate::tools::stops::session_env(session_dir, session_id))
        .stdin(Stdio::null())
        .stdout(Stdio::from(log_file))
        .stderr(Stdio::from(err_file))
        .process_group(0)
        // The job outlives the daemon: a restart must not take it down.
        .kill_on_drop(false)
        .spawn()?;
    let pid = child.id().unwrap_or(0) as i32;
    let record = JobRecord {
        id: id.to_string(),
        command: command.to_string(),
        description: description.to_string(),
        pid,
        pgid: pid,
        start_time: super::process_start_time(pid),
        started_at: super::now_iso(),
        log: log.to_path_buf(),
        exit_file,
        cwd: cwd.to_path_buf(),
    };
    if let Err(err) = save(session_dir, &record) {
        log::warn!("job record not saved: {err:#}");
    }
    Ok((child, record))
}

/// Stop a managed job's process group, but only while the recorded PID is
/// still the recorded process.
pub fn stop(session_dir: &Path, id: &str) -> bool {
    let Some(record) = load(session_dir, id) else { return false };
    if !super::same_process(record.pid, record.start_time) {
        return false;
    }
    crate::tools::shell::stop_group(record.pgid);
    true
}

/// After a restart: put every managed job of the session back in the
/// agent's background table (BashOutput and TaskStop work on it again), with
/// a poller that keeps its status current. Returns the ids reattached.
pub fn restore_background(state: &AppState, session_dir: &Path) -> Vec<String> {
    let mut restored = Vec::new();
    let mut highest = 0u64;
    for record in all(session_dir) {
        if let Some(n) = record.id.strip_prefix("bg_").and_then(|n| n.parse::<u64>().ok()) {
            highest = highest.max(n);
        }
        if state.background.lock().unwrap().contains_key(&record.id) {
            continue;
        }
        let status = Arc::new(Mutex::new(self::state(&record).label()));
        let task = BackgroundTask {
            id: record.id.clone(),
            command: record.command.clone(),
            description: record.description.clone(),
            output_path: record.log.clone(),
            child: Arc::new(Mutex::new(None)),
            status: status.clone(),
            started_at: record.started_at.clone(),
            read_offset: Arc::new(AtomicU64::new(0)),
            going: Default::default(),
        };
        state.background.lock().unwrap().insert(record.id.clone(), task);
        if status.lock().unwrap().as_str() == "running" {
            let record = record.clone();
            if tokio::runtime::Handle::try_current().is_ok() {
                tokio::spawn(async move {
                    loop {
                        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                        let now = self::state(&record);
                        if now != JobState::Running {
                            let mut shown = status.lock().unwrap();
                            if shown.as_str() != "stopped" {
                                *shown = now.label();
                            }
                            break;
                        }
                    }
                });
            }
        }
        restored.push(record.id);
    }
    let next = state.next_background_id.load(Ordering::SeqCst);
    if highest + 1 > next {
        state.next_background_id.store(highest + 1, Ordering::SeqCst);
    }
    restored
}

/// The result for a background Bash call that a crash interrupted: the
/// newest job started with that command, reattached by PID and start time.
pub fn reattach_report(session_dir: &Path, input: &Value) -> Option<String> {
    let command = input.get("command").and_then(Value::as_str)?;
    let record = all(session_dir).into_iter().rev().find(|r| r.command == command)?;
    let state = state(&record);
    Some(match state {
        JobState::Running => format!(
            "Command started in the background.\nTask ID: {}\nOutput: {}\n(Reattached after a restart: still running as PID {}.) Register Wait with condition {{\"type\": \"job\", \"job\": \"{}\"}} to sleep until it ends, or check it with BashOutput.",
            record.id,
            record.log.display(),
            record.pid,
            record.id
        ),
        other => format!(
            "The background command {} {} while Meccha was restarting. Output: {}",
            record.id,
            other.label(),
            record.log.display()
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_managed_job_records_its_exit_code_and_identity() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("bg_1.log");
        let (mut child, record) =
            spawn_managed(dir.path(), dir.path(), "s", "bg_1", "echo hi; exit 7", None, "", &log).unwrap();
        assert!(record.pid > 0);
        assert_eq!(load(dir.path(), "bg_1").unwrap(), record);
        let status = child.wait().await.unwrap();
        assert_eq!(status.code(), Some(7));
        assert_eq!(state(&record), JobState::Exited(7));
        assert!(std::fs::read_to_string(&log).unwrap().contains("hi"));
        // The PID is no longer that process: stopping does nothing.
        assert!(!stop(dir.path(), "bg_1"));
    }

    #[tokio::test]
    async fn jobs_are_reattached_into_the_background_table() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("bg_4.log");
        let (mut child, _) = spawn_managed(dir.path(), dir.path(), "s", "bg_4", "sleep 30", None, "", &log).unwrap();
        let state = AppState::default();
        assert_eq!(restore_background(&state, dir.path()), vec!["bg_4".to_string()]);
        assert_eq!(state.background.lock().unwrap()["bg_4"].status.lock().unwrap().as_str(), "running");
        assert_eq!(state.next_background_id.load(Ordering::SeqCst), 5);
        let report = reattach_report(dir.path(), &serde_json::json!({"command": "sleep 30"})).unwrap();
        assert!(report.contains("still running"), "{report}");
        // Only the process this test started is stopped.
        assert!(stop(dir.path(), "bg_4"));
        let _ = child.wait().await;
    }
}
