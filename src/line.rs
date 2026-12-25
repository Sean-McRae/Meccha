//! The line above the prompt: the one living instrument of the screen, and
//! the row over it that says what is being done.
//!
//! At rest it is a plain rule with the mode written into it. While Meccha
//! works a glow travels along it; when it is known how far things are it
//! fills; when something needs the person it turns amber and stands still.
//! Everything here is a function of time that returns cells
//! (`crate::bottom` draws them); `crate::motion` says what may move.

use crate::motion;
use crate::theme::{self, color::to_hex, Depth};
use meccha_stage::ease;
use std::time::{Duration, Instant};

/// What the line says.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) enum State {
    #[default]
    Rest,
    Working {
        since: Instant,
    },
    /// This part of what there is to do is done; it was `from` until `at`.
    /// The glow travels over the rest.
    Filled {
        since: Instant,
        from: f32,
        to: f32,
        at: Instant,
    },
    /// Something waits for the person.
    Needs {
        since: Instant,
    },
    /// A pause that ends at `until`: the line runs out with it.
    Retry {
        from: Instant,
        until: Instant,
    },
    Done {
        at: Instant,
        good: bool,
    },
    /// The microphone is open: the line is the ground the voice rises from.
    Voice {
        opened: Instant,
        /// When something was last heard.
        spoke: Instant,
    },
    /// The microphone is closed and the last words are being worked out.
    Finishing {
        since: Instant,
    },
}

/// One pass of the glow.
const PASS: Duration = Duration::from_millis(1600);
/// Half of the glow's width.
const REACH: f32 = 7.0;
/// Something that is sent runs along the line once.
const GLINT: Duration = Duration::from_millis(240);
const WIDEN: Duration = Duration::from_millis(240);
const FADE: Duration = Duration::from_millis(400);
/// Silence that dims the line under a voice.
const SILENT: Duration = Duration::from_secs(5);
/// Tones between the line's own color and the brightest.
const TONES: u8 = 5;

/// The state and what passes over it, as the prompt keeps them.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Line {
    pub state: State,
    /// When something was sent (to the right) or taken in by the model (to
    /// the left).
    pub glint: Option<(Instant, bool)>,
}

/// A cell: how bright (0 to [`TONES`]) in which color, and whether it is a
/// heavy stroke.
#[derive(Clone, Copy, PartialEq)]
struct Cell {
    role: &'static str,
    tone: u8,
    heavy: bool,
}

const PLAIN: Cell = Cell { role: theme::BRAND, tone: 0, heavy: false };

fn later(now: Instant, millis: u64) -> Option<Instant> {
    Some(now + Duration::from_millis(millis))
}

impl Line {
    pub(crate) fn new(state: State) -> Self {
        Self { state, glint: None }
    }

    /// Go on to `state`. How long something has been going on stays.
    pub(crate) fn become_(&mut self, state: State) {
        use State::*;
        match (self.state, state) {
            (Working { .. }, Working { .. }) | (Needs { .. }, Needs { .. }) => {}
            (Filled { to, .. }, Filled { to: next, .. }) if to == next => {}
            (Filled { since, to: from, .. }, Filled { to, at, .. }) => self.state = Filled { since, from, to, at },
            (Working { since }, Filled { from, to, at, .. }) => self.state = Filled { since, from, to, at },
            (Filled { since, .. }, Working { .. }) => self.state = Working { since },
            // An end plays out.
            (Done { .. }, Rest) => {}
            (Retry { until, .. }, Retry { until: next, .. }) if until == next => {}
            _ => self.state = state,
        }
    }

    /// A key was pressed: nothing that plays once goes on.
    pub(crate) fn settle(&mut self) {
        self.glint = None;
        if matches!(self.state, State::Done { .. }) {
            self.state = State::Rest;
        }
    }

