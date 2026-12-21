//! The robot fox in the welcome banner.
//!
//! The art is hand-pixelled: one character per pixel in [`ART`], colors from
//! [`palette`]. Two pixel rows share one terminal cell (`▀`/`▄` with the top
//! pixel as foreground and the bottom one as background), so pixels are
//! square. Poses (blinks, glances, ear twitches, eye glow) are small edits of
//! the base map, rendered to ANSI at runtime.
//!
//! The [`Animator`] repaints only the fox's cells while the composer waits
//! for input. Each frame is one `write()` of `ESC 7`, cursor moves, the
//! changed rows, `ESC 8`, so it never interleaves with rustyline's own
//! writes and never moves the cursor.

use std::io::IsTerminal;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Pixel width of the art (terminal columns).
pub const WIDTH: usize = 20;
/// Pixel height of the art.
pub const HEIGHT: usize = 16;
/// Terminal rows the art occupies.
pub const ROWS: usize = HEIGHT.div_ceil(2);

/// The fox, front-facing. `.` is transparent.
///
/// `N` outline · `T` face · `D` face shade · `O`/`o` ear inner · `M` mask ·
/// `E` glowing eye · `W` muzzle · `K` nose · `G` forehead gem.
const ART: [&str; HEIGHT] = [
    ".NN..............NN.",
    ".NTN............NTN.",
    ".NTON..........NOTN.",
    ".NTOON........NOOTN.",
    ".NTOOONNNNNNNNOOOTN.",
    "NDTToOTTTTTTTTOoTTDN",
    "NDTTTTTTTGGTTTTTTTDN",
    "NDMMMMMTTTTTTMMMMMDN",
    "NMMEEEMTTTTTTMEEEMMN",
    "WWMEEEMTTTTTTMEEEMWW",
    "NWWMMMWWTTTTWWMMMWWN",
    ".NWWWWWWWTTWWWWWWWN.",
    "..NNWWWWWWWWWWWWNN..",
    "....NNNWWWWWWNNN....",
    ".......NWKKWN.......",
    "........NNNN........",
];

/// Columns of the left eye; the right eye mirrors it.
const EYE_COLS: [usize; 3] = [3, 4, 5];
/// Pixel rows of the eyes (top, bottom).
const EYE_ROWS: [usize; 2] = [8, 9];

/// The left ear with its tip flicked down (rows 0..5, columns 0..7);
/// mirrored for the right ear.
const EAR_TWITCH: [&str; 5] = [".......", ".NNN...", ".NTON..", ".NTOON.", ".NTOOON"];

pub type Rgb = (u8, u8, u8);

/// Eye-glow levels, brightest first.
pub const GLOW_LEVELS: u8 = 5;

fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    let f = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    (f(a.0, b.0), f(a.1, b.1), f(a.2, b.2))
}

