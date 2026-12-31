//! A subagent's session as the main view would show it.
//!
//! Each subagent started in the interactive UI gets an [`AgentScreen`]: an
//! [`InteractiveUi`] (the very renderer of the main view) whose finished
//! blocks go to a buffer instead of the terminal, fed with every event of
//! the subagent's own stream (`run_subagent_inner` forwards them here).
//! The session viewer draws the buffer, then the same live region (status
//! line, running tools with a Bash command's tail, thinking preview, queued
//! messages), then its own composer. Events are kept (coalesced), so a
//! resize lays the whole session out again at the new width.

use super::{AgentEvent, InteractiveUi, RenderOptions, Sink};
use crate::agent::SubagentState;
use crate::theme;
use crate::tools::SubagentRecord;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Options of the interactive renderer, set when it starts: subagents get
/// session screens only in the interactive UI.
static CONFIG: Mutex<Option<RenderOptions>> = Mutex::new(None);
static SCREENS: Mutex<Option<HashMap<String, Arc<Mutex<AgentScreen>>>>> = Mutex::new(None);

/// The interactive renderer is up: subagents from now on get screens.
pub(crate) fn configure(opts: &RenderOptions) {
    *CONFIG.lock().unwrap_or_else(|p| p.into_inner()) = Some(opts.clone());
}

fn screens<R>(f: impl FnOnce(&mut HashMap<String, Arc<Mutex<AgentScreen>>>) -> R) -> R {
    let mut guard = SCREENS.lock().unwrap_or_else(|p| p.into_inner());
    f(guard.get_or_insert_with(HashMap::new))
}

/// Screens of finished or stopped subagents kept registered, the most
/// recently ended first. Each holds its whole event stream (about 0.7 MB
/// for 30 calls with full-page outputs), so keeping every one grows without
/// bound over a long run; an ended subagent's session is saved, and opening
/// one no longer registered lays it out again from there.
const ENDED_KEPT: usize = 24;

/// Register `screen` as `id`, letting go of the screens that ended longest
/// ago past [`ENDED_KEPT`]. Running screens, interrupted ones (their
/// session may not be saved) and daemon agents' (their records update
/// them) always stay.
fn register(id: &str, screen: Arc<Mutex<AgentScreen>>) {
    screens(|map| {
        map.insert(id.to_string(), screen);
        let mut ended: Vec<(Instant, String)> = map
            .iter()
            .filter_map(|(id, screen)| {
                // A screen in use is skipped, never waited on.
                let screen = screen.try_lock().ok()?;
                match &screen.ending {
                    Some((at, Ending::Finished { .. } | Ending::Stopped)) => Some((*at, id.clone())),
                    _ => None,
                }
            })
            .collect();
        if ended.len() <= ENDED_KEPT {
            return;
        }
        ended.sort();
        let excess = ended.len() - ENDED_KEPT;
        for (_, id) in ended.into_iter().take(excess) {
            if !crate::daemon::client::is_remote(&id) {
                map.remove(&id);
            }
        }
    });
}

/// How a session ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ending {
    /// It finished on its own (its turn's result was rendered).
    Finished { ok: bool },
    /// The user stopped it from its view.
    Stopped,
    /// Its parent's turn was interrupted.
    Interrupted,
}

pub struct AgentScreen {
    id: String,
    opts: RenderOptions,
    prompt: String,
    started: Instant,
    /// Everything the session's stream carried, with arrival times.
    events: Vec<(Instant, AgentEvent)>,
    ending: Option<(Instant, Ending)>,
    phase: Option<SubagentState>,
    /// Open but idle: a daemon mission asleep or waiting for the human.
    /// No working line; a message wakes it.
    resting: bool,
    ui: InteractiveUi,
}

