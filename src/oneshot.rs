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
use crate::render::{render_events, OutputFormat, RenderOptions};
use crate::theme::{self, glyph, paint_hex, MUTED};
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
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
    let text = opts.format == OutputFormat::Text && agent.output_schema.is_none();
    if text {
        // A run that is ended in the middle still says what it leaves.
        let (cwd, since) = (agent.runtime.cwd.clone(), std::time::SystemTime::now());
        crate::input::set_exit_report(Some(Box::new(move || crate::render::sanitize(&crate::clock::cut_short(&cwd, since)))));
    }
    // What must match a schema is not known to match before the end.
    let owed = agent.output_schema.is_none().then(|| Owed { format: opts.format, session: agent.session_id.clone(), cwd: agent.runtime.cwd.clone(), said: None, newer: String::new() });
    let render = tokio::spawn(render_events(forward_rx, opts));
    crate::input::set_exit_hint(continue_command(agent).map(|command| format!("Stopped. What was done and said so far is kept: `{command}` goes on from there.")));
    let present = tokio::spawn(present(rx, forward_tx, show, owed));
    let maybe_tx = Some(tx);
    let result = agent.run_turn(prompt, &maybe_tx).await;
    crate::input::hold_if_exiting().await;
    crate::input::set_exit_report(None);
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

/// What a run that is stopped still owes: the answer that is there, in the
/// form that was asked for, and which files are newer than it.
struct Owed {
    format: OutputFormat,
    session: String,
    cwd: PathBuf,
    said: Option<crate::last_word::Said>,
    /// Said after a tool was used, a text may speak of older files.
    newer: String,
}

impl Owed {
    /// A reply as far as it got, for when it is stopped in the middle.
    fn note_partial(&self, event: &AgentEvent) {
        match event {
            AgentEvent::TextDelta(text) if self.format == OutputFormat::Text => crate::input::add_exit_partial(text),
            AgentEvent::Retrying { .. } | AgentEvent::AssistantMessage(_) => crate::input::clear_exit_partial(),
            _ => {}
        }
    }

    /// Whether what is owed is another than before.
    fn hear(&mut self, event: &AgentEvent) -> bool {
        match event {
            AgentEvent::AssistantMessage(message) => {
                let calls = message.content.iter().any(|b| matches!(b, crate::provider::Block::ToolUse { .. }));
                let text = message.text();
                if calls || text.trim().is_empty() || crate::last_word::stands(&text) {
                    return false;
                }
                let all = self.said.as_ref().map_or(text.clone(), |said| said.then(&text, None));
                self.said = crate::last_word::Said::meanwhile(all);
                self.newer.clear();
                true
            }
            AgentEvent::ToolResult { .. } => {
                let newer = self.said.as_ref().map(|said| said.changed(&self.cwd)).unwrap_or_default();
                let another = newer != self.newer;
                self.newer = newer;
                another
            }
            AgentEvent::Result(_) => {
                self.said = None;
                true
            }
            _ => false,
        }
    }

    fn note(&self) -> Option<String> {
        let mut text = self.said.as_ref()?.text.trim_end().to_string();
        if !self.newer.is_empty() {
            text.push_str(&format!("\n\n[The run was stopped while work went on. {}]", self.newer.trim_end()));
        }
        if self.format == OutputFormat::Text {
            return Some(crate::render::sanitize(&text));
        }
        let mut result = TurnResult::new(&self.session, "success", false);
        result.result = text;
        serde_json::to_string(&result).ok()
    }
}

/// A run shorter than this shows no status line at all.
const QUIET_START: Duration = Duration::from_millis(1200);

/// Pass the run's events on to the plain renderer, keeping the status line
/// on stderr and showing the outcome for a person where one is reading.
async fn present(mut rx: UnboundedReceiver<AgentEvent>, forward: UnboundedSender<AgentEvent>, show: Show, mut owed: Option<Owed>) {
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
                }
                if let Some(owed) = &mut owed {
                    owed.note_partial(&event);
                    if owed.hear(&event) {
                        crate::input::set_exit_note(owed.note());
                    }
                }
                let event = match event {
                    // The status line counts the wait down instead.
                    AgentEvent::Retrying { .. } if show.status => continue,
                    AgentEvent::Result(result) => {
                        erase_status();
                        done = true;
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
    let here = std::env::current_dir().ok().and_then(|d| std::fs::canonicalize(d).ok());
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
    let count = labels.len();
    if count == 0 {
        return None;
    }
    let mut named: Vec<String> = labels.iter().take(NAMED_DENIALS).map(|l| theme::truncate_visible(l, 48)).collect();
    if count > NAMED_DENIALS {
        named.push(format!("and {} more", count - NAMED_DENIALS));
    }
    let what = format!("{count} action{} not allowed: {}", if count == 1 { " was" } else { "s were" }, named.join(", "));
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
    }
    Some((what, next))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Time ends while the work goes on: the answer that is there is printed
    /// all the same, and says when files are newer than it.
    #[test]
    fn an_answer_that_is_there_is_owed_until_the_run_is_over() {
        let said = |text: &str| AgentEvent::AssistantMessage(crate::provider::Message::assistant_blocks(vec![crate::provider::Block::Text { text: text.into() }]));
        let done = || AgentEvent::ToolResult { tool_use_id: "1".into(), name: "Write".into(), output: String::new(), is_error: false };
        let dir = tempfile::tempdir().unwrap();
        let owed = |format| Owed { format, session: "s".into(), cwd: dir.path().into(), said: None, newer: String::new() };
        let mut run = owed(OutputFormat::Text);
        assert!(run.hear(&said("The song is 60 seconds long.")) && !run.hear(&said("OK")) && !run.hear(&done()));
        assert_eq!(run.note().as_deref(), Some("The song is 60 seconds long."));
        std::thread::sleep(Duration::from_millis(30));
        std::fs::write(dir.path().join("song.wav"), "x").unwrap();
        assert!(run.hear(&done()));
        assert!(run.note().unwrap().ends_with("may not fit any more: song.wav.]"), "{:?}", run.note());
        assert!(run.hear(&AgentEvent::Result(TurnResult::new("s", "success", false))) && run.note().is_none());
        let mut run = owed(OutputFormat::Json);
        run.hear(&said("Fixed."));
        let json: serde_json::Value = serde_json::from_str(&run.note().unwrap()).unwrap();
        assert_eq!((json["result"].as_str(), json["is_error"].as_bool()), (Some("Fixed."), Some(false)));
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
