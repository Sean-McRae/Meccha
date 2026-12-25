//! The automatic review of an attended session. The answer is on screen and
//! the prompt is back before it starts; it works alongside and gives way to
//! the person: their next message stops it at once, and what it had not
//! judged yet joins the review after that turn. Findings wait as a notice
//! (`registry::post_notice`) for the person's next message, and one quiet
//! line at the prompt says how it ended. Nothing here starts work by itself.

use super::*;

/// What one review looks at.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct ReviewJob {
    /// The requests the changes worked on, oldest first.
    pub requests: Vec<String>,
    pub files: Vec<PathBuf>,
    /// Commands that ran successfully, most recent last.
    pub commands: Vec<String>,
}

impl ReviewJob {
    /// This job and a later one as one.
    fn joined(mut self, later: ReviewJob) -> ReviewJob {
        fn add<T: PartialEq>(into: &mut Vec<T>, from: Vec<T>) {
            for item in from {
                into.retain(|known| *known != item);
                into.push(item);
            }
        }
        add(&mut self.requests, later.requests);
        add(&mut self.files, later.files);
        add(&mut self.commands, later.commands);
        self.commands.drain(..self.commands.len().saturating_sub(AUTO_REVIEW_COMMANDS));
        self
    }

    /// The reviewer's task. What the change was for decides whether it is
    /// right, so the reviewer is always told, in the user's own words.
    fn prompt(&self, cwd: &Path) -> String {
        let mut listing = String::new();
        let requests: Vec<&str> = self.requests.iter().map(|r| r.trim()).filter(|r| !r.is_empty()).collect();
        if !requests.is_empty() {
            let share = AUTO_REVIEW_REQUEST_CHARS / requests.len();
            listing.push_str(if requests.len() == 1 { "The request this turn worked on:\n" } else { "The requests these changes worked on, oldest first:\n" });
            for request in &requests {
                listing.push_str(&format!("<request>\n{}\n</request>\n", request.chars().take(share).collect::<String>()));
            }
            listing.push('\n');
        }
        listing.push_str("Files edited in this turn:\n");
        for file in &self.files {
            listing.push_str(&format!("- {}\n", crate::tools::fs_tools::rel_display(cwd, file)));
        }
        // The reviewer starts fresh: hand it what this turn already learned
        // about running things here, so it does not rediscover the setup.
        if !self.commands.is_empty() {
            listing.push_str("\nCommands that ran successfully this turn (they show how to run and test code here; reuse them rather than rediscovering the setup):\n");
            for command in &self.commands {
                listing.push_str(&format!("$ {command}\n"));
            }
        }
        format!(
            "{listing}\nCan the user rely on this change for what they asked? Read it (`git diff` shows it), check it once, and give the verdict. If something makes it wrong for its purpose, report at most the 3 most serious defects, each in a few lines: file and line or symbol, the case that fails, and the smallest fix. If it holds, reply exactly 'No blocking issues found'."
        )
    }

    /// The Agent call that runs it.
    pub(super) fn call(&self, cwd: &Path) -> Value {
        json!({
            "description": "Review changes",
            "prompt": self.prompt(cwd),
            "subagent_type": "code-reviewer",
        })
    }
}

/// The findings in a review's report, bounded; `None` for a clean one. The
/// model acts on a short list: a long report invites triaging everything.
pub(super) fn findings(report: &str) -> Option<String> {
    let report = report.trim();
    if report.is_empty() || report.contains("No blocking issues found") {
        return None;
    }
    if report.chars().count() <= AUTO_REVIEW_REPORT_CHARS {
        return Some(report.to_string());
    }
    // Findings come most severe first: keep the head.
    let head: String = report.chars().take(AUTO_REVIEW_REPORT_CHARS).collect();
    Some(format!("{head}\n[… the rest of the review is less severe and was left out]"))
}

/// Opens the findings' block; transcripts show it as a system note.
const FINDINGS_TAG: &str = "<auto_verify>";
/// Opens what a look at the finished work found.
const LOOK_TAG: &str = "<held_against_the_best>";

/// How a review ended, for the one line at the prompt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReviewNote {
    Clean { files: usize },
    Findings { files: usize },
    /// It could not run to its end, and why.
    Failed(String),
    /// Somebody looked at the finished work: what they noticed first, and
    /// whether it means that the person does not have what they asked for.
    Noticed { what: String, unsolved: bool },
}

struct Running {
    serial: u64,
    job: ReviewJob,
    task: tokio::task::JoinHandle<()>,
}