/// Start the screen of a subagent that is starting now (a resumed agent
/// starts over). `None` outside the interactive UI.
pub fn start(id: &str, prompt: &str) -> Option<Arc<Mutex<AgentScreen>>> {
    let opts = CONFIG.lock().unwrap_or_else(|p| p.into_inner()).clone()?;
    let screen = Arc::new(Mutex::new(AgentScreen::new(id, prompt, opts, super::block_width(), Instant::now())));
    register(id, screen.clone());
    Some(screen)
}

/// The live screen of `id`, if it has one.
pub fn get(id: &str) -> Option<Arc<Mutex<AgentScreen>>> {
    screens(|map| map.get(id).cloned())
}

/// The scheduler moved `id` (queued, running, lending its slot).
pub fn set_phase(id: &str, state: &SubagentState) {
    if let Some(screen) = get(id) {
        screen.lock().unwrap_or_else(|p| p.into_inner()).set_phase(state.clone());
    }
}

/// The screen of `record`: its live one, or one laid out from what the
/// record (or its saved session) holds, for agents that ran before this
/// view existed (an earlier turn, a resumed session).
pub fn for_record(record: &SubagentRecord, color: bool, cwd: &std::path::Path) -> Arc<Mutex<AgentScreen>> {
    if let Some(screen) = get(&record.id) {
        return screen;
    }
    let (screen, ended) = laid_out(record, color, cwd);
    let screen = Arc::new(Mutex::new(screen));
    // Daemon agents' screens stay registered so their records can update them.
    if ended || crate::daemon::client::is_remote(&record.id) {
        register(&record.id, screen.clone());
    }
    screen
}

/// Daemon agents' screens follow their records, which the daemon pushes
/// as they change: the screen (also one a view already holds) is laid out
/// again from the record.
pub fn sync_remote(record: &SubagentRecord) {
    let Some(screen) = get(&record.id) else { return };
    let mut screen = screen.lock().unwrap_or_else(|p| p.into_inner());
    let (fresh, _) = laid_out_with(record, screen.opts.clone());
    *screen = fresh;
}

/// A screen laid out from what a record holds, and whether it has ended.
fn laid_out(record: &SubagentRecord, color: bool, cwd: &std::path::Path) -> (AgentScreen, bool) {
    let opts = CONFIG.lock().unwrap_or_else(|p| p.into_inner()).clone().unwrap_or(RenderOptions {
        format: super::OutputFormat::Text,
        include_partial: false,
        verbose: false,
        interactive: true,
        color,
        cwd: cwd.to_path_buf(),
    });
    laid_out_with(record, opts)
}

fn laid_out_with(record: &SubagentRecord, opts: RenderOptions) -> (AgentScreen, bool) {
    let started = Instant::now();
    let mut screen = AgentScreen::new(&record.id, &record.prompt, opts, super::block_width(), started);
    let ending = match record.status.as_str() {
        // Daemon missions that are asleep or waiting for the human are
        // still open: a message wakes them.
        "running" | "parked" | "queued" | "needs you" => None,
        "done" => Some(Ending::Finished { ok: true }),
        "stopped" => Some(Ending::Stopped),
        "interrupted" => Some(Ending::Interrupted),
        _ => Some(Ending::Finished { ok: false }),
    };
    screen.events = record_events(record, started);
    if let Some(ending) = &ending {
        if let Ending::Finished { ok } = ending {
            let mut result = crate::agent::TurnResult::new(&record.id, if *ok { "success" } else { "error" }, !ok);
            result.duration_ms = record.duration_ms;
            if !ok {
                result.result = record.report.clone();
            }
            screen.events.push((started, AgentEvent::Result(result)));
        }
        screen.ending = Some((started, ending.clone()));
    }
    screen.resting = ending.is_none() && record.status != "running";
    let width = screen.ui.width();
    screen.ui = screen.build_ui(width);
    (screen, ending.is_some())
}