    /// `width` cells at `now`, painted, with `label` written into the right
    /// part, and when they change next. `role`: the line's own color.
    pub(crate) fn draw(&self, width: usize, role: &str, label: Option<(&str, &str)>, color: bool, now: Instant) -> (String, Option<Instant>) {
        /// Cells right of the label, and left of it at least.
        const TAIL: usize = 5;
        if motion::screen_reader() {
            // Read aloud a line is noise.
            return (label.map_or_else(String::new, |(text, tint)| theme::paint_hex(tint, text, color)), None);
        }
        let few = !color || theme::monochrome() || theme::depth() == Depth::Ansi16;
        let (mut cells, mut next) = self.cells(width, few, now);
        if let Some((at, back)) = self.glint.filter(|(at, _)| motion::travels() && now < *at + GLINT) {
            let t = ease::progress(at, now, GLINT);
            glow(&mut cells, if back { 1.0 - t } else { t }, 5.0, theme::BRAND, few);
            next = next.into_iter().chain(later(now, 40)).min();
        }
        let row = match label {
            Some((text, tint)) if theme::str_width(text) + 2 + 2 * TAIL <= width => {
                let left = width - theme::str_width(text) - 2 - TAIL;
                format!("{} {} {}", strokes(&cells[..left], role, color), theme::paint_hex(tint, text, color), strokes(&cells[width - TAIL..], role, color))
            }
            _ => strokes(&cells, role, color),
        };
        (row, next)
    }

    fn cells(&self, width: usize, few: bool, now: Instant) -> (Vec<Cell>, Option<Instant>) {
        let mut cells = vec![PLAIN; width];
        let whole = |cell: Cell| vec![cell; width];
        match self.state {
            State::Rest => (cells, None),
            State::Working { since } if motion::travels() => {
                let next = travel(&mut cells, since, few, now);
                (cells, next)
            }
            State::Working { since } if motion::animates() && !few => {
                // Nothing travels: the whole line breathes.
                const STEP: u64 = 400;
                let step = now.saturating_duration_since(since).as_millis() as u64 / STEP;
                let tone = [1, 2, 3, 4, 3, 2][(step % 6) as usize];
                (whole(Cell { tone, ..PLAIN }), Some(since + Duration::from_millis((step + 1) * STEP)))
            }
            State::Working { .. } => {
                for cell in cells.iter_mut().take(3) {
                    *cell = Cell { tone: TONES, heavy: true, ..PLAIN };
                }
                (cells, None)
            }
            State::Filled { since, from, to, at } => {
                let t = if motion::travels() { ease::progress(at, now, WIDEN) } else { 1.0 };
                let part = from + (to - from) * ease::out(t);
                let full = (part.clamp(0.0, 1.0) * width as f32).round() as usize;
                for cell in cells.iter_mut().take(full) {
                    *cell = Cell { tone: TONES, heavy: true, ..PLAIN };
                }
                let next = (motion::travels() && full < width).then(|| travel(&mut cells[full..], since, few, now)).flatten();
                (cells, if t < 1.0 { later(now, 40) } else { next })
            }
            State::Needs { since } => {
                let t = if motion::animates() { ease::progress(since, now, Duration::from_millis(200)) } else { 1.0 };
                let tone = (ease::out(t) * TONES as f32).round() as u8;
                (whole(Cell { role: theme::AMBER, tone, heavy: true }), (t < 1.0).then(|| later(now, 40)).flatten())
            }
            State::Retry { from, until } => {
                let left = until.saturating_duration_since(now);
                let part = left.as_secs_f32() / until.saturating_duration_since(from).as_secs_f32().max(0.001);
                for cell in cells.iter_mut().take((part.min(1.0) * width as f32).ceil() as usize) {
                    *cell = Cell { role: theme::WARNING, tone: TONES, heavy: true };
                }
                (cells, (!left.is_zero()).then(|| later(now, 1000)).flatten())
            }
            State::Voice { opened, spoke } => {
                let t = if motion::travels() { ease::progress(opened, now, Duration::from_millis(200)) } else { 1.0 };
                let open = (ease::out(t) * width as f32).round() as usize;
                let silent = now >= spoke + SILENT;
                for cell in cells.iter_mut().take(open) {
                    *cell = Cell { role: theme::MODE_VOICE, tone: if silent { 2 } else { TONES }, heavy: false };
                }
                (cells, if t < 1.0 { later(now, 40) } else { (!silent).then_some(spoke + SILENT) })
            }
            State::Finishing { since } if motion::travels() => {
                const RUN: Duration = Duration::from_millis(600);
                let passed = now.saturating_duration_since(since).as_secs_f32() / RUN.as_secs_f32();
                glow(&mut cells, 1.0 - ease::in_out(passed.fract()), 5.0, theme::MODE_VOICE, few);
                (cells, later(now, 60))
            }
            State::Finishing { .. } => (whole(Cell { role: theme::MODE_VOICE, tone: 2, heavy: false }), None),
            State::Done { .. } if !motion::animates() => (cells, None),
            State::Done { at, good } => {
                let role = if good { theme::SUCCESS } else { theme::ERROR };
                let widen = if motion::travels() && good { WIDEN } else { Duration::ZERO };
                if now < at + widen {
                    let reach = ease::out(ease::progress(at, now, widen)) * width as f32 / 2.0;
                    let middle = width as f32 / 2.0;
                    for (i, cell) in cells.iter_mut().enumerate() {
                        if (i as f32 + 0.5 - middle).abs() <= reach {
                            *cell = Cell { role, tone: TONES, heavy: true };
                        }
                    }
                    return (cells, later(now, 40));
                }
                let t = ease::progress(at + widen, now, FADE);
                let tone = ((1.0 - t) * TONES as f32).ceil() as u8;
                if t >= 1.0 || tone == 0 || (few && t > 0.5) {
                    return (cells, None);
                }
                (whole(Cell { role, tone, heavy: false }), later(now, 80))
            }
        }
    }
}

