//! Ambient status: the window title and, on terminals that implement it,
//! the tab ring and Windows taskbar progress (ConEmu's OSC 9;4). They cost
//! no attention until glanced at and stay visible while other windows
//! cover the terminal.
//!
//! - `✻ refactor the parser · meccha` while a turn runs (only once it has
//!   run 2 s, so a quick turn never flickers the title);
//! - `? 1 needs you · meccha` while something waits on the user;
//! - `✓ done in 4m 12s · meccha` after a long turn ended while they were
//!   away, until they come back;
//! - otherwise the shell's own title, pushed (`CSI 22;0t`) the first time
//!   Meccha changes it and popped (`CSI 23;0t`) when idle, on exit and on
//!   `ctrl+z`.
//!
//! Progress (`terminal.progress`: `auto` sends it only to Windows Terminal,
//! Ghostty and ConEmu, since iTerm2 reads OSC 9 as a notification):
//! indeterminate while a turn runs, the observed share of a mission's
//! criteria (`2 of 5 met` → 40%), the warning colour while something
//! needs the user, the error colour after a failed turn, hidden when idle.
//!
//! Pure parts ([`compute`], [`title_bytes`], [`progress_bytes`]) are tested
//! byte for byte; [`apply`] writes only when the wanted state changed.

use serde::{Deserialize, Serialize};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// `"terminal": {"title": true, "progress": "auto"}` in settings.json.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct TerminalSettings {
    pub title: Option<bool>,
    /// `auto` (default), `on`, `off`.
    pub progress: Option<String>,
}