/// Color of a pixel character at a glow level (0 = brightest).
pub fn palette(ch: char, glow: u8) -> Option<Rgb> {
    let t = glow.min(GLOW_LEVELS - 1) as f32 / (GLOW_LEVELS - 1) as f32;
    Some(match ch {
        'N' => (0x20, 0x2a, 0x41),
        'T' => (0x77, 0xd9, 0xd3),
        'D' => (0x58, 0x9c, 0xb1),
        'O' => (0xf3, 0xbe, 0x75),
        'o' => (0xd9, 0x89, 0x4a),
        'M' => (0x1b, 0x30, 0x40),
        'E' => mix((0xb4, 0xfe, 0xfc), (0x6c, 0xd2, 0xdc), t),
        'e' => (0x3f, 0x8f, 0xa0),
        'W' => (0xf3, 0xf3, 0xee),
        'K' => (0x19, 0x16, 0x28),
        'G' => mix((0xff, 0xcf, 0x6a), (0xd0, 0x8e, 0x34), t),
        _ => return None,
    })
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Lids {
    #[default]
    Open,
    Half,
    Closed,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Look {
    #[default]
    Ahead,
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Ear {
    #[default]
    Up,
    LeftTwitch,
    RightTwitch,
}

/// One frame of the fox. `Pose::default()` is the neutral, resting frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Pose {
    pub lids: Lids,
    pub look: Look,
    pub ear: Ear,
    pub glow: u8,
}

pub type Grid = [[char; WIDTH]; HEIGHT];

fn base_grid() -> Grid {
    let mut grid = [['.'; WIDTH]; HEIGHT];
    for (y, row) in ART.iter().enumerate() {
        for (x, ch) in row.chars().take(WIDTH).enumerate() {
            grid[y][x] = ch;
        }
    }
    grid
}

/// The pixel map of a pose.
pub fn pose_grid(pose: Pose) -> Grid {
    let mut grid = base_grid();
    for (index, &y) in EYE_ROWS.iter().enumerate() {
        let top = index == 0;
        let fill = match pose.lids {
            Lids::Open => 'E',
            Lids::Half if top => 'M',
            Lids::Half => 'E',
            Lids::Closed if top => 'M',
            Lids::Closed => 'e',
        };
        // Both eyes, left to right on screen. Glancing narrows each eye
        // toward the look direction, like a pupil moving.
        for start in [EYE_COLS[0], WIDTH - 1 - EYE_COLS[2]] {
            for i in 0..EYE_COLS.len() {
                let lit = match pose.look {
                    Look::Ahead => true,
                    Look::Left => i < 2,
                    Look::Right => i > 0,
                };
                grid[y][start + i] = if lit { fill } else { 'M' };
            }
        }
    }
    let ear_side = match pose.ear {
        Ear::Up => None,
        Ear::LeftTwitch => Some(true),
        Ear::RightTwitch => Some(false),
    };
    if let Some(left) = ear_side {
        for (y, row) in EAR_TWITCH.iter().enumerate() {
            for (x, ch) in row.chars().enumerate() {
                let col = if left { x } else { WIDTH - 1 - x };
                grid[y][col] = ch;
            }
        }
    }
    grid
}

/// How colors are written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Depth {
    TrueColor,
    Ansi256,
}

/// Nearest xterm-256 color (the 6×6×6 cube or the grey ramp).
pub fn rgb_to_256((r, g, b): Rgb) -> u8 {
    const LEVELS: [i32; 6] = [0, 95, 135, 175, 215, 255];
    let near = |v: u8| {
        (0..6)
            .min_by_key(|&i| (LEVELS[i] - v as i32).abs())
            .unwrap_or(0)
    };
    let (ri, gi, bi) = (near(r), near(g), near(b));
    let cube = (LEVELS[ri], LEVELS[gi], LEVELS[bi]);
    let dist = |c: (i32, i32, i32)| {
        (c.0 - r as i32).pow(2) + (c.1 - g as i32).pow(2) + (c.2 - b as i32).pow(2)
    };
    let avg = (r as i32 + g as i32 + b as i32) / 3;
    let grey_index = ((avg - 8).max(0) / 10).min(23);
    let grey = 8 + grey_index * 10;
    if dist((grey, grey, grey)) < dist(cube) {
        232 + grey_index as u8
    } else {
        16 + 36 * ri as u8 + 6 * gi as u8 + bi as u8
    }
}

fn sgr_color(rgb: Rgb, depth: Depth, fg: bool) -> String {
    let lead = if fg { 38 } else { 48 };
    match depth {
        Depth::TrueColor => format!("{lead};2;{};{};{}", rgb.0, rgb.1, rgb.2),
        Depth::Ansi256 => format!("{lead};5;{}", rgb_to_256(rgb)),
    }
}

/// Renders pixel maps as half-block rows.
#[derive(Clone, Copy, Debug)]
pub struct Painter {
    pub depth: Depth,
    /// The theme's canvas color, used for transparent pixels (else the
    /// terminal's default background).
    pub canvas: Option<Rgb>,
}

impl Painter {
    /// One string per terminal row, each exactly [`WIDTH`] columns wide and
    /// ending with an SGR reset.
    pub fn rows(&self, pose: Pose) -> Vec<String> {
        let grid = pose_grid(pose);
        let color = |ch: char| palette(ch, pose.glow);
        let mut out = Vec::with_capacity(ROWS);
        for row in 0..ROWS {
            let mut line = String::new();
            let mut last = String::new();
            for x in 0..WIDTH {
                let top = color(grid[row * 2][x]);
                let bottom = if row * 2 + 1 < HEIGHT { color(grid[row * 2 + 1][x]) } else { None };
                let clear_bg = match self.canvas {
                    Some(rgb) => sgr_color(rgb, self.depth, false),
                    None => "49".to_string(),
                };
                let (sgr, glyph) = match (top, bottom) {
                    (None, None) => (clear_bg, ' '),
                    (Some(t), None) => (format!("{};{clear_bg}", sgr_color(t, self.depth, true)), '▀'),
                    (None, Some(b)) => (format!("{};{clear_bg}", sgr_color(b, self.depth, true)), '▄'),
                    (Some(t), Some(b)) if t == b => (sgr_color(t, self.depth, false), ' '),
                    (Some(t), Some(b)) => (
                        format!("{};{}", sgr_color(t, self.depth, true), sgr_color(b, self.depth, false)),
                        '▀',
                    ),
                };
                if sgr != last {
                    line.push_str(&format!("\x1b[0;{sgr}m"));
                    last = sgr;
                }
                line.push(glyph);
            }
            line.push_str("\x1b[0m");
            out.push(line);
        }
        out
    }
}

/// How the fox should be shown, from the environment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Motion {
    /// No fox at all (no color).
    Hidden,
    /// Drawn once.
    Still,
    /// Drawn and animated while the composer is idle.
    Animated,
}

