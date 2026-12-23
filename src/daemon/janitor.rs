//! Nightly housekeeping. It only ever touches what Meccha itself created and
//! recorded: worktrees in `worktrees.jsonl`, processes in job records (by PID
//! and start time, so a reused PID is never signalled), and its own logs.
//! It also warns when the disk holding the state is getting full.

use super::mission::{MissionRecord, Status};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct WorktreeEntry {
    pub repo: PathBuf,
    pub path: PathBuf,
    pub created_at: String,
    #[serde(default)]
    pub mission_id: Option<String>,
}

pub fn worktrees_path(state_dir: &Path) -> PathBuf {
    state_dir.join("worktrees.jsonl")
}

/// Record a worktree Meccha created (API for the missions layer: call it
/// right after `git worktree add`). Only recorded worktrees are ever pruned.
pub fn register_worktree(state_dir: &Path, repo: &Path, path: &Path, mission_id: Option<&str>) {
    let entry = WorktreeEntry {
        repo: repo.to_path_buf(),
        path: path.to_path_buf(),
        created_at: super::now_iso(),
        mission_id: mission_id.map(str::to_string),
    };
    let _ = super::append_jsonl_synced(&worktrees_path(state_dir), &entry);
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Report {
    pub worktrees: Vec<String>,
    pub reaped: Vec<String>,
    pub rotated: Vec<String>,
    pub disk_warning: Option<String>,
}

impl Report {
    pub fn is_empty(&self) -> bool {
        self.worktrees.is_empty() && self.reaped.is_empty() && self.rotated.is_empty() && self.disk_warning.is_none()
    }
}

/// Finished missions' worktrees are removed after this long.
const WORKTREE_KEEP_DAYS: i64 = 7;
const LOG_ROTATE_BYTES: u64 = 10 * 1024 * 1024;
const LOG_KEEP: usize = 3;

fn git(repo: &Path, args: &[&str]) -> Option<(bool, String)> {
    let out = std::process::Command::new("git").arg("-C").arg(repo).args(args).output().ok()?;
    Some((out.status.success(), String::from_utf8_lossy(&out.stdout).into_owned()))
}

pub fn run(state_dir: &Path, missions: &[MissionRecord], disk_warn_mib: u64) -> Report {
    let mut report = Report::default();
    prune_worktrees(state_dir, missions, &mut report);
    reap_jobs(missions, &mut report);
    rotate_log(&super::log_path(state_dir), &mut report);
    report.disk_warning = disk_warning(state_dir, disk_warn_mib);
    report
}

fn prune_worktrees(state_dir: &Path, missions: &[MissionRecord], report: &mut Report) {
    let entries: Vec<WorktreeEntry> = super::read_jsonl(&worktrees_path(state_dir));
    let mut kept: Vec<WorktreeEntry> = Vec::new();
    let finished = |id: &Option<String>| {
        id.as_ref()
            .and_then(|id| missions.iter().find(|m| &m.id == id))
            .map(|m| m.status.is_finished())
            .unwrap_or(false)
    };
    let old = |at: &str| {
        chrono::DateTime::parse_from_rfc3339(at)
            .map(|t| (chrono::Utc::now() - t.with_timezone(&chrono::Utc)).num_days() >= WORKTREE_KEEP_DAYS)
            .unwrap_or(false)
    };
    let ours: Vec<PathBuf> = entries.iter().map(|e| e.path.clone()).collect();
    for entry in entries {
        if !entry.path.exists() {
            // Its directory is gone: drop git's stale record of it, but only
            // when every stale record in that repository is one of ours
            // (`git worktree prune` cannot be aimed at one).
            let stale_all_ours = git(&entry.repo, &["worktree", "list", "--porcelain"])
                .map(|(_, text)| prunable_paths(&text).iter().all(|p| ours.iter().any(|o| o == p)))
                .unwrap_or(false);
            if stale_all_ours && git(&entry.repo, &["worktree", "prune"]).map(|(ok, _)| ok).unwrap_or(false) {
                report.worktrees.push(format!("pruned the record of {}", entry.path.display()));
                continue;
            }
            kept.push(entry);
            continue;
        }
        let clean = git(&entry.path, &["status", "--porcelain"]).map(|(ok, text)| ok && text.trim().is_empty()).unwrap_or(false);
        if finished(&entry.mission_id) && old(&entry.created_at) && clean {
            let path = entry.path.to_string_lossy().to_string();
            if git(&entry.repo, &["worktree", "remove", &path]).map(|(ok, _)| ok).unwrap_or(false) {
                report.worktrees.push(format!("removed {}", entry.path.display()));
                continue;
            }
        }
        kept.push(entry);
    }
    let mut text = String::new();
    for entry in &kept {
        if let Ok(line) = serde_json::to_string(entry) {
            text.push_str(&line);
            text.push('\n');
        }
    }
    if worktrees_path(state_dir).exists() {
        let _ = super::write_durable(&worktrees_path(state_dir), text.as_bytes());
    }
}

/// Worktree paths `git worktree list --porcelain` marks prunable.
pub fn prunable_paths(text: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut current: Option<PathBuf> = None;
    for line in text.lines() {
        if let Some(path) = line.strip_prefix("worktree ") {
            current = Some(PathBuf::from(path));
        } else if line.starts_with("prunable") {
            if let Some(path) = &current {
                out.push(path.clone());
            }
        }
    }
    out
}

/// Stop jobs that finished or stopped missions left running, by recorded
/// PID and start time only.
fn reap_jobs(missions: &[MissionRecord], report: &mut Report) {
    for mission in missions.iter().filter(|m| matches!(m.status, Status::Done | Status::Stopped)) {
        let Some(dir) = &mission.session_dir else { continue };
        for job in super::jobs::all(dir) {
            if super::same_process(job.pid, job.start_time) {
                crate::tools::shell::stop_group(job.pgid);
                report.reaped.push(format!("{} (pid {}) of mission {}", job.id, job.pid, mission.short_id()));
            }
        }
    }
}

fn rotate_log(path: &Path, report: &mut Report) {
    let Ok(meta) = std::fs::metadata(path) else { return };
    if meta.len() < LOG_ROTATE_BYTES {
        return;
    }
    let name = path.display().to_string();
    for n in (1..LOG_KEEP).rev() {
        let _ = std::fs::rename(format!("{name}.{n}"), format!("{name}.{}", n + 1));
    }
    // Copy then truncate: the daemon keeps writing to the open file.
    if std::fs::copy(path, format!("{name}.1")).is_ok() {
        if let Ok(file) = std::fs::OpenOptions::new().write(true).open(path) {
            let _ = file.set_len(0);
        }
        report.rotated.push(path.display().to_string());
    }
}

/// Free space on the filesystem holding `dir`, in MiB.
pub fn free_mib(dir: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt as _;
    let c = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
    // SAFETY: statvfs fills the zeroed struct for a valid C path.
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut stat) } != 0 {
        return None;
    }
    Some((stat.f_bavail as u64).saturating_mul(stat.f_frsize as u64) / (1024 * 1024))
}

