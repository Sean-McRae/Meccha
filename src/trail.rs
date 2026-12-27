//! What a mission shows of itself wherever it appears: the trail, one line
//! that fills as its goals are proven, and the ribbon, one bar for each
//! slice of time it worked. Both are pure: what to draw is a function of the
//! mission and the time, and whoever owns the screen draws it.
//!
//! A goal fills its part of the trail only when Meccha saw the evidence
//! (`Criterion::is_met`); nothing here estimates how far along one is.

use crate::harness::Mission;
use crate::theme;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

// ── The ribbon ──────────────────────────────────────────────────────────

/// The bars kept; past this, two neighbours become one and a bar covers
/// twice the time.
const MAX_SLICES: u32 = 96;
const FIRST_SLICE_SECS: u32 = 120;

fn first_slice() -> u32 {
    FIRST_SLICE_SECS
}

/// What happened in each slice of the mission's time.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Ribbon {
    #[serde(default = "first_slice")]
    pub slice_secs: u32,
    /// Only slices in which something happened, oldest first.
    #[serde(default)]
    pub slices: Vec<Slice>,
}

impl Default for Ribbon {
    fn default() -> Self {
        Self { slice_secs: FIRST_SLICE_SECS, slices: Vec::new() }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Slice {
    /// Which slice since the start.
    pub n: u32,
    #[serde(default)]
    pub calls: u32,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub passed: u32,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub failed: u32,
    /// Something began to wait for the user.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub waits: u32,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

/// One thing the ribbon counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Beat {
    Call,
    CheckPassed,
    CheckFailed,
    NeedsYou,
}

impl Ribbon {
    pub fn is_empty(&self) -> bool {
        self.slices.is_empty()
    }

    /// Count `beat`, `since_start` seconds into the mission.
    pub fn add(&mut self, since_start: i64, beat: Beat) {
        let since_start = u32::try_from(since_start.max(0)).unwrap_or(u32::MAX);
        self.slice_secs = self.slice_secs.max(1);
        while since_start / self.slice_secs >= MAX_SLICES && self.slice_secs < u32::MAX / 2 {
            self.slice_secs *= 2;
            let old = std::mem::take(&mut self.slices);
            for s in old {
                self.merge(Slice { n: s.n / 2, ..s });
            }
        }
        let mut slice = Slice { n: since_start / self.slice_secs, ..Default::default() };
        match beat {
            Beat::Call => slice.calls = 1,
            Beat::CheckPassed => slice.passed = 1,
            Beat::CheckFailed => slice.failed = 1,
            Beat::NeedsYou => slice.waits = 1,
        }
        self.merge(slice);
    }

    fn merge(&mut self, s: Slice) {
        match self.slices.binary_search_by_key(&s.n, |x| x.n) {
            Ok(i) => {
                let x = &mut self.slices[i];
                *x = Slice { n: x.n, calls: x.calls.saturating_add(s.calls), passed: x.passed + s.passed, failed: x.failed + s.failed, waits: x.waits + s.waits };
            }
            Err(i) => self.slices.insert(i, s),
        }
    }

    /// The bars in at most `width` cells: how much was done is the height,
    /// what came of it the colour, and time asleep is blank.
    pub fn line(&self, width: usize, color: bool) -> String {
        let Some(last) = self.slices.last() else { return String::new() };
        let per = (last.n as usize + 1).div_ceil(width.max(1)).max(1) as u32;
        let mut packed = Ribbon::default();
        for s in &self.slices {
            packed.merge(Slice { n: s.n / per, ..*s });
        }
        let most = packed.slices.iter().map(|s| s.calls).max().unwrap_or(1).max(1);
        let bars = if crate::dictate::blocks() { ['▁', '▂', '▃', '▄', '▅', '▆', '▇'] } else { ['_', '.', ':', '-', '=', '+', '#'] };
        let mut out = String::new();
        let mut at = 0;
        for s in &packed.slices {
            out.push_str(&" ".repeat((s.n - at) as usize));
            at = s.n + 1;
            let step = (s.calls as usize * bars.len()).div_ceil(most as usize).clamp(1, bars.len());
            let hex = match s {
                s if s.failed > 0 => theme::ERROR,
                s if s.passed > 0 => theme::SUCCESS,
                s if s.waits > 0 => theme::WARNING,
                _ => theme::BRAND,
            };
            out.push_str(&theme::paint_hex(hex, &bars[step - 1].to_string(), color));
        }
        out
    }

    /// `one bar = 2 min`, for bars drawn in `width` cells.
    pub fn scale(&self, width: usize) -> String {
        let per = self.slices.last().map_or(1, |last| (last.n as usize + 1).div_ceil(width.max(1)).max(1)) as i64;
        let minutes = (per * self.slice_secs as i64) / 60;
        format!("one bar = {}", if minutes >= 60 { crate::mission::short_duration(minutes * 60) } else { format!("{minutes} min") })
    }
}

// ── What runs now ───────────────────────────────────────────────────────

static DOING: std::sync::Mutex<Option<(String, std::time::Instant)>> = std::sync::Mutex::new(None);

/// The turn is at `what` since `since` (`None`: no turn runs).
pub fn set_doing(what: Option<(String, std::time::Instant)>) {
    *DOING.lock().unwrap_or_else(|p| p.into_inner()) = what;
}

/// What the running turn is at, and for how many seconds.
pub fn doing() -> Option<(String, u64)> {
    DOING.lock().unwrap_or_else(|p| p.into_inner()).as_ref().map(|(what, since)| (what.clone(), since.elapsed().as_secs()))
}

// ── A mission's face ────────────────────────────────────────────────────

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Goal {
    pub text: String,
    /// Meccha saw the evidence.
    pub proven: bool,
    /// The evidence, or how far the agent says it is.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
}

/// A mission as any surface shows it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Face {
    /// The background mission's id, "" for the session's own.
    #[serde(default)]
    pub mission: String,
    pub goal: String,
    pub stage: Stage,
    #[serde(default)]
    pub goals: Vec<Goal>,
    pub started_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget_secs: Option<i64>,
    #[serde(default)]
    pub ribbon: Ribbon,
    #[serde(default)]
    pub cwd: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    #[default]
    Working,
    /// Asleep, paused, or waiting for the user.
    Resting,
    /// Ended without meeting its goals.
    Stopped,
    Done,
}

impl Stage {
    pub fn word(self) -> &'static str {
        match self {
            Stage::Working => "working",
            Stage::Resting => "waiting",
            Stage::Stopped => "stopped",
            Stage::Done => "done",
        }
    }
}

