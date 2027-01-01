//! Wake-up conditions and the `Wait` tool. A wait must name a condition the
//! harness can check by itself (a time or schedule, a file, a process, a
//! background task, a polled command such as a CI status query, an inbox file,
//! the provider coming back, a budget window resetting). A root agent in the
//! daemon that waits is parked: its slot is released, it is dropped from
//! memory, and it is rebuilt from its session and ledger when the condition
//! holds. Elsewhere (subagents, headless runs) the wait blocks in place with
//! the agent's slot lent out.

use crate::tools::{BackgroundTask, ToolContext, ToolOutcome};
use futures_util::future::BoxFuture;
use chrono::{DateTime, Datelike, Local, TimeZone, Timelike, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum Until {
    /// The command exits 0.
    #[default]
    Success,
    /// The command's output differs from the first check.
    Change,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct FileStamp {
    pub exists: bool,
    pub len: u64,
    /// Milliseconds. Not a 128-bit number: those cannot be read back inside
    /// a tagged enum, and a mission waiting on a file lost its wait at every
    /// restart.
    pub modified_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Condition {
    /// A point in time (RFC 3339, UTC). A relative wait (`after_secs`) also
    /// records when it is due on the boot clock, which the wall clock being
    /// set back (NTP, a VM resuming) cannot move.
    Time {
        at: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        boot: Option<BootDeadline>,
    },
    /// A 5-field cron schedule (minute hour day-of-month month day-of-week,
    /// local time); `next` is the next matching minute.
    Cron { schedule: String, next: String },
    /// The file or directory changes (appears, disappears, size or mtime).
    File { path: String, baseline: FileStamp },
    /// The process exits (identified by PID and start time).
    Process { pid: i32, start_time: Option<u64> },
    /// A managed background job of this session ends.
    Job { job: String },
    /// A command polled with backoff: CI status, a deploy, a queue.
    Command {
        command: String,
        #[serde(default)]
        until: Until,
        every_secs: u64,
        #[serde(default)]
        baseline: Option<String>,
    },
    /// Something is written to the inbox file (default: the mission inbox).
    /// Kept one release for compatibility; Talk mentions replace it.
    Inbox { path: String },
    /// Someone addresses identity `who` on the Talk store at `store` (a
    /// message newer than `after` that it has not acked).
    Mention {
        store: String,
        who: String,
        #[serde(default)]
        after: u64,
    },
    /// The model provider answers again (the circuit breaker closes).
    Provider { base_url: String },
    /// A budget window resets.
    BudgetReset { at: String, scope: String },
}

/// A deadline on [`boot_clock`] (seconds, counting suspend),
/// valid only within the boot that recorded it.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct BootDeadline {
    pub boot_id: String,
    pub due_secs: u64,
}

/// This boot's id and a clock that never steps back and keeps counting while
/// the machine sleeps, when the system can tell. Without one, timed waits use
/// the wall clock alone.
pub fn boot_clock() -> Option<(String, u64)> {
    let id = meccha_sys::clock::boot_id().filter(|id| !id.is_empty())?;
    Some((id, meccha_sys::clock::since_boot()?.as_secs()))
}

impl BootDeadline {
    pub fn after(secs: u64) -> Option<Self> {
        let (boot_id, now) = boot_clock()?;
        Some(Self { boot_id, due_secs: now + secs })
    }

    /// Passed on this boot's clock (never, on another boot).
    pub fn passed(&self, clock: Option<&(String, u64)>) -> bool {
        clock.is_some_and(|(id, now)| *id == self.boot_id && *now >= self.due_secs)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum Then {
    /// End the turn now and sleep until the condition holds.
    #[default]
    Park,
    /// Keep working; sleep on it only if the turn ends first.
    Continue,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Wait {
    pub id: String,
    pub condition: Condition,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub then: Then,
    pub registered_at: String,
    /// Unix seconds of the last poll of a command condition.
    #[serde(default)]
    pub last_checked: i64,
}

pub const NO_CONDITION: &str = "A wait must name a condition the harness can check, or nothing can ever wake it. Give `condition` one of: {\"type\":\"job\",\"job\":\"bg_1\"}, {\"type\":\"process\",\"pid\":1234}, {\"type\":\"file\",\"path\":\"out/model.bin\"}, {\"type\":\"time\",\"after_secs\":1800} or {\"type\":\"time\",\"at\":\"2026-12-24T09:00:00Z\"}, {\"type\":\"cron\",\"schedule\":\"0 9 * * 1-5\"}, {\"type\":\"command\",\"command\":\"gh run view 123 --json status -q .status | grep -q completed\"}, {\"type\":\"mention\"} (someone addresses you on Talk), {\"type\":\"provider\"}. If there is nothing to wait for, do not wait: keep working on something else that moves the goal forward.";

impl Condition {
    /// One phrase: what will wake the agent.
    pub fn describe(&self) -> String {
        match self {
            Condition::Time { at, .. } => match DateTime::parse_from_rfc3339(at) {
                Ok(t) => format!("at {}", t.with_timezone(&Local).format("%Y-%m-%d %H:%M")),
                Err(_) => format!("at {at}"),
            },
            Condition::Cron { schedule, next } => format!("on schedule `{schedule}` (next {})", local_short(next)),
            Condition::File { path, .. } => format!("when {path} changes"),
            Condition::Process { pid, .. } => format!("when process {pid} exits"),
            Condition::Job { job } => format!("when job {job} ends"),
            Condition::Command { command, until, .. } => match until {
                Until::Success => format!("when `{}` succeeds", short(command, 60)),
                Until::Change => format!("when the output of `{}` changes", short(command, 60)),
            },
            Condition::Inbox { .. } => "when a message arrives in the inbox".to_string(),
            Condition::Mention { who, .. } => format!("when someone addresses @{who} on Talk"),
            Condition::Provider { .. } => "when the model provider answers again".to_string(),
            Condition::BudgetReset { at, scope } => format!("when the {scope} budget resets ({})", local_short(at)),
        }
    }
}

fn local_short(rfc: &str) -> String {
    DateTime::parse_from_rfc3339(rfc)
        .map(|t| t.with_timezone(&Local).format("%m-%d %H:%M").to_string())
        .unwrap_or_else(|_| rfc.to_string())
}

fn short(text: &str, max: usize) -> String {
    let one = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() <= max {
        one
    } else {
        format!("{}…", one.chars().take(max - 1).collect::<String>())
    }
}

pub fn file_stamp(path: &Path) -> FileStamp {
    match std::fs::metadata(path) {
        Ok(meta) => FileStamp {
            exists: true,
            len: meta.len(),
            modified_ms: meta
                .modified()
                .ok()
                .and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0),
        },
        Err(_) => FileStamp { exists: false, len: 0, modified_ms: 0 },
    }
}

/// Where a session's inbox lives: drop a file's worth of text there (or
/// steer the mission) to wake it.
pub fn inbox_path(session_dir: &Path) -> PathBuf {
    session_dir.join("inbox.md")
}

/// Build a condition from tool input, checking that it can be evaluated.
pub fn parse_condition(raw: &Value, cwd: &Path, session_dir: &Path, base_url: &str, now: DateTime<Utc>) -> Result<Condition, String> {
    let kind = raw.get("type").and_then(Value::as_str).map(str::trim).unwrap_or("");
    let num = |key: &str| raw.get(key).and_then(|v| v.as_f64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok())));
    let text = |key: &str| raw.get(key).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    match kind {
        "time" | "after" | "at" => {
            let secs = num("after_secs")
                .or_else(|| num("seconds"))
                .or_else(|| num("minutes").map(|m| m * 60.0))
                .or_else(|| num("hours").map(|h| h * 3600.0));
            if let Some(secs) = secs {
                if !(1.0..=366.0 * 86400.0).contains(&secs) {
                    return Err("`after_secs` must be between 1 second and a year.".into());
                }
                let at = now + chrono::Duration::milliseconds((secs * 1000.0) as i64);
                return Ok(Condition::Time { at: at.to_rfc3339(), boot: BootDeadline::after(secs.ceil() as u64) });
            }
            let Some(at) = text("at") else {
                return Err("A time wait needs `after_secs` (or `minutes`/`hours`) or `at` (RFC 3339 or local HH:MM).".into());
            };
            let parsed = parse_time(&at, now).ok_or_else(|| format!("Cannot read the time '{at}': use RFC 3339 (2026-12-24T09:00:00Z) or local HH:MM."))?;
            Ok(Condition::Time { at: parsed.to_rfc3339(), boot: None })
        }
        "cron" | "schedule" => {
            let schedule = text("schedule").or_else(|| text("cron")).ok_or("A cron wait needs `schedule`, e.g. \"*/30 * * * *\".")?;
            let next = cron_next(&schedule, now.with_timezone(&Local)).ok_or_else(|| {
                format!("'{schedule}' is not a 5-field cron schedule (minute hour day-of-month month day-of-week) with a match in the next year.")
            })?;
            Ok(Condition::Cron { schedule, next: next.with_timezone(&Utc).to_rfc3339() })
        }
        "file" => {
            let path = text("path").ok_or("A file wait needs `path`.")?;
            let full = crate::config::resolve_user_path(&path, cwd);
            Ok(Condition::File { path: full.display().to_string(), baseline: file_stamp(&full) })
        }
        "process" | "pid" => {
            let pid = num("pid").map(|p| p as i32).ok_or("A process wait needs `pid`.")?;
            if !super::pid_alive(pid) {
                return Err(format!("Process {pid} is not running, so it has already exited: there is nothing to wait for."));
            }
            Ok(Condition::Process { pid, start_time: super::process_start_time(pid) })
        }
        "job" => {
            let job = text("job").or_else(|| text("task_id")).ok_or("A job wait needs `job`, the Task ID that Bash(run_in_background=true) returned.")?;
            if super::jobs::load(session_dir, &job).is_none() && awaited(session_dir, &job).is_none() {
                return Err(format!("No background task '{job}' in this session: use the Task ID a tool gave you."));
            }
            Ok(Condition::Job { job })
        }
        "command" | "ci" | "poll" => {
            let command = text("command").ok_or("A command wait needs `command`: a shell command that exits 0 when the thing is ready (or whose output changes).")?;
            let until = match text("until").as_deref() {
                None | Some("success") => Until::Success,
                Some("change") => Until::Change,
                Some(other) => return Err(format!("`until` is 'success' or 'change', not '{other}'.")),
            };
            let every = num("every_secs").map(|s| s as u64).unwrap_or(60).clamp(10, 3600);
            Ok(Condition::Command { command, until, every_secs: every, baseline: None })
        }
        "inbox" => {
            let path = text("path")
                .map(|p| crate::config::resolve_user_path(&p, cwd))
                .unwrap_or_else(|| inbox_path(session_dir));
            Ok(Condition::Inbox { path: path.display().to_string() })
        }
        "mention" | "talk" => {
            let store = text("store").unwrap_or_else(|| crate::talk::store_for(cwd).dir.display().to_string());
            let who = text("who")
                .or_else(|| crate::talk::binding(&session_dir.file_name()?.to_string_lossy()).map(|b| b.name))
                .unwrap_or_else(|| crate::talk::STEWARD.to_string());
            let after = num("after").map(|n| n as u64).unwrap_or_else(|| crate::talk::Store::open(&store).read(|f| f.max_id()));
            Ok(Condition::Mention { store, who, after })
        }
        "provider" | "provider_up" => Ok(Condition::Provider { base_url: base_url.to_string() }),
        "" => Err(NO_CONDITION.to_string()),
        other => Err(format!("Unknown condition type '{other}'. {NO_CONDITION}")),
    }
}

fn parse_time(text: &str, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    if let Ok(t) = DateTime::parse_from_rfc3339(text) {
        return Some(t.with_timezone(&Utc));
    }
    let (h, m) = text.split_once(':')?;
    let (h, m): (u32, u32) = (h.trim().parse().ok()?, m.trim().parse().ok()?);
    let local = now.with_timezone(&Local);
    let mut candidate = Local
        .with_ymd_and_hms(local.year(), local.month(), local.day(), h, m, 0)
        .single()?;
    if candidate <= local {
        candidate += chrono::Duration::days(1);
    }
    Some(candidate.with_timezone(&Utc))
}

// ── Cron ────────────────────────────────────────────────────────────────────

fn cron_field(spec: &str, min: u32, max: u32) -> Option<Vec<bool>> {
    let mut allowed = vec![false; (max + 1) as usize];
    for part in spec.split(',') {
        let (range, step) = match part.split_once('/') {
            Some((r, s)) => (r, s.parse::<u32>().ok().filter(|s| *s > 0)?),
            None => (part, 1),
        };
        let (lo, hi) = if range == "*" {
            (min, max)
        } else if let Some((a, b)) = range.split_once('-') {
            (a.parse().ok()?, b.parse().ok()?)
        } else {
            let v: u32 = range.parse().ok()?;
            (v, if step > 1 { max } else { v })
        };
        if lo < min || hi > max || lo > hi {
            return None;
        }
        let mut v = lo;
        while v <= hi {
            allowed[v as usize] = true;
            v += step;
        }
    }
    Some(allowed)
}

/// The first minute strictly after `after` that matches the 5-field
/// schedule (day-of-week 0–7, Sunday is 0 or 7; when both day fields are
/// restricted, either matching is enough, as in cron).
pub fn cron_next(schedule: &str, after: DateTime<Local>) -> Option<DateTime<Local>> {
    let fields: Vec<&str> = schedule.split_whitespace().collect();
    if fields.len() != 5 {
        return None;
    }
    let minutes = cron_field(fields[0], 0, 59)?;
    let hours = cron_field(fields[1], 0, 23)?;
    let dom = cron_field(fields[2], 1, 31)?;
    let months = cron_field(fields[3], 1, 12)?;
    let mut dow = cron_field(fields[4], 0, 7)?;
    if dow[7] {
        dow[0] = true;
    }
    let dom_any = fields[2] == "*";
    let dow_any = fields[4] == "*";
    let day_ok = |t: &DateTime<Local>| {
        let d = dom[t.day() as usize];
        let w = dow[t.weekday().num_days_from_sunday() as usize];
        match (dom_any, dow_any) {
            (true, true) => true,
            (false, true) => d,
            (true, false) => w,
            (false, false) => d || w,
        }
    };
    let start = after.with_second(0)?.with_nanosecond(0)? + chrono::Duration::minutes(1);
    let mut t = start;
    let limit = after + chrono::Duration::days(366);
    while t <= limit {
        if !months[t.month() as usize] || !day_ok(&t) {
            let next_day = Local
                .with_ymd_and_hms(t.year(), t.month(), t.day(), 0, 0, 0)
                .earliest()?
                + chrono::Duration::days(1);
            t = next_day;
            continue;
        }
        if !hours[t.hour() as usize] {
            t = t.with_minute(0)? + chrono::Duration::hours(1);
            continue;
        }
        if minutes[t.minute() as usize] {
            return Some(t);
        }
        t += chrono::Duration::minutes(1);
    }
    None
}

// ── Checking ────────────────────────────────────────────────────────────────

/// What a check can see besides the condition itself.
pub struct CheckEnv<'a> {
    pub session_dir: &'a Path,
    pub cwd: &'a Path,
    pub now: DateTime<Utc>,
}

/// A command check runs the command (bounded): only when it is due.
pub fn due(wait: &Wait, now: i64) -> bool {
    match &wait.condition {
        // A clock set back (now before the last poll) must not postpone the
        // next poll until the clock catches up: poll now.
        Condition::Command { every_secs, .. } => now < wait.last_checked || now - wait.last_checked >= *every_secs as i64,
        _ => true,
    }
}

/// Later than this a time was missed, not just reached.
const LATE: i64 = 10 * 60;

/// The time came. One that was missed, because the computer was off, is made
/// up for once, and whoever reads the result hears that it is late.
fn came(at: &str, now: DateTime<Utc>) -> String {
    let late = DateTime::parse_from_rfc3339(at).map_or(0, |t| (now - t.with_timezone(&Utc)).num_seconds());
    let mut out = format!("The time came ({})", local_short(at));
    if late > LATE {
        let (hours, minutes) = (late / 3600, late / 60 % 60);
        let by = if hours >= 48 { format!("{} days", hours / 24) } else if hours > 0 { format!("{hours} h {minutes} min") } else { format!("{minutes} min") };
        out.push_str(&format!(", {by} ago: Meccha did not run then. Do it now, once however often it was missed, and say in the result that it is late"));
    }
    out
}

/// Has the condition happened? `Some(what happened)` when it has. Command
/// conditions update their baseline; cron conditions are one-shot (the
/// agent registers the next one when it wants it).
pub fn check(wait: &mut Wait, env: &CheckEnv) -> Option<String> {
    let now = env.now;
    wait.last_checked = now.timestamp();
    match &mut wait.condition {
        Condition::Time { at, boot } => {
            let wall = DateTime::parse_from_rfc3339(at).map(|t| t.with_timezone(&Utc) <= now).unwrap_or(true);
            let due = wall || boot.as_ref().is_some_and(|b| b.passed(boot_clock().as_ref()));
            due.then(|| came(at, now))
        }
        Condition::Cron { next: at, .. } | Condition::BudgetReset { at, .. } => {
            let due = DateTime::parse_from_rfc3339(at).map(|t| t.with_timezone(&Utc) <= now).unwrap_or(true);
            due.then(|| came(at, now))
        }
        Condition::File { path, baseline } => {
            let stamp = file_stamp(Path::new(path));
            if &stamp == baseline {
                return None;
            }
            Some(match (baseline.exists, stamp.exists) {
                (false, true) => format!("{path} appeared ({} bytes)", stamp.len),
                (true, false) => format!("{path} was removed"),
                _ => format!("{path} changed ({} → {} bytes)", baseline.len, stamp.len),
            })
        }
        Condition::Process { pid, start_time } => {
            (!super::same_process(*pid, *start_time)).then(|| format!("Process {pid} exited"))
        }
        Condition::Job { job } => {
            let (state, log) = match (super::jobs::load(env.session_dir, job), awaited(env.session_dir, job)) {
                (Some(record), _) => (super::jobs::state(&record).label(), record.log),
                (None, Some(task)) => (task.status.lock().unwrap().clone(), task.output_path),
                (None, None) => return Some(format!("Job {job} is not known any more: Meccha was started again since. See whether it still runs and what it left")),
            };
            if state == "running" {
                return None;
            }
            AWAITED.lock().unwrap_or_else(|p| p.into_inner()).retain(|(dir, task)| dir != env.session_dir || task.id != *job);
            Some(format!("Job {job} {state} · log {}\nLast lines:\n{}", meccha_sys::path::shown(&log), log_tail(&log, 20)))
        }
        Condition::Command { command, until, baseline, .. } => {
            let (code, output) = run_check_command(command, env.cwd);
            match until {
                Until::Success => (code == Some(0)).then(|| format!("`{}` succeeded:\n{}", short(command, 60), short_block(&output))),
                Until::Change => match baseline {
                    None => {
                        *baseline = Some(output);
                        None
                    }
                    Some(before) if *before != output => {
                        Some(format!("The output of `{}` changed:\n{}", short(command, 60), short_block(&output)))
                    }
                    Some(_) => None,
                },
            }
        }
        Condition::Inbox { path } => {
            let text = std::fs::read_to_string(&*path).ok().filter(|t| !t.trim().is_empty())?;
            Some(format!("A message arrived in the inbox:\n{}", short_block(&text)))
        }
        Condition::Provider { base_url } => {
            (super::breaker::state(base_url) == super::breaker::State::Closed).then(|| "The model provider answers again".to_string())
        }
        Condition::Mention { store, who, after } => {
            let store = crate::talk::Store::open(&*store);
            let new: Vec<crate::talk::InboxItem> = store.inbox(who).into_iter().filter(|i| i.msg.id > *after && (i.for_you() || i.reasons.contains(&crate::talk::Reason::Started))).collect();
            (!new.is_empty()).then(|| {
                let from: Vec<String> = new.iter().map(|i| format!("@{}", i.msg.author)).collect();
                format!("{} message{} for @{who} on Talk (from {})", new.len(), if new.len() == 1 { "" } else { "s" }, from.join(", "))
            })
        }
    }
}

fn short_block(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let tail = &lines[lines.len().saturating_sub(20)..];
    let mut out = tail.join("\n");
    if out.len() > 2000 {
        let mut cut = out.len() - 2000;
        while !out.is_char_boundary(cut) {
            cut += 1;
        }
        out = format!("…{}", &out[cut..]);
    }
    out
}

pub fn log_tail(path: &Path, lines: usize) -> String {
    let text = String::from_utf8_lossy(&tail_bytes(path, 16 * 1024)).into_owned();
    let all: Vec<&str> = text.lines().collect();
    let shown = &all[all.len().saturating_sub(lines)..];
    if shown.is_empty() {
        "(no output)".to_string()
    } else {
        shown.join("\n")
    }
}

fn tail_bytes(path: &Path, max: u64) -> Vec<u8> {
    use std::io::{Read as _, Seek as _, SeekFrom};
    let Ok(mut file) = std::fs::File::open(path) else { return Vec::new() };
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    let _ = file.seek(SeekFrom::Start(len.saturating_sub(max)));
    let mut buf = Vec::new();
    let _ = file.read_to_end(&mut buf);
    buf
}

/// Run a check command with a time limit; its own process group, stopped
/// when it overruns.
pub fn run_check_command(command: &str, cwd: &Path) -> (Option<i32>, String) {
    use meccha_sys::proc::SpawnGroup as _;
    let out_path = std::env::temp_dir().join(format!("meccha-check-{}.out", uuid::Uuid::new_v4().simple()));
    let Ok(out) = std::fs::File::create(&out_path) else { return (None, String::new()) };
    let err = out.try_clone().ok();
    let mut cmd = meccha_sys::shell::command(&meccha_sys::shell::run(command));
    cmd.current_dir(cwd).stdin(std::process::Stdio::null()).stdout(out);
    if let Some(err) = err {
        cmd.stderr(err);
    }
    let Ok(mut child) = cmd.spawn_group() else {
        let _ = std::fs::remove_file(&out_path);
        return (None, String::new());
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    let code = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.code(),
            Ok(None) if std::time::Instant::now() < deadline => std::thread::sleep(std::time::Duration::from_millis(100)),
            _ => {
                crate::tools::shell::stop_group(child.id() as i32);
                let _ = child.wait();
                break None;
            }
        }
    };
    let output = String::from_utf8_lossy(&tail_bytes(&out_path, 8 * 1024)).trim().to_string();
    let _ = std::fs::remove_file(&out_path);
    (code, output)
}

