//! `/mission`: what the mission is doing now, what needs you, its goals and
//! what proved them, then the rest. Full screen and live at any time, in the
//! middle of a turn too; the same lines go to the transcript where there is
//! no full screen.

use super::pluralize;
use crate::attention::{self, rows, Item};
use crate::harness::Mission;
use crate::input::Key;
use crate::mission::{self as m, Control};
use crate::page::{self, Page};
use crate::theme;
use crate::trail::{Face, Watch};
use chrono::{DateTime, Utc};
use std::time::Duration;

/// Everything the lines are made of.
pub(crate) struct Shown<'a> {
    pub mission: &'a Mission,
    pub face: Face,
    /// What needs you in this mission.
    pub items: Vec<Item>,
    /// What runs now, and since how long.
    pub now: Option<(String, u64)>,
    pub at: DateTime<Utc>,
}

const LABEL: usize = 12;

fn muted(text: &str, color: bool) -> String {
    theme::paint_hex(theme::MUTED, text, color)
}

/// `Label       value`, the value wrapped under itself.
fn row(label: &str, value: &str, hex: &str, width: usize, color: bool, out: &mut Vec<String>) {
    let room = width.saturating_sub(2 + LABEL).max(12);
    for (i, line) in theme::wrap_plain(&rows::visible(value), room).iter().enumerate() {
        let label = if i == 0 { label } else { "" };
        out.push(format!("  {}{}", theme::pad_visible(&muted(label, color), LABEL), theme::paint_hex(hex, line, color)));
    }
}

fn title(text: &str, detail: &str, color: bool, out: &mut Vec<String>) {
    out.push(String::new());
    let detail = if detail.is_empty() { String::new() } else { format!("   {}", muted(detail, color)) };
    out.push(format!("  {}{detail}", theme::paint_bold(theme::TEXT, text, color)));
}

/// The head: goal and time, trail, ribbon.
pub(crate) fn head(shown: &Shown, watch: Option<&mut Watch>, width: usize, color: bool) -> Vec<String> {
    let face = &shown.face;
    let inner = width.saturating_sub(4);
    let time = face.time(shown.at);
    let time_hex = if face.past_budget(shown.at) { theme::WARNING } else { theme::MUTED };
    let goal_w = inner.saturating_sub(theme::str_width(&time) + 2);
    let goal = theme::pad_visible(&theme::paint_bold(theme::TEXT, &theme::truncate_visible(&face.goal, goal_w), color), goal_w);
    let mut out = vec![format!("  {goal}  {}", theme::paint_hex(time_hex, &time, color))];
    let trail = face.trail(inner, watch.and_then(|w| w.moment(face, std::time::Instant::now())), color);
    if !trail.is_empty() {
        out.push(String::new());
        out.push(format!("  {trail}"));
    }
    if !face.ribbon.is_empty() {
        let mut bars_w = inner;
        let mut scale = String::new();
        if width >= 60 {
            bars_w = inner.saturating_sub(20);
            scale = face.ribbon.scale(bars_w);
        }
        let bars = face.ribbon.line(bars_w, color);
        out.push(format!("  {}{}", theme::pad_visible(&bars, bars_w), theme::paint_hex(theme::SUBTLE, &format!("{scale:>20}"), color)).trim_end().to_string());
    }
    out
}

/// One thing the page says.
pub(crate) enum Part {
    /// A label, what stands beside it and its color. Without a label it says
    /// more about the one before.
    Row(&'static str, String, &'static str),
    Title(&'static str, &'static str),
    /// Lines, and how many of them there is room for.
    List(Vec<String>, usize),
    Goals(Vec<crate::trail::Goal>),
    /// When, and what happened.
    Log(Vec<(String, String)>),
}

