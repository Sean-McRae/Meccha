//! A one-shot run (`mech -p …`): one prompt, the answer, done.
//!
//! In a pipe or a file only the answer (or the JSON) is on stdout, byte for
//! byte. On a terminal the same run reads like the rest of Meccha: a status
//! line that says what is happening and erases itself, the answer with its
//! markdown shown, and one closing line. What a script must know as well
//! (denied actions, a cut-off answer, an unsaved session) is on stderr in
//! every format.

use crate::agent::{Agent, AgentEvent, TurnResult};
use crate::cli_out;
use crate::last_word::Said;
use crate::render::{render_events, OutputFormat, RenderOptions};
use crate::theme::{self, glyph, paint_hex, MUTED};
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};

/// What a one-shot shows on this terminal, beyond the plain output.
#[derive(Clone, Copy)]
struct Show {
    /// The status line, on stderr.
    status: bool,
    /// The answer with its markdown shown, in color or not.
    answer: Option<bool>,
    /// The closing line under the answer.
    closing: bool,
    /// Whether stderr takes color.
    color: bool,
}

impl Show {
    fn new(opts: &RenderOptions, no_color: bool, structured: bool) -> Self {
        let (out, err) = (std::io::stdout().is_terminal(), std::io::stderr().is_terminal());
        let text = opts.format == OutputFormat::Text;
        Self {
            status: err && !opts.verbose && opts.format != OutputFormat::StreamJson,
            // An answer that must match a schema is JSON, not prose.
            answer: (text && out && !structured).then(|| cli_out::stdout_color(no_color)),
            closing: text && out && err && !opts.verbose,
            color: opts.color,
        }
    }
}

pub async fn run_turn(agent: &mut Agent, prompt: &str, opts: RenderOptions, no_color: bool) -> TurnResult {
    // SIGTERM / SIGINT / SIGHUP stop the commands this run started, too.
    crate::input::install_headless_exit_handlers();
    if opts.format == OutputFormat::StreamJson {
        crate::input::exit_when_reader_leaves();
    }
    let show = Show::new(&opts, no_color, agent.output_schema.is_some());
    let changes_before = agent.state.checkpoints.lock().unwrap().len();
    let (tx, rx) = unbounded_channel();
    let (forward_tx, forward_rx) = unbounded_channel();
    // What must match a schema is not known to match before the end.
    let owed = agent.output_schema.is_none().then(|| Arc::new(Mutex::new(Owed::new(opts.format, &agent.session_id, &agent.runtime.cwd))));
    if let Some(owed) = owed.clone() {
        crate::input::owe_on_exit(move || owed.lock().unwrap_or_else(|p| p.into_inner()).note());
    }
    let render = tokio::spawn(render_events(forward_rx, opts));
    crate::input::set_exit_hint(continue_command(agent).map(|command| format!("Stopped. What was done and said so far is kept: `{command}` goes on from there.")));
    let present = tokio::spawn(present(rx, forward_tx, show, owed));
    let maybe_tx = Some(tx);
    let result = agent.run_turn(prompt, &maybe_tx).await;
    crate::input::hold_if_exiting().await;
    drop(maybe_tx);
    let _ = present.await;
    let _ = render.await;
    agent.save_unsaved();
    crate::context::exclude_private_dir_from_git(&agent.runtime.cwd);
    if show.closing && !result.is_error {
        let changed = changed_files(agent, changes_before);
        cli_out::put_err(&closing_line(&changed, result.duration_ms, continue_command(agent).as_deref(), theme::content_width(), show.color));
    }
    if result.stop_reason.as_deref() == Some("max_tokens") {
        notice(&crate::agent::cut_off_note(agent.runtime.max_tokens));
    }
    if let Some(why) = &agent.unsaved {
        notice(&format!("Session not fully saved: {why}"));
    }
    if let Some((what, next)) = denial_notice(&result.permission_denials, agent.permissions.current_mode()) {
        cli_out::warn_next(&what, &next);
    }
    result
}

/// A warning about the run; a redirected stderr has a blank line after it.
fn notice(text: &str) {
    cli_out::warn_as(text, &(theme::status_warn(text, false) + "\n"));
}

// ── The status line ──────────────────────────────────────────────────────