fn disk_warning(state_dir: &Path, warn_mib: u64) -> Option<String> {
    let dir = if state_dir.exists() { state_dir.to_path_buf() } else { state_dir.parent()?.to_path_buf() };
    let free = free_mib(&dir)?;
    (free < warn_mib).then(|| format!("Low disk space: {free} MiB free where Meccha keeps its state ({})", dir.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon::mission::MissionSpec;

    #[test]
    fn it_only_reaps_jobs_it_recorded_and_only_while_the_pid_is_still_theirs() {
        let dir = tempfile::tempdir().unwrap();
        let session = dir.path().join("session");
        // A process the janitor did not start, and no record of: untouched.
        let mut stranger = std::process::Command::new("sleep").arg("30").spawn().unwrap();
        // A record whose PID is the stranger's but with another start time:
        // a reused PID. Untouched.
        let fake = crate::daemon::jobs::JobRecord {
            id: "bg_1".into(),
            command: "x".into(),
            description: String::new(),
            pid: stranger.id() as i32,
            pgid: stranger.id() as i32,
            start_time: Some(1),
            started_at: crate::daemon::now_iso(),
            log: session.join("x.log"),
            exit_file: session.join("x.exit"),
            cwd: dir.path().into(),
        };
        crate::daemon::jobs::save(&session, &fake).unwrap();
        let mut mission = MissionRecord::new(&MissionSpec { goal: "g".into(), cwd: dir.path().into(), ledger: false, ..Default::default() });
        mission.status = Status::Done;
        mission.session_dir = Some(session.clone());
        let report = run(dir.path(), &[mission], 0);
        assert!(report.reaped.is_empty(), "{report:?}");
        assert!(crate::daemon::pid_alive(stranger.id() as i32));
        stranger.kill().unwrap();
        stranger.wait().unwrap();
    }

    #[test]
    fn unrecorded_worktrees_are_never_touched() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let ok = |args: &[&str], at: &Path| std::process::Command::new("git").arg("-C").arg(at).args(args).output().unwrap().status.success();
        if !ok(&["init", "-q"], &repo) {
            return; // no git here
        }
        ok(&["-c", "user.email=t@t", "-c", "user.name=t", "commit", "-q", "--allow-empty", "-m", "x"], &repo);
        let theirs = dir.path().join("theirs");
        assert!(ok(&["worktree", "add", "-q", theirs.to_str().unwrap()], &repo));
        std::fs::remove_dir_all(&theirs).unwrap();
        // Ours is also gone, but theirs is stale too: no prune.
        let ours = dir.path().join("ours");
        register_worktree(dir.path(), &repo, &ours, None);
        let report = run(dir.path(), &[], 0);
        assert!(report.worktrees.is_empty(), "{report:?}");
        let (_, list) = git(&repo, &["worktree", "list", "--porcelain"]).unwrap();
        assert!(list.contains("theirs"), "{list}");
    }

    #[test]
    fn porcelain_prunable_entries_are_read() {
        let text = "worktree /a\nHEAD x\n\nworktree /b\nHEAD y\nprunable gitdir file points to non-existent location\n";
        assert_eq!(prunable_paths(text), vec![PathBuf::from("/b")]);
    }
}