pub fn motion(color: bool, tty: bool, no_animation: bool) -> Motion {
    if !color {
        Motion::Hidden
    } else if !tty || no_animation {
        Motion::Still
    } else {
        Motion::Animated
    }
}

/// [`motion`] for this process.
pub fn current_motion(color: bool) -> Motion {
    // The fox is drawn in color; monochrome terminals get the text-only box.
    let color = color && !crate::theme::monochrome();
    let off = std::env::var("MECCHA_NO_ANIMATION")
        .map(|v| !v.is_empty() && v != "0")
        .unwrap_or(false);
    motion(color, std::io::stdout().is_terminal(), off)
}

/// The painter for this terminal.
pub fn current_painter() -> Painter {
    let depth = if crate::theme::use_truecolor() { Depth::TrueColor } else { Depth::Ansi256 };
    let canvas = crate::theme::active_background().and_then(|hex| {
        let hex = hex.trim_start_matches('#');
        let parse = |s: &str| u8::from_str_radix(s, 16).ok();
        if hex.len() != 6 {
            return None;
        }
        Some((parse(&hex[0..2])?, parse(&hex[2..4])?, parse(&hex[4..6])?))
    });
    Painter { depth, canvas }
}

// ── Idle timeline ───────────────────────────────────────────────────────────

/// xorshift; animation timing only needs to look irregular.
#[derive(Clone, Debug)]
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    /// Uniform in `lo..hi` milliseconds.
    fn range(&mut self, lo: u64, hi: u64) -> u64 {
        lo + self.next() % (hi - lo).max(1)
    }
    fn chance(&mut self, percent: u64) -> bool {
        self.next() % 100 < percent
    }
}

/// When things happen: irregular blinks, occasional glances and ear
/// twitches, and a slow eye-glow breath.
#[derive(Clone, Debug)]
pub struct Timeline {
    rng: Rng,
    blink_at: u64,
    double_blink: bool,
    glance_at: u64,
    glance_len: u64,
    look: Look,
    ear_at: u64,
    ear: Ear,
    ear_double: bool,
}

const BLINK_LEN: u64 = 220;
const GLOW_PERIOD: u64 = 4200;

impl Timeline {
    pub fn new(seed: u64) -> Self {
        let mut rng = Rng(seed | 1);
        let blink_at = rng.range(1200, 2600);
        let glance_at = rng.range(5000, 9000);
        let ear_at = rng.range(3000, 7000);
        Self {
            rng,
            blink_at,
            double_blink: false,
            glance_at,
            glance_len: 1600,
            look: Look::Left,
            ear_at,
            ear: Ear::LeftTwitch,
            ear_double: false,
        }
    }

