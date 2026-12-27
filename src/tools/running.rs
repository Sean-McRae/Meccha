//! Commands that run, known outside this process. Meccha stops what it
//! started however it ends; when it is killed outright it cannot, so a
//! small watcher beside it does: it reads the process groups from a pipe,
//! and when the pipe closes it stops those still alive. A record on disk
//! for each running command lets a resumed session say what became of it.

use meccha_sys::proc::SpawnGroup as _;
use serde::{Deserialize, Serialize};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, Stdio};
use std::sync::Mutex;

/// Gathers every process of the groups and what they started (a program may
/// have moved to a group of its own), asks them to end, then ends them.
const WATCH: &str = r#"
live=" "
while read -r op group; do
  case $op in
    +) live="$live$group ";;
    -) live="${live/ $group / }";;
  esac
done
[ "$live" = " " ] && exit
all=$(ps -A -o pid=,ppid=,pgid= 2>/dev/null | awk -v groups="$live" '
  BEGIN { n = split(groups, g, " "); for (i = 1; i <= n; i++) ours[g[i]] = 1 }
  { pid[NR] = $1; parent[NR] = $2; if ($3 in ours) tree[$1] = 1 }
  END {
    do { more = 0; for (i = 1; i <= NR; i++) if (!(pid[i] in tree) && (parent[i] in tree)) { tree[pid[i]] = 1; more = 1 } } while (more)
    for (p in tree) print p
  }')
[ -n "$all" ] || for group in $live; do all="$all -$group"; done
kill -TERM -- $all 2>/dev/null
sleep 1.5
kill -KILL -- $all 2>/dev/null
"#;

static WATCHER: Mutex<Option<ChildStdin>> = Mutex::new(None);

fn start_watcher() -> Option<ChildStdin> {
    // Windows stops what a program started when it ends, however it ends.
    if cfg!(windows) {
        return None;
    }
    let mut watcher = std::process::Command::new("bash");
    // A group of its own: what is sent to Meccha's must not reach it.
    watcher.args(["-c", WATCH, "meccha-watch"]).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null());
    watcher.spawn_group().ok()?.stdin.take()
}