/// What the status line says.
struct Status {
    started: Instant,
    /// `Editing app.py`, or `Working` between tools.
    doing: String,
    /// Calls that have started and not finished.
    running: usize,
    /// A wait before the next attempt: why, until when, which attempt.
    retry: Option<(String, Instant, u32)>,
    /// When something last came.
    heard: Instant,
}

impl Status {
    fn new() -> Self {
        Self { started: Instant::now(), doing: "Working".to_string(), running: 0, retry: None, heard: Instant::now() }
    }

    fn note(&mut self, event: &AgentEvent) {
        self.heard = Instant::now();
        match event {
            AgentEvent::Retrying { attempt, delay_ms, reason, discarded_partial, .. } => {
                let cut = if *discarded_partial { " mid-reply" } else { "" };
                self.retry = Some((format!("{reason}{cut}"), Instant::now() + Duration::from_millis(*delay_ms), *attempt));
            }
            AgentEvent::ToolStart { name, input, .. } => {
                self.retry = None;
                self.running += 1;
                self.doing = crate::render::sanitize(&crate::panel::activity_phrase(name, &crate::render::activity_target(name, input)));
            }
            AgentEvent::ToolResult { .. } => {
                self.running = self.running.saturating_sub(1);
                if self.running == 0 {
                    self.doing = "Working".to_string();
                }
            }
            AgentEvent::TextDelta(_) | AgentEvent::ThinkingDelta(_) | AgentEvent::ToolInputDelta(_) => self.retry = None,
            _ => {}
        }
    }

    fn text(&self, now: Instant) -> String {
        let elapsed = crate::render::short_elapsed(now.duration_since(self.started).as_secs());
        match &self.retry {
            Some((reason, until, attempt)) => {
                let left = until.saturating_duration_since(now).as_millis().div_ceil(1000) as u64;
                format!("{} · {elapsed}", crate::render::retry_status_text(reason, Some(left), *attempt, false))
            }
            None if self.running == 0 && now.duration_since(self.heard) >= crate::render::LONG_SILENCE => {
                format!("Nothing from the model for {} · {elapsed}", crate::render::short_elapsed(now.duration_since(self.heard).as_secs()))
            }
            None => format!("{} · {elapsed}", self.doing),
        }
    }
}

/// What a run that does not come to its end still owes, whatever ended it (a
/// signal, a limit, a lost server): what was said until then, in the form
/// that was asked for, and what is there beside it. Most of what a model
/// finds out it says beside its steps, long before it writes an answer, and
/// here nobody has seen it.
struct Owed {
    format: OutputFormat,
    session: String,
    cwd: PathBuf,
    began: SystemTime,
    said: Option<Said>,
    /// Said beside the steps since then, oldest first.
    remarks: Vec<String>,
    /// The reply that is being written.
    writing: String,
    /// Commands that have begun and not ended: the call, and what it does.
    steps: Vec<(String, String)>,
    /// What the last commands worked out, until it is spoken of. What was
    /// only read or looked up is nobody's result.
    results: Vec<(String, String)>,
}

/// Of the remarks, the newest ones up to this many characters.
const REMARKS: usize = 8_000;
/// Of a result nobody has spoken of yet, its beginning and end.
const RESULT: usize = 1_600;
/// A command that settles something small may come after one that counts.
const RESULTS: usize = 3;

impl Owed {
    fn new(format: OutputFormat, session: &str, cwd: &Path) -> Self {
        Owed { format, session: session.into(), cwd: cwd.into(), began: SystemTime::now(), said: None, remarks: Vec::new(), writing: String::new(), steps: Vec::new(), results: Vec::new() }
    }