/// A finished record's session as the events a live run would have sent.
fn record_events(record: &SubagentRecord, at: Instant) -> Vec<(Instant, AgentEvent)> {
    use crate::viewer::lines::Event;
    let mut out = Vec::new();
    let mut skipped_prompt = false;
    for (index, event) in crate::viewer::lines::subagent_events(record).into_iter().enumerate() {
        let event = match event {
            Event::User(text) => {
                if !skipped_prompt {
                    skipped_prompt = true;
                    continue;
                }
                AgentEvent::Notice(format!("Steer ▸ {}", strip_steer(&text)))
            }
            Event::Text(text) | Event::Report(text) => {
                out.push((at, AgentEvent::TextDelta(format!("{}\n", text.trim_end()))));
                AgentEvent::AssistantMessage(crate::provider::Message::assistant_blocks(Vec::new()))
            }
            Event::Tool(call) => {
                let id = format!("record-{index}");
                out.push((
                    at,
                    AgentEvent::ToolStart { id: id.clone(), name: call.name.clone(), input: call.input.clone() },
                ));
                let Some(output) = call.result else { continue };
                AgentEvent::ToolResult { tool_use_id: id, name: call.name, output, is_error: call.is_error }
            }
            Event::Notice(text) => AgentEvent::Notice(text),
            Event::Meta(text) => AgentEvent::UserMessage(crate::provider::Message::user_text(text)),
            Event::Thinking(_) | Event::Compacted => continue,
        };
        out.push((at, event));
    }
    out
}

fn strip_steer(text: &str) -> String {
    let text = text.trim();
    text.strip_prefix("<steer>")
        .and_then(|t| t.strip_suffix("</steer>"))
        .unwrap_or(text)
        .trim()
        .to_string()
}

impl AgentScreen {
    fn new(id: &str, prompt: &str, mut opts: RenderOptions, width: usize, started: Instant) -> Self {
        opts.interactive = true;
        let mut screen = Self {
            id: id.to_string(),
            opts: opts.clone(),
            prompt: prompt.to_string(),
            started,
            events: Vec::new(),
            ending: None,
            phase: None,
            resting: false,
            ui: InteractiveUi::with_sink(opts, Sink::Buffer { rows: Vec::new(), seq: 0, width }),
        };
        screen.ui = screen.build_ui(width);
        screen
    }

    /// A renderer at `width` that has seen every event so far.
    fn build_ui(&self, width: usize) -> InteractiveUi {
        let mut ui = InteractiveUi::with_sink(self.opts.clone(), Sink::Buffer { rows: Vec::new(), seq: 0, width });
        ui.turn_started = self.started;
        ui.last_activity = self.started;
        ui.stop_hint = "ctrl+c to stop";
        // The task, as the user's turn opens the main view's transcript.
        if !self.prompt.trim().is_empty() {
            let echo =
                crate::interactive::user_echo(self.prompt.trim(), theme::glyph::USER, theme::MUTED, self.opts.color);
            ui.emit(&echo);
        }
        for (at, event) in &self.events {
            ui.clock = Some(*at);
            ui.handle_event(event.clone());
        }
        if let Some((at, ending)) = &self.ending {
            ui.clock = Some(*at);
            close(&mut ui, ending);
        }
        ui.clock = None;
        ui.verb_override = phase_verb(self.phase.as_ref());
        ui
    }