/// All the rest, most pressing first.
pub(crate) fn body(shown: &Shown, width: usize, color: bool) -> Vec<String> {
    let mut out = Vec::new();
    for part in parts(shown, width) {
        match part {
            Part::Row(label, value, hex) => row(label, &value, hex, width, color, &mut out),
            Part::Title(text, detail) => title(text, detail, color, &mut out),
            Part::List(items, most) => list(&items, most, width, color, &mut out),
            Part::Goals(goals) => goal_rows(&goals, width, color, &mut out),
            Part::Log(log) => {
                out.push(String::new());
                for (at, what) in log {
                    let room = width.saturating_sub(9).max(12);
                    for (i, line) in theme::wrap_plain(&what, room).iter().take(2).enumerate() {
                        out.push(format!("  {}  {}", theme::paint_hex(theme::SUBTLE, &format!("{:5}", if i == 0 { at.as_str() } else { "" }), color), muted(line, color)));
                    }
                }
            }
        }
    }
    out
}

fn goal_rows(goals: &[crate::trail::Goal], width: usize, color: bool, out: &mut Vec<String>) {
    out.push(String::new());
    let room = width.saturating_sub(5);
    for goal in goals {
        let (glyph, hex) = if goal.proven { (theme::glyph::CHECK, theme::SUCCESS) } else { ("◯", theme::MUTED) };
        let text = rows::visible(&goal.text);
        let note = rows::visible(&goal.note);
        let beside = !note.is_empty() && theme::str_width(&text) + 3 + theme::str_width(&note) <= room;
        let lines = theme::wrap_plain(&text, room);
        for (i, line) in lines.iter().enumerate() {
            let lead = if i == 0 { theme::paint_hex(hex, glyph, color) } else { " ".into() };
            let tail = if beside { format!("   {}", muted(&note, color)) } else { String::new() };
            out.push(format!("  {lead}  {}{tail}", theme::paint_hex(theme::TEXT, line, color)));
        }
        if !beside && !note.is_empty() {
            out.push(format!("     {}", muted(&theme::truncate_visible(&note, room), color)));
        }
    }
}

/// The same in a live session.
pub(crate) fn say(shown: &Shown) {
    use crate::live::page as md;
    md::heading(&shown.face.goal, &shown.face.time(shown.at));
    let mut rows: Vec<(&str, String)> = Vec::new();
    for part in parts(shown, usize::MAX) {
        if let Part::Row(label, value, _) = part {
            rows.push((label, rows::visible(&value)));
            continue;
        }
        md::facts(&std::mem::take(&mut rows));
        match part {
            Part::Row(..) => {}
            Part::Title(text, detail) if detail.is_empty() => md::say(&format!("### {text}")),
            Part::Title(text, detail) => md::say(&format!("### {text}\n\n{}", md::line(detail))),
            Part::List(items, _) => md::items(&items.iter().map(|item| (String::new(), String::new(), rows::visible(item))).collect::<Vec<_>>()),
            Part::Goals(goals) => {
                md::say("### Goals");
                md::table(&["Goal", "State", ""], &goals.iter().map(|g| vec![rows::visible(&g.text), if g.proven { "proven" } else { "open" }.to_string(), rows::visible(&g.note)]).collect::<Vec<_>>());
            }
            Part::Log(log) => {
                md::say("### What happened");
                md::items(&log.into_iter().map(|(at, what)| (String::new(), at, what)).collect::<Vec<_>>());
            }
        }
    }
    md::facts(&rows);
}