/// The cells as text.
fn strokes(cells: &[Cell], role: &str, color: bool) -> String {
        let mut out = String::new();
        let mut at = 0;
        while at < cells.len() {
            let cell = cells[at];
            let run = cells[at..].iter().take_while(|c| **c == cell).count();
            let before = at > 0 && cells[at - 1].heavy;
            let after = cells.get(at + run).is_some_and(|c| c.heavy);
            let mut text = String::new();
            for i in 0..run {
                text.push(match cell.heavy {
                    true => '━',
                    false if i == 0 && before => '╾',
                    false if i + 1 == run && after => '╼',
                    false => '─',
                });
            }
            out.push_str(&paint(cell, role, &text, color));
            at += run;
        }
        out
}

/// The glow of work that began at `since`.
fn travel(cells: &mut [Cell], since: Instant, few: bool, now: Instant) -> Option<Instant> {
    // Few colors: a stroke that steps along slowly.
    let (pass, tick) = if few { (PASS * 3, 250) } else { (PASS, 90) };
    let passed = now.saturating_duration_since(since).as_secs_f32() / pass.as_secs_f32();
    glow(cells, ease::in_out(passed.fract()), REACH, theme::BRAND, few);
    later(now, tick)
}

/// Lay a glow over the cells, `t` of the way from before the first to behind
/// the last.
fn glow(cells: &mut [Cell], t: f32, reach: f32, role: &'static str, few: bool) {
    let middle = t * (cells.len() as f32 + 2.0 * reach) - reach;
    for (i, cell) in cells.iter_mut().enumerate() {
        let near = 1.0 - (i as f32 + 0.5 - middle).abs() / reach;
        if few {
            if near > 0.65 {
                *cell = Cell { role, tone: TONES, heavy: true };
            }
        } else if near > 0.0 {
            // Bright over most of its width, soft at both ends.
            let tone = (near * 1.6 * TONES as f32).ceil().min(TONES as f32) as u8;
            if tone > cell.tone || cell.role != role {
                *cell = Cell { role, tone, heavy: near > 0.4 };
            }
        }
    }
}

fn paint(cell: Cell, role: &str, text: &str, color: bool) -> String {
    match cell.tone {
        0 => theme::paint_hex(role, text, color),
        TONES => theme::paint_hex(cell.role, text, color),
        _ if theme::monochrome() || theme::depth() == Depth::Ansi16 => theme::paint_hex(cell.role, text, color),
        tone => {
            let tone = if theme::depth() == Depth::Ansi256 { (tone / 2) * 2 + 1 } else { tone };
            let mixed = ease::mix(theme::rgb(role), theme::rgb(cell.role), tone as f32 / TONES as f32);
            theme::paint_hex(&to_hex(mixed), text, color)
        }
    }
}