    /// One event of the subagent's stream.
    pub fn feed(&mut self, event: AgentEvent) {
        if self.ending.is_some() {
            return;
        }
        let now = Instant::now();
        // Keep the log small: runs of deltas join, progress keeps the latest.
        match (self.events.last_mut(), &event) {
            (Some((_, AgentEvent::TextDelta(text))), AgentEvent::TextDelta(more)) => text.push_str(more),
            (Some((_, AgentEvent::ThinkingDelta(text))), AgentEvent::ThinkingDelta(more)) => text.push_str(more),
            (Some((at, last @ AgentEvent::ToolProgress { .. })), AgentEvent::ToolProgress { .. }) => {
                *at = now;
                *last = event.clone();
            }
            (Some((_, AgentEvent::SubagentTokens { id: a, tokens })), AgentEvent::SubagentTokens { id: b, tokens: t })
                if a == b =>
            {
                *tokens = *t
            }
            _ => self.events.push((now, event.clone())),
        }
        if matches!(event, AgentEvent::TextDelta(_) | AgentEvent::ThinkingDelta(_) | AgentEvent::ToolStart { .. }) {
            // Activity means it holds a slot.
            if matches!(self.phase, Some(SubagentState::Queued { .. })) {
                self.set_phase(SubagentState::Running);
            }
        }
        self.ui.handle_event(event);
    }

    /// The session ended: put what was still running in the transcript and
    /// say how it ended. Messages still queued for it were never delivered;
    /// they are listed so nothing typed is lost.
    pub fn end(&mut self, ending: Ending) {
        if self.ending.is_some() {
            return;
        }
        let undelivered = crate::agent_control::drain_steers(&self.id);
        for text in undelivered {
            let note = AgentEvent::Notice(format!("Not delivered (the agent had finished): {text}"));
            self.events.push((Instant::now(), note.clone()));
            self.ui.handle_event(note);
        }
        self.ending = Some((Instant::now(), ending.clone()));
        close(&mut self.ui, &ending);
        self.ui.verb_override = None;
    }