    fn hear(&mut self, event: &AgentEvent) {
        match event {
            AgentEvent::TextDelta(text) => self.writing.push_str(text),
            AgentEvent::Retrying { discarded_partial: true, .. } => self.writing.clear(),
            AgentEvent::AssistantMessage(message) => {
                self.writing.clear();
                let text = message.text();
                if text.trim().is_empty() || crate::last_word::stands(&text) {
                    return;
                }
                self.results.clear();
                let calls = message.content.iter().any(|b| matches!(b, crate::provider::Block::ToolUse { .. }));
                // A word in between ("it runs, you will hear") is one more
                // remark; an answer says what the remarks said.
                if calls || (!self.remarks.is_empty() && text.chars().count() <= crate::last_word::A_WORD) {
                    self.remarks.push(text.trim().to_string());
                    return;
                }
                let all = self.said.as_ref().map_or(text.clone(), |said| said.then(&text, None));
                self.said = Said::meanwhile(all);
                self.remarks.clear();
            }
            AgentEvent::ToolStart { id, name, input } if matches!(name.as_str(), "Bash" | "Repl" | "Terminal") => {
                self.steps.push((id.clone(), crate::panel::activity_phrase(name, &crate::render::activity_target(name, input))));
            }
            AgentEvent::ToolResult { tool_use_id, output, .. } => {
                let Some(at) = self.steps.iter().position(|(id, _)| id == tool_use_id) else { return };
                let what = self.steps.remove(at).1;
                let came = crate::security::provenance::body(output).trim();
                let came = came.strip_prefix("stdout:\n").unwrap_or(came).trim_end_matches("Exit code: 0").trim_end();
                if !came.is_empty() && came != "(no output)" {
                    self.results.push((what, crate::tools::truncate_text(came, RESULT)));
                    let old = self.results.len().saturating_sub(RESULTS);
                    self.results.drain(..old);
                }
            }
            _ => {}
        }
    }

    /// All of it for the person, or nothing when nothing is there.
    fn text(&self) -> Option<String> {
        let mut parts: Vec<String> = self.said.iter().map(|said| said.text.trim_end().to_string()).collect();
        if self.said.is_none() && self.remarks.is_empty() && !(self.results.is_empty() && self.writing.trim().is_empty()) {
            parts.push("[Stopped before the answer was written.]".into());
        }
        if !self.remarks.is_empty() {
            let mut room = REMARKS;
            let newest: Vec<&str> = self.remarks.iter().rev().map(String::as_str).enumerate().take_while(|(n, r)| { let fits = *n == 0 || r.len() <= room; room = room.saturating_sub(r.len()); fits }).map(|(_, r)| r).collect();
            let left_out = self.remarks.len() - newest.len();
            let earlier = if left_out > 0 { format!(" The first {left_out} are left out here.") } else { String::new() };
            parts.push(match self.said {
                Some(_) => format!("[Said after that, while work went on.{earlier}]"),
                None => format!("[Stopped before the answer was written. This was said along the way.{earlier}]"),
            });
            parts.extend(newest.iter().rev().map(|r| r.to_string()));
        }
        if !self.writing.trim().is_empty() {
            parts.push(format!("[Being written when it stopped]\n{}", self.writing.trim()));
        }
        parts.extend(self.results.iter().map(|(what, came)| format!("[Result, not spoken of yet: {what}]\n{came}")));
        let changed = match &self.said {
            Some(said) => said.changed(&self.cwd),
            None => crate::last_word::files_since(&self.cwd, self.began).map(|files| format!("Made or changed until then: {files}. ")).unwrap_or_default(),
        };
        if !changed.is_empty() {
            parts.push(format!("[The run was stopped while work went on. {}]", changed.trim_end()));
        }
        (!parts.is_empty()).then(|| parts.join("\n\n"))
    }

    /// For a run that a signal ends.
    fn note(&self) -> Option<String> {
        if self.format == OutputFormat::Text {
            return Some(crate::render::sanitize(&self.text().unwrap_or_else(|| crate::clock::cut_short(&self.cwd, self.began))));
        }
        let text = self.text()?;
        let mut result = match self.said {
            Some(_) => TurnResult::new(&self.session, "success", false),
            None => TurnResult::new(&self.session, "interrupted", true),
        };
        result.result = text;
        serde_json::to_string(&result).ok()
    }

    /// The run is over. One that failed or came to a limit is given what is
    /// there; as text that goes where an answer goes, and why it ended is
    /// told beside it.
    fn settle(&mut self, result: &mut TurnResult) -> Option<String> {
        let there = result.is_error.then(|| self.text()).flatten();
        let said = self.said.take().map(|said| said.text).unwrap_or_default();
        *self = Owed::new(self.format, &self.session, &self.cwd);
        let there = there?;
        // The agent repeats what was said last where nobody saw the rest.
        let why = result.result.split(crate::agent::LAST_TEXT).next().unwrap_or("").replacen(said.trim_end(), "", 1).trim().to_string();
        if self.format == OutputFormat::Text {
            result.result = why;
            return Some(crate::render::sanitize(&there));
        }
        result.result = format!("{there}\n\n[{why}]");
        None
    }
}