fn parts(shown: &Shown, width: usize) -> Vec<Part> {
    let mission = shown.mission;
    let mut out = Vec::new();

    // Now.
    let now = match mission.status.as_str() {
        "done" => "Finished: every goal is proven".to_string(),
        "impossible" => format!("Judged impossible: {}", mission.outcome.trim()),
        "stopped" => "Stopped".to_string(),
        "paused" => "Paused".to_string(),
        _ => match &shown.now {
            Some((what, secs)) if *secs >= 2 => format!("{what} · {}", m::short_duration(*secs as i64)),
            Some((what, _)) => what.clone(),
            None if mission.status == "blocked" => "Waiting".to_string(),
            None => "Between turns: send a message to go on".to_string(),
        },
    };
    let now_hex = if matches!(mission.status.as_str(), "impossible" | "stopped" | "paused") { theme::WARNING } else { theme::TEXT };
    out.push(Part::Row("Now", now, now_hex));

    // Needs you.
    for (i, item) in shown.items.iter().take(3).enumerate() {
        let r = rows::Row::new(item, shown.at);
        let what = if r.consequence.is_empty() { r.action } else { format!("{} · {}", r.action, r.consequence) };
        out.push(Part::Row(if i == 0 { "Needs you" } else { "" }, what, theme::WARNING));
    }
    if shown.items.len() > 3 {
        out.push(Part::Row("", format!("+{} more in the inbox", shown.items.len() - 3), theme::MUTED));
    }

    // The goals.
    if !shown.face.goals.is_empty() {
        out.push(Part::Goals(shown.face.goals.clone()));
    }

    // What stands between them and the end.
    if let Some(audit) = mission.autonomy.audits.last().filter(|a| a.verdict != "met" && mission.is_live()) {
        use crate::autonomy::audit::AssertionResult;
        out.push(Part::Title("Still missing", "from the last check by a second agent"));
        let failed = audit.assertions.iter().filter(|a| a.result != AssertionResult::Passed).map(|a| {
            let what = if a.expect.is_empty() { &a.evidence } else { &a.expect };
            format!("{} {}", if a.result == AssertionResult::Failed { "Failed:" } else { "Not tested:" }, if what.is_empty() { a.id.as_str() } else { what })
        });
        // The two kinds above stand among the missing too, in Meccha's words.
        let named = audit.missing.iter().filter(|g| !g.starts_with("auditor: ") && !g.starts_with("omitted requirement: ")).cloned();
        let gaps: Vec<String> = failed.chain(audit.omitted.iter().map(|o| format!("Left out: {o}"))).chain(named).collect();
        out.push(Part::List(if gaps.is_empty() { vec![pluralize(audit.gaps, "gap")] } else { gaps }, 5));
    }

    // What happened, newest first.
    let log: Vec<(String, String)> = mission.ext.log.iter().rev().filter_map(|e| Some((m::clock(&e.at), happened(mission, e)?))).take(8).collect();
    if !log.is_empty() {
        out.push(Part::Log(log));
    }

    let decisions = &mission.ext.decisions;
    if !decisions.is_empty() {
        out.push(Part::Title("Decided without you", "/mission decisions"));
        let rows: Vec<String> = decisions
            .iter()
            .rev()
            .map(|d| format!("{} → {}{}", d.question, d.decision, if d.overruled.is_empty() { String::new() } else { format!(" · overruled: {}", d.overruled) }))
            .collect();
        out.push(Part::List(rows, 4));
    }

    // What Meccha measured itself.
    let measured = &mission.measured;
    if measured.tool_calls > 0 || !measured.checks.is_empty() || mission.sealed_checks > 0 {
        out.push(Part::Title("Measured", "by Meccha, not claimed"));
        let mut rows: Vec<String> = Vec::new();
        if let Some((progress, age)) = measured.last_progress.as_ref().and_then(|p| Some((p, crate::harness::progress_age(p, shown.at)?))) {
            // `C2 met` names the goal, not its id.
            let what = mission.criteria.iter().find(|c| !c.id.is_empty() && progress.what == format!("{} met", c.id)).map_or(progress.what.clone(), |c| format!("proven: {}", c.text));
            rows.push(format!("Last progress {age}: {what}"));
        }
        rows.extend(measured.tests.iter().rev().take(4).map(|t| format!("{}: {}, {} of {} runs passed", t.command, if t.last_exit == Some(0) { "passes" } else { "fails" }, t.passes, t.runs)));
        let mut work = vec![pluralize(measured.tool_calls as usize, "step")];
        if measured.commands_run > 0 {
            work.push(format!("{} ({} failed)", pluralize(measured.commands_run as usize, "command"), measured.commands_failed));
        }
        if !measured.files_changed.is_empty() {
            work.push(format!("{} changed", pluralize(measured.files_changed.len(), "file")));
        }
        rows.push(work.join(" · "));
        rows.extend(measured.protected_edits.iter().rev().take(4).map(|e| format!("Look at {}: a {} file was edited", e.path, e.kind)));
        rows.extend(measured.criteria_removed.iter().rev().take(3).map(|r| format!("Goal removed: {r}")));
        if mission.sealed_checks > 0 {
            rows.push(format!("{} the agent cannot see, run at the end", pluralize(mission.sealed_checks, "check")));
        }
        out.push(Part::List(rows, 14));
    }

    // The plan.
    let mut plan: Vec<(&'static str, String)> = Vec::new();
    let goal = mission.goal.trim();
    if theme::str_width(goal) > theme::str_width(&shown.face.goal) || theme::str_width(goal) > width.saturating_sub(24) {
        plan.push(("In full", goal.to_string()));
    }
    if let Some(charter) = &mission.ext.charter {
        if let Some(pace) = m::pace_line(mission) {
            plan.push(("Budget", pace));
        }
        for (label, value) in [("Estimate", &charter.estimate), ("Stops when", &charter.stop_rule), ("Not doing", &charter.non_goals.join(" · ")), ("Judged by", &charter.oracles.join(" · "))] {
            if !value.is_empty() {
                plan.push((label, value.clone()));
            }
        }
        if !charter.metric.is_empty() {
            plan.push(("Metric", format!("{} ({})", charter.metric, if charter.metric_goal == "min" { "lower is better" } else { "higher is better" })));
        }
        if !charter.mode.is_empty() {
            let cycle = mission.ext.org.as_ref().map(|o| format!(" · cycle {}", o.cycle)).unwrap_or_default();
            plan.push(("Mode", format!("{}{cycle} · /org", charter.mode)));
        }
    }
    if mission.ext.unattended {
        plan.push(("Questions", "decided at once, without you".into()));
    }
    if attention::session_dir().is_some_and(|dir| m::grants::commands_allowed(mission, &dir)) {
        plan.push(("Commands", "run in this project without asking".into()));
    }
    for (place, to) in attention::session_dir().map(|dir| m::grants::sends(mission, &dir)).unwrap_or_default() {
        let to = if to.is_empty() { String::new() } else { format!(" to {to}") };
        plan.push(("May send", theme::reveal_controls(&format!("{}{to}, without asking · /mission sending off", crate::tools::browser::site_name(&place)))));
    }
    if mission.ext.tighten && mission.is_live() {
        plan.push(("Finishing", "wrapping up what is in flight, then the report".into()));
    }
    let lines: Vec<&str> = mission.ext.lines.iter().filter(|l| l.status == "active").map(|l| l.name.as_str()).collect();
    if !lines.is_empty() {
        plan.push(("Lines", lines.join(" · ")));
    }
    if !mission.ext.best.is_empty() {
        plan.push(("Best so far", mission.ext.best.clone()));
    }
    if mission.status != "done" {
        for (label, items) in [("Next", &mission.next_steps), ("Blocked by", &mission.blockers)] {
            if !items.is_empty() {
                plan.push((label, items.iter().take(5).cloned().collect::<Vec<_>>().join(" · ")));
            }
        }
    }
    if !plan.is_empty() {
        out.push(Part::Title("Plan", if mission.ext.charter.as_ref().is_some_and(|c| c.history.iter().any(|h| h.by == "user")) { "changed by you" } else { "" }));
        for (label, value) in plan {
            out.push(Part::Row(label, value, theme::TEXT));
        }
    }
    out
}

fn list(items: &[String], most: usize, width: usize, color: bool, out: &mut Vec<String>) {
    let room = width.saturating_sub(4).max(12);
    for item in items.iter().take(most) {
        for (i, line) in theme::wrap_plain(&rows::visible(item), room).iter().take(3).enumerate() {
            let lead = if i == 0 { muted(theme::glyph::DOT, color) } else { " ".into() };
            out.push(format!("  {lead} {}", theme::paint_hex(theme::TEXT, line, color)));
        }
    }
    if items.len() > most {
        out.push(format!("    {}", muted(&format!("+{} more", items.len() - most), color)));
    }
}

/// One entry of the mission's log as a person says it, without the ids the
/// agents use. `None` for what the rows above already say.
fn happened(mission: &Mission, entry: &m::LogEntry) -> Option<String> {
    let held = |text: &str| {
        let id = text.trim_start_matches("held action ").split_whitespace().next().unwrap_or("");
        mission.ext.held.iter().find(|h| h.id == id).map(|h| h.summary.trim_matches('`').to_string())
    };
    let known = |w: &str| {
        let w = w.trim_end_matches(':');
        mission.ext.questions.iter().any(|q| q.id == w) || mission.ext.decisions.iter().any(|d| d.id == w) || mission.ext.held.iter().any(|h| h.id == w)
    };
    let text = entry.text.trim();
    let text = match text.split_once(char::is_whitespace) {
        Some((first, rest)) if known(first) => rest.trim_start(),
        _ => text,
    };
    let line = match entry.kind.as_str() {
        "steer" | "quick" => format!("You: {}", m::said(text)),
        // The first message is the mission itself.
        "message" if mission.goal.trim().starts_with(text.trim_end_matches('…')) => return None,
        "message" => format!("You: {text}"),
        "answer" => format!("You answered: {text}"),
        "overrule" => format!("You overruled: {text}"),
        "control" => format!("You: {text}"),
        "approved" => format!("You allowed {}", held(text).unwrap_or_else(|| text.to_string())),
        "denied" => format!("You denied {}", held(text).unwrap_or_else(|| text.to_string())),
        "held" => format!("Held for you: {}", held(&entry.text).unwrap_or_else(|| text.to_string())),
        "question" => format!("Asked: {text}"),
        "assumption" | "decision" => format!("Decided: {text}"),
        "charter" => format!("Plan: {}", text.split_once(": ").map_or(text, |(_, change)| change)),
        _ => text.to_string(),
    };
    Some(rows::visible(&line))
}

/// What the page leaves for its caller to do.
#[derive(Clone, Debug, Default)]
pub(crate) struct Left {
    pub commands: Vec<String>,
    /// Open the first thing that needs you.
    pub open: Option<Item>,
}

/// The page over a session's own mission.
pub(crate) struct MissionPage {
    pub left: Left,
    color: bool,
    turn_running: bool,
    cwd: std::path::PathBuf,
    watch: Watch,
    moving: bool,
    top: usize,
    height: usize,
    lines: usize,
    first: Option<Item>,
    live: bool,
    paused: bool,
    /// `s` was pressed: the next one stops the mission.
    stopping: bool,
    notice: String,
    /// The message being typed to the mission.
    say: Option<String>,
    changes: Option<page::Text>,
}

impl MissionPage {
    pub fn new(turn_running: bool, cwd: &std::path::Path, color: bool) -> Self {
        Self {
            left: Left::default(),
            color,
            turn_running,
            cwd: cwd.to_path_buf(),
            watch: Watch::default(),
            moving: false,
            top: 0,
            height: 10,
            lines: 0,
            first: None,
            live: false,
            paused: false,
            stopping: false,
            notice: String::new(),
            say: None,
            changes: None,
        }
    }

    fn rows_for(&mut self, shown: &Shown, width: usize, height: usize) -> Vec<String> {
        let color = self.color;
        self.live = shown.mission.is_live();
        self.paused = shown.mission.status == "paused";
        self.first = shown.items.first().cloned();
        let mut out = head(shown, Some(&mut self.watch), width, color);
        self.moving = self.watch.playing();
        out.push(String::new());
        let body = body(shown, width, color);
        self.lines = body.len();
        self.height = height.saturating_sub(out.len() + 3).max(1);
        self.top = self.top.min(crate::viewer::pager::max_top(self.lines, self.height));
        out.extend(body.into_iter().skip(self.top).take(self.height));
        out.truncate(height.saturating_sub(3));
        out.resize(height.saturating_sub(2), String::new());
        if let Some(say) = &self.say {
            // The end of a long message stays in sight.
            let room = width.saturating_sub(6);
            let skip = theme::str_width(say).saturating_sub(room);
            let mut cut = 0;
            let tail: String = say.chars().skip_while(|c| { let hide = cut < skip; cut += theme::str_width(&c.to_string()); hide }).collect();
            out.push(format!("  {} {}▏", theme::paint_hex(theme::WARNING, theme::glyph::POINTER, color), rows::visible(&tail)));
            out.push(page::footer(&[("enter", "send"), ("esc", "back")], width, color));
            return out;
        }
        out.push(if self.notice.is_empty() { String::new() } else { format!("  {}", theme::paint_hex(theme::WARNING, &self.notice, color)) });
        let mut keys: Vec<(&str, &str)> = Vec::new();
        if self.first.is_some() {
            keys.push(("enter", "see what needs you"));
        }
        if self.live && self.turn_running {
            keys.push(("t", "tell it something"));
        }
        if self.live {
            keys.extend([("p", "pause"), ("s", "stop")]);
        } else if self.paused {
            keys.extend([("p", "resume"), ("s", "stop")]);
        }
        keys.push(("d", "changes"));
        keys.push(("esc", "back"));
        if self.lines > self.height {
            keys.push(("↑↓", "scroll"));
        }
        out.push(page::footer(&keys, width, color));
        out
    }

    /// Do `control` now when a turn runs, else once the page has closed.
    /// False closes the page.
    fn control(&mut self, control: Control, word: &str, said: &str) -> bool {
        if self.turn_running {
            m::control(m::MAIN, control);
            self.notice = said.to_string();
            return true;
        }
        self.left.commands.push(format!("/mission {word}"));
        false
    }

    fn changes(&self) -> Result<page::Text, String> {
        let mission = attention::session_mission().ok_or("No mission")?;
        let base = crate::review::mission_base(&self.cwd, &mission).ok_or("Its starting commit is not known here")?;
        let review = crate::review::collect(&self.cwd, &base, "the mission began").map_err(|e| format!("{e:#}"))?;
        if review.files.is_empty() {
            return Err("Nothing changed yet".into());
        }
        let width = crate::viewer::term::size().0.saturating_sub(1).max(20);
        Ok(page::Text::new(&format!("Changes · {}", crate::review::summary(&review)), crate::review::file_rows(&review, width, self.color), self.color))
    }
}

/// What needs you in the session's own mission.
pub(crate) fn own_items() -> Vec<Item> {
    attention::items().into_iter().filter(|i| i.needs_you() && i.mission.is_empty() && !i.elsewhere).collect()
}

impl Page for MissionPage {
    fn rows(&mut self, width: usize, height: usize) -> Vec<String> {
        if let Some(changes) = &mut self.changes {
            return changes.rows(width, height);
        }
        let Some(mission) = attention::session_mission() else {
            let mut out = vec!["  No mission".to_string()];
            out.resize(height.saturating_sub(1), String::new());
            out.push(page::footer(&[("esc", "back")], width, self.color));
            return out;
        };
        let face = Face::of(&mission, "", &self.cwd.display().to_string()).at_rest(!self.turn_running);
        let now = self.turn_running.then(crate::trail::doing).flatten();
        self.rows_for(&Shown { mission: &mission, face, items: own_items(), now, at: Utc::now() }, width, height)
    }

    fn key(&mut self, key: Key) -> bool {
        if let Some(changes) = &mut self.changes {
            if !changes.key(key) {
                self.changes = None;
            }
            return true;
        }
        if let Some(say) = &mut self.say {
            match key {
                Key::Enter => {
                    let text = std::mem::take(say).trim().to_string();
                    self.say = None;
                    if !text.is_empty() {
                        crate::input::steer(&text);
                        self.notice = "Sent · it reads it at its next step".into();
                    }
                }
                Key::Esc | Key::Ctrl('c') => self.say = None,
                Key::Backspace => {
                    say.pop();
                }
                Key::Ctrl('u') => say.clear(),
                Key::Char(c) => say.push(c),
                Key::Paste(text) => say.push_str(&text),
                _ => {}
            }
            return true;
        }
        let stopping = std::mem::take(&mut self.stopping);
        self.notice.clear();
        if let Some(top) = page::scrolled(&key, self.top, self.lines, self.height) {
            self.top = top;
            return true;
        }
        match key {
            key if page::closes(&key) => return false,
            Key::Enter if self.first.is_some() => {
                self.left.open = self.first.clone();
                return false;
            }
            Key::Char('t') if self.live && self.turn_running => self.say = Some(String::new()),
            Key::Char('p') if self.paused => return self.control(Control::Resume, "resume", "Resuming"),
            Key::Char('p') if self.live => return self.control(Control::Pause, "pause", "Pausing after this step"),
            Key::Char('s') if (self.live || self.paused) && stopping => return self.control(Control::Stop, "stop", "Stopping · the report follows"),
            Key::Char('s') if self.live || self.paused => {
                self.stopping = true;
                self.notice = "Press s again to stop the mission; it ends with a report".into();
            }
            Key::Char('d') => match self.changes() {
                Ok(text) => self.changes = Some(text),
                Err(why) => self.notice = why,
            },
            _ => {}
        }
        true
    }

    fn next_look(&self) -> Option<Duration> {
        if self.changes.is_some() {
            return None;
        }
        Some(if self.moving { Duration::from_millis(40) } else { Duration::from_secs(1) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mission() -> Mission {
        let mut mission = Mission::new("Build a cache layer for the parser\nand keep it small");
        mission.criteria = vec![crate::harness::Criterion::new("Pick a store"), crate::harness::Criterion::new("Parser is 2x faster")];
        mission.criteria[1].status = "done".into();
        mission.ext.held.push(m::HeldAction { id: "h10df6d20".into(), summary: "`git push origin main`".into(), status: "pending".into(), ..Default::default() });
        for (kind, by, text) in [("held", "harness", "h10df6d20 `git push origin main`: pushes to a remote"), ("steer", "user", "also measure memory use"), ("approved", "user", "held action h10df6d20")] {
            mission.ext.record(kind, by, text);
        }
        mission
    }

    #[test]
    fn what_needs_you_comes_before_the_plan_and_no_id_is_shown() {
        let mission = mission();
        let item = Item { id: "h:1".into(), kind: attention::Kind::Held, tool: "Bash".into(), title: "git push origin main".into(), detail: "git push origin main".into(), reason: "pushes to a remote".into(), ..Default::default() };
        let shown = Shown { mission: &mission, face: Face::of(&mission, "", ""), items: vec![item], now: Some(("Running the parser benchmark".into(), 40)), at: Utc::now() };
        for width in [40, 60, 99, 140] {
            let lines = [head(&shown, None, width, false), body(&shown, width, false)].concat();
            assert!(lines.iter().all(|l| theme::str_width(l) <= width), "{width}: {lines:#?}");
        }
        let text = body(&shown, 99, false).join("\n");
        let at = |what: &str| text.find(what).unwrap_or_else(|| panic!("{what} in {text}"));
        assert!(at("Now         Running the parser benchmark · 40s") < at("Needs you   Run git push origin main · pushes to a remote"));
        assert!(at("Needs you") < at("◯  Pick a store") && at("Pick a store") < at("You: also measure memory use"));
        assert!(at("You allowed git push origin main") < at("In full"));
        assert!(text.contains("◯  Parser is 2x faster   said to be done, not proven"), "{text}");
        assert!(!text.contains("h10df6d20"), "{text}");
    }

    #[test]
    fn the_page_fits_and_stops_only_when_asked_twice() {
        let mission = mission();
        let shown = Shown { mission: &mission, face: Face::of(&mission, "", ""), items: vec![], now: None, at: Utc::now() };
        let mut page = MissionPage::new(false, std::path::Path::new("/w"), false);
        for (w, h) in [(40, 12), (60, 26), (99, 34)] {
            let rows = page.rows_for(&shown, w, h);
            assert_eq!(rows.len(), h);
            assert!(rows.iter().all(|r| theme::str_width(r) <= w), "{rows:#?}");
        }
        assert!(page.key(Key::Char('s')) && page.left.commands.is_empty() && page.notice.contains("again"));
        assert!(page.key(Key::Down) && page.key(Key::Char('s')) && page.left.commands.is_empty(), "another key in between takes it back");
        assert!(!page.key(Key::Char('s')));
        assert_eq!(page.left.commands, ["/mission stop"]);
    }
}
