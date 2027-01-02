//! What takes long goes on by itself.
//!
//! A command, a download or a run of an instrument is waited for as long as
//! a few steps of the model take ([`crate::clock::Clock::patience`]). What is
//! not done by then goes on in the background and the model works on: it
//! hears how far it is and what it will take, and when it has ended. What was
//! measured before is said at once: a command known to take long is not
//! waited for at all.

use super::shell::{file_tail, new_task};
use super::{BackgroundTask, ToolContext, ToolOutcome};
use crate::clock::{self, Progress};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

/// How the result opens of a call that took long and went on in the
/// background. What was to follow it in the same reply did not run.
pub const LONG: &str = "Still running, now in the background";

/// What is known about a task that goes on.
#[derive(Default)]
pub struct Going {
    /// It was waited for first, so its end is told.
    pub moved: AtomicBool,
    /// The model has seen how it ended.
    pub told: AtomicBool,
    pub progress: Mutex<Progress>,
    /// The agent that waited for it.
    pub owner: std::sync::OnceLock<String>,
    /// The agent that began it.
    pub by: std::sync::OnceLock<String>,
    /// How long it was waited for without a word of it, in milliseconds.
    pub waited: AtomicU64,
    /// Whether the answer needs it was asked.
    pub asked: AtomicBool,
}

impl Going {
    /// `12 of 480 done, at this pace about 2h 39m more`.
    fn text(&self) -> Option<String> {
        self.progress.lock().unwrap_or_else(|p| p.into_inner()).text()
    }

    fn left(&self) -> Option<Duration> {
        self.progress.lock().unwrap_or_else(|p| p.into_inner()).left()
    }
}

/// A wait shorter than this is no sitting down.
const SITS: Duration = Duration::from_secs(30);

/// What somebody hears, once for each command, who sits down again to wait
/// for one that did not say a word while it was waited for. An agent sends off
/// one more check of an answer it has, and then sits before it for minutes: it
/// does not see that nobody needs it. One that shows how far it is is waited
/// for as it is.
pub fn sits_again(going: &Going, wait: Duration) -> Option<String> {
    let waited = Duration::from_millis(going.waited.load(Ordering::SeqCst));
    if wait < SITS || waited < SITS || going.left().is_some() || going.asked.swap(true, Ordering::SeqCst) {
        return None;
    }
    Some(format!("Not waited: you have waited {} for it, and it has not said a word. Does what was asked for need it? If the result is there and a check held that would have shown it if it were wrong, stop this (TaskStop) and give your answer now. If it takes far longer than it should, do it smaller or in another way. If it is needed and takes its time, make what does not need it meanwhile; where nothing is left, call this again: then it waits.", clock::say(waited)))
}

/// How long this call may be waited for. What is known to be done soon after
/// is waited for, what is known to take far longer is not.
pub fn patience(ctx: &ToolContext, expected: Option<Duration>) -> Duration {
    let wait = ctx.state.clock.patience();
    match expected {
        Some(took) if took <= wait * 3 / 2 => wait.max(took * 5 / 4),
        Some(_) => Duration::from_secs(2),
        None => wait,
    }
}

/// All that is known about how long it will take and what it made so far.
pub fn outlook(ctx: &ToolContext, going: &Going, cwd: &Path, since: SystemTime, expected: Option<&str>) -> String {
    let mut known: Vec<String> = expected.into_iter().map(str::to_string).chain(going.text()).collect();
    if let Some(made) = clock::made(cwd, since) {
        let each = since.elapsed().unwrap_or_default() / made.count as u32;
        known.push(format!("{} files {} so far, {} each", made.count, made.kind, clock::each(each)));
    }
    if let Some(limit) = clock::limit(&ctx.state) {
        known.push(format!("{} of {} left", clock::say(limit.left()), clock::say(limit.whole)));
    }
    if known.is_empty() { String::new() } else { format!("[{}]\n", known.join("; ")) }
}

/// The result of a call that goes on behind the model's back.
pub fn moved(task: &BackgroundTask, waited: Duration, outlook: &str, so_far: &str) -> ToolOutcome {
    let id = &task.id;
    ToolOutcome::ok(format!(
        "{LONG} after {}. It goes on by itself: do not start it again, you are told when it ends.\n{outlook}Task ID: {id}\nOutput: {}\nGo on with what does not need it. BashOutput(task_id=\"{id}\", wait=60) waits for it, TaskStop(task_id=\"{id}\") stops it.\nOutput so far:\n{}",
        clock::say(waited),
        task.output_path.display(),
        if so_far.trim().is_empty() { "(nothing yet)" } else { so_far }
    ))
}