/// A run shorter than this shows no status line at all.
const QUIET_START: Duration = Duration::from_millis(1200);

/// Pass the run's events on to the plain renderer, keeping the status line
/// on stderr and showing the outcome for a person where one is reading.
async fn present(mut rx: UnboundedReceiver<AgentEvent>, forward: UnboundedSender<AgentEvent>, show: Show, owed: Option<Arc<Mutex<Owed>>>) {
    let mut status = Status::new();
    let mut done = false;
    // Without color the glyph is still, so a second is often enough.
    let mut tick = tokio::time::interval(Duration::from_millis(if show.color { 120 } else { 1000 }));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            event = rx.recv() => {
                let Some(event) = event else { break };
                if show.status {
                    status.note(&event);
                }
                if matches!(event, AgentEvent::Result(_)) {
                    crate::input::set_exit_hint(None);
                    crate::input::set_exit_note(None);
                }
                let mut there = None;
                let event = match (event, &owed) {
                    (AgentEvent::Result(mut result), Some(owed)) => {
                        there = owed.lock().unwrap_or_else(|p| p.into_inner()).settle(&mut result);
                        AgentEvent::Result(result)
                    }
                    (event, Some(owed)) => {
                        owed.lock().unwrap_or_else(|p| p.into_inner()).hear(&event);
                        event
                    }
                    (event, None) => event,
                };
                let event = match event {
                    // The status line counts the wait down instead.
                    AgentEvent::Retrying { .. } if show.status => continue,
                    AgentEvent::Result(result) => {
                        erase_status();
                        done = true;
                        if let Some(there) = there {
                            cli_out::put(&format!("{there}\n"));
                        }
                        AgentEvent::Result(outcome(result, show))
                    }
                    other => other,
                };
                if forward.send(event).is_err() {
                    break;
                }
            }
            _ = tick.tick(), if show.status && !done => {
                let now = Instant::now();
                // A job in the background has no line of the terminal.
                // A screen reader would read every rewrite aloud.
                if now.duration_since(status.started) < QUIET_START || !crate::input::in_foreground() || crate::motion::screen_reader() {
                    continue;
                }
                let room = theme::terminal_width().saturating_sub(3).max(10);
                write_stderr(&format!(
                    "\r\x1b[2K{} {}",
                    theme::working_mark(now.duration_since(status.started), show.color),
                    paint_hex(MUTED, &theme::truncate_visible(&status.text(now), room), show.color)
                ));
                DRAWN.store(true, Ordering::SeqCst);
            }
        }
    }
    erase_status();
}

/// Whether the status line is on the terminal.
static DRAWN: AtomicBool = AtomicBool::new(false);

/// Take the status line away, also when the run is ended by a signal.
pub fn erase_status() {
    if DRAWN.swap(false, Ordering::SeqCst) {
        write_stderr("\r\x1b[2K");
    }
}

fn write_stderr(text: &str) {
    let mut err = std::io::stderr().lock();
    let _ = err.write_all(text.as_bytes());
    let _ = err.flush();
}

/// Show an answer to the person at the terminal, and leave the plain
/// renderer the rest of the result (what `--verbose` prints about it).
fn outcome(mut result: TurnResult, show: Show) -> TurnResult {
    if let (Some(color), false) = (show.answer, result.is_error) {
        let width = theme::content_width().saturating_sub(3).max(20);
        let answer: String = result.result.lines().map(|line| crate::render::sanitize(line) + "\n").collect();
        let rows = crate::render::markdown_body(&answer, width, color);
        let text: String = rows.iter().map(|row| if row.is_empty() { "\n".to_string() } else { format!("  {row}\n") }).collect();
        cli_out::put(&text);
        result.result.clear();
    }
    result
}

// ── The closing line ─────────────────────────────────────────────────────

struct Changed {
    path: PathBuf,
    added: usize,
    removed: usize,
}