#[derive(Default)]
struct Inner {
    serial: u64,
    running: Option<Running>,
    /// Stopped before it was done: part of the next review.
    carried: Option<ReviewJob>,
    note: Option<ReviewNote>,
    /// The look at the finished work, and what it noticed first.
    look: Option<tokio::task::JoinHandle<()>>,
    noticed: Option<ReviewNote>,
}

/// The session's review that runs beside the prompt (at most one).
#[derive(Default)]
pub struct SideReview {
    inner: std::sync::Mutex<Inner>,
}

impl SideReview {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn is_running(&self) -> bool {
        let inner = self.lock();
        inner.running.is_some() || inner.look.as_ref().is_some_and(|l| !l.is_finished())
    }

    fn has_carried(&self) -> bool {
        self.lock().carried.is_some()
    }

    /// How the last review ended, until [`Self::take_note`].
    pub fn note(&self) -> Option<ReviewNote> {
        let inner = self.lock();
        inner.note.clone().or_else(|| inner.noticed.clone())
    }

    pub fn take_note(&self) -> Option<ReviewNote> {
        let mut inner = self.lock();
        inner.note.take().or_else(|| inner.noticed.take())
    }

    /// Stop the review; its job waits for the next one.
    fn halt(&self) -> Option<tokio::task::JoinHandle<()>> {
        let mut inner = self.lock();
        let look = inner.look.take().inspect(|look| look.abort());
        let Some(running) = inner.running.take() else { return look };
        running.task.abort();
        inner.carried = Some(match inner.carried.take() {
            Some(earlier) => earlier.joined(running.job),
            None => running.job,
        });
        Some(running.task)
    }

    /// Stop the review because the model is needed for something the person
    /// waits for. Returns once its request and its slot are given up.
    pub async fn pause(&self) {
        if let Some(task) = self.halt() {
            let _ = tokio::time::timeout(std::time::Duration::from_secs(1), task).await;
        }
    }

    /// The conversation it belonged to is gone (another session, a rewind):
    /// stop it and drop what it found.
    pub fn forget(&self, session: &str) {
        self.halt();
        let mut inner = self.lock();
        inner.carried = None;
        inner.note = None;
        inner.noticed = None;
        crate::tools::registry::drop_notices(session, FINDINGS_TAG);
        crate::tools::registry::drop_notices(session, LOOK_TAG);
    }

    /// Start a review of `job` and of what earlier ones left, when that is
    /// more than one file.
    fn start(&self, ctx: ToolContext, job: ReviewJob) {
        self.halt();
        self.lock().noticed = None;
        let mut inner = self.lock();
        let job = match inner.carried.take() {
            Some(earlier) => earlier.joined(job),
            None => job,
        };
        if job.files.len() < 2 {
            inner.carried = (!job.files.is_empty()).then_some(job);
            return;
        }
        inner.serial += 1;
        let serial = inner.serial;
        // The task cannot report before it is recorded: `finish` takes the
        // lock held here.
        let task = tokio::spawn(run(ctx, job.clone(), serial));
        inner.running = Some(Running { serial, job, task });
    }

    /// Record the end of review `serial`, unless it was stopped meanwhile.
    fn finish(&self, session: &str, serial: u64, note: ReviewNote, message: Option<String>) {
        let mut inner = self.lock();
        if inner.running.as_ref().map(|r| r.serial) != Some(serial) {
            return;
        }
        inner.running = None;
        inner.note = Some(note);
        if let Some(message) = message {
            crate::tools::registry::post_notice(session, message);
        }
    }
}

/// One review, as a boxed `Send` future (it starts an agent; see
/// `run_subagent_boxed`).
fn run(ctx: ToolContext, job: ReviewJob, serial: u64) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
    Box::pin(async move {
        let id = new_subagent_id(&ctx.session_id);
        let files = job.files.len();
        let result = run_subagent_inner(&ctx, &job.call(&ctx.cwd), Some(id.clone()), None).await;
        let (note, message) = match result {
            _ if crate::agent_control::is_stopped(&id) => (ReviewNote::Failed("stopped".to_string()), None),
            Err(err) => (ReviewNote::Failed(format!("{err:#}")), None),
            // Its text is the error, not a judgement of the change.
            Ok((text, true)) => (ReviewNote::Failed(own_report(&text).to_string()), None),
            Ok((text, false)) => match findings(own_report(&text)) {
                None => (ReviewNote::Clean { files }, None),
                Some(found) => (
                    ReviewNote::Findings { files },
                    Some(format!(
                        "{FINDINGS_TAG}\nAuto-review findings: after your last turn had ended, an isolated code-reviewer subagent checked the {files} files it changed. They come with the user's new message, and that message leads: do what it asks. Where it leaves room, or would build on a defect, fix the defects that are real, with the smallest change, and say so; skip any that are mistaken. Do not widen the scope or rewrite.\n\n{found}\n</auto_verify>"
                    )),
                ),
            },
        };
        ctx.state.review.finish(&ctx.session_id, serial, note, message);
    })
}