impl TerminalSettings {
    pub fn merge(&mut self, other: TerminalSettings) {
        if other.title.is_some() {
            self.title = other.title;
        }
        if other.progress.is_some() {
            self.progress = other.progress;
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Progress {
    Hidden,
    /// 0–100.
    Value(u8),
    Indeterminate,
    Warning(u8),
    Error(u8),
}

/// What the title and progress should show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wanted {
    /// `None`: the user's own title.
    pub title: Option<String>,
    pub progress: Progress,
}

/// Inputs to [`compute`].
#[derive(Clone, Debug, Default)]
pub struct Facts {
    /// A turn runs: its label (session title or prompt) and how long.
    pub turn: Option<(String, Duration)>,
    pub needs_you: usize,
    /// A long turn ended while the user was away, not yet acknowledged.
    pub done_while_away: Option<Duration>,
    /// The last turn failed (until the next turn or key).
    pub failed: bool,
    /// A live mission's criteria: (met, total).
    pub criteria: Option<(usize, usize)>,
}

/// Turns shorter than this never touch the title.
pub const TITLE_AFTER: Duration = Duration::from_secs(2);

fn label(text: &str, max: usize) -> String {
    let flat = crate::alerts::osc_text(text, 200);
    if flat.chars().count() <= max {
        flat
    } else {
        let cut: String = flat.chars().take(max.saturating_sub(1)).collect();
        format!("{}…", cut.trim_end())
    }
}

pub fn compute(f: &Facts) -> Wanted {
    let share = f.criteria.filter(|(_, total)| *total > 0).map(|(met, total)| ((met * 100) / total).min(100) as u8);
    let turn = f.turn.as_ref().filter(|(_, d)| *d >= TITLE_AFTER);
    let title = if f.needs_you > 0 {
        Some(format!("? {} need{} you · meccha", f.needs_you, if f.needs_you == 1 { "s" } else { "" }))
    } else if let Some((text, _)) = turn {
        Some(format!("✻ {} · meccha", label(text, 48)))
    } else if let Some(took) = f.done_while_away {
        Some(format!("✓ done in {} · meccha", crate::mission::short_duration(took.as_secs() as i64)))
    } else {
        None
    };
    let progress = if f.needs_you > 0 {
        Progress::Warning(share.unwrap_or(100))
    } else if turn.is_some() {
        share.map(Progress::Value).unwrap_or(Progress::Indeterminate)
    } else if f.failed {
        Progress::Error(100)
    } else {
        Progress::Hidden
    };
    Wanted { title, progress }
}

/// Push the user's title (once), then set ours with OSC 2.
pub fn title_bytes(title: &str, push: bool) -> String {
    let mut out = String::new();
    if push {
        out.push_str("\x1b[22;0t");
    }
    out.push_str(&format!("\x1b]2;{}\x07", crate::alerts::osc_text(title, 120)));
    out
}

/// Pop back to the user's title.
pub const POP_TITLE: &str = "\x1b[23;0t";

/// OSC 9;4: `0` hide, `1` value, `2` error, `3` indeterminate, `4` warning.
pub fn progress_bytes(progress: Progress, tmux: bool) -> String {
    let seq = match progress {
        Progress::Hidden => "\x1b]9;4;0;0\x07".to_string(),
        Progress::Value(v) => format!("\x1b]9;4;1;{v}\x07"),
        Progress::Error(v) => format!("\x1b]9;4;2;{v}\x07"),
        Progress::Indeterminate => "\x1b]9;4;3;0\x07".to_string(),
        Progress::Warning(v) => format!("\x1b]9;4;4;{v}\x07"),
    };
    if tmux {
        crate::alerts::tmux_wrap(&seq)
    } else {
        seq
    }
}

// ── Process state ───────────────────────────────────────────────────────

#[derive(Default)]
struct Status {
    title_on: bool,
    progress_on: bool,
    tmux: bool,
    /// Our title is showing (the user's is pushed).
    pushed: bool,
    shown: Option<Wanted>,
    turn: Option<(String, Instant)>,
    failed: bool,
    done_while_away: Option<Duration>,
    returns_at_done: u64,
}

static STATUS: Mutex<Option<Status>> = Mutex::new(None);

/// Configure from settings and the detected terminal (REPL start).
pub fn configure(settings: &TerminalSettings, terminal: &crate::alerts::Terminal) {
    use std::io::IsTerminal as _;
    let tty = std::io::stdout().is_terminal();
    let progress_on = match settings.progress.as_deref() {
        Some("on") => true,
        Some("off") => false,
        _ => terminal.progress,
    };
    *STATUS.lock().unwrap_or_else(|p| p.into_inner()) = Some(Status {
        title_on: tty && settings.title.unwrap_or(true),
        progress_on: tty && progress_on,
        tmux: terminal.tmux,
        ..Default::default()
    });
}

fn with_status<T>(f: impl FnOnce(&mut Status) -> T) -> Option<T> {
    STATUS.lock().unwrap_or_else(|p| p.into_inner()).as_mut().map(f)
}

pub fn turn_started(label: &str) {
    with_status(|s| {
        s.turn = Some((label.to_string(), Instant::now()));
        s.failed = false;
        s.done_while_away = None;
    });
}

/// The turn ended; `away_done` when a long turn ended while the user was
/// not present (the title says so until they return).
pub fn turn_ended(failed: bool, away_done: Option<Duration>) {
    with_status(|s| {
        s.turn = None;
        s.failed = failed;
        s.done_while_away = away_done;
        s.returns_at_done = crate::presence::returns();
    });
}

/// Apply what `facts_now` wants (the watcher calls this every tick).
pub fn apply(needs_you: usize, criteria: Option<(usize, usize)>) {
    let bytes = with_status(|s| {
        if !s.title_on && !s.progress_on {
            return String::new();
        }
        // Coming back acknowledges a finished turn and an error.
        if s.done_while_away.is_some() && crate::presence::returns() != s.returns_at_done {
            s.done_while_away = None;
        }
        if s.failed && crate::presence::idle() < Duration::from_secs(1) && s.turn.is_none() {
            s.failed = false;
        }
        let facts = Facts {
            turn: s.turn.as_ref().map(|(l, at)| (l.clone(), at.elapsed())),
            needs_you,
            done_while_away: s.done_while_away,
            failed: s.failed,
            criteria,
        };
        let wanted = compute(&facts);
        if s.shown.as_ref() == Some(&wanted) {
            return String::new();
        }
        let mut out = String::new();
        let before = s.shown.clone().unwrap_or(Wanted { title: None, progress: Progress::Hidden });
        if s.title_on && before.title != wanted.title {
            match &wanted.title {
                Some(title) => {
                    out.push_str(&title_bytes(title, !s.pushed));
                    s.pushed = true;
                }
                None if s.pushed => {
                    out.push_str(POP_TITLE);
                    s.pushed = false;
                }
                None => {}
            }
        }
        if s.progress_on && before.progress != wanted.progress {
            out.push_str(&progress_bytes(wanted.progress, s.tmux));
        }
        s.shown = Some(wanted);
        out
    })
    .unwrap_or_default();
    crate::alerts::write_terminal(&bytes);
}

/// The bytes that put the user's title back and hide progress (exit,
/// suspend, signals). Empty when Meccha changed neither.
pub fn restore_sequence() -> String {
    with_status(|s| {
        let mut out = String::new();
        if s.pushed {
            out.push_str(POP_TITLE);
            s.pushed = false;
        }
        if s.progress_on && s.shown.as_ref().is_some_and(|w| w.progress != Progress::Hidden) {
            out.push_str(&progress_bytes(Progress::Hidden, s.tmux));
        }
        s.shown = None;
        out
    })
    .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_quick_turn_never_touches_the_title() {
        let quick = Facts { turn: Some(("fix the typo".into(), Duration::from_millis(1500))), ..Default::default() };
        assert_eq!(compute(&quick), Wanted { title: None, progress: Progress::Hidden });
        let long = Facts { turn: Some(("refactor the parser".into(), Duration::from_secs(3))), ..Default::default() };
        assert_eq!(compute(&long), Wanted { title: Some("✻ refactor the parser · meccha".into()), progress: Progress::Indeterminate });
        assert_eq!(compute(&Facts::default()), Wanted { title: None, progress: Progress::Hidden });
    }

    #[test]
    fn needs_you_done_and_mission_share() {
        let f = Facts { needs_you: 1, turn: Some(("x".into(), Duration::from_secs(60))), criteria: Some((2, 5)), ..Default::default() };
        assert_eq!(compute(&f), Wanted { title: Some("? 1 needs you · meccha".into()), progress: Progress::Warning(40) });
        let f = Facts { turn: Some(("x".into(), Duration::from_secs(60))), criteria: Some((2, 5)), ..Default::default() };
        assert_eq!(compute(&f).progress, Progress::Value(40));
        let f = Facts { done_while_away: Some(Duration::from_secs(252)), ..Default::default() };
        assert_eq!(compute(&f).title.unwrap(), "✓ done in 4m · meccha");
        let f = Facts { failed: true, ..Default::default() };
        assert_eq!(compute(&f).progress, Progress::Error(100));
    }

    #[test]
    fn title_and_progress_bytes() {
        assert_eq!(title_bytes("✻ x · meccha", true), "\x1b[22;0t\x1b]2;✻ x · meccha\x07");
        assert_eq!(title_bytes("a\x07b", false), "\x1b]2;ab\x07");
        assert_eq!(progress_bytes(Progress::Indeterminate, false), "\x1b]9;4;3;0\x07");
        assert_eq!(progress_bytes(Progress::Value(40), false), "\x1b]9;4;1;40\x07");
        assert_eq!(progress_bytes(Progress::Warning(40), false), "\x1b]9;4;4;40\x07");
        assert_eq!(progress_bytes(Progress::Error(100), false), "\x1b]9;4;2;100\x07");
        assert_eq!(progress_bytes(Progress::Hidden, false), "\x1b]9;4;0;0\x07");
        assert_eq!(progress_bytes(Progress::Hidden, true), "\x1bPtmux;\x1b\x1b]9;4;0;0\x07\x1b\\");
    }
}