    /// The pose at `t` milliseconds since the animation started. `t` must
    /// not go backwards.
    pub fn pose(&mut self, t: u64) -> Pose {
        let mut pose = Pose::default();

        // Blinks: lids drop fast, open a little slower; sometimes twice.
        let blink_end = self.blink_at + if self.double_blink { BLINK_LEN * 2 + 120 } else { BLINK_LEN };
        if t >= blink_end {
            self.blink_at = t + self.rng.range(2400, 6500);
            self.double_blink = self.rng.chance(20);
        } else if t >= self.blink_at {
            let mut phase = t - self.blink_at;
            if self.double_blink && phase >= BLINK_LEN + 120 {
                phase -= BLINK_LEN + 120;
            }
            pose.lids = match phase {
                0..=109 => Lids::Closed,
                110..=BLINK_LEN => Lids::Half,
                _ => Lids::Open,
            };
        }

        // Glances: look to one side for a moment, now and then.
        if t >= self.glance_at + self.glance_len {
            self.glance_at = t + self.rng.range(6000, 14000);
            self.glance_len = self.rng.range(1100, 2300);
            self.look = if self.rng.chance(50) { Look::Left } else { Look::Right };
        } else if t >= self.glance_at {
            pose.look = self.look;
        }

        // Ear twitches: a quick flick, sometimes two.
        let ear_len = if self.ear_double { 480 } else { 160 };
        if t >= self.ear_at + ear_len {
            self.ear_at = t + self.rng.range(5000, 12000);
            self.ear_double = self.rng.chance(40);
            self.ear = if self.rng.chance(50) { Ear::LeftTwitch } else { Ear::RightTwitch };
        } else if t >= self.ear_at {
            let phase = t - self.ear_at;
            if phase < 160 || (320..480).contains(&phase) {
                pose.ear = self.ear;
            }
        }

        // Glow: a slow breath between the brightest and dimmest level.
        let angle = (t % GLOW_PERIOD) as f32 / GLOW_PERIOD as f32 * std::f32::consts::TAU;
        let depth = (1.0 - angle.cos()) / 2.0;
        pose.glow = (depth * (GLOW_LEVELS - 1) as f32).round() as u8;
        pose
    }
}

// ── Placement ───────────────────────────────────────────────────────────────

/// Terminal rows `text` occupies when printed from column 0 at `cols`
/// columns (it should end with a newline).
pub fn printed_rows(text: &str, cols: usize) -> usize {
    let cols = cols.max(1);
    let mut lines: Vec<&str> = text.split('\n').collect();
    if lines.last() == Some(&"") {
        lines.pop();
    }
    lines
        .iter()
        .map(|line| crate::theme::visible_width(line).div_ceil(cols).max(1))
        .sum()
}

/// True when the fox's top row is still on screen. `rows_up` is how far the
/// fox's top row is above the prompt row; `extent` is the most rows the
/// composer has ever drawn below the prompt row (scrolling only happens when
/// those run past the bottom, and then the prompt row sits at
/// `rows - 1 - extent` at the highest).
pub fn fits(term_rows: usize, rows_up: usize, extent: usize) -> bool {
    term_rows > rows_up + extent
}

/// Where the fox sits relative to the composer's prompt row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Placement {
    /// Rows from the fox's top row down to the prompt row.
    pub rows_up: usize,
    /// Zero-based column of the fox's left edge.
    pub col: usize,
}

/// What the composer looks like right now (read by the animator each tick).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Gate {
    /// Nothing typed, no search, no paste: the fox may move.
    pub idle: bool,
    /// The cursor is on the prompt row (input fits on one row).
    pub on_prompt_row: bool,
    /// Most rows ever drawn below the prompt row.
    pub extent: usize,
    /// Anything that changes what rustyline draws; a frame is painted only
    /// when this was the same one tick earlier, so the cursor has settled.
    pub key: String,
}

/// The escape sequence that paints `rows` (changed ones only) `rows_up`
/// rows above the cursor, leaving the cursor where it was.
pub fn frame_bytes(previous: &[String], rows: &[String], place: Placement) -> Option<String> {
    let changed: Vec<usize> = (0..rows.len()).filter(|&i| previous.get(i) != Some(&rows[i])).collect();
    if changed.is_empty() {
        return None;
    }
    let mut out = String::from("\x1b7");
    for i in changed {
        let up = place.rows_up.saturating_sub(i);
        if up == 0 {
            continue;
        }
        out.push_str(&format!("\x1b8\x1b[{up}A\x1b[{}G", place.col + 1));
        out.push_str(&rows[i]);
    }
    out.push_str("\x1b8");
    Some(out)
}

fn term_size() -> Option<(usize, usize)> {
    for fd in [libc::STDOUT_FILENO, libc::STDIN_FILENO, libc::STDERR_FILENO] {
        let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
        if unsafe { libc::ioctl(fd, libc::TIOCGWINSZ, &mut ws) } == 0 && ws.ws_col > 0 {
            return Some((ws.ws_col as usize, ws.ws_row as usize));
        }
    }
    None
}