impl Agent {
    /// Whether a review waits for no one: a person is at the prompt to read
    /// the answer now and the findings later. One-shot runs, daemon agents
    /// and turns of a mission review inside the turn.
    pub(super) fn reviews_alongside(&self, mission_done_at_start: bool) -> bool {
        let mission_turn = self.state.mission.lock().unwrap().as_ref().is_some_and(|m| m.is_live() || !mission_done_at_start);
        self.interactive && self.depth == 0 && !self.runtime.unattended && !self.state.daemon.in_daemon() && !mission_turn
    }

    /// What there is to review of the turn whose messages start at `turn_start`.
    pub(super) fn review_job(&self, prompt: &str, turn_start: usize) -> ReviewJob {
        ReviewJob {
            requests: vec![prompt.to_string()],
            files: self.state.edited_this_turn_snapshot(),
            commands: succeeded_commands(&self.messages[turn_start.min(self.messages.len())..], &self.runtime.cwd),
        }
    }

    /// Review `job`, and what a stopped review left, beside the prompt.
    pub(super) fn review_alongside(&self, job: ReviewJob) {
        // The review reads a diff, as inside a turn.
        if (job.files.is_empty() && !self.state.review.has_carried()) || !in_git_work_tree(&self.runtime.cwd) {
            return;
        }
        let mut ctx = self.tool_context();
        // The turn's renderer is done, and nobody is asked anything while
        // they type: a call that needs approval is refused, with the reason.
        ctx.event_tx = None;
        ctx.interactive = false;
        self.state.review.start(ctx, job);
    }

    /// Have somebody look at the finished work while the person reads the
    /// answer. It gives way to their next message, which takes along what
    /// was found; the first of it is said in a line at the prompt.
    pub(super) fn look_alongside(&self, request: &str, answer: &str, since: std::time::SystemTime, limit: std::time::Duration) {
        let mut ctx = self.tool_context();
        ctx.event_tx = None;
        ctx.interactive = false;
        let (model, request, answer) = (self.model.clone(), request.to_string(), answer.to_string());
        let state = self.state.clone();
        let mut inner = state.review.lock();
        inner.look = Some(tokio::spawn(async move {
            let Some(found) = crate::apart::check(&ctx, &model, &request, &answer, since, limit, crate::apart::When::After).await else { return };
            let mut inner = ctx.state.review.lock();
            // Stopped meanwhile: the person has moved on.
            if inner.look.take().is_some() {
                inner.noticed = Some(ReviewNote::Noticed { what: found.raised.into_iter().next().unwrap_or_default(), unsolved: found.unsolved });
                crate::tools::registry::post_notice(&ctx.session_id, found.said.text());
            }
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(request: &str, files: &[&str], commands: &[&str]) -> ReviewJob {
        ReviewJob {
            requests: vec![request.to_string()],
            files: files.iter().map(PathBuf::from).collect(),
            commands: commands.iter().map(|c| c.to_string()).collect(),
        }
    }

    #[test]
    fn a_stopped_review_joins_the_next_one_without_repeats() {
        let both = job("add a", &["/w/a", "/w/b"], &["make", "make test"]).joined(job("now c", &["/w/b", "/w/c"], &["make"]));
        assert_eq!(both.files, ["/w/a", "/w/b", "/w/c"].map(PathBuf::from));
        assert_eq!(both.commands, ["make test", "make"]);
        let prompt = both.prompt(Path::new("/w"));
        assert!(prompt.contains("<request>\nadd a\n</request>\n<request>\nnow c\n</request>"), "{prompt}");
        assert!(prompt.contains("- a\n- b\n- c\n"), "{prompt}");
    }

    #[test]
    fn a_long_report_keeps_its_head_and_a_clean_one_says_nothing() {
        assert_eq!(findings("No blocking issues found"), None);
        assert_eq!(findings("  \n"), None);
        assert_eq!(findings(" a.rs:1 breaks \n").as_deref(), Some("a.rs:1 breaks"));
        let long = findings(&"x".repeat(AUTO_REVIEW_REPORT_CHARS + 10)).unwrap();
        assert!(long.contains("was left out]") && long.len() < AUTO_REVIEW_REPORT_CHARS + 100);
    }
}