    fn set_phase(&mut self, state: SubagentState) {
        // Time counts from when it got a slot, as in the agent panel.
        let was_queued = matches!(self.phase, None | Some(SubagentState::Queued { .. }));
        if was_queued && !matches!(state, SubagentState::Queued { .. }) && self.events.is_empty() {
            self.started = Instant::now();
            self.ui.turn_started = self.started;
            self.ui.last_activity = self.started;
        }
        self.ui.verb_override = phase_verb(Some(&state));
        self.phase = Some(state);
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn ending(&self) -> Option<&Ending> {
        self.ending.as_ref().map(|(_, e)| e)
    }

    pub fn is_running(&self) -> bool {
        self.ending.is_none()
    }

    /// Elapsed time of the session (frozen once it ended).
    pub fn elapsed(&self) -> Duration {
        match &self.ending {
            Some((at, _)) => at.saturating_duration_since(self.started),
            None => self.started.elapsed(),
        }
    }

    /// Transcript rows at `width` (laid out again when the width changed).
    pub fn rows(&mut self, width: usize) -> &[String] {
        if self.ui.width() != width {
            self.ui = self.build_ui(width);
        }
        match &self.ui.sink {
            Sink::Buffer { rows, .. } => rows,
            Sink::Terminal => &[],
        }
    }

    /// The live region under the transcript, as the main view draws it
    /// above its composer. Empty once the session ended.
    pub fn live(&mut self, width: usize, height: usize) -> Vec<String> {
        if self.ending.is_some() || self.resting {
            return Vec::new();
        }
        let queued = crate::agent_control::queued(&self.id);
        self.ui.prune_finished();
        let mut rows = self.ui.live_rows(width, height, &queued);
        rows.push(String::new());
        rows.push(self.ui.working().0.row(width, self.opts.color, Instant::now()).0);
        rows
    }

    /// What the line above the prompt of its view shows.
    pub(crate) fn line(&self) -> crate::line::State {
        match self.ending {
            None if !self.resting => self.ui.working().1,
            _ => crate::line::State::Rest,
        }
    }

    /// The agents this session started that are still in its panel.
    pub fn child_rows(&self) -> Vec<crate::panel::AgentRow> {
        self.ui.panel_agents()
    }
}

fn phase_verb(state: Option<&SubagentState>) -> Option<String> {
    match state? {
        SubagentState::Queued { position } => Some(format!("Queued #{position} · waiting for a slot")),
        SubagentState::Waiting => Some("Waiting on its agents".to_string()),
        SubagentState::Running => None,
    }
}

/// Close a session's transcript the way the main view closes a turn.
fn close(ui: &mut InteractiveUi, ending: &Ending) {
    ui.end_thinking();
    ui.end_text();
    let color = ui.color;
    let line = match ending {
        Ending::Finished { .. } => {
            ui.flush_unfinished(None);
            return;
        }
        Ending::Stopped => {
            ui.flush_unfinished(None);
            format!(
                "{}{}",
                theme::paint_hex(theme::ERROR, "Stopped", color),
                theme::paint_hex(theme::MUTED, " · its parent agent was told", color)
            )
        }
        Ending::Interrupted => {
            ui.flush_unfinished(None);
            format!(
                "{}{}",
                theme::paint_hex(theme::ERROR, "Interrupted", color),
                theme::paint_hex(theme::MUTED, " · the turn that started it was interrupted", color)
            )
        }
    };
    let row = format!("  {}  {line}", theme::paint_hex(theme::SUBTLE, theme::glyph::RESULT, color));
    if ui.hangs {
        ui.print_rows(&[row]);
    } else {
        ui.print_block(&[row]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn opts() -> RenderOptions {
        RenderOptions {
            format: super::super::OutputFormat::Text,
            include_partial: false,
            verbose: false,
            interactive: true,
            color: false,
            cwd: std::path::PathBuf::from("/w"),
        }
    }

    fn screen() -> AgentScreen {
        AgentScreen::new("test-agent", "Find the parser", opts(), 80, Instant::now())
    }

    #[test]
    fn ended_screens_past_the_newest_are_let_go() {
        let new = |id: &str| Arc::new(Mutex::new(AgentScreen::new(id, "task", opts(), 80, Instant::now())));
        register("evict-running", new("evict-running"));
        let interrupted = new("evict-interrupted");
        interrupted.lock().unwrap().end(Ending::Interrupted);
        register("evict-interrupted", interrupted);
        let total = ENDED_KEPT + 6;
        for i in 0..total {
            let id = format!("evict-ended-{i}");
            let screen = new(&id);
            screen.lock().unwrap().end(if i % 2 == 0 { Ending::Finished { ok: true } } else { Ending::Stopped });
            register(&id, screen);
        }
        assert!(get("evict-running").is_some(), "a running screen stays");
        assert!(get("evict-interrupted").is_some(), "an interrupted one may have no saved session");
        assert!(get("evict-ended-0").is_none(), "the one that ended first is let go");
        assert!(get(&format!("evict-ended-{}", total - 1)).is_some(), "the newest stays");
        let kept = (0..total).filter(|i| get(&format!("evict-ended-{i}")).is_some()).count();
        assert!(kept <= ENDED_KEPT, "{kept} kept");
    }

    #[test]
    fn a_session_reads_like_the_main_transcript() {
        let mut s = screen();
        s.feed(AgentEvent::TextDelta("I'll read the parser.\n".into()));
        s.feed(AgentEvent::ToolStart { id: "1".into(), name: "Read".into(), input: json!({"file_path": "/w/src/parser.rs"}) });
        s.feed(AgentEvent::ToolResult {
            tool_use_id: "1".into(),
            name: "Read".into(),
            output: "     1\tfn main() {}\n     2\t\n".into(),
            is_error: false,
        });
        s.feed(AgentEvent::ToolStart { id: "2".into(), name: "Bash".into(), input: json!({"command": "false"}) });
        s.feed(AgentEvent::ToolResult {
            tool_use_id: "2".into(),
            name: "Bash".into(),
            output: "Exit code: 1".into(),
            is_error: true,
        });
        let rows = s.rows(80).to_vec();
        let text = rows.join("\n");
        assert!(rows[0].starts_with("> Find the parser"), "{text}");
        assert!(text.contains("● I'll read the parser."), "{text}");
        assert!(text.contains("● Read(src/parser.rs)"), "{text}");
        assert!(text.contains("● Bash(false)"), "{text}");
        // The live region: blank row then the status line with the stop hint.
        let live = s.live(80, 40);
        assert!(live.iter().any(|r| r.contains("ctrl+c to stop")), "{live:?}");
    }

    #[test]
    fn resize_lays_the_session_out_again() {
        let mut s = screen();
        s.feed(AgentEvent::TextDelta(format!("{}\n", "word ".repeat(40))));
        s.feed(AgentEvent::AssistantMessage(crate::provider::Message::assistant_blocks(Vec::new())));
        let wide = s.rows(100).len();
        let narrow = s.rows(40).to_vec();
        assert!(narrow.len() > wide);
        assert!(narrow.iter().all(|r| theme::visible_width(r) <= 40), "{narrow:?}");
    }

    #[test]
    fn running_tools_and_the_bash_tail_are_live() {
        let mut s = screen();
        s.feed(AgentEvent::ToolStart { id: "1".into(), name: "Bash".into(), input: json!({"command": "make test"}) });
        s.feed(AgentEvent::ToolProgress { call: String::new(), tail: vec!["step 1".into()] });
        s.feed(AgentEvent::ToolProgress { call: String::new(), tail: vec!["step 1".into(), "step 2".into()] });
        let live = s.live(80, 40).join("\n");
        assert!(live.contains("● Bash(make test)") && live.contains("step 2"), "{live}");
        assert_eq!(s.events.iter().filter(|(_, e)| matches!(e, AgentEvent::ToolProgress { .. })).count(), 1);
        let mut s = screen();
        s.feed(AgentEvent::ToolStart { id: "1".into(), name: "Browser".into(), input: json!({"action": "play", "params": {"seconds": 60}}) });
        s.feed(AgentEvent::ToolProgress { call: String::new(), tail: vec!["played 12.4 s of about 60 s".into()] });
        let live = s.live(80, 40).join("\n");
        assert!(live.contains("played 12.4 s of about 60 s"), "{live}");
    }

    #[test]
    fn steering_is_queued_then_echoed() {
        let mut s = AgentScreen::new("test-agent-steer", "Task", opts(), 80, Instant::now());
        crate::agent_control::steer("test-agent-steer", "also check tests");
        assert!(s.live(80, 40).iter().any(|r| r.contains("↳ queued: also check tests")));
        crate::agent_control::drain_steers("test-agent-steer");
        s.feed(AgentEvent::Notice("Steer ▸ also check tests".into()));
        assert!(s.rows(80).iter().any(|r| r.starts_with("> also check tests")));
        assert!(!s.live(80, 40).iter().any(|r| r.contains("queued")));
    }

    #[test]
    fn a_stopped_session_says_so_under_its_running_call() {
        let mut s = screen();
        s.feed(AgentEvent::ToolStart { id: "1".into(), name: "Bash".into(), input: json!({"command": "sleep 100"}) });
        s.end(Ending::Stopped);
        let rows = s.rows(80).to_vec();
        let n = rows.len();
        assert!(rows[n - 2].contains("● Bash(sleep 100)"), "{rows:?}");
        assert!(rows[n - 1].contains("⎿  Stopped · its parent agent was told"), "{rows:?}");
        assert!(s.live(80, 40).is_empty());
        // Laid out again, it ends the same way.
        let again = s.rows(60).to_vec();
        assert!(again.last().unwrap().contains("Stopped"));
    }

    #[test]
    fn queued_agents_say_they_wait_for_a_slot() {
        let mut s = screen();
        s.set_phase(SubagentState::Queued { position: 2 });
        assert!(s.live(80, 40).iter().any(|r| r.contains("Queued #2")));
        s.feed(AgentEvent::TextDelta("hi".into()));
        assert!(!s.live(80, 40).iter().any(|r| r.contains("Queued")));
    }
}