/// The files this turn changed, against what each was before it.
fn changed_files(agent: &Agent, before: usize) -> Vec<Changed> {
    let checkpoints = agent.state.checkpoints.lock().unwrap();
    let mut out: Vec<Changed> = Vec::new();
    for c in checkpoints.iter().skip(before).filter(|c| c.lost.is_none()) {
        if out.iter().any(|f| f.path == c.path) {
            continue; // the first copy is what the file was
        }
        let text = |path: &Path| std::fs::read(path).map(|bytes| String::from_utf8_lossy(&bytes).into_owned()).unwrap_or_default();
        let old = c.backup.as_deref().map(text).unwrap_or_default();
        let new = text(&c.path);
        // Binary files are caches and build output far more often than work.
        if (old == new && c.existed == c.path.exists()) || old.contains('\0') || new.contains('\0') {
            continue;
        }
        let diff = similar::TextDiff::from_lines(&old, &new);
        let count = |tag| diff.iter_all_changes().filter(|change| change.tag() == tag).count();
        let path = c.path.strip_prefix(&agent.runtime.cwd).unwrap_or(&c.path).to_path_buf();
        out.push(Changed { path, added: count(similar::ChangeTag::Insert), removed: count(similar::ChangeTag::Delete) });
    }
    out
}

fn counts(added: usize, removed: usize) -> String {
    let part = |sign: &str, n: usize| if n > 0 { format!(" {sign}{n}") } else { String::new() };
    format!("{}{}", part("+", added), part("-", removed))
}

/// How to pick this run's conversation up again from the same shell.
fn continue_command(agent: &Agent) -> Option<String> {
    let session = agent.session.as_ref()?;
    let here = std::env::current_dir().ok().and_then(|d| meccha_sys::path::canonicalize(d).ok());
    Some(if here.as_deref() == Some(agent.runtime.cwd.as_path()) {
        "meccha -c".to_string()
    } else {
        format!("meccha -r {}", session.id().chars().take(8).collect::<String>())
    })
}

/// `✓ app.py +4   ·   8s   ·   mech -c to continue`.
fn closing_line(changed: &[Changed], ms: u64, resume: Option<&str>, width: usize, color: bool) -> String {
    let mut parts = Vec::new();
    match changed {
        [] => {}
        [_] | [_, _] => {
            let files: Vec<String> = changed.iter().map(|f| format!("{}{}", crate::render::sanitize(&f.path.display().to_string()), counts(f.added, f.removed))).collect();
            parts.push(files.join(", "));
        }
        many => {
            let (added, removed) = many.iter().fold((0, 0), |(a, r), f| (a + f.added, r + f.removed));
            parts.push(format!("{} files{}", many.len(), counts(added, removed)));
        }
    }
    parts.push(if ms < 1000 { theme::format_duration(ms) } else { crate::render::short_elapsed(ms / 1000) });
    parts.extend(resume.map(|command| cli_out::as_typed(&format!("{command} to continue"))));
    let room = width.saturating_sub(5);
    let wide = parts.join("   ·   ");
    let text = if theme::str_width(&wide) <= room { wide } else { theme::truncate_visible(&parts.join(" · "), room) };
    format!("  {} {}\n", paint_hex(theme::SUCCESS, glyph::CHECK, color), paint_hex(MUTED, &text, color))
}

// ── Denied actions ───────────────────────────────────────────────────────

/// Most actions the notice names; the result object has them all.
const NAMED_DENIALS: usize = 3;