// ── The Wait tool ───────────────────────────────────────────────────────────

pub fn tool_def() -> crate::provider::ToolDef {
    crate::provider::ToolDef {
        name: "Wait".to_string(),
        description: "Sleep until a condition the harness can check holds, spending no tokens and releasing your model slot meanwhile. A wait must name a checkable condition: a background task ending (`job`, its Task ID), a process exiting (`process`), a file changing (`file`), a time (`time` with after_secs or at) or cron schedule (`cron`), a polled command such as a CI status query that exits 0 when ready (`command`), someone addressing you on Talk (`mention`), or the model provider coming back (`provider`). With then=\"park\" (default) your turn ends after this step and you are resumed with a summary of what changed while you slept. With then=\"continue\" keep working on something else; you sleep on it only if you run out of other work first. Never wait without a condition: if nothing can wake you, keep working instead.".to_string(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "condition": {
                    "type": "object",
                    "description": "What wakes you. {\"type\": \"job\", \"job\": \"bg_1\"} | {\"type\": \"process\", \"pid\": 123} | {\"type\": \"file\", \"path\": \"out/result.json\"} | {\"type\": \"time\", \"after_secs\": 1800} | {\"type\": \"time\", \"at\": \"09:00\"} | {\"type\": \"cron\", \"schedule\": \"0 */2 * * *\"} | {\"type\": \"command\", \"command\": \"…\", \"until\": \"success\"|\"change\", \"every_secs\": 120} | {\"type\": \"mention\"} | {\"type\": \"provider\"}",
                    "properties": {
                        "type": {"type": "string", "enum": ["job", "process", "file", "time", "cron", "command", "inbox", "mention", "provider"]}
                    },
                    "required": ["type"]
                },
                "reason": {"type": "string", "description": "What you are waiting for and what you will do next"},
                "then": {"type": "string", "enum": ["park", "continue"], "description": "park (default): end the turn and sleep now; continue: keep working on something else meanwhile"}
            },
            "required": ["condition", "reason"]
        }),
    }
}