/// One `write()` so the frame never interleaves with other writers.
fn write_once(bytes: &[u8]) {
    let mut done = 0;
    // A tty write is atomic against other writers; only retry on EINTR or a
    // short write (rare, and then the rest still lands in order).
    while done < bytes.len() {
        let n = unsafe { libc::write(libc::STDOUT_FILENO, bytes[done..].as_ptr().cast(), bytes.len() - done) };
        if n < 0 {
            if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return;
        }
        done += n as usize;
    }
}

// ── Animator ────────────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Run {
    Running,
    Paused,
    Stopped,
}

struct State {
    run: Run,
    /// Rows as last painted on screen.
    shown: Vec<String>,
    /// Gate key seen on the previous tick.
    last_key: Option<String>,
}

struct Inner {
    state: Mutex<State>,
    wake: Condvar,
    place: Placement,
    painter: Painter,
    size: (usize, usize),
    gate: Box<dyn Fn() -> Gate + Send + Sync>,
}

impl Inner {
    /// Paint `rows` at `place` if the fox is still on screen.
    fn paint(&self, state: &mut State, rows: Vec<String>, place: Placement, extent: usize) {
        let Some(size) = term_size() else { return };
        // Visibility depends on the prompt row, wherever the cursor is now.
        if size != self.size || !fits(size.1, self.place.rows_up, extent) {
            return;
        }
        if let Some(bytes) = frame_bytes(&state.shown, &rows, place) {
            write_once(bytes.as_bytes());
            state.shown = rows;
        }
    }
}

/// Animates the fox in place while the composer is idle.
pub struct Animator {
    inner: Arc<Inner>,
    thread: Option<JoinHandle<()>>,
}

const TICK: Duration = Duration::from_millis(100);

impl Animator {
    /// Start animating, paused. `shown` is the frame already on screen;
    /// `gate` reports the composer's state.
    pub fn start(
        place: Placement,
        painter: Painter,
        shown: Vec<String>,
        gate: Box<dyn Fn() -> Gate + Send + Sync>,
    ) -> Option<Animator> {
        let size = term_size()?;
        let inner = Arc::new(Inner {
            state: Mutex::new(State { run: Run::Paused, shown, last_key: None }),
            wake: Condvar::new(),
            place,
            painter,
            size,
            gate,
        });
        let worker = inner.clone();
        let thread = std::thread::Builder::new()
            .name("meccha-fox".into())
            .spawn(move || animate(worker))
            .ok()?;
        Some(Animator { inner, thread: Some(thread) })
    }

    /// Let the fox move (the composer is on screen).
    pub fn resume(&self) {
        let mut state = self.inner.state.lock().unwrap();
        if state.run == Run::Paused {
            state.run = Run::Running;
            state.last_key = None;
        }
        self.inner.wake.notify_all();
    }

    /// Stop painting until [`resume`](Self::resume). When this returns no
    /// frame is being written.
    pub fn pause(&self) {
        let mut state = self.inner.state.lock().unwrap();
        if state.run == Run::Running {
            state.run = Run::Paused;
        }
        self.inner.wake.notify_all();
    }

    /// Stop for good, first putting the resting frame back if a blink or
    /// glance is showing. `rows_up` is how far the fox's top row now is above
    /// the cursor.
    pub fn settle(mut self, rows_up: usize) {
        {
            let mut state = self.inner.state.lock().unwrap();
            state.run = Run::Stopped;
            let rest = self.inner.painter.rows(Pose::default());
            if state.shown != rest {
                let extent = (self.inner.gate)().extent;
                let place = Placement { rows_up, ..self.inner.place };
                self.inner.paint(&mut state, rest, place, extent);
            }
            self.inner.wake.notify_all();
        }
        self.join();
    }

    /// Stop for good without painting.
    pub fn stop(mut self) {
        self.halt();
    }

    fn halt(&mut self) {
        if let Ok(mut state) = self.inner.state.lock() {
            state.run = Run::Stopped;
        }
        self.inner.wake.notify_all();
        self.join();
    }