/// The row over the line: what is being done, how long it has taken and how
/// to stop it.
#[derive(Clone, Debug)]
pub(crate) struct Working {
    pub label: String,
    pub started: Instant,
    /// Waiting out a failure: when the next try comes.
    pub retry: Option<Instant>,
    /// `3 of 7 done`, most important first.
    pub facts: Vec<String>,
    /// `esc to stop`; empty where no key does.
    pub stop: &'static str,
}

impl Working {
    pub(crate) fn new(label: impl Into<String>, stop: &'static str) -> Self {
        // (The row says how long it goes on, so it needs no dots.)
        Self { label: label.into(), started: Instant::now(), retry: None, facts: Vec::new(), stop }
    }

    /// The row at `now`, and when it changes next. Short of room, the facts
    /// go first (the last one before the others), then what stops it; the
    /// time stays.
    pub(crate) fn row(&self, width: usize, color: bool, now: Instant) -> (String, Option<Instant>) {
        /// Rather less of the label than no way to stop.
        const LEAST: usize = 10;
        let elapsed = now.saturating_duration_since(self.started);
        let next = |since: Instant, passed: Duration| Some(since + Duration::from_secs(passed.as_secs() + 1));
        let clock = (!motion::screen_reader()).then(|| crate::render::short_elapsed(elapsed.as_secs()));
        let mut due = clock.is_some().then(|| next(self.started, elapsed)).flatten();
        let mut when = String::new();
        if let Some(at) = self.retry {
            let left = at.saturating_duration_since(now);
            when = crate::render::retry_countdown("", (!left.is_zero()).then(|| left.as_millis().div_ceil(1000) as u64));
            due = if left.is_zero() { due } else { due.into_iter().chain(Some(at - Duration::from_secs((left.as_millis().div_ceil(1000) - 1) as u64))).min() };
        }
        let mut facts = self.facts.clone();
        let mut stop = self.stop;
        let label_w = theme::str_width(&self.label) + theme::str_width(&when);
        let (right, room) = loop {
            let mut right = facts.clone();
            right.extend(clock.clone());
            right.extend((!stop.is_empty()).then(|| stop.to_string()));
            let right = right.join(" · ");
            let room = width.saturating_sub(2 + theme::str_width(&right) + 2);
            if room >= label_w || (facts.is_empty() && (stop.is_empty() || room >= LEAST.min(label_w))) {
                break (right, room);
            }
            if facts.pop().is_none() {
                stop = "";
            }
        };
        // A retry keeps its countdown: the reason is cut.
        let label = theme::truncate_visible(&self.label, room.saturating_sub(theme::str_width(&when)));
        let used = theme::str_width(&label) + theme::str_width(&when);
        let role = if self.retry.is_some() { theme::WARNING } else { theme::TEXT };
        let gap = " ".repeat(width.saturating_sub(2 + used + theme::str_width(&right)));
        let row = format!("  {}{}{gap}{}", theme::paint_hex(role, &label, color), theme::paint_hex(theme::MUTED, &when, color), theme::paint_hex(theme::MUTED, &right, color));
        (row, due)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use meccha_stage::clean::strip;

    fn after(state: impl Fn(Instant) -> State, width: usize, millis: u64) -> (String, Option<Instant>) {
        let start = Instant::now();
        let (row, next) = Line::new(state(start)).draw(width, theme::SUBTLE, None, true, start + Duration::from_millis(millis));
        (strip(&row), next)
    }

    #[test]
    fn a_glow_travels_while_it_works_and_nothing_moves_at_rest() {
        let working = |since| State::Working { since };
        let heavy = |row: &str| row.chars().position(|c| c == '━');
        let (early, _) = after(working, 60, 500);
        let (late, next) = after(working, 60, 1100);
        assert!(heavy(&early) < heavy(&late), "{early}\n{late}");
        assert!(next.is_some());
        for row in [&early, &late] {
            assert_eq!(row.chars().count(), 60);
            assert!(row.contains('╼') && row.contains('╾'), "{row}");
        }
        assert_eq!(after(|_| State::Rest, 10, 0), ("─".repeat(10), None));
        let labelled = |width: usize| strip(&Line::default().draw(width, theme::SUBTLE, Some(("plan", theme::MODE_PLAN)), true, Instant::now()).0);
        assert_eq!(labelled(30), format!("{} plan ─────", "─".repeat(19)));
        assert_eq!(labelled(12), "─".repeat(12));
    }

    #[test]
    fn it_fills_to_what_is_done() {
        let filled = |at| State::Filled { since: at, from: 0.0, to: 0.5, at };
        assert!(after(filled, 40, 60).0.starts_with("━━"));
        assert!(after(filled, 40, 60).0.contains('─'));
        assert!(after(filled, 40, 1000).0.starts_with(&"━".repeat(20)));
        let all = |at| State::Filled { since: at, from: 0.0, to: 1.0, at };
        assert_eq!(after(all, 10, 1000), ("━".repeat(10), None));
        let mut line = Line::new(State::Filled { since: Instant::now(), from: 0.0, to: 0.5, at: Instant::now() });
        line.become_(State::Filled { since: Instant::now(), from: 0.0, to: 0.75, at: Instant::now() });
        assert!(matches!(line.state, State::Filled { from, .. } if from == 0.5));
    }

    #[test]
    fn a_retry_runs_out_and_an_end_plays_once() {
        let retry = |from| State::Retry { from, until: from + Duration::from_secs(10) };
        assert_eq!(after(retry, 10, 5000).0, "━━━━━╾────");
        assert_eq!(after(retry, 10, 10_000), ("─".repeat(10), None));
        let done = |at| State::Done { at, good: true };
        assert!(after(done, 10, 230).0.contains('━'));
        assert_eq!(after(done, 10, 2000), ("─".repeat(10), None));
        let mut line = Line::new(done(Instant::now()));
        line.settle();
        assert_eq!(line.state, State::Rest);
    }

    #[test]
    fn the_line_under_a_voice_spreads_and_dims_in_silence() {
        let start = Instant::now();
        let line = Line::new(State::Voice { opened: start, spoke: start });
        let at = |millis: u64| line.draw(40, theme::SUBTLE, None, true, start + Duration::from_millis(millis));
        let runs = |row: &str| row.matches("[38;").count();
        assert_eq!(runs(&at(60).0), 2, "part of it is open: {:?}", at(60).0);
        assert_eq!(runs(&at(1000).0), 1);
        assert_eq!(at(1000).1, Some(start + SILENT));
        assert_ne!(at(1000).0, at(6000).0);
        assert_eq!(at(6000).1, None);
    }

    #[test]
    fn a_frame_is_a_few_hundred_bytes_at_most() {
        let start = Instant::now();
        let line = Line::new(State::Working { since: start });
        for millis in (0..1600).step_by(90) {
            let row = line.draw(100, theme::SUBTLE, None, true, start + Duration::from_millis(millis)).0;
            assert!(row.len() < 750, "{} bytes", row.len());
        }
    }

    #[test]
    fn the_row_drops_facts_before_it_cuts_the_words_and_keeps_the_time() {
        let mut row = Working::new("Adding a search command that filters by tag", "esc to stop");
        row.facts = vec!["3 of 7 done".into(), "↓ 1.2k tokens".into()];
        let at = |row: &Working, width: usize| strip(&row.row(width, true, row.started + Duration::from_secs(8)).0);
        let wide = at(&row, 100);
        assert!(wide.starts_with("  Adding a search") && wide.ends_with("3 of 7 done · ↓ 1.2k tokens · 8s · esc to stop"), "{wide}");
        assert_eq!(theme::str_width(&wide), 100);
        for width in [70, 60, 40, 30] {
            let row = at(&row, width);
            assert!(theme::str_width(&row) <= width && row.ends_with("8s · esc to stop"), "{width}: {row}");
        }
        assert!(at(&row, 20).ends_with("8s"));
        row.label = "The model is overloaded".into();
        row.retry = Some(row.started + Duration::from_secs(12));
        assert!(at(&row, 100).starts_with("  The model is overloaded · retrying in 4s "));
        assert!(at(&row, 60).contains("retrying in 4s"));
    }
}