/// Enough of a command to know it by.
fn first_words(command: &str) -> String {
    let line = command.split_whitespace().collect::<Vec<_>>().join(" ");
    let short: String = line.chars().take(120).collect();
    if short.len() < line.len() { format!("{short}…") } else { short }
}

/// Somebody looks at a task right now: if it ends, they see it, and it is
/// not told once more. Given up without an answer, it is told again.
pub struct Watched<'a>(&'a Going, bool);

impl<'a> Watched<'a> {
    pub fn begin(going: &'a Going) -> Self {
        let seen = going.told.swap(true, Ordering::SeqCst);
        Self(going, seen)
    }

    /// How the task stands, as the one who looked is told now.
    pub fn end(mut self, task: &BackgroundTask) -> String {
        let status = || task.status.lock().unwrap().clone();
        if status() == "running" {
            self.0.told.store(self.1, Ordering::SeqCst);
        }
        // It may have ended between the two.
        let status = status();
        if status != "running" {
            self.0.told.store(true, Ordering::SeqCst);
            self.1 = true;
        }
        status
    }
}

impl Drop for Watched<'_> {
    fn drop(&mut self) {
        self.0.told.store(self.1, Ordering::SeqCst);
    }
}

/// A result as a notice carries it: the start and the end of a long one, and
/// where all of it is.
fn shown(output: &str, file: &Path) -> String {
    if output.chars().count() <= 6_000 {
        return output.to_string();
    }
    format!("{}\n[all of it: Read(file_path=\"{}\")]", super::line_preview(output, 6_000).text, file.display())
}

fn notice(task: &BackgroundTask, status: &str, text: &str) -> String {
    format!("<background-task id=\"{}\" status=\"{status}\">\n{text}\n</background-task>", task.id)
}

/// Follow a command that was moved to the background: how far it is, that it
/// cannot be done in time, and its end. A `timeout` of the call is no reason
/// to stop it now: nobody waits any more, and stopped it would only be
/// started again from the beginning.
pub fn look_after(ctx: &ToolContext, task: &BackgroundTask, reads: bool, began: Instant) {
    let (ctx, task) = (ctx.clone(), task.clone());
    task.going.moved.store(true, Ordering::SeqCst);
    let _ = task.going.owner.set(ctx.session_id.clone());
    tokio::spawn(async move {
        let what = first_words(&task.command);
        let (mut warned, mut looked) = (false, Instant::now());
        let status = loop {
            super::registry::stir(Duration::from_millis(250)).await;
            let status = task.status.lock().unwrap().clone();
            if status != "running" {
                break status;
            }
            if looked.elapsed() >= Duration::from_secs(2) {
                looked = Instant::now();
                let tail = String::from_utf8_lossy(&file_tail(&task.output_path, 4_096)).into_owned();
                task.going.progress.lock().unwrap_or_else(|p| p.into_inner()).look(&tail);
                let left = clock::limit(&ctx.state).map(|l| l.left());
                if let (false, Some(needs), Some(left)) = (warned, task.going.left(), left) {
                    if needs > left {
                        warned = true;
                        super::registry::post_notice(&ctx.state.hears(&ctx.session_id), notice(&task, "running", &format!("`{what}` will not be done in time: {}, and {} are left. Stop it and choose what fits, or keep what it has made by then.", task.going.text().unwrap_or_default(), clock::say(left))));
                    }
                }
            }
        };
        if status == "stopped" {
            return;
        }
        let took = began.elapsed();
        let tail = String::from_utf8_lossy(&file_tail(&task.output_path, 3_000)).into_owned();
        let failed = status != "exited 0";
        let chance = ctx.state.runs.note(&ctx.cwd, &task.command, reads, took, failed, &tail);
        if task.going.told.swap(true, Ordering::SeqCst) {
            return;
        }
        let shown = if tail.trim().is_empty() { "(it printed nothing)" } else { tail.trim_end() };
        let chance = chance.map(|c| format!("\n{c}")).unwrap_or_default();
        super::registry::post_notice(&ctx.state.hears(&ctx.session_id), notice(&task, &status, &format!("`{what}` has ended ({status}) after {}. The end of its output ({}):\n{shown}{chance}", clock::say(took), task.output_path.display())));
    });
}