/// Past this many goals the trail is one bar, with the count beside it.
const MAX_MARKS: usize = 8;

impl Face {
    pub fn of(mission: &Mission, id: &str, cwd: &str) -> Face {
        let stage = match mission.status.as_str() {
            "done" => Stage::Done,
            "stopped" | "impossible" => Stage::Stopped,
            "paused" => Stage::Resting,
            _ => Stage::Working,
        };
        let goals = mission
            .criteria
            .iter()
            .map(|c| {
                let proven = c.is_met();
                let note = match (&c.check, c.status.as_str()) {
                    (Some(check), _) if proven => format!("{} passed", one_line(check)),
                    // The agent's own words beside what Meccha saw.
                    _ if proven => one_line(&c.evidence),
                    (_, "done") if c.belief.status == crate::evidence::BeliefStatus::Suspect => "was proven, to be checked again".to_string(),
                    (_, "done") => "said to be done, not proven".to_string(),
                    (_, "in_progress") => "working on it".to_string(),
                    (_, "blocked") => "blocked".to_string(),
                    _ => String::new(),
                };
                Goal { text: one_line(&c.text), proven, note }
            })
            .collect();
        Face {
            mission: id.to_string(),
            goal: one_line(mission.goal.lines().find(|l| !l.trim().is_empty()).unwrap_or("")),
            stage,
            goals,
            started_at: mission.created_at.clone(),
            ended_at: matches!(stage, Stage::Done | Stage::Stopped).then(|| mission.updated_at.clone()),
            budget_secs: mission.ext.charter.as_ref().and_then(|c| c.person_budget()).map(|m| m as i64 * 60),
            ribbon: mission.ext.ribbon.clone(),
            cwd: cwd.to_string(),
        }
    }