/// What a wait looks at that has no job record: commands that went on by
/// themselves, and all of them outside the daemon. Kept here, because an
/// agent asleep is not in memory.
static AWAITED: Mutex<Vec<(PathBuf, BackgroundTask)>> = Mutex::new(Vec::new());

fn awaited(session_dir: &Path, id: &str) -> Option<BackgroundTask> {
    AWAITED.lock().unwrap_or_else(|p| p.into_inner()).iter().find(|(dir, task)| dir == session_dir && task.id == id).map(|(_, task)| task.clone())
}

/// `Wait`: register (daemon root agent) or block until the condition holds.
pub fn wait_tool<'a>(ctx: &'a ToolContext, input: &'a Value) -> BoxFuture<'a, ToolOutcome> {
    Box::pin(wait_tool_unboxed(ctx, input))
}

async fn wait_tool_unboxed(ctx: &ToolContext, input: &Value) -> ToolOutcome {
    let raw = match input.get("condition") {
        Some(Value::Object(_)) => input["condition"].clone(),
        Some(Value::String(text)) => serde_json::from_str::<Value>(text).unwrap_or_else(|_| json!({"type": text})),
        _ if input.get("type").is_some() => input.clone(),
        _ => return ToolOutcome::err(NO_CONDITION),
    };
    let job = (raw["type"] == "job").then(|| raw["job"].as_str().or(raw["task_id"].as_str()).unwrap_or("").trim());
    let mut task = None;
    if let Some(id) = job {
        // A helper in the background has an id too, and its report is its end.
        if ctx.state.subagents.lock().unwrap().iter().any(|helper| helper.id == id) {
            return ToolOutcome::ok(crate::agent::agent_wait(ctx, &json!({"ids": [id]})).await);
        }
        task = ctx.state.background.lock().unwrap().get(id).cloned();
        if let Some(task) = task.clone().filter(|_| super::jobs::load(&ctx.session_dir, id).is_none() && awaited(&ctx.session_dir, id).is_none()) {
            AWAITED.lock().unwrap_or_else(|p| p.into_inner()).push((ctx.session_dir.clone(), task));
        }
    }
    let base_url = ctx.runtime.provider.config.base_url.clone();
    let condition = match parse_condition(&raw, &ctx.cwd, &ctx.session_dir, &base_url, Utc::now()) {
        Ok(c) => c,
        Err(problem) if job.is_some() => return ToolOutcome::err(format!("{problem} {}", crate::tools::known_background_ids(&ctx.state))),
        Err(problem) => return ToolOutcome::err(problem),
    };
    if let Condition::Command { command, .. } = &condition {
        // Polled unattended for hours: only commands this session may run
        // without asking.
        if !matches!(ctx.permissions.check("Bash", &json!({"command": command})), crate::permissions::Decision::Allow) {
            return ToolOutcome::err(format!(
                "The check command `{}` would need approval each time it runs, and nobody can give it while you sleep. Use a read-only query (for example `gh run view <id> --json status`), or wait on a job, file or time instead.",
                short(command, 80)
            ));
        }
    }
    let then = match input.get("then").and_then(Value::as_str) {
        Some("continue") => Then::Continue,
        _ => Then::Park,
    };
    let reason = input.get("reason").and_then(Value::as_str).unwrap_or("").trim().to_string();
    let wait = Wait {
        id: format!("w{}", uuid::Uuid::new_v4().simple().to_string().chars().take(8).collect::<String>()),
        condition,
        reason,
        then: then.clone(),
        registered_at: super::now_iso(),
        last_checked: 0,
    };
    let what = wait.condition.describe();
    if ctx.depth == 0 && ctx.state.daemon.in_daemon() {
        ctx.state.daemon.waits.lock().unwrap().push(wait);
        return match then {
            Then::Park => {
                ctx.state.daemon.park_now.store(true, std::sync::atomic::Ordering::SeqCst);
                ToolOutcome::ok(format!(
                    "Wait registered: you will be woken {what}. Your turn ends after this step; your model slot is released and nothing is spent while you sleep. When you wake you get a summary of what changed meanwhile."
                ))
            }
            Then::Continue => ToolOutcome::ok(format!(
                "Wait registered: you will be woken {what}. Keep working on other parts of the goal; if you finish them first, you sleep until then."
            )),
        };
    }
    // Not a parked daemon agent: block here (the caller lends the slot).
    let started = std::time::Instant::now();
    let mut wait = wait;
    // Its end is seen here, and not told once more.
    let mut watched = task.as_ref().map(|task| crate::tools::behind::Watched::begin(&task.going));
    let mut seen = || watched.take().zip(task.as_ref()).map(|(watched, task)| watched.end(task));
    loop {
        let now = Utc::now();
        if due(&wait, now.timestamp()) {
            let session_dir = ctx.session_dir.clone();
            let cwd = ctx.cwd.clone();
            let mut probe = wait.clone();
            let fired = tokio::task::spawn_blocking(move || {
                let env = CheckEnv { session_dir: &session_dir, cwd: &cwd, now };
                let fired = check(&mut probe, &env);
                (fired, probe)
            })
            .await;
            match fired {
                Ok((Some(what), _)) => {
                    seen();
                    return ToolOutcome::ok(format!(
                        "Condition met after {}: {what}",
                        crate::theme::format_duration(started.elapsed().as_millis() as u64)
                    ))
                }
                Ok((None, probe)) => wait = probe,
                Err(_) => return ToolOutcome::err("The wait's check failed to run."),
            }
        }
        let person = crate::agent::person_waits(ctx);
        if person || crate::agent::others_wait(ctx) {
            let who = if person { "the person wrote to you" } else { "an agent you work with wrote to you or is done" };
            let over = seen().filter(|status| status != "running").map(|status| format!(" It has just ended ({status}).")).unwrap_or_default();
            return ToolOutcome::ok(format!("Stopped waiting ({what}): {who}, and it follows.{over} Call Wait again if it still matters."));
        }
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env<'a>(dir: &'a Path, now: DateTime<Utc>) -> CheckEnv<'a> {
        CheckEnv { session_dir: dir, cwd: dir, now }
    }

    #[test]
    fn every_kind_of_wait_survives_a_restart() {
        let at = Utc::now().to_rfc3339();
        let all = vec![
            Condition::Time { at: at.clone(), boot: Some(BootDeadline { boot_id: "boot".into(), due_secs: 5 }) },
            Condition::Cron { schedule: "0 * * * *".into(), next: at.clone() },
            Condition::File { path: "go.txt".into(), baseline: FileStamp { exists: true, len: 3, modified_ms: 1_790_000_000_123 } },
            Condition::Process { pid: 7, start_time: Some(u64::MAX) },
            Condition::Job { job: "bg_1".into() },
            Condition::Command { command: "true".into(), until: Until::Change, every_secs: 60, baseline: Some("x".into()) },
            Condition::Inbox { path: "inbox".into() },
            Condition::Mention { store: "s".into(), who: "steward".into(), after: 4 },
            Condition::Provider { base_url: "http://127.0.0.1:1".into() },
            Condition::BudgetReset { at, scope: "daily".into() },
        ];
        let dir = tempfile::tempdir().unwrap();
        let mut record = crate::daemon::mission::MissionRecord::new(&crate::daemon::mission::MissionSpec { goal: "g".into(), cwd: dir.path().into(), ..Default::default() });
        record.waits = all.into_iter().map(wait_on).collect();
        crate::daemon::mission::save(dir.path(), &record).unwrap();
        let back = crate::daemon::mission::load_all(dir.path()).remove(0);
        assert_eq!(back.waits, record.waits);
    }

    fn wait_on(condition: Condition) -> Wait {
        Wait { id: "w1".into(), condition, reason: String::new(), then: Then::Park, registered_at: String::new(), last_checked: 0 }
    }

    #[test]
    fn a_time_that_was_missed_is_made_up_for_and_named_as_late() {
        let dir = tempfile::tempdir().unwrap();
        let now = Utc::now();
        let said = |ago: i64| {
            let at = (now - chrono::Duration::minutes(ago)).to_rfc3339();
            check(&mut wait_on(Condition::Cron { schedule: "0 7 * * 1".into(), next: at }), &env(dir.path(), now)).unwrap()
        };
        assert!(said(1).ends_with(')'), "{}", said(1));
        assert!(said(200).contains(", 3 h 20 min ago: Meccha did not run then") && said(200).contains("say in the result that it is late"), "{}", said(200));
        assert!(said(60 * 24 * 9).contains(", 9 days ago"));
    }

    #[test]
    fn a_wait_without_a_condition_is_refused_with_what_to_do_instead() {
        let dir = tempfile::tempdir().unwrap();
        let err = parse_condition(&json!({}), dir.path(), dir.path(), "", Utc::now()).unwrap_err();
        assert!(err.contains("keep working on something else"), "{err}");
        let err = parse_condition(&json!({"type": "vibes"}), dir.path(), dir.path(), "", Utc::now()).unwrap_err();
        assert!(err.contains("Unknown condition"), "{err}");
        // A process that already exited cannot be waited on.
        assert!(parse_condition(&json!({"type": "process", "pid": 999_999_999}), dir.path(), dir.path(), "", Utc::now()).is_err());
        // A job must exist.
        assert!(parse_condition(&json!({"type": "job", "job": "bg_9"}), dir.path(), dir.path(), "", Utc::now()).is_err());
    }

    #[test]
    fn waiting_never_needs_approval() {
        let dir = tempfile::tempdir().unwrap();
        for mode in [crate::config::PermissionMode::Default, crate::config::PermissionMode::AcceptEdits] {
            let engine = crate::permissions::PermissionEngine::new(dir.path().into(), vec![], mode, false, &Default::default(), &[], &[]);
            let decision = engine.check("Wait", &json!({"condition": {"type": "inbox"}, "reason": "r"}));
            assert!(matches!(decision, crate::permissions::Decision::Allow), "{mode:?}");
        }
    }

    #[test]
    fn time_conditions_fire_once_their_moment_passes() {
        let dir = tempfile::tempdir().unwrap();
        let now = Utc::now();
        let cond = parse_condition(&json!({"type": "time", "after_secs": 60}), dir.path(), dir.path(), "", now).unwrap();
        let mut wait = wait_on(cond);
        assert!(check(&mut wait, &env(dir.path(), now)).is_none());
        assert!(check(&mut wait, &env(dir.path(), now + chrono::Duration::seconds(61))).is_some());
    }

    #[test]
    fn file_conditions_fire_on_appear_change_and_remove() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("out.txt");
        let cond = parse_condition(&json!({"type": "file", "path": "out.txt"}), dir.path(), dir.path(), "", Utc::now()).unwrap();
        let mut wait = wait_on(cond);
        assert!(check(&mut wait, &env(dir.path(), Utc::now())).is_none());
        std::fs::write(&path, "done").unwrap();
        let fired = check(&mut wait, &env(dir.path(), Utc::now())).unwrap();
        assert!(fired.contains("appeared"), "{fired}");
    }

    #[test]
    fn process_conditions_fire_when_the_recorded_process_is_gone() {
        let dir = tempfile::tempdir().unwrap();
        let mut child = std::process::Command::new("sleep").arg("30").spawn().unwrap();
        let pid = child.id() as i32;
        let cond = parse_condition(&json!({"type": "process", "pid": pid}), dir.path(), dir.path(), "", Utc::now()).unwrap();
        let mut wait = wait_on(cond);
        assert!(check(&mut wait, &env(dir.path(), Utc::now())).is_none());
        // Only the process this test started is killed.
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(check(&mut wait, &env(dir.path(), Utc::now())).unwrap().contains("exited"));
        // A reused PID (different start time) counts as exited too.
        let mut reused = wait_on(Condition::Process { pid: std::process::id() as i32, start_time: Some(1) });
        assert!(check(&mut reused, &env(dir.path(), Utc::now())).is_some());
    }

    #[test]
    fn command_conditions_poll_with_success_or_change() {
        let dir = tempfile::tempdir().unwrap();
        let flag = dir.path().join("ci");
        let cmd = format!("test -f {}", meccha_sys::path::shown(&flag));
        let mut wait = wait_on(Condition::Command { command: cmd, until: Until::Success, every_secs: 10, baseline: None });
        assert!(check(&mut wait, &env(dir.path(), Utc::now())).is_none());
        assert!(!due(&wait, Utc::now().timestamp()));
        std::fs::write(&flag, "").unwrap();
        assert!(check(&mut wait, &env(dir.path(), Utc::now())).is_some());
        let status = dir.path().join("status");
        std::fs::write(&status, "queued").unwrap();
        let mut change = wait_on(Condition::Command {
            command: format!("cat {}", meccha_sys::path::shown(&status)),
            until: Until::Change,
            every_secs: 10,
            baseline: None,
        });
        assert!(check(&mut change, &env(dir.path(), Utc::now())).is_none());
        assert!(check(&mut change, &env(dir.path(), Utc::now())).is_none());
        std::fs::write(&status, "completed").unwrap();
        assert!(check(&mut change, &env(dir.path(), Utc::now())).unwrap().contains("completed"));
    }

    /// Every id a tool hands out can be waited for, not only those of jobs
    /// that have a record.
    #[tokio::test]
    async fn a_command_that_went_on_by_itself_is_waited_for_and_its_end_told_once() {
        use crate::tools::execute_tool;
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = crate::tools::tests::test_context(dir.path());
        (ctx.session_id, ctx.long_goes_on) = ("wait-moved".into(), true);
        let moved = execute_tool(&ctx, "Bash", &json!({"command": "echo a; sleep 4; echo whole; exit 3", "timeout": 1_500})).await;
        assert!(moved.output.contains("Task ID: bg_1"), "{}", moved.output);
        let on = |id: &str| json!({"condition": {"type": "job", "job": id}, "reason": "the result"});
        let ended = execute_tool(&ctx, "Wait", &on("bg_1")).await;
        assert!(!ended.is_error && ended.output.contains("Job bg_1 exited 3") && ended.output.contains("whole"), "{}", ended.output);
        tokio::time::sleep(std::time::Duration::from_millis(600)).await;
        assert_eq!(crate::tools::registry::take_notices("wait-moved"), Vec::<String>::new());
        // One the model put there itself, outside the daemon; and one that is over.
        execute_tool(&ctx, "Bash", &json!({"command": "sleep 3; echo own", "run_in_background": true})).await;
        for _ in 0..2 {
            let own = execute_tool(&ctx, "Wait", &on("bg_2")).await;
            assert!(!own.is_error && own.output.contains("Job bg_2 exited 0") && own.output.contains("own"), "{}", own.output);
        }
        let unknown = execute_tool(&ctx, "Wait", &on("bg_9")).await;
        assert!(unknown.is_error && unknown.output.contains("bg_1 (exited 3), bg_2 (exited 0)"), "{}", unknown.output);
    }

    #[tokio::test]
    async fn a_mission_asleep_on_a_command_without_a_record_wakes_when_it_ends_or_is_lost() {
        use crate::tools::execute_tool;
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = crate::tools::tests::test_context(dir.path());
        (ctx.session_id, ctx.long_goes_on) = ("wait-asleep".into(), true);
        *ctx.state.daemon.mission_id.lock().unwrap() = Some("m1".into());
        execute_tool(&ctx, "Bash", &json!({"command": "echo a; sleep 3; echo whole", "timeout": 1_500})).await;
        let slept = execute_tool(&ctx, "Wait", &json!({"condition": {"type": "job", "job": "bg_1"}, "reason": "r"})).await;
        assert!(slept.output.starts_with("Wait registered"), "{}", slept.output);
        let mut wait = ctx.state.daemon.take_waits().remove(0);
        // Asleep, the agent is not in memory; the daemon looks from outside.
        let session = ctx.session_dir.clone();
        drop(ctx);
        assert_eq!(check(&mut wait, &env(&session, Utc::now())), None);
        let mut woke = None;
        for _ in 0..80 {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            woke = check(&mut wait, &env(&session, Utc::now()));
            if woke.is_some() { break; }
        }
        let woke = woke.unwrap();
        assert!(woke.contains("Job bg_1 exited 0") && woke.contains("whole"), "{woke}");
        // After a restart nothing is known of it: that is said, not slept on.
        let lost = check(&mut wait_on(Condition::Job { job: "bg_7".into() }), &env(&session, Utc::now())).unwrap();
        assert!(lost.contains("bg_7") && lost.contains("started again"), "{lost}");
    }

    #[test]
    fn inbox_conditions_fire_on_a_message() {
        let dir = tempfile::tempdir().unwrap();
        let cond = parse_condition(&json!({"type": "inbox"}), dir.path(), dir.path(), "", Utc::now()).unwrap();
        let mut wait = wait_on(cond);
        assert!(check(&mut wait, &env(dir.path(), Utc::now())).is_none());
        std::fs::write(inbox_path(dir.path()), "please also update the docs").unwrap();
        assert!(check(&mut wait, &env(dir.path(), Utc::now())).unwrap().contains("update the docs"));
    }

    #[test]
    fn cron_schedules_find_the_next_matching_minute() {
        let base = Local.with_ymd_and_hms(2026, 12, 23, 10, 17, 30).unwrap();
        let next = cron_next("*/15 * * * *", base).unwrap();
        assert_eq!((next.hour(), next.minute()), (10, 30));
        let next = cron_next("0 9 * * *", base).unwrap();
        assert_eq!((next.day(), next.hour(), next.minute()), (24, 9, 0));
        // 2026-12-23 is a Wednesday; the next weekday-only 08:00 is Thursday.
        let next = cron_next("0 8 * * 1-5", base).unwrap();
        assert_eq!(next.weekday(), chrono::Weekday::Thu);
        // Saturday only.
        let next = cron_next("30 6 * * 6", base).unwrap();
        assert_eq!((next.weekday(), next.hour(), next.minute()), (chrono::Weekday::Sat, 6, 30));
        assert!(cron_next("61 * * * *", base).is_none());
        assert!(cron_next("* * *", base).is_none());
    }
}