/// Tell the watcher of a group that started (`groups` are all that run), or
/// ended.
pub(super) fn watch(started: bool, group: i32, groups: &[i32]) {
    let mut watcher = WATCHER.lock().unwrap_or_else(|p| p.into_inner());
    let line = format!("{} {group}\n", if started { '+' } else { '-' });
    let told = watcher.as_mut().is_some_and(|pipe| pipe.write_all(line.as_bytes()).is_ok());
    if !told && started {
        *watcher = start_watcher();
        if let Some(pipe) = watcher.as_mut() {
            let all: String = groups.iter().map(|g| format!("+ {g}\n")).collect();
            let _ = pipe.write_all(all.as_bytes());
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Record {
    command: String,
    pid: i32,
    start_time: Option<u64>,
    /// Its task id, when it runs in the background.
    #[serde(default)]
    task: Option<String>,
    output: Vec<PathBuf>,
}

/// The record of a command that runs. It stays when Meccha ends before the
/// command does, however it ends: then the next run is to know of it.
pub(super) struct Running(PathBuf);

impl Running {
    /// The command ended and its result is known. What Meccha stopped on its
    /// way out did not get that far.
    pub(super) fn over(self) {
        if !super::shell::leaving() {
            let _ = std::fs::remove_file(self.0);
        }
    }
}

fn folder(session_dir: &Path) -> PathBuf {
    session_dir.join("running")
}

pub(super) fn note(session_dir: &Path, command: &str, pid: Option<u32>, task: Option<&str>, output: &[&Path]) -> Option<Running> {
    let pid = pid? as i32;
    let path = folder(session_dir).join(format!("{pid}.json"));
    let record = Record {
        command: command.to_string(),
        pid,
        start_time: crate::daemon::process_start_time(pid),
        task: task.map(str::to_string),
        output: output.iter().map(|p| p.to_path_buf()).collect(),
    };
    std::fs::create_dir_all(path.parent()?).ok()?;
    let text = serde_json::to_string(&record).ok()?;
    std::fs::write(&path, crate::security::secrets::redact_persisted(&text).as_bytes()).ok()?;
    Some(Running(path))
}

fn records(session_dir: &Path) -> Vec<Record> {
    let files = std::fs::read_dir(folder(session_dir)).into_iter().flatten().flatten();
    files.filter_map(|e| serde_json::from_str(&std::fs::read_to_string(e.path()).ok()?).ok()).collect()
}

impl Record {
    fn alive(&self) -> bool {
        crate::daemon::same_process(self.pid, self.start_time)
    }

    fn state(&self) -> String {
        let files = self.output.iter().filter(|p| p.is_file()).map(|p| p.display().to_string()).collect::<Vec<_>>().join(" and ");
        if self.alive() {
            format!("It still runs, as process {} (`{}` stops it). Do not start it again beside itself. Its output goes to {files}.", self.pid, super::shell::how_to_stop(self.pid))
        } else {
            let printed = if files.is_empty() { String::new() } else { format!(" What it had printed is in {files}.") };
            format!("It had started and was stopped with the session, so it may be half done.{printed}")
        }
    }
}

/// What became of a command whose result never came, to go after the words
/// that say so.
pub fn what_became_of(session_dir: &Path, command: &str) -> String {
    let command = crate::security::secrets::redact_persisted(command);
    let Some(record) = records(session_dir).into_iter().find(|r| r.task.is_none() && r.command == *command) else {
        return " Nothing shows that the command had started.".to_string();
    };
    let last: Vec<u8> = record.output.iter().flat_map(|p| super::shell::file_tail(p, 2_000)).collect();
    let last = super::shell::output_tail(&last, 10).join("\n");
    let last = if last.is_empty() { String::new() } else { format!(" The last of it:\n{last}") };
    format!(" {}{last}", record.state())
}

/// The background commands an earlier run of this session left behind, one
/// line each, and forget what is over.
pub fn background_left(session_dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    for record in records(session_dir) {
        if let Some(task) = &record.task {
            out.push(format!("- {task} `{}`: {}", crate::tools::truncate_text(&record.command, 200), record.state()));
        }
        if !record.alive() {
            let _ = std::fs::remove_file(folder(session_dir).join(format!("{}.json", record.pid)));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_does_not_outlive_a_killed_parent() {
        let dir = tempfile::tempdir().unwrap();
        // A parent of its own: a shell that is told of the group by the same
        // script Meccha uses, and is killed outright.
        let mark = dir.path().join("mark");
        let script = format!("coproc W {{ setsid bash -c \"$WATCH\"; }}; set -m; (sleep 3; echo late > '{}') & echo \"+ $!\" >&${{W[1]}}; echo $! ; wait", mark.display());
        let mut parent = std::process::Command::new("bash").args(["-c", &script]).env("WATCH", WATCH).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
        let mut line = String::new();
        std::io::BufRead::read_line(&mut std::io::BufReader::new(parent.stdout.take().unwrap()), &mut line).unwrap();
        let group: i32 = line.trim().parse().unwrap();
        assert!(crate::daemon::same_process(group, None));
        parent.kill().unwrap();
        parent.wait().unwrap();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while crate::daemon::same_process(group, None) && std::time::Instant::now() < until {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(!crate::daemon::same_process(group, None), "the command outlived its parent");
        std::thread::sleep(std::time::Duration::from_millis(3200));
        assert!(!mark.exists());
    }

    #[test]
    fn a_later_run_knows_what_became_of_a_command() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("out.txt");
        std::fs::write(&out, "step 1\nstep 2\n").unwrap();
        let mut child = std::process::Command::new("sleep").arg("30").spawn().unwrap();
        let running = note(dir.path(), "make all", Some(child.id()), None, &[&out]).unwrap();
        let left = what_became_of(dir.path(), "make all");
        assert!(left.contains(&format!("still runs, as process {}", child.id())) && left.contains("step 2"), "{left}");
        assert!(what_became_of(dir.path(), "make docs").contains("Nothing shows that the command had started"));
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(what_became_of(dir.path(), "make all").contains("was stopped with the session"));
        running.over();
        assert!(records(dir.path()).is_empty());
        std::mem::forget(note(dir.path(), "npm run dev", Some(child.id()), Some("bg_1"), &[&out]).unwrap());
        assert!(background_left(dir.path())[0].starts_with("- bg_1 `npm run dev`: It had started"));
        assert!(background_left(dir.path()).is_empty(), "said once");
    }
}