    /// Between turns nothing is at work at the trail's tip.
    pub fn at_rest(mut self, idle: bool) -> Face {
        if idle && self.stage == Stage::Working {
            self.stage = Stage::Resting;
        }
        self
    }

    pub fn proven(&self) -> usize {
        self.goals.iter().filter(|g| g.proven).count()
    }

    pub fn secs(&self, now: DateTime<Utc>) -> i64 {
        let parse = |t: &str| DateTime::parse_from_rfc3339(t).ok().map(|t| t.with_timezone(&Utc));
        let end = self.ended_at.as_deref().and_then(parse).unwrap_or(now);
        parse(&self.started_at).map_or(0, |start| (end - start).num_seconds().max(0))
    }

    /// `1h 12m of 3h`.
    pub fn time(&self, now: DateTime<Utc>) -> String {
        let spent = crate::mission::short_duration(self.secs(now));
        match self.budget_secs {
            Some(budget) if self.ended_at.is_none() => format!("{spent} of {}", crate::mission::short_duration(budget)),
            _ => spent,
        }
    }

    pub fn past_budget(&self, now: DateTime<Utc>) -> bool {
        self.budget_secs.is_some_and(|b| self.secs(now) > b)
    }

    /// `2 of 4 proven`, for a list, a screen reader, a narrow window.
    pub fn count(&self) -> Option<String> {
        (!self.goals.is_empty()).then(|| format!("{} of {} proven", self.proven(), self.goals.len()))
    }