    fn join(&mut self) {
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Animator {
    fn drop(&mut self) {
        self.halt();
    }
}

fn animate(inner: Arc<Inner>) {
    let seed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x5eed);
    let mut timeline = Timeline::new(seed);
    let started = Instant::now();
    let mut state = inner.state.lock().unwrap();
    loop {
        match state.run {
            Run::Stopped => return,
            Run::Paused => {
                state = inner.wake.wait(state).unwrap();
                continue;
            }
            Run::Running => {}
        }
        let gate = (inner.gate)();
        // A resize reflows the screen, and a fox scrolled off the top never
        // comes back (the composer's extent only grows): stop for good.
        if term_size() != Some(inner.size) || !fits(inner.size.1, inner.place.rows_up, gate.extent) {
            state.run = Run::Stopped;
            return;
        }
        let pose = timeline.pose(started.elapsed().as_millis() as u64);
        let settled = state.last_key.as_deref() == Some(gate.key.as_str());
        state.last_key = Some(gate.key.clone());
        if settled && gate.on_prompt_row {
            let pose = if gate.idle { pose } else { Pose::default() };
            let rows = inner.painter.rows(pose);
            inner.paint(&mut state, rows, inner.place, gate.extent);
        }
        state = inner.wake.wait_timeout(state, TICK).unwrap().0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TRUE: Painter = Painter { depth: Depth::TrueColor, canvas: None };

    #[test]
    fn art_is_rectangular_and_symmetric() {
        for row in ART {
            assert_eq!(row.chars().count(), WIDTH, "{row}");
            assert!(row.chars().all(|c| c == '.' || palette(c, 0).is_some()), "{row}");
        }
        // The resting fox faces forward (the ear shading is the only
        // deliberate asymmetry: `oO` mirrors to `Oo`).
        let grid = pose_grid(Pose::default());
        for row in grid.iter() {
            let swap = |c: char| if c == 'o' { 'O' } else { c };
            let left: Vec<char> = row[..WIDTH / 2].iter().map(|&c| swap(c)).collect();
            let right: Vec<char> = row[WIDTH / 2..].iter().rev().map(|&c| swap(c)).collect();
            assert_eq!(left, right);
        }
    }

    #[test]
    fn rows_are_full_width_half_blocks() {
        let rows = TRUE.rows(Pose::default());
        assert_eq!(rows.len(), ROWS);
        for row in &rows {
            assert_eq!(crate::theme::visible_width(row), WIDTH);
            assert!(row.ends_with("\x1b[0m"));
        }
        // Ear tips: a lower half block in the outline color on the default
        // background.
        assert!(rows[0].contains("\x1b[0;38;2;32;42;65;49m▄"), "{:?}", rows[0]);
        // A fully transparent cell is a plain space on the default background.
        assert!(rows[0].starts_with("\x1b[0;49m "));
        // Mixed cells: top pixel as foreground, bottom as background.
        let mut p = Painter { depth: Depth::TrueColor, canvas: Some((1, 2, 3)) };
        assert!(p.rows(Pose::default())[0].starts_with("\x1b[0;48;2;1;2;3m "));
        p.depth = Depth::Ansi256;
        assert!(!p.rows(Pose::default()).iter().any(|r| r.contains(";2;")));
    }

    #[test]
    fn poses_change_only_their_part() {
        let rest = pose_grid(Pose::default());
        let blink = pose_grid(Pose { lids: Lids::Closed, ..Pose::default() });
        assert_eq!(blink[8][3], 'M');
        assert_eq!(blink[9][4], 'e');
        assert_eq!(blink[9][WIDTH - 1 - 4], 'e');
        assert_eq!(rest[..8], blink[..8]);
        let left = pose_grid(Pose { look: Look::Left, ..Pose::default() });
        // Both eyes lose their right-most column.
        assert_eq!(left[8][5], 'M');
        assert_eq!(left[8][3], 'E');
        assert_eq!(left[8][WIDTH - 1 - 3], 'M');
        assert_eq!(left[8][WIDTH - 1 - 5], 'E');
        let ear = pose_grid(Pose { ear: Ear::RightTwitch, ..Pose::default() });
        assert_eq!(ear[0][WIDTH - 2], '.');
        assert_eq!(ear[1][WIDTH - 4], 'N');
        assert_eq!(ear[5..], rest[5..]);
        // Glow changes colors, not pixels.
        let dim = TRUE.rows(Pose { glow: GLOW_LEVELS - 1, ..Pose::default() });
        assert_ne!(dim, TRUE.rows(Pose::default()));
    }

    #[test]
    fn timeline_blinks_irregularly_and_rests_mostly() {
        let mut timeline = Timeline::new(42);
        let mut blinks = Vec::new();
        let mut resting = 0;
        let mut was_closed = false;
        for tick in 0..600 {
            let t = tick * 100;
            let pose = timeline.pose(t);
            let closed = pose.lids != Lids::Open;
            if closed && !was_closed {
                blinks.push(t);
            }
            was_closed = closed;
            if pose.lids == Lids::Open && pose.look == Look::Ahead && pose.ear == Ear::Up {
                resting += 1;
            }
            assert!(pose.glow < GLOW_LEVELS);
        }
        assert!(blinks.len() >= 8, "{blinks:?}");
        let gaps: Vec<u64> = blinks.windows(2).map(|w| w[1] - w[0]).collect();
        assert!(gaps.iter().any(|&g| g != gaps[0]), "{gaps:?}");
        assert!(resting > 450, "{resting}");
    }

    #[test]
    fn printed_rows_count_wraps() {
        assert_eq!(printed_rows("abc\n", 80), 1);
        assert_eq!(printed_rows("a\n\nb\n", 80), 3);
        assert_eq!(printed_rows(&format!("{}\n", "x".repeat(80)), 80), 1);
        assert_eq!(printed_rows(&format!("{}\n", "x".repeat(81)), 80), 2);
        assert_eq!(printed_rows("\x1b[31mred\x1b[0m\n", 2), 2);
    }

    #[test]
    fn fits_needs_room_for_fox_and_composer() {
        // Fox top 12 rows above the prompt, rule and footer below: 15 rows.
        assert!(fits(15, 12, 2));
        assert!(!fits(14, 12, 2));
        // A menu that once opened 10 rows below needs that room too.
        assert!(!fits(20, 12, 10));
    }

    #[test]
    fn frames_repaint_changed_rows_relative_to_the_cursor() {
        let place = Placement { rows_up: 12, col: 2 };
        let rest = TRUE.rows(Pose::default());
        let blink = TRUE.rows(Pose { lids: Lids::Closed, ..Pose::default() });
        assert_eq!(frame_bytes(&rest, &rest, place), None);
        let bytes = frame_bytes(&rest, &blink, place).unwrap();
        assert!(bytes.starts_with("\x1b7"));
        assert!(bytes.ends_with("\x1b8"));
        // Eyes are on pixel rows 8-9: terminal row 4, i.e. 12 - 4 rows up.
        assert!(bytes.contains("\x1b8\x1b[8A\x1b[3G"), "{bytes:?}");
        assert!(!bytes.contains('\n'));
        assert!(!bytes.contains("\x1b[12A"));
        // Nothing painted on screen yet: every row.
        let all = frame_bytes(&[], &rest, place).unwrap();
        assert_eq!(all.matches("\x1b8\x1b[").count(), ROWS);
    }

    #[test]
    fn motion_follows_color_tty_and_env() {
        assert_eq!(motion(false, true, false), Motion::Hidden);
        assert_eq!(motion(true, false, false), Motion::Still);
        assert_eq!(motion(true, true, true), Motion::Still);
        assert_eq!(motion(true, true, false), Motion::Animated);
    }

    #[test]
    fn ansi256_picks_cube_or_grey() {
        assert_eq!(rgb_to_256((0, 0, 0)), 16);
        assert_eq!(rgb_to_256((255, 255, 255)), 231);
        assert_eq!(rgb_to_256((128, 128, 128)), 244);
    }
}

#[cfg(test)]
mod preview {
    use super::*;

    /// `cargo test preview_frames -- --ignored --nocapture` prints every
    /// pose, for judging the art in a real terminal.
    #[test]
    #[ignore]
    fn preview_frames() {
        let painter = Painter { depth: Depth::TrueColor, canvas: None };
        let poses = [
            Pose::default(),
            Pose { lids: Lids::Half, ..Pose::default() },
            Pose { lids: Lids::Closed, ..Pose::default() },
            Pose { look: Look::Left, ..Pose::default() },
            Pose { look: Look::Right, ..Pose::default() },
            Pose { ear: Ear::LeftTwitch, ..Pose::default() },
            Pose { glow: GLOW_LEVELS - 1, ..Pose::default() },
        ];
        let frames: Vec<Vec<String>> = poses.iter().map(|&p| painter.rows(p)).collect();
        println!();
        for row in 0..ROWS {
            let line: Vec<&str> = frames.iter().map(|f| f[row].as_str()).collect();
            println!("  {}", line.join("  "));
        }
    }
}