/// Do `work`, and once it takes long, or the person writes meanwhile, let it
/// go on in the background: its result then comes as a notice. `make` gets the place where it says how far
/// it is. Only for a call of the model's own; others wait for the end.
pub async fn unless_long<F>(ctx: &ToolContext, what: &str, make: impl FnOnce(Arc<Going>) -> F) -> ToolOutcome
where
    F: std::future::Future<Output = ToolOutcome> + Send + 'static,
{
    let going = Arc::new(Going::default());
    let work = make(going.clone());
    goes_on(ctx, what, going, work, patience(ctx, None), None).await
}

/// Do `work` to its end, and only when the person writes meanwhile let it go
/// on in the background: a search that hangs does not keep their words back.
/// What it brings are a stranger's words, whenever they come: `from` says
/// whose, and which call asked for them.
pub async fn unless_told(ctx: &ToolContext, what: &str, from: Foreign, work: impl std::future::Future<Output = ToolOutcome> + Send + 'static) -> ToolOutcome {
    goes_on(ctx, what, Default::default(), work, Duration::from_secs(365 * 86_400), Some(from)).await
}

/// Where a result from outside comes from, and the call that asked for it.
pub struct Foreign {
    pub source: String,
    pub call: String,
}

impl Foreign {
    /// The session has read it from here on, as with a result that comes at
    /// once (`Agent::observe_call`).
    fn note(&self, ctx: &ToolContext, output: &str) {
        ctx.state.memory.taint();
        ctx.state.security.note_untrusted(&self.source, output);
    }

    fn fence(&self, output: &str) -> String {
        if output.is_empty() || !crate::security::settings().tags_on() {
            return output.to_string();
        }
        crate::security::provenance::envelope(&self.source, &self.call, output)
    }
}