    /// The trail in exactly `width` cells ("" with no goals to show); for a
    /// screen reader its count, in words.
    pub fn trail(&self, width: usize, moment: Option<Moment>, color: bool) -> String {
        let total = self.goals.len();
        if total == 0 || width < 4 {
            return String::new();
        }
        if crate::motion::screen_reader() {
            return theme::pad_visible(&theme::truncate_visible(&self.count().unwrap_or_default(), width), width);
        }
        let proven = self.proven();
        let cells = cells(self.stage, proven, total, width, moment);
        let mut out = String::new();
        let mut run = String::new();
        let mut of: Option<(&'static str, bool)> = None;
        for (ch, hex, bold) in cells {
            if of != Some((hex, bold)) && !run.is_empty() {
                let (h, b) = of.unwrap_or((theme::MUTED, false));
                out.push_str(&if b { theme::paint_bold(h, &run, color) } else { theme::paint_hex(h, &run, color) });
                run.clear();
            }
            of = Some((hex, bold));
            run.push(ch);
        }
        if let Some((h, b)) = of {
            out.push_str(&if b { theme::paint_bold(h, &run, color) } else { theme::paint_hex(h, &run, color) });
        }
        out
    }

    /// The one row above the prompt while it works: goal, trail, time.
    /// Narrow, the trail gives way to the count, then the goal is cut.
    pub fn row(&self, width: usize, now: DateTime<Utc>, moment: Option<Moment>, color: bool) -> String {
        let room = width.saturating_sub(2);
        // Read aloud, a clock would drown everything else.
        if crate::motion::screen_reader() {
            let words = [Some(self.goal.clone()), self.count()].into_iter().flatten().collect::<Vec<_>>().join(" · ");
            return format!("  {}", theme::truncate_visible(&words, room));
        }
        let time = self.time(now);
        let time_hex = if self.past_budget(now) { theme::WARNING } else { theme::MUTED };
        let count = format!("{} of {}", self.proven(), self.goals.len());
        let many = self.goals.len() > MAX_MARKS;
        let (right, right_w) = {
            let count = if many || room < WIDE { count.as_str() } else { "" };
            let count = if self.goals.is_empty() { "" } else { count };
            let gap = if count.is_empty() { "" } else { " · " };
            // Room for the longest time, so that nothing beside it moves.
            let longest = 7 + theme::str_width(&time) - theme::str_width(time.split(" of ").next().unwrap_or(""));
            let pad = if room < WIDE { 0 } else { longest.saturating_sub(theme::str_width(&time)) };
            (format!("{}{}{}", " ".repeat(pad), theme::paint_hex(theme::MUTED, &format!("{count}{gap}"), color), theme::paint_hex(time_hex, &time, color)), pad + theme::str_width(count) + theme::str_width(gap) + theme::str_width(&time))
        };
        let trail_w = if self.goals.is_empty() || room < WIDE { 0 } else { (room / 2).min(60) };
        let goal_w = room.saturating_sub(right_w + 2 + if trail_w > 0 { trail_w + 2 } else { 0 });
        let goal = theme::pad_visible(&theme::paint_bold(theme::TEXT, &theme::truncate_visible(&self.goal, goal_w), color), goal_w);
        let trail = if trail_w > 0 { format!("{}  ", self.trail(trail_w, moment, color)) } else { String::new() };
        format!("  {goal}  {trail}{right}")
    }

    /// One plain line, for a screen reader or a pipe.
    pub fn words(&self, now: DateTime<Utc>) -> String {
        [Some(self.goal.clone()), self.count(), Some(self.time(now))].into_iter().flatten().collect::<Vec<_>>().join(" · ")
    }
}

/// Columns from which a row has room for the trail itself.
const WIDE: usize = 68;

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

type Cell = (char, &'static str, bool);

fn cells(stage: Stage, proven: usize, total: usize, width: usize, moment: Option<Moment>) -> Vec<Cell> {
    let plain = !crate::dictate::blocks();
    let (solid, dotted, done, open, live) = if plain { ('=', '.', '#', 'o', '>') } else { ('━', '┄', '✓', '◯', '●') };
    let marks = if total > MAX_MARKS { 1 } else { total };
    // The end of segment `i`: segments share the width evenly.
    let end = |i: usize| ((i + 1) * width) / marks - 1;
    let filled = if total > MAX_MARKS { proven * width / total } else if proven == 0 { 0 } else { end(proven - 1) + 1 };
    let line_hex = if stage == Stage::Done { theme::SUCCESS } else { theme::BRAND };
    let mut out: Vec<Cell> = (0..width).map(|x| if x < filled { (solid, line_hex, false) } else { (dotted, theme::SUBTLE, false) }).collect();
    for i in 0..marks {
        let is_proven = if total > MAX_MARKS { proven == total } else { i < proven };
        out[end(i)] = if is_proven { (done, theme::SUCCESS, false) } else { (open, theme::MUTED, false) };
    }
    match stage {
        // At work on the next goal.
        Stage::Working if filled < width && out[filled].0 != open => out[filled] = (live, theme::BRAND, false),
        // The trail ends where the work ended.
        Stage::Stopped => {
            for cell in out.iter_mut().skip(filled) {
                *cell = (if cell.0 == open { open } else { ' ' }, theme::SUBTLE, false);
            }
            if filled < width {
                out[filled] = (if plain { '!' } else { '╸' }, theme::WARNING, false);
            }
        }
        _ => {}
    }
    if let Some(moment) = moment {
        moment.dress(&mut out, marks, end, solid, dotted, open);
    }
    out
}

// ── Motion ──────────────────────────────────────────────────────────────

/// Something that just happened to the trail, `ms` ago. Dresses a state
/// that is already true and ends by itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Moment {
    pub kind: Happened,
    pub ms: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Happened {
    /// The part that ends at goal `n` (from 0) fills.
    Proven(usize),
    Reopened(usize),
    /// A bright band crosses the finished trail once.
    Finished,
}

impl Happened {
    /// Goals and the finish travel along the trail; a reopened one only
    /// changes color.
    fn may_play(self) -> bool {
        match self {
            Happened::Reopened(_) => crate::motion::animates(),
            _ => crate::motion::travels(),
        }
    }

    pub fn lasts(self) -> u64 {
        match self {
            Happened::Proven(_) => 240,
            Happened::Reopened(_) => 240,
            Happened::Finished => 700,
        }
    }
}

fn ease_out(t: f64) -> f64 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}

impl Moment {
    fn dress(self, cells: &mut [Cell], marks: usize, end: impl Fn(usize) -> usize, solid: char, dotted: char, open: char) {
        if self.ms >= self.kind.lasts() {
            return;
        }
        let t = self.ms as f64 / self.kind.lasts() as f64;
        match self.kind {
            Happened::Proven(n) if n < marks => {
                let (from, to) = (if n == 0 { 0 } else { end(n - 1) + 1 }, end(n));
                let reached = from + ((to - from) as f64 * ease_out(t)).round() as usize;
                for (x, cell) in cells.iter_mut().enumerate().take(to).skip(from) {
                    if x > reached {
                        *cell = (dotted, theme::SUBTLE, false);
                    } else if x == reached {
                        *cell = (solid, theme::BRAND_BRIGHT, true);
                    }
                }
            }
            Happened::Reopened(n) if n < marks => cells[end(n)] = (open, theme::WARNING, true),
            Happened::Finished => {
                let wave = 0.5 - (t * std::f64::consts::PI).cos() / 2.0;
                let head = (cells.len() as f64 * wave) as usize;
                for (x, cell) in cells.iter_mut().enumerate() {
                    if x > head {
                        cell.1 = theme::BRAND;
                    } else if head - x < 4 {
                        *cell = (cell.0, theme::BRAND_BRIGHT, true);
                    }
                }
            }
            _ => {}
        }
    }
}

/// Watches a mission's proven goals and says which moment is playing.
#[derive(Debug, Default)]
pub struct Watch {
    seen: Option<(String, usize)>,
    playing: Option<(Happened, std::time::Instant)>,
}

impl Watch {
    /// Something is moving: draw again soon.
    pub fn playing(&self) -> bool {
        self.playing.is_some()
    }