/// `2 actions were not allowed: Edit(app.py), Bash(python3 …)`, and how to
/// allow them, for what an approval would have let through.
fn denial_notice(denials: &[crate::permissions::Denial], mode: crate::config::PermissionMode) -> Option<(String, String)> {
    let mut labels: Vec<String> = Vec::new();
    let mut rules: Vec<String> = Vec::new();
    // Rules one pair of quotes cannot hold are left to the settings file.
    let mut unnamed = false;
    for denial in denials {
        // Written by the model, so without anything a terminal would obey.
        let label = crate::render::sanitize(&denial.label());
        if !labels.contains(&label) {
            labels.push(label);
        }
        match &denial.rule {
            Some(rule) if rule.len() <= 80 && !rule.contains(['\'', '`', '\n']) => {
                if !rules.contains(rule) {
                    rules.push(rule.clone());
                }
            }
            Some(_) => unnamed = true,
            None => {}
        }
    }
    // What only the person allows is left undone for that reason.
    let mut whys: Vec<String> = Vec::new();
    denials.iter().filter_map(|d| d.why()).map(crate::render::sanitize).for_each(|w| if !whys.contains(&w) { whys.push(w) });
    let count = labels.len();
    if count == 0 {
        return None;
    }
    let mut named: Vec<String> = labels.iter().take(NAMED_DENIALS).map(|l| theme::truncate_visible(l, 48)).collect();
    if count > NAMED_DENIALS {
        named.push(format!("and {} more", count - NAMED_DENIALS));
    }
    let mut what = format!("{count} action{} not allowed: {}", if count == 1 { " was" } else { "s were" }, named.join(", "));
    if !whys.is_empty() {
        what.push_str(&format!(" · left for you, since it {}", whys.join(", and it ")));
    }
    let edits = denials.iter().any(|d| d.rule.is_some() && d.is_edit());
    let others = denials.iter().any(|d| d.rule.is_some() && !d.is_edit());
    let them = if count == 1 { "it" } else { "them" };
    let mut next = String::new();
    if !rules.is_empty() {
        let rules = rules.join(",");
        // Plain in double quotes, or as it stands in single ones.
        let quote = if rules.contains(['"', '$', '\\', '!']) { '\'' } else { '"' };
        next = format!("Allow {them} with `--allowed-tools {quote}{rules}{quote}`");
        if mode == crate::config::PermissionMode::Default && edits {
            next.push_str(" or `--permission-mode acceptEdits`");
            next.push_str(if others { " (edits only)" } else { "" });
        }
        if unnamed {
            next.push_str("; the rest needs an allow rule in your settings");
        }
    } else if unnamed {
        next = format!("Allow {them} with a rule in your settings");
    } else if !whys.is_empty() {
        next = "You are asked about that each time: go on with `--continue` and answer there".into();
    }
    Some((what, next))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(text: &str) -> AgentEvent {
        AgentEvent::AssistantMessage(crate::provider::Message::assistant_blocks(vec![crate::provider::Block::Text { text: text.into() }]))
    }

    /// A step with something said beside it, and what came of it.
    fn step(owed: &mut Owed, says: &str, does: &str, came: &str) {
        let input = json!({"command": "x", "description": does});
        let mut blocks = vec![crate::provider::Block::ToolUse { id: "1".into(), name: "Bash".into(), input: input.clone() }];
        if !says.is_empty() {
            blocks.insert(0, crate::provider::Block::Text { text: says.into() });
        }
        owed.hear(&AgentEvent::TextDelta(says.into()));
        owed.hear(&AgentEvent::AssistantMessage(crate::provider::Message::assistant_blocks(blocks)));
        owed.hear(&AgentEvent::ToolStart { id: "1".into(), name: "Bash".into(), input });
        owed.hear(&AgentEvent::ToolResult { tool_use_id: "1".into(), name: "Bash".into(), output: came.into(), is_error: false });
    }

    /// Time ends while the work goes on: the answer that is there is printed
    /// all the same, and says when files are newer than it.
    #[test]
    fn an_answer_that_is_there_is_owed_until_the_run_is_over() {
        let dir = tempfile::tempdir().unwrap();
        let mut run = Owed::new(OutputFormat::Text, "s", dir.path());
        assert!(run.note().unwrap().contains("no closing message"));
        run.hear(&said("The song is 60 seconds long."));
        run.hear(&said("OK"));
        assert_eq!(run.note().as_deref(), Some("The song is 60 seconds long."));
        std::thread::sleep(Duration::from_millis(30));
        std::fs::write(dir.path().join("song.wav"), "x").unwrap();
        assert!(run.note().unwrap().ends_with("may not fit any more: song.wav.]"), "{:?}", run.note());
        let mut result = TurnResult::new("s", "success", false);
        result.result = "Done.".into();
        assert!(run.settle(&mut result).is_none() && run.text().is_none() && result.result == "Done.");
        let mut run = Owed::new(OutputFormat::Json, "s", dir.path());
        run.hear(&said("Fixed."));
        let json: serde_json::Value = serde_json::from_str(&run.note().unwrap()).unwrap();
        assert!(json["result"].as_str().unwrap().starts_with("Fixed.") && json["is_error"] == false, "{json}");
    }

    /// Stopped before there is an answer: what was found out is not lost.
    #[test]
    fn without_an_answer_what_was_said_along_the_way_is_owed() {
        let dir = tempfile::tempdir().unwrap();
        let mut run = Owed::new(OutputFormat::Text, "s", dir.path());
        step(&mut run, "I will read both price lists.", "Read the lists", "a.csv b.csv");
        step(&mut run, "The wood costs 412.50 euros.", "Add up the screws", "stdout:\nscrews 38.20\n\nExit code: 0");
        let note = run.note().unwrap();
        let at = |text: &str| note.find(text).unwrap_or_else(|| panic!("{text} is not in {note}"));
        assert!(at("Stopped before the answer") < at("both price lists") && at("both price lists") < at("412.50") && at("412.50") < at("Add up the screws") && at("Add up the screws") < at("screws 38.20"));
        assert!(!note.contains("a.csv"), "what was spoken of since is not given raw: {note}");
        // A short word does not take the place of what was said before it.
        run.hear(&said("It runs, you will hear."));
        assert!(run.note().unwrap().contains("412.50"));
        // The answer was being written.
        run.hear(&AgentEvent::TextDelta("Dear Ms Berg, the shed comes to".into()));
        std::thread::sleep(Duration::from_millis(30));
        std::fs::write(dir.path().join("letter.md"), "x").unwrap();
        let note = run.note().unwrap();
        assert!(note.contains("the shed comes to") && note.contains("letter.md"), "{note}");
        // An answer says what the remarks said.
        run.hear(&said(&"The shed costs 450.70 euros in all. ".repeat(8)));
        assert!(!run.note().unwrap().contains("412.50"));
        let mut run = Owed::new(OutputFormat::Json, "s", dir.path());
        step(&mut run, "Half is done.", "Add it up", "stdout:\n1001.25\n\nExit code: 0");
        step(&mut run, "", "Install a package", "ok");
        step(&mut run, "", "Make a folder", "(no output)\n\nExit code: 0");
        run.hear(&AgentEvent::ToolStart { id: "2".into(), name: "Read".into(), input: json!({"file_path": "notes.txt"}) });
        run.hear(&AgentEvent::ToolResult { tool_use_id: "2".into(), name: "Read".into(), output: "their own notes".into(), is_error: false });
        assert!(run.text().is_some_and(|t| t.contains("1001.25\n\n[Result") && !t.contains("their own notes") && !t.contains("Make a folder")), "{:?}", run.text());
        let json: serde_json::Value = serde_json::from_str(&run.note().unwrap()).unwrap();
        assert!(json["is_error"] == true && json["result"].as_str().unwrap().contains("Half is done."), "{json}");
    }

    /// Days of work leave more remarks than anybody reads: the newest count.
    #[test]
    fn of_many_remarks_the_newest_are_owed() {
        let dir = tempfile::tempdir().unwrap();
        let mut run = Owed::new(OutputFormat::Text, "s", dir.path());
        for n in 0..400 {
            step(&mut run, &format!("Finding number {n}: {}", "words ".repeat(10)), "Go on", "ok");
        }
        let note = run.note().unwrap();
        assert!(note.contains("number 399:") && !note.contains("number 0:") && note.contains("are left out here") && note.len() < REMARKS + 1_500, "{}", note.len());
    }

    /// A limit in money or calls: the same is there, and why it ended.
    #[test]
    fn a_run_that_comes_to_a_limit_gives_what_is_there() {
        let dir = tempfile::tempdir().unwrap();
        let ended = |format| {
            let mut run = Owed::new(format, "s", dir.path());
            step(&mut run, "Three of five offers are compared.", "Read the fourth", "");
            let mut result = TurnResult::new("s", "error_max_turns", true);
            result.result = format!("Stopped after 2 model calls.{}Three of five offers are compared.", crate::agent::LAST_TEXT);
            (run.settle(&mut result), result.result)
        };
        let (there, why) = ended(OutputFormat::Text);
        assert!(there.unwrap().contains("Three of five") && why == "Stopped after 2 model calls.");
        let (there, all) = ended(OutputFormat::Json);
        assert!(there.is_none() && all.matches("Three of five").count() == 1 && all.ends_with("[Stopped after 2 model calls.]"), "{all}");
    }

    use crate::permissions::Denial;
    use serde_json::json;

    fn denial(tool: &str, input: serde_json::Value, rule: Option<&str>) -> Denial {
        Denial { tool_name: tool.into(), tool_use_id: "t".into(), tool_input: input, reason: "needs approval".into(), rule: rule.map(str::to_string) }
    }

    #[test]
    fn denied_actions_are_named_with_the_rules_that_allow_them() {
        use crate::config::PermissionMode::{Default, DontAsk};
        let edit = denial("Edit", json!({"file_path": "app.py"}), Some("Edit"));
        let bash = denial("Bash", json!({"command": "python3 x.py"}), Some("Bash(python3:*)"));
        let (what, next) = denial_notice(&[edit.clone(), bash.clone(), bash.clone()], Default).unwrap();
        assert_eq!(what, "2 actions were not allowed: Edit(app.py), Bash(python3 x.py)");
        assert_eq!(next, "Allow them with `--allowed-tools \"Edit,Bash(python3:*)\"` or `--permission-mode acceptEdits` (edits only)");
        assert!(!denial_notice(&[edit], DontAsk).unwrap().1.contains("acceptEdits"));
        // Refused by a rule of the user's own: nothing to suggest.
        let refused = denial("Bash", json!({"command": "rm -rf x"}), None);
        let (what, next) = denial_notice(&[refused], Default).unwrap();
        assert_eq!((what.as_str(), next.as_str()), ("1 action was not allowed: Bash(rm -rf x)", ""));
        // What is offered survives the shell it is pasted into.
        let quoted = denial("Bash", json!({"command": "echo \"$HOME\""}), Some("Bash(echo \"$HOME\")"));
        assert_eq!(denial_notice(&[quoted], Default).unwrap().1, "Allow it with `--allowed-tools 'Bash(echo \"$HOME\")'`");
        let odd = denial("Bash", json!({"command": "echo 'a'"}), Some("Bash(echo 'a')"));
        assert_eq!(denial_notice(&[odd], Default).unwrap().1, "Allow it with a rule in your settings");
        assert!(denial_notice(&[], Default).is_none());
        // What waits for the person says why.
        let wipe = json!({"action": "click", "target": "Delete all"});
        let left = |reason: &str, rule: Option<&str>| denial_notice(&[Denial { reason: reason.into(), ..denial("Computer", wipe.clone(), rule) }], Default).unwrap();
        let (what, next) = left("it deletes something for good in Mail; only the person allows that", Some("Computer(delete:Mail)"));
        assert!(what.ends_with("left for you, since it deletes something for good in Mail") && next.contains("Computer(delete:Mail)"), "{what} {next}");
        let (what, next) = left("it spends money or places an order in Shop; the person is asked about that each time", None);
        assert!(what.contains("spends money") && next.contains("asked about that each time"), "{what} {next}");
    }

    #[test]
    fn the_status_line_says_what_runs_and_counts_a_retry_down() {
        let mut status = Status::new();
        let start = |id: &str, name: &str, input| AgentEvent::ToolStart { id: id.into(), name: name.into(), input };
        status.note(&start("1", "Edit", json!({"file_path": "src/app.py"})));
        let at = status.started + Duration::from_secs(6);
        assert_eq!(status.text(at), "Editing app.py · 6s");
        assert_eq!(Status::new().text(Instant::now() + Duration::from_millis(70_300)), "Nothing from the model for 1m 10s · 1m 10s");
        status.note(&AgentEvent::ToolResult { tool_use_id: "1".into(), name: "Edit".into(), output: String::new(), is_error: false });
        assert_eq!(status.text(at), "Working · 6s");
        status.note(&AgentEvent::Retrying { attempt: 3, max_retries: None, delay_ms: 3000, reason: "Server error 500".into(), error: String::new(), status: Some(500), discarded_partial: false });
        let text = status.text(Instant::now());
        assert!(text.starts_with("Server error 500 · retrying in 3s (attempt 3) · "), "{text}");
        status.note(&AgentEvent::TextDelta("Hi".into()));
        assert_eq!(status.text(at), "Working · 6s");
    }

    #[test]
    fn the_closing_line_sums_up_the_change() {
        let file = |path: &str, added, removed| Changed { path: path.into(), added, removed };
        assert_eq!(closing_line(&[file("app.py", 4, 0)], 8200, Some("meccha -c"), 100, false), "  ✓ app.py +4   ·   8s   ·   meccha -c to continue\n");
        assert_eq!(closing_line(&[], 640, None, 100, false), "  ✓ 640ms\n");
        let many = [file("a", 1, 2), file("b", 3, 0), file("c", 0, 1)];
        assert!(closing_line(&many, 61_000, None, 100, false).contains("3 files +4 -3   ·   1m 01s"));
        assert!(theme::str_width(closing_line(&many, 61_000, Some("meccha -c"), 40, false).trim_end()) < 40);
    }
}