async fn goes_on<F>(ctx: &ToolContext, what: &str, going: Arc<Going>, work: F, patience: Duration, from: Option<Foreign>) -> ToolOutcome
where
    F: std::future::Future<Output = ToolOutcome> + Send + 'static,
{
    if !ctx.long_goes_on {
        return work.await;
    }
    let (began, since) = (Instant::now(), SystemTime::now());
    // Dropped (an interrupt), the work stops with the call.
    let mut work: std::pin::Pin<Box<F>> = Box::pin(work);
    tokio::select! {
        biased;
        done = &mut work => return done,
        _ = tokio::time::sleep(patience) => {}
        _ = async {
            crate::agent::person_wrote(ctx).await;
            tokio::time::sleep(super::shell::STEER_GRACE).await;
        } => {}
    }
    let Ok((id, output_path)) = new_task(ctx) else { return work.await };
    let _ = std::fs::write(&output_path, "");
    going.moved.store(true, Ordering::SeqCst);
    let _ = going.owner.set(ctx.session_id.clone());
    let _ = going.by.set(ctx.session_id.clone());
    let task = BackgroundTask {
        id: id.clone(),
        command: what.to_string(),
        description: what.to_string(),
        output_path,
        child: Arc::new(Mutex::new(None)),
        status: Arc::new(Mutex::new("running".into())),
        started_at: (chrono::Utc::now() - chrono::Duration::from_std(began.elapsed()).unwrap_or_default()).to_rfc3339(),
        read_offset: Default::default(),
        going: going.clone(),
    };
    ctx.state.background.lock().unwrap().insert(id, task.clone());
    let told = moved(&task, began.elapsed(), &outlook(ctx, &going, &ctx.cwd, since, None), "");
    let ctx = ctx.clone();
    tokio::spawn(async move {
        let stopped = async {
            while task.status.lock().unwrap().as_str() == "running" {
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
        };
        let done = tokio::select! { done = &mut work => done, _ = stopped => return };
        let fence = |text: &str| from.as_ref().map_or_else(|| text.to_string(), |from| from.fence(text));
        if let Some(from) = &from {
            from.note(&ctx, &done.output);
        }
        let _ = std::fs::write(&task.output_path, fence(&done.output));
        let status = if done.is_error { "failed" } else { "done" };
        {
            let mut shown = task.status.lock().unwrap();
            if shown.as_str() != "running" {
                return;
            }
            *shown = status.into();
        }
        if !going.told.swap(true, Ordering::SeqCst) {
            super::registry::post_notice(&ctx.state.hears(&ctx.session_id), notice(&task, status, &format!("{} after {}:\n{}", task.command, clock::say(began.elapsed()), fence(&shown(&done.output, &task.output_path)))));
        }
    });
    told
}

/// What still runs of the work, for the moment the model wants to end it:
/// once for each. With a person at the prompt a command the model put in the
/// background goes on after the answer. Where the process ends with the
/// answer (`ends_too`) it would end as well, unless it is to be kept. What
/// another agent waits for is that agent's.
pub fn still_running(ctx: &ToolContext, ends_too: bool) -> Vec<String> {
    let tasks: Vec<BackgroundTask> = ctx.state.background.lock().unwrap().values().filter(|t| t.status.lock().unwrap().as_str() == "running").cloned().collect();
    let kept = |t: &BackgroundTask| t.child.lock().unwrap().as_ref().and_then(|c| c.id()).is_some_and(|pid| crate::tools::shell::kept(pid as i32));
    let own = |t: &&BackgroundTask| t.going.owner.get().is_none_or(|o| ctx.state.hears(o) == ctx.session_id);
    let news = tasks.iter().filter(own).filter_map(|t| {
        let moved = t.going.moved.load(Ordering::SeqCst);
        (moved || ends_too && !kept(t)).then(|| {
            let ends = if ends_too { " It ends with this run." } else { "" };
            format!("<still_running>\n{} (`{}`) is still running and its result is not in yet.{ends} If the work needs it, wait for it with BashOutput; if not, stop it with TaskStop, and say so where the person would miss it.\n</still_running>", t.id, first_words(&t.command))
        })
    });
    news.collect()
}

/// Stop what this session still runs in the background: its time is over.
/// Only its own, other agents may work in the same process; and not what the
/// person wants to keep.
pub fn stop_own(state: &crate::tools::AppState) {
    let tasks: Vec<BackgroundTask> = state.background.lock().unwrap().values().filter(|t| t.status.lock().unwrap().as_str() == "running").cloned().collect();
    for task in tasks {
        let group = task.child.lock().unwrap().as_ref().and_then(|c| c.id()).map(|pid| pid as i32);
        if let Some(group) = group.filter(|g| !crate::tools::shell::kept(*g)) {
            crate::tools::shell::stop_group(group);
        }
    }
}

/// A helper at work. Broken off, what it began in the background ends with
/// it: nobody is left who knows of it, and whoever said stop meant that too.
/// What a helper that is done leaves running (a server the others use) stays.
pub struct Broken {
    state: Arc<crate::tools::AppState>,
    by: String,
    done: bool,
}

impl Broken {
    pub fn off(state: Arc<crate::tools::AppState>, by: &str) -> Broken {
        Broken { state, by: by.to_string(), done: false }
    }

    pub fn is_done(mut self) {
        self.done = true;
    }
}

impl Drop for Broken {
    fn drop(&mut self) {
        if self.done {
            return;
        }
        let tasks: Vec<BackgroundTask> = self.state.background.lock().unwrap_or_else(|p| p.into_inner()).values().filter(|t| t.going.by.get() == Some(&self.by)).cloned().collect();
        for task in tasks {
            let mut status = task.status.lock().unwrap_or_else(|p| p.into_inner());
            let group = task.child.lock().unwrap_or_else(|p| p.into_inner()).as_ref().and_then(|c| c.id()).map(|pid| pid as i32);
            if status.as_str() != "running" || group.is_some_and(crate::tools::shell::kept) {
                continue;
            }
            task.going.told.store(true, Ordering::SeqCst);
            *status = "stopped".into();
            group.into_iter().for_each(crate::tools::shell::stop_group);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::execute_tool;
    use crate::tools::registry::take_notices;
    use serde_json::json;

    fn context(dir: &Path, session: &str) -> ToolContext {
        let mut ctx = crate::tools::tests::test_context(dir);
        (ctx.session_id, ctx.long_goes_on) = (session.into(), true);
        ctx
    }

    /// As if `command` had run for ten minutes before.
    fn known(ctx: &ToolContext, command: &str) {
        ctx.state.runs.note(&ctx.cwd, command, false, Duration::from_secs(600), false, "");
    }

    #[tokio::test]
    async fn a_search_that_hangs_does_not_keep_their_words_back() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = context(dir.path(), "behind-told");
        let slow = || async {
            tokio::time::sleep(Duration::from_millis(1_500)).await;
            ToolOutcome::ok("found it")
        };
        // Nobody writes: it is waited for.
        let from = || Foreign { source: "search".into(), call: "c1".into() };
        assert_eq!(unless_told(&ctx, "WebSearch heron", from(), slow()).await.output, "found it");
        crate::agent_control::steer("behind-told", "the grey one");
        let (began, out) = (Instant::now(), unless_told(&ctx, "WebSearch heron", from(), slow()).await);
        assert!(out.output.starts_with(LONG) && began.elapsed() < Duration::from_millis(1_200), "{} {:?}", out.output, began.elapsed());
        // What comes later is marked as a stranger's words like any other.
        assert!(!ctx.state.memory.tainted());
        let later = told("behind-told").await;
        assert!(later.contains(&crate::security::provenance::envelope("search", "c1", "found it")), "{later}");
        assert!(ctx.state.memory.tainted());
        crate::agent_control::drain_steers("behind-told");
    }

    async fn told(session: &str) -> String {
        for _ in 0..80 {
            let notices = take_notices(session);
            if !notices.is_empty() {
                return notices.join("\n");
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        String::new()
    }

    #[tokio::test]
    async fn a_long_command_goes_on_by_itself_and_its_end_is_told() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = context(dir.path(), "long-1");
        let command = "for i in 1 2 3 4; do echo part $i/4; touch f_$i.png; sleep 1; done; echo whole > film.txt";
        known(&ctx, command);
        let out = execute_tool(&ctx, "Bash", &json!({"command": command})).await;
        assert!(out.output.starts_with(LONG) && out.output.contains("the same command took 10m 00s before") && out.output.contains("part 1/4"), "{}", out.output);
        assert_eq!(still_running(&ctx, false).len(), 1);
        let said = told("long-1").await;
        assert!(said.contains("has ended (exited 0)") && said.contains("part 4/4"), "{said}");
        assert!(dir.path().join("film.txt").is_file() && still_running(&ctx, false).is_empty());
        // Seen by BashOutput, the end is not told again.
        known(&ctx, "sleep 3; echo done");
        execute_tool(&ctx, "Bash", &json!({"command": "sleep 3; echo done"})).await;
        let id = ctx.state.background.lock().unwrap().values().find(|t| t.status.lock().unwrap().as_str() == "running").unwrap().id.clone();
        let seen = execute_tool(&ctx, "BashOutput", &json!({"task_id": id, "wait": 20})).await;
        assert!(seen.output.contains("exited 0") && seen.output.contains("done"), "{}", seen.output);
        tokio::time::sleep(Duration::from_millis(600)).await;
        assert_eq!(take_notices("long-1"), Vec::<String>::new());
        // Nor when it was over, and waiting to be told, before somebody looked.
        known(&ctx, "sleep 3; echo late");
        let out = execute_tool(&ctx, "Bash", &json!({"command": "sleep 3; echo late"})).await;
        let task = ctx.state.background.lock().unwrap().values().find(|t| t.status.lock().unwrap().as_str() == "running").unwrap().clone();
        assert!(out.output.contains(&task.id) && task.output_path.is_file(), "its log is there from the start: {}", out.output);
        for _ in 0..100 {
            if crate::tools::registry::has_notices("long-1") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let seen = execute_tool(&ctx, "BashOutput", &json!({"task_id": task.id, "wait": 20})).await;
        assert!(seen.output.contains("exited 0") && seen.output.contains("late"), "{}", seen.output);
        assert_eq!(take_notices("long-1"), Vec::<String>::new());
    }

    /// One that reports as it goes costs one look, not one for every line,
    /// and a server that says it is ready and is silent then is seen soon.
    #[tokio::test]
    async fn a_wait_takes_all_that_is_said_in_one_go() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = context(dir.path(), "goes-1");
        for (command, last, ended) in [("for i in 1 2 3 4 5 6; do echo part $i/6; sleep 0.4; done", "part 6/6", true), ("sleep 3; echo $((6*7))00; sleep 60", "4200", false)] {
            let begun = execute_tool(&ctx, "Bash", &json!({"command": command, "run_in_background": true})).await;
            let id = ctx.state.background.lock().unwrap().values().find(|t| t.status.lock().unwrap().as_str() == "running").unwrap_or_else(|| panic!("{}", begun.output)).id.clone();
            let since = Instant::now();
            let seen = execute_tool(&ctx, "BashOutput", &json!({"task_id": id, "wait": 40})).await;
            assert!(seen.output.contains(last) && seen.output.contains("exited 0") == ended, "{}", seen.output);
            assert!(since.elapsed() < Duration::from_secs(30), "{:?}", since.elapsed());
            execute_tool(&ctx, "TaskStop", &json!({"task_id": id})).await;
        }
    }

    /// Who sits down again before one that says nothing is asked once whether
    /// it is needed, and may go on waiting.
    #[tokio::test]
    async fn who_sits_before_a_silent_command_is_asked_once_whether_it_is_needed() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = context(dir.path(), "sits-1");
        execute_tool(&ctx, "Bash", &json!({"command": "sleep 90", "run_in_background": true})).await;
        let task = ctx.state.background.lock().unwrap().values().next().cloned().expect("it runs");
        let first = execute_tool(&ctx, "BashOutput", &json!({"task_id": task.id, "wait": 2})).await;
        assert!(!first.output.contains("Not waited") && task.going.waited.load(Ordering::SeqCst) >= 1_500, "{}", first.output);
        task.going.waited.store(45_000, Ordering::SeqCst);
        let since = Instant::now();
        let again = execute_tool(&ctx, "BashOutput", &json!({"task_id": task.id, "wait": 300})).await;
        assert!(again.output.contains("Not waited") && since.elapsed() < Duration::from_secs(20), "{}", again.output);
        assert_eq!(sits_again(&task.going, Duration::from_secs(300)), None, "once");
        execute_tool(&ctx, "TaskStop", &json!({"task_id": task.id})).await;
        // A short look is none, and who shows how far it is is waited for.
        let going = Going::default();
        going.waited.store(45_000, Ordering::SeqCst);
        assert!(sits_again(&going, Duration::from_secs(5)).is_none() && sits_again(&going, Duration::from_secs(60)).is_some());
    }

    /// Helpers share one list of commands. Each hears of its own, and of
    /// those of a helper that is done the one who sent it.
    #[tokio::test]
    async fn the_command_of_a_helper_that_is_done_is_told_to_its_parent() {
        let dir = tempfile::tempdir().unwrap();
        let (first, second, parent) = ("long-first", "long-second", "long-parent");
        let ctx = context(dir.path(), first);
        for id in [first, second] {
            ctx.state.start_subagent(crate::tools::SubagentRecord {
                id: id.into(),
                agent_type: "general-purpose".into(),
                description: String::new(),
                model: String::new(),
                parent_id: parent.into(),
                status: "running".into(),
                started_at: chrono::Utc::now().to_rfc3339(),
                duration_ms: 0,
                turns: 0,
                tool_calls: 0,
                thinking: String::new(),
                report: String::new(),
                entries: Vec::new(),
                prompt: String::new(),
                session_dir: String::new(),
                called: String::new(),
            });
        }
        known(&ctx, "sleep 4; echo whole");
        execute_tool(&ctx, "Bash", &json!({"command": "sleep 4; echo whole"})).await;
        let runs_for = |who: &str| still_running(&ToolContext { session_id: who.into(), ..ctx.clone() }, false).len();
        assert_eq!((runs_for(first), runs_for(second), runs_for(parent)), (1, 0, 0));
        ctx.state.finish_subagent(first, "completed", String::new(), 0, 1);
        assert_eq!((runs_for(second), runs_for(parent)), (0, 1));
        let said = told(parent).await;
        assert!(said.contains("has ended (exited 0)") && said.contains("whole"), "{said}");
    }

    #[tokio::test]
    async fn a_short_timeout_ends_the_wait_and_a_nested_call_stops_at_it() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = context(dir.path(), "long-2");
        let out = execute_tool(&ctx, "Bash", &json!({"command": "echo a; sleep 60", "timeout": 1_500})).await;
        assert!(!out.is_error && out.output.starts_with(LONG), "{}", out.output);
        execute_tool(&ctx, "TaskStop", &json!({"task_id": "bg_1"})).await;
        known(&ctx, "sleep 3; echo b");
        let nested = ToolContext { long_goes_on: false, ..ctx.clone() };
        let out = execute_tool(&nested, "Bash", &json!({"command": "echo a; sleep 60", "timeout": 1_500})).await;
        assert!(out.is_error && out.output.starts_with("Command timed out"), "{}", out.output);
        let out = execute_tool(&nested, "Bash", &json!({"command": "sleep 3; echo b"})).await;
        assert!(!out.output.starts_with(LONG) && out.output.contains('b'), "{}", out.output);
    }

    #[test]
    fn waiting_depends_on_what_is_known() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = context(dir.path(), "long-3");
        let s = Duration::from_secs;
        assert_eq!([None, Some(s(3)), Some(s(56)), Some(s(600))].map(|e| patience(&ctx, e)), [s(40), s(40), s(70), s(2)]);
    }
}