    pub fn moment(&mut self, face: &Face, now: std::time::Instant) -> Option<Moment> {
        let proven = face.proven();
        match &self.seen {
            Some((started, before)) if *started == face.started_at && proven > *before => self.playing = Some((Happened::Proven(proven - 1), now)),
            Some((started, before)) if *started == face.started_at && proven < *before => self.playing = Some((Happened::Reopened(proven), now)),
            _ => {}
        }
        self.seen = Some((face.started_at.clone(), proven));
        self.playing = self.playing.filter(|(kind, _)| kind.may_play());
        let (kind, at) = self.playing?;
        let ms = now.saturating_duration_since(at).as_millis() as u64;
        if ms >= kind.lasts() {
            self.playing = None;
            return None;
        }
        Some(Moment { kind, ms })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn face(proven: usize, total: usize) -> Face {
        Face {
            goal: "Build a cache layer".into(),
            goals: (0..total).map(|i| Goal { text: format!("g{i}"), proven: i < proven, note: String::new() }).collect(),
            started_at: "2026-12-24T10:00:00Z".into(),
            ..Default::default()
        }
    }

    fn at(h: u32, m: u32) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(&format!("2026-12-24T{h:02}:{m:02}:00Z")).unwrap().with_timezone(&Utc)
    }

    #[test]
    fn the_trail_fills_only_with_proven_goals() {
        assert_eq!(face(0, 4).trail(16, None, false), "●┄┄◯┄┄┄◯┄┄┄◯┄┄┄◯");
        assert_eq!(face(2, 4).trail(16, None, false), "━━━✓━━━✓●┄┄◯┄┄┄◯");
        let mut f = face(4, 4);
        f.stage = Stage::Done;
        assert_eq!(f.trail(16, None, false), "━━━✓━━━✓━━━✓━━━✓");
        f = face(1, 4);
        f.stage = Stage::Resting;
        assert_eq!(f.trail(16, None, false), "━━━✓┄┄┄◯┄┄┄◯┄┄┄◯");
        f.stage = Stage::Stopped;
        assert!(f.trail(16, None, false).starts_with("━━━✓╸"));
        // Many goals: one bar, never full before the last is proven.
        assert_eq!(face(5, 14).trail(14, None, false), "━━━━━●┄┄┄┄┄┄┄◯");
        assert_eq!(face(0, 0).trail(20, None, false), "");
    }

    #[test]
    fn a_goal_the_agent_calls_done_is_not_proven() {
        let mut m = Mission::new("Port it");
        m.criteria = vec![crate::harness::Criterion::new("Tests pass")];
        m.criteria[0].status = "done".into();
        let f = Face::of(&m, "", "");
        assert_eq!((f.proven(), f.goals[0].note.as_str()), (0, "said to be done, not proven"));
    }

    #[test]
    fn the_row_fits_every_width_and_drops_the_trail_first() {
        let mut f = face(2, 4);
        f.budget_secs = Some(3 * 3600);
        for width in [30, 45, 60, 80, 100, 140] {
            let row = f.row(width, at(11, 12), None, false);
            assert!(theme::str_width(&row) <= width, "{width}: {row}");
            assert!(row.contains("1h 12m of 3h"), "{width}: {row}");
            assert_eq!(row.contains('✓'), width >= WIDE + 2, "{width}: {row}");
        }
        assert!(f.row(60, at(11, 12), None, false).contains("2 of 4 · 1h 12m"));
    }

    #[test]
    fn motion_never_moves_the_text_beside_it_and_ends_on_the_true_state() {
        let f = face(2, 4);
        for kind in [Happened::Proven(1), Happened::Reopened(2), Happened::Finished] {
            for ms in (0..kind.lasts() + 50).step_by(33) {
                assert_eq!(theme::str_width(&f.trail(40, Some(Moment { kind, ms }), false)), 40);
            }
            assert_eq!(f.trail(40, Some(Moment { kind, ms: kind.lasts() }), true), f.trail(40, None, true));
        }
        let mut watch = Watch::default();
        let t = std::time::Instant::now();
        assert_eq!(watch.moment(&face(1, 4), t), None, "opening a mission is no event");
        if crate::motion::travels() {
            assert_eq!(watch.moment(&f, t), Some(Moment { kind: Happened::Proven(1), ms: 0 }));
            assert_eq!(watch.moment(&f, t + std::time::Duration::from_secs(1)), None);
        }
    }

    #[test]
    fn the_ribbon_keeps_the_shape_of_a_long_night_in_few_bars() {
        let mut r = Ribbon::default();
        for minute in 0..30 {
            r.add(minute * 60, Beat::Call);
        }
        r.add(3 * 60, Beat::CheckFailed);
        // Asleep, then at it again, for days.
        for hour in 10..60 {
            r.add(hour * 3600, Beat::Call);
        }
        assert!(r.slices.last().unwrap().n < MAX_SLICES && r.slices.len() <= MAX_SLICES as usize);
        assert_eq!(r.slices.iter().map(|s| s.calls).sum::<u32>(), 80, "nothing is lost");
        assert_eq!(r.slices.iter().map(|s| s.failed).sum::<u32>(), 1);
        let line = r.line(40, false);
        assert!(theme::str_width(&line) <= 40 && line.contains("   "), "{line:?}");
        let saved: Ribbon = serde_json::from_str(&serde_json::to_string(&r).unwrap()).unwrap();
        assert_eq!(saved, r);
        assert_eq!(Ribbon::default().line(20, false), "");
    }
}
