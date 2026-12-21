//! The robot fox in the welcome banner.
//!
//! The art is hand-pixelled sprites, one character per pixel, colors from
//! [`palette`]. Two pixel rows share one terminal cell (`▀`/`▄` with the top
//! pixel as foreground and the bottom one as background), so pixels are
//! square and the art works in any terminal font.
//!
//! A [`Pose`] is a sprite (front, crouch, side, back, curled up), where it
//! sits on the [`WIDTH`]×[`HEIGHT`] canvas (anything outside is clipped), and
//! a few small overlays: eyelids, a glance, a stride, an ear twitch, a tail
//! flick, a breath, drifting "z"s. The intro is a list of keyframes
//! ([`INTRO`]): the fox drops in from above, lands with a squash, turns a
//! circle like a cat, and curls up. After that a [`Timeline`] adds idle life.
//!
//! The [`Animator`] repaints only the fox's cells while the composer waits
//! for input. Each frame is one `write()` of `ESC 7`, cursor moves, the
//! changed rows, `ESC 8`, so it never interleaves with rustyline's own
//! writes and never moves the cursor.

use std::io::IsTerminal;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Canvas width in pixels (terminal columns).
pub const WIDTH: usize = 30;
/// Canvas height in pixels.
pub const HEIGHT: usize = 22;
/// Terminal rows the canvas occupies.
pub const ROWS: usize = HEIGHT.div_ceil(2);

// ── Sprites ─────────────────────────────────────────────────────────────────
//
// `.` is transparent. `N` outline · `T` body · `L` highlight · `D` shade ·
// `B` deep shade · `O`/`o` ear inner · `M` mask · `E` glowing eye · `W` white
// fur · `K` nose · `G` forehead gem.

/// Sitting, facing the viewer.
const FRONT: &[&str] = &[
    "...NN..........NN.....",
    "...NTN........NTN.....",
    "...NTON......NOTN.....",
    "...NTOON....NOOTN.....",
    "..NTTOoNNNNNNoOTTN....",
    "..NDTTTTTGGTTTTTDN....",
    "..NMMMMTTTTTTMMMMN....",
    "..WMEEEMTTTTMEEEMW....",
    "..WWMEEMTTTTMEEMWW....",
    "..NWWMMWWTTWWMMWWN....",
    "...NWWWWWKKWWWWWN.....",
    "....NNWWWWWWWWNN..NN..",
    "....NTNWWWWWWNTN.NWWN.",
    "...NLTNWWWWWWNTDNNWWWN",
    "..NLTTTNWWWWNTTDDNTWWN",
    "..NTTTTNWWWWNTTTDNTTTN",
    ".NLTTTNTTNNTTNTTDNDTTN",
    ".NTTTTNTTNNTTNTDDNDTN.",
    ".NDTTDNTTNNTTNDDBBNDN.",
    ".NDDDNNWWNNWWNNBBBBN..",
    "..NNNNNNNNNNNNNNNNN...",
];

/// Front, squashed: landing, and settling down to lie.
const CROUCH: &[&str] = &[
    "...NN..........NN.....",
    "...NTN........NTN.....",
    "...NTON......NOTN.....",
    "...NTOON....NOOTN.....",
    "..NTTOoNNNNNNoOTTN....",
    "..NDTTTTTGGTTTTTDN....",
    "..NMMMMTTTTTTMMMMN....",
    "..WMEEEMTTTTMEEEMW....",
    "..WWMEEMTTTTMEEMWW....",
    "..NWWMMWWTTWWMMWWN....",
    "...NWWWWWKKWWWWWN.....",
    ".NTNNWWWWWWWWWWNNTNNN.",
    ".NLTTNWWWWWWWWNTTDNWWN",
    "NLTTTNTTNNNNTTNTDDNWWN",
    "NTTTNTTTNNNNTTTNDBNTTN",
    "NDDDNWWWN..NWWWNBBNDN.",
    ".NNNNNNNN..NNNNNNNNN..",
];

/// Standing in profile, facing right (mirrored to face left).
const SIDE: &[&str] = &[
    "...................N...N....",
    "..................NDN.NON...",
    "..NN..............NDDNTOON..",
    ".NWWN.............NDTTOOTN..",
    ".NWWWN...........NTTTTTTTN..",
    "NTWWWTN..........NTTTTTGTTN.",
    "NTTTTTTN........NTTTMMMMTTTN",
    "NTTTTTTN........NTTMEEEMTTTN",
    "NDTTTTTTN.......NTTTMMMWWWKN",
    ".NDTTTTTTN......NWWWWWWWNNN.",
    ".NDTTTTTTTNNNNNNNWWWWWNN....",
    "..NDDTTTTDLLLLLLTWWWWN......",
    "...NDDTTDTTTTTTTTTWWWN......",
    "....NNDDTTTTTTTTTTTWN.......",
    "....NDDTTTTTTTTTTTTDDN......",
    ".....NNDTTTTTTTTTTDDDN......",
    "......NTDNNNNNNNNTDNN.......",
    "......NTDN......NTDN........",
    "......NWWN......NWWN........",
    "......NNNN......NNNN........",
];

/// Sitting, seen from behind.
const BACK: &[&str] = &[
    "......NN..........NN..",
    "......NTN........NTN..",
    "......NTDN......NDTN..",
    "......NTDDN....NDDTN..",
    ".....NTTTDNNNNNNDTTTN.",
    ".....NTLLTTTTTTTTTTDN.",
    ".....NTLTTTTTTTTTTTDN.",
    ".....NTTTTTTTTTTTTTDN.",
    ".....NTTTTTTTTTTTTDDN.",
    ".....NDTTTTTTTTTTTDDN.",
    "......NDTTTTTTTTTDDN..",
    ".......NNDTTTTTTDNN...",
    ".......NTTNNNNNNTDN...",
    ".NN...NLTTTTDTTTTDDN..",
    "NWWN..NTTTTTDTTTTDDN..",
    "NWWWNNLTTTTTDTTTTTDDN.",
    "NTWWNNTTTTTTDTTTTTDDN.",
    "NTTTNTTTTTTTDTTTTTDDBN",
    "NDTTNDTTTTTTDTTTTTDBBN",
    ".NDDNDDDDDDDDDDDDDBBN.",
    "..NNNNNNNNNNNNNNNNNN..",
];

/// Lying curled up, head up, tail wrapped round the front: the resting fox.
const CURLED: &[&str] = &[
    "....NN..........NN............",
    "....NTN........NTN............",
    "....NTON......NOTN............",
    "....NTOON....NOOTN............",
    "...NTTOoNNNNNNoOTTN.NNNNN.....",
    "...NDTTTTTGGTTTTTDNNLLLLTNN...",
    "...NMMMMTTTTTTMMMMNLLTTTTTTN..",
    "...WMEEEMTTTTMEEEMWTTTTTTTTDN.",
    "...WWMEEMTTTTMEEMWWNTTTTTTTDDN",
    "..NNWWMMWWTTWWMMWWNTTTTTTTTDDN",
    ".NWNNWWWWWKKWWWWWNTTTTTTTTDDBN",
    "NWWWN.NNWWWWWWNN.NTTTTTTTDDDBN",
    "NWWWNNNNNNNNNNNNNNNNNNNTTDDDBN",
    "NTWWNLLLLLLLLLLLLLLLLLLNDDDDBN",
    ".NTTTTTTTTTTTTTTTTTTTTTTNDDBN.",
    "..NDDTTTTTTTTTTTTTTTTDDDDNBN..",
    "...NNDDDDDDDDDDDDDDDDDDNNN....",
    ".....NNNNNNNNNNNNNNNNNNNNN....",
];

/// Drifting sleep "z"s; `z` takes the fade color.
const Z_SMALL: &[&str] = &["zzz", ".z.", "z..", "zzz"];
const Z_BIG: &[&str] = &["zzzz", "..z.", ".z..", "zzzz"];

/// A small edit of one sprite. A space keeps the pixel underneath.
struct Patch {
    body: Body,
    x: usize,
    y: usize,
    rows: &'static [&'static str],
}

/// Mid-step legs.
const STRIDE: Patch = Patch {
    body: Body::Side,
    x: 0,
    y: 16,
    rows: &[
        "......NTDNNNNNNNNNTDN.......",
        ".....NTDN........NTDN.......",
        "....NWWN..........NWWN......",
        "....NNNN..........NNNN......",
    ],
};

/// The back rises one pixel.
const INHALE: Patch = Patch {
    body: Body::Curled,
    x: 18,
    y: 3,
    rows: &["  NNNNN     ", "NNLLLLTNN   ", "NLLTTTTTTN  ", "NLTTTTTTTTN ", "WTTTTTTTTDDN"],
};

/// The left ear's tip flicks outward.
const EAR_TWITCH: Patch = Patch { body: Body::Curled, x: 3, y: 0, rows: &["......", ".NNN..", "NTTON."] };

/// The tail tip lifts.
const TAIL_FLICK: Patch = Patch { body: Body::Curled, x: 0, y: 9, rows: &[".NN.", "NWWN", "NWWWN", "NTWWN", "NTTWN"] };

const PATCHES: [&Patch; 4] = [&STRIDE, &INHALE, &EAR_TWITCH, &TAIL_FLICK];

pub type Rgb = (u8, u8, u8);

/// Eye-glow levels, brightest first.
pub const GLOW_LEVELS: u8 = 5;

fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    let f = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    (f(a.0, b.0), f(a.1, b.1), f(a.2, b.2))
}

/// Color of a pixel character at a glow level (0 = brightest).
pub fn palette(ch: u8, glow: u8) -> Option<Rgb> {
    let t = glow.min(GLOW_LEVELS - 1) as f32 / (GLOW_LEVELS - 1) as f32;
    Some(match ch {
        b'N' => (0x20, 0x2a, 0x41),
        b'T' => (0x77, 0xd9, 0xd3),
        b'L' => (0xa9, 0xef, 0xe6),
        b'D' => (0x58, 0x9c, 0xb1),
        b'B' => (0x3e, 0x6f, 0x8b),
        b'O' => (0xf3, 0xbe, 0x75),
        b'o' => (0xd9, 0x89, 0x4a),
        b'M' => (0x1b, 0x30, 0x40),
        b'E' => mix((0xb4, 0xfe, 0xfc), (0x6c, 0xd2, 0xdc), t),
        b'e' => (0x3f, 0x8f, 0xa0),
        b'W' => (0xf3, 0xf3, 0xee),
        b'K' => (0x19, 0x16, 0x28),
        b'G' => mix((0xff, 0xcf, 0x6a), (0xd0, 0x8e, 0x34), t),
        // Sleep "z"s, fading as they rise.
        b'1' => (0x9f, 0xdc, 0xe6),
        b'2' => (0x6f, 0xa9, 0xbf),
        b'3' => (0x4f, 0x78, 0x93),
        _ => return None,
    })
}

// ── Poses ───────────────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Body {
    Front,
    Crouch,
    Side,
    Back,
    #[default]
    Curled,
}

fn sprite(body: Body) -> &'static [&'static str] {
    match body {
        Body::Front => FRONT,
        Body::Crouch => CROUCH,
        Body::Side => SIDE,
        Body::Back => BACK,
        Body::Curled => CURLED,
    }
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

/// One drifting "z": canvas position of its top-left pixel and how faded it
/// is (0 = brightest, 2 = faintest).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Zzz {
    pub x: i32,
    pub y: i32,
    pub big: bool,
    pub fade: u8,
}

/// One frame of the fox. `Pose::default()` is the resting frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pose {
    pub body: Body,
    /// Mirrored left to right.
    pub flip: bool,
    /// Canvas position of the sprite's top-left pixel (may be off canvas).
    pub x: i32,
    pub y: i32,
    pub lids: Lids,
    pub look: Look,
    pub stride: bool,
    pub inhale: bool,
    pub ear: bool,
    pub tail: bool,
    pub glow: u8,
    pub zs: [Option<Zzz>; 2],
}

/// The curled fox, sitting on the canvas floor.
const REST_Y: i32 = (HEIGHT - CURLED.len()) as i32;

impl Default for Pose {
    fn default() -> Self {
        Pose {
            body: Body::Curled,
            flip: false,
            x: 0,
            y: REST_Y,
            lids: Lids::Open,
            look: Look::Ahead,
            stride: false,
            inhale: false,
            ear: false,
            tail: false,
            glow: 0,
            zs: [None; 2],
        }
    }
}

pub type Grid = [[u8; WIDTH]; HEIGHT];

/// Copy `pixels` onto `grid` with its top-left at (`x`, `y`), mirrored if
/// `flip`. Transparent pixels and anything off the canvas are skipped.
fn blit(grid: &mut Grid, pixels: &[Vec<u8>], x: i32, y: i32, flip: bool) {
    for (row, line) in pixels.iter().enumerate() {
        let cy = y + row as i32;
        if !(0..HEIGHT as i32).contains(&cy) {
            continue;
        }
        let w = line.len();
        for (col, &ch) in line.iter().enumerate() {
            let cx = x + if flip { (w - 1 - col) as i32 } else { col as i32 };
            if ch != b'.' && (0..WIDTH as i32).contains(&cx) {
                grid[cy as usize][cx as usize] = ch;
            }
        }
    }
}

fn pixels(rows: &[&str]) -> Vec<Vec<u8>> {
    rows.iter().map(|r| r.bytes().collect()).collect()
}

/// Glances and eyelids, for any sprite: they only touch `E` pixels.
fn eyes(px: &mut [Vec<u8>], lids: Lids, look: Look) {
    if look != Look::Ahead {
        for line in px.iter_mut() {
            let mut col = 0;
            while col < line.len() {
                if line[col] != b'E' {
                    col += 1;
                    continue;
                }
                let start = col;
                while col < line.len() && line[col] == b'E' {
                    col += 1;
                }
                if col - start > 1 {
                    // The lit part shifts toward the look direction.
                    let dark = if look == Look::Left { col - 1 } else { start };
                    line[dark] = b'M';
                }
            }
        }
    }
    if lids == Lids::Open {
        return;
    }
    let before: Vec<Vec<u8>> = px.to_vec();
    let is_eye = |r: usize, c: i32| {
        c >= 0 && before.get(r).and_then(|l| l.get(c as usize)) == Some(&b'E')
    };
    for (r, line) in px.iter_mut().enumerate() {
        for (c, ch) in line.iter_mut().enumerate() {
            if *ch != b'E' {
                continue;
            }
            let c = c as i32;
            // The upper row of a two-row eye is the lid.
            let upper = !(r > 0 && is_eye(r - 1, c)) && (c - 1..=c + 1).any(|cc| is_eye(r + 1, cc));
            *ch = match (lids, upper) {
                (_, true) => b'M',
                (Lids::Closed, false) => b'e',
                _ => b'E',
            };
        }
    }
}

/// The pixel map of a pose.
pub fn pose_grid(pose: &Pose) -> Grid {
    let mut px = pixels(sprite(pose.body));
    let wanted = [pose.stride, pose.inhale, pose.ear, pose.tail];
    for (patch, on) in PATCHES.iter().zip(wanted) {
        if !on || patch.body != pose.body {
            continue;
        }
        for (dy, row) in patch.rows.iter().enumerate() {
            for (dx, ch) in row.bytes().enumerate() {
                if ch != b' ' {
                    if let Some(p) = px.get_mut(patch.y + dy).and_then(|l| l.get_mut(patch.x + dx)) {
                        *p = ch;
                    }
                }
            }
        }
    }
    eyes(&mut px, pose.lids, pose.look);
    let mut grid = [[b'.'; WIDTH]; HEIGHT];
    blit(&mut grid, &px, pose.x, pose.y, pose.flip);
    for z in pose.zs.iter().flatten() {
        let shade = b'1' + z.fade.min(2);
        let glyph: Vec<Vec<u8>> = pixels(if z.big { Z_BIG } else { Z_SMALL })
            .into_iter()
            .map(|l| l.into_iter().map(|c| if c == b'z' { shade } else { c }).collect())
            .collect();
        blit(&mut grid, &glyph, z.x, z.y, false);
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

/// Hand-picked xterm-256 colors where the nearest one would blur shades
/// together or shift their hue (the outline and mask would both become one
/// grey, the deep shade purple).
const ANSI256: [(u8, u8); 6] = [(b'N', 236), (b'M', 234), (b'L', 159), (b'D', 67), (b'B', 24), (b'O', 215)];

fn sgr_color(rgb: Rgb, depth: Depth, fg: bool) -> String {
    let lead = if fg { 38 } else { 48 };
    match depth {
        Depth::TrueColor => format!("{lead};2;{};{};{}", rgb.0, rgb.1, rgb.2),
        Depth::Ansi256 => {
            let picked = ANSI256.iter().find(|(ch, _)| palette(*ch, 0) == Some(rgb)).map(|&(_, n)| n);
            format!("{lead};5;{}", picked.unwrap_or_else(|| rgb_to_256(rgb)))
        }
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
        self.render(&pose_grid(&pose), pose.glow)
    }

    /// The empty canvas (the intro starts from it).
    pub fn blank(&self) -> Vec<String> {
        self.render(&[[b'.'; WIDTH]; HEIGHT], 0)
    }

    fn render(&self, grid: &Grid, glow: u8) -> Vec<String> {
        let color = |ch: u8| palette(ch, glow);
        let clear_bg = match self.canvas {
            Some(rgb) => sgr_color(rgb, self.depth, false),
            None => "49".to_string(),
        };
        let mut out = Vec::with_capacity(ROWS);
        for row in 0..ROWS {
            let mut line = String::new();
            let mut last = String::new();
            for x in 0..WIDTH {
                let top = color(grid[row * 2][x]);
                let bottom = if row * 2 + 1 < HEIGHT { color(grid[row * 2 + 1][x]) } else { None };
                let (sgr, glyph) = match (top, bottom) {
                    (None, None) => (clear_bg.clone(), ' '),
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

/// Fewest terminal rows worth spending [`ROWS`] of on the fox: the box, a
/// tip, and the composer still leave room for the conversation.
pub const MIN_TERM_ROWS: usize = ROWS + 12;

/// Whether a terminal this tall has room for the fox (unknown size: yes).
pub fn tall_enough(term_rows: Option<usize>) -> bool {
    term_rows.is_none_or(|rows| rows >= MIN_TERM_ROWS)
}

/// The terminal's height, if known.
pub fn term_rows() -> Option<usize> {
    term_size().map(|(_, rows)| rows)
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

// ── Intro ───────────────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ease {
    Hold,
    Linear,
    /// Accelerating, like falling.
    In,
}

/// One step of the intro: a sprite moving from `from` to `to` over `ms`.
#[derive(Clone, Copy, Debug)]
struct Key {
    ms: u64,
    body: Body,
    flip: bool,
    from: (i32, i32),
    to: (i32, i32),
    ease: Ease,
    /// Alternate the stride while moving.
    walk: bool,
    lids: Lids,
}

const fn key(ms: u64, body: Body, at: (i32, i32)) -> Key {
    Key { ms, body, flip: false, from: at, to: at, ease: Ease::Hold, walk: false, lids: Lids::Open }
}

const fn walk(ms: u64, flip: bool, from: (i32, i32), to: (i32, i32)) -> Key {
    Key { ms, body: Body::Side, flip, from, to, ease: Ease::Linear, walk: true, lids: Lids::Open }
}

const fn lids(mut k: Key, lids: Lids) -> Key {
    k.lids = lids;
    k
}

/// Sitting on the canvas floor, head where the curled fox's head will be.
const SIT: (i32, i32) = (1, (HEIGHT - FRONT.len()) as i32);
const CROUCHED: (i32, i32) = (1, (HEIGHT - CROUCH.len()) as i32);
const STAND_Y: i32 = (HEIGHT - SIDE.len()) as i32;
const BACK_AT: (i32, i32) = (3, (HEIGHT - BACK.len()) as i32 - 1);

/// Drop in, land, look about, turn a circle, curl up.
const INTRO: &[Key] = &[
    Key {
        ms: 440,
        body: Body::Front,
        flip: false,
        from: (SIT.0, -(FRONT.len() as i32)),
        to: SIT,
        ease: Ease::In,
        walk: false,
        lids: Lids::Open,
    },
    lids(key(110, Body::Crouch, CROUCHED), Lids::Half),
    key(80, Body::Front, (SIT.0, SIT.1 - 1)),
    key(220, Body::Front, SIT),
    lids(key(100, Body::Front, SIT), Lids::Closed),
    key(200, Body::Front, SIT),
    walk(300, false, (0, STAND_Y), (2, STAND_Y)),
    key(200, Body::Back, BACK_AT),
    walk(300, true, (2, STAND_Y), (0, STAND_Y)),
    key(150, Body::Front, SIT),
    key(140, Body::Crouch, CROUCHED),
    lids(key(260, Body::Curled, (0, REST_Y)), Lids::Closed),
    lids(key(140, Body::Curled, (0, REST_Y)), Lids::Half),
];

/// How long the intro runs.
pub fn intro_ms() -> u64 {
    INTRO.iter().map(|k| k.ms).sum()
}

/// Stride length while walking.
const STEP_MS: u64 = 100;

fn intro_pose(t: u64) -> Option<Pose> {
    let mut start = 0;
    for k in INTRO {
        if t < start + k.ms {
            let local = t - start;
            let p = local as f32 / k.ms as f32;
            let p = match k.ease {
                Ease::Hold => 0.0,
                Ease::Linear => p,
                Ease::In => p * p,
            };
            let lerp = |a: i32, b: i32| a + ((b - a) as f32 * p).round() as i32;
            return Some(Pose {
                body: k.body,
                flip: k.flip,
                x: lerp(k.from.0, k.to.0),
                y: lerp(k.from.1, k.to.1),
                lids: k.lids,
                stride: k.walk && (local / STEP_MS).is_multiple_of(2),
                ..Pose::default()
            });
        }
        start += k.ms;
    }
    None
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

/// A one-off event: when it starts and how long it lasts.
#[derive(Clone, Copy, Debug)]
struct Event {
    at: u64,
    len: u64,
    double: bool,
}

/// When things happen: the intro, then irregular blinks, glances, ear
/// twitches, tail flicks and dozes, a slow breath, and a slow eye glow.
#[derive(Clone, Debug)]
pub struct Timeline {
    rng: Rng,
    intro_end: u64,
    blink: Event,
    glance: Event,
    look: Look,
    ear: Event,
    tail: Event,
    doze: Event,
}

const BLINK_LEN: u64 = 220;
const GLOW_PERIOD: u64 = 4200;
const BREATH_PERIOD: u64 = 3800;
/// How long one "z" takes to drift up and fade.
const Z_LIFE: u64 = 1800;
/// Time between "z"s (one in the air at a time).
const Z_EVERY: u64 = 1900;
/// Eyes take this long to close or open when dozing off or waking.
const DROWSE: u64 = 350;

impl Timeline {
    pub fn new(seed: u64) -> Self {
        let mut rng = Rng(seed | 1);
        let end = intro_ms();
        let mut at = |lo: u64, hi: u64, len: u64| Event { at: end + rng.range(lo, hi), len, double: false };
        let blink = at(1400, 2800, BLINK_LEN);
        let glance = at(5000, 8000, 1500);
        let ear = at(2500, 5000, 160);
        let tail = at(3800, 6500, 160);
        let doze = at(8000, 11000, 8000);
        Self { rng, intro_end: end, blink, glance, look: Look::Left, ear, tail, doze }
    }

    /// Typing cut the intro short: from `t` on, only the resting fox.
    pub fn finish_intro(&mut self, t: u64) {
        self.intro_end = self.intro_end.min(t);
    }

    /// Whether the intro is still running at `t`.
    pub fn in_intro(&self, t: u64) -> bool {
        t < self.intro_end
    }

    /// The pose at `t` milliseconds since the animation started. `t` must
    /// not go backwards.
    pub fn pose(&mut self, t: u64) -> Pose {
        let mut pose = if self.in_intro(t) { intro_pose(t).unwrap_or_default() } else { self.idle(t) };
        // Glow: a slow breath between the brightest and dimmest level.
        let angle = (t % GLOW_PERIOD) as f32 / GLOW_PERIOD as f32 * std::f32::consts::TAU;
        let depth = (1.0 - angle.cos()) / 2.0;
        pose.glow = (depth * (GLOW_LEVELS - 1) as f32).round() as u8;
        pose
    }

    fn idle(&mut self, t: u64) -> Pose {
        let mut pose = Pose::default();
        let since = t - self.intro_end;
        pose.inhale = (since % BREATH_PERIOD) >= BREATH_PERIOD / 2;

        // Dozing: the eyes drift shut, "z"s rise, then it wakes again.
        if t >= self.doze.at + self.doze.len {
            self.doze.at = t + self.rng.range(20000, 38000);
            self.doze.len = self.rng.range(6500, 10000);
        }
        let dozing = t >= self.doze.at;
        if dozing {
            let phase = t - self.doze.at;
            let len = self.doze.len;
            pose.lids = if phase < DROWSE || phase + DROWSE >= len { Lids::Half } else { Lids::Closed };
            // Each "z" finishes before the eyes open again; two at most are
            // in the air at once.
            let mut k = 0;
            loop {
                let born = DROWSE + 300 + k * Z_EVERY;
                if born > phase || born + Z_LIFE + DROWSE > len {
                    break;
                }
                if phase < born + Z_LIFE {
                    let q = (phase - born) as f32 / Z_LIFE as f32;
                    pose.zs[k as usize % 2] = Some(zzz(q));
                }
                k += 1;
            }
            // Breathing slows when asleep.
            pose.inhale = (since % (BREATH_PERIOD * 3 / 2)) >= BREATH_PERIOD * 3 / 4;
        }

        // Blinks: lids drop fast, open a little slower; sometimes twice.
        let blink_end = self.blink.at + if self.blink.double { BLINK_LEN * 2 + 120 } else { BLINK_LEN };
        if t >= blink_end {
            self.blink.at = t + self.rng.range(2400, 6500);
            self.blink.double = self.rng.chance(20);
        } else if t >= self.blink.at && !dozing {
            let mut phase = t - self.blink.at;
            if self.blink.double && phase >= BLINK_LEN + 120 {
                phase -= BLINK_LEN + 120;
            }
            pose.lids = match phase {
                0..=109 => Lids::Closed,
                110..=BLINK_LEN => Lids::Half,
                _ => Lids::Open,
            };
        }

        // Glances: look to one side for a moment, now and then.
        if t >= self.glance.at + self.glance.len {
            self.glance.at = t + self.rng.range(7000, 15000);
            self.glance.len = self.rng.range(1100, 2300);
            self.look = if self.rng.chance(50) { Look::Left } else { Look::Right };
        } else if t >= self.glance.at && !dozing {
            pose.look = self.look;
        }

        // Ear twitches: a quick flick, sometimes two.
        let ear_len = if self.ear.double { 480 } else { 160 };
        if t >= self.ear.at + ear_len {
            self.ear.at = t + self.rng.range(5000, 12000);
            self.ear.double = self.rng.chance(40);
        } else if t >= self.ear.at {
            let phase = t - self.ear.at;
            pose.ear = phase < 160 || (320..480).contains(&phase);
        }

        // Tail flicks: the tip lifts, once or twice.
        let tail_len = if self.tail.double { 520 } else { 200 };
        if t >= self.tail.at + tail_len {
            self.tail.at = t + self.rng.range(6000, 13000);
            self.tail.double = self.rng.chance(50);
        } else if t >= self.tail.at {
            let phase = t - self.tail.at;
            pose.tail = phase < 200 || (320..520).contains(&phase);
        }
        pose
    }
}

/// A "z" `q` of the way (0..1) through its drift: up and to the right from
/// the gap between the ears and the back, swaying, growing, then fading
/// out before it reaches the top of the canvas.
fn zzz(q: f32) -> Zzz {
    let sway = ((q * std::f32::consts::TAU).sin() * 1.2).round() as i32;
    Zzz {
        x: 19 + (q * 5.0).round() as i32 + sway,
        y: REST_Y - 1 - (q * 3.0).round() as i32,
        big: q >= 0.35,
        fade: if q < 0.55 { 0 } else if q < 0.8 { 1 } else { 2 },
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

/// Frame interval during the intro (~18 fps).
const INTRO_TICK: Duration = Duration::from_millis(55);
/// Frame interval while idling; most ticks change nothing and write nothing.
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

    /// Stop for good, first putting the resting frame back if anything else
    /// is showing (mid-intro, a blink, a doze). `rows_up` is how far the
    /// fox's top row now is above the cursor.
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
    // Rendering is skipped when the pose has not changed.
    let mut last: Option<(Pose, Vec<String>)> = None;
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
        let t = started.elapsed().as_millis() as u64;
        // Typing holds the fox at rest, and skips whatever is left of the
        // intro.
        let pose = if gate.idle {
            timeline.pose(t)
        } else {
            timeline.finish_intro(t);
            Pose::default()
        };
        let settled = state.last_key.as_deref() == Some(gate.key.as_str());
        state.last_key = Some(gate.key.clone());
        if settled && gate.on_prompt_row {
            let rows = match &last {
                Some((shown, rows)) if *shown == pose => rows.clone(),
                _ => inner.painter.rows(pose),
            };
            last = Some((pose, rows.clone()));
            inner.paint(&mut state, rows, inner.place, gate.extent);
        }
        let tick = if timeline.in_intro(t) { INTRO_TICK } else { TICK };
        state = inner.wake.wait_timeout(state, tick).unwrap().0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TRUE: Painter = Painter { depth: Depth::TrueColor, canvas: None };
    const BODIES: [Body; 5] = [Body::Front, Body::Crouch, Body::Side, Body::Back, Body::Curled];

    fn known(c: u8) -> bool {
        c == b'.' || palette(c, 0).is_some()
    }

    #[test]
    fn sprites_are_rectangular_and_fit_the_canvas() {
        for body in BODIES {
            let rows = sprite(body);
            let w = rows[0].len();
            assert!(w <= WIDTH && rows.len() <= HEIGHT, "{body:?}");
            for row in rows {
                assert_eq!(row.len(), w, "{body:?}: {row}");
                assert!(row.bytes().all(known), "{body:?}: {row}");
            }
            // Every pose has eyes or (from behind) none at all.
            let eyes = rows.iter().any(|r| r.contains('E'));
            assert_eq!(eyes, body != Body::Back, "{body:?}");
        }
        for glyph in [Z_SMALL, Z_BIG] {
            assert!(glyph.iter().all(|r| r.len() == glyph[0].len() && r.bytes().all(|c| c == b'.' || c == b'z')));
        }
    }

    #[test]
    fn patches_stay_inside_their_sprite() {
        for patch in PATCHES {
            let rows = sprite(patch.body);
            assert!(patch.y + patch.rows.len() <= rows.len());
            for row in patch.rows {
                assert!(patch.x + row.len() <= rows[0].len(), "{row}");
                assert!(row.bytes().all(|c| c == b' ' || known(c)), "{row}");
            }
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
        // A fully transparent cell is a plain space on the default background.
        assert!(rows[0].starts_with("\x1b[0;49m "));
        // Ear tips: the outline color under the transparent background.
        let ears = &rows[REST_Y as usize / 2];
        assert!(ears.contains("\x1b[0;38;2;32;42;65;49m▄"), "{ears:?}");
        let mut p = Painter { depth: Depth::TrueColor, canvas: Some((1, 2, 3)) };
        assert!(p.rows(Pose::default())[0].starts_with("\x1b[0;48;2;1;2;3m "));
        p.depth = Depth::Ansi256;
        let rows = p.rows(Pose::default());
        assert!(!rows.iter().any(|r| r.contains(";2;")));
        // Outline and mask stay apart in 256 colors.
        assert!(rows.iter().any(|r| r.contains("38;5;236")) && rows.iter().any(|r| r.contains("5;234")));
        let blank = TRUE.blank();
        assert_eq!(blank.len(), ROWS);
        assert!(blank.iter().all(|r| crate::theme::visible_width(r) == WIDTH && !r.contains('▀')));
    }

    fn drawn(grid: &Grid) -> usize {
        grid.iter().flatten().filter(|&&c| c != b'.').count()
    }

    #[test]
    fn sprites_clip_at_every_edge() {
        let full = drawn(&pose_grid(&Pose { body: Body::Front, x: 0, y: 0, ..Pose::default() }));
        assert!(full > 200);
        // Wholly off the canvas in any direction: nothing drawn, no panic.
        for (x, y) in [(0, -30), (0, 40), (-40, 0), (40, 0), (i32::MIN / 2, i32::MAX / 2)] {
            let grid = pose_grid(&Pose { body: Body::Front, x, y, ..Pose::default() });
            assert_eq!(drawn(&grid), 0, "{x},{y}");
        }
        // Half above the top: only the lower half shows, at the top.
        let half = pose_grid(&Pose { body: Body::Front, x: 0, y: -10, ..Pose::default() });
        assert_eq!(half[0], pose_grid(&Pose { body: Body::Front, x: 0, y: 0, ..Pose::default() })[10]);
        assert!(half[HEIGHT - 1].iter().all(|&c| c == b'.'));
        // Hanging off the right: the left part shows, unshifted.
        let right = pose_grid(&Pose { body: Body::Curled, x: 10, ..Pose::default() });
        assert_eq!(&right[REST_Y as usize][10..], &CURLED[0].as_bytes()[..WIDTH - 10]);
        // Mirroring keeps the pixel count.
        let side = Pose { body: Body::Side, x: 1, y: 2, ..Pose::default() };
        assert_eq!(drawn(&pose_grid(&side)), drawn(&pose_grid(&Pose { flip: true, ..side })));
    }

    #[test]
    fn eyelids_and_glances_touch_only_the_eyes() {
        let rest = pose_grid(&Pose::default());
        let y = REST_Y as usize;
        let blink = pose_grid(&Pose { lids: Lids::Closed, ..Pose::default() });
        let half = pose_grid(&Pose { lids: Lids::Half, ..Pose::default() });
        let left = pose_grid(&Pose { look: Look::Left, ..Pose::default() });
        for grid in [&blink, &half, &left] {
            for (r, (a, b)) in rest.iter().zip(grid.iter()).enumerate() {
                for (c, (&a, &b)) in a.iter().zip(b.iter()).enumerate() {
                    assert!(a == b || a == b'E', "{r},{c}");
                }
            }
        }
        // Closed: the upper eye row goes dark, the lower one is a dim slit.
        assert!(!blink[y + 7].contains(&b'E') && !blink[y + 8].contains(&b'E'));
        assert_eq!(blink[y + 8].iter().filter(|&&c| c == b'e').count(), 4);
        // Half: only the lower row stays lit.
        assert!(!half[y + 7].contains(&b'E') && half[y + 8].contains(&b'E'));
        // Glancing left darkens the right edge of each eye.
        assert_eq!(rest[y + 7][7], b'E');
        assert_eq!(left[y + 7][7], b'M');
        assert_eq!(left[y + 7][5], b'E');
        // Glow changes colors, not pixels.
        assert_ne!(TRUE.rows(Pose { glow: GLOW_LEVELS - 1, ..Pose::default() }), TRUE.rows(Pose::default()));
    }

    #[test]
    fn intro_drops_in_turns_and_curls_up() {
        let total = intro_ms();
        assert!((2000..=3200).contains(&total), "{total}");
        // It starts above the canvas, so the first frame is empty.
        assert_eq!(drawn(&pose_grid(&intro_pose(0).unwrap())), 0);
        let mut bodies = Vec::new();
        let mut last_y = i32::MIN;
        for t in (0..total).step_by(10) {
            let pose = intro_pose(t).unwrap();
            if bodies.last() != Some(&(pose.body, pose.flip)) {
                bodies.push((pose.body, pose.flip));
            }
            // Falling never goes back up.
            if t < INTRO[0].ms {
                assert!(pose.y >= last_y);
                last_y = pose.y;
            }
            // Once landed, the whole fox is on the canvas.
            if t >= INTRO[0].ms {
                let h = sprite(pose.body).len() as i32;
                let w = sprite(pose.body)[0].len() as i32;
                assert!(pose.x >= 0 && pose.y >= 0 && pose.x + w <= WIDTH as i32 && pose.y + h <= HEIGHT as i32, "{t}: {pose:?}");
            }
        }
        // Drop, squash, turn right, back, turn left, face front, curl up.
        let order = [
            (Body::Front, false),
            (Body::Crouch, false),
            (Body::Front, false),
            (Body::Side, false),
            (Body::Back, false),
            (Body::Side, true),
            (Body::Front, false),
            (Body::Crouch, false),
            (Body::Curled, false),
        ];
        assert_eq!(bodies, order);
        assert_eq!(intro_pose(total), None);
        // The last intro frame is the resting one, eyes aside.
        let end = intro_pose(total - 1).unwrap();
        assert_eq!(Pose { lids: Lids::Open, ..end }, Pose::default());
    }

    #[test]
    fn walking_alternates_strides() {
        let walk_start: u64 = INTRO.iter().take_while(|k| !k.walk).map(|k| k.ms).sum();
        let a = intro_pose(walk_start + 10).unwrap();
        let b = intro_pose(walk_start + STEP_MS + 10).unwrap();
        assert_eq!(a.body, Body::Side);
        assert_ne!(a.stride, b.stride);
        assert_ne!(pose_grid(&a)[HEIGHT - 1], pose_grid(&Pose { stride: !a.stride, ..a })[HEIGHT - 1]);
    }

    #[test]
    fn timeline_idles_irregularly_and_rests_mostly() {
        let mut timeline = Timeline::new(42);
        let start = intro_ms();
        let mut blinks = Vec::new();
        let (mut resting, mut dozing, mut tails, mut ears, mut zs) = (0, 0, 0, 0, 0);
        let mut was_closed = false;
        for tick in 0..1200 {
            let t = start + tick * 100;
            let pose = timeline.pose(t);
            assert_eq!(pose.body, Body::Curled);
            let closed = pose.lids != Lids::Open;
            if closed && !was_closed && pose.zs.iter().all(Option::is_none) {
                blinks.push(t);
            }
            was_closed = closed;
            if pose.lids == Lids::Closed && pose.zs.iter().any(Option::is_some) {
                dozing += 1;
            }
            tails += pose.tail as usize;
            ears += pose.ear as usize;
            for z in pose.zs.iter().flatten() {
                zs += 1;
                // "z"s drift above the fox, wholly on the canvas and clear
                // of the sprite.
                assert!(z.x >= 0 && z.x + 4 <= WIDTH as i32 && z.y >= 0, "{z:?}");
                let clear = pose_grid(&Pose { zs: [None; 2], ..pose });
                let with = pose_grid(&pose);
                for (a, b) in clear.iter().flatten().zip(with.iter().flatten()) {
                    assert!(*a == b'.' || a == b, "{z:?}");
                }
            }
            if !closed && pose.look == Look::Ahead && !pose.ear && !pose.tail {
                resting += 1;
            }
            assert!(pose.glow < GLOW_LEVELS);
        }
        assert!(blinks.len() >= 8, "{blinks:?}");
        let gaps: Vec<u64> = blinks.windows(2).map(|w| w[1] - w[0]).collect();
        assert!(gaps.iter().any(|&g| g != gaps[0]), "{gaps:?}");
        assert!(dozing > 40 && zs > 30, "{dozing} {zs}");
        assert!(tails > 0 && ears > 0);
        assert!(resting > 600, "{resting}");
    }

    #[test]
    fn typing_cuts_the_intro_short() {
        let mut timeline = Timeline::new(7);
        assert!(timeline.in_intro(500));
        timeline.finish_intro(500);
        assert!(!timeline.in_intro(500));
        assert_eq!(timeline.pose(600).body, Body::Curled);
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
        assert!(tall_enough(None));
        assert!(tall_enough(Some(MIN_TERM_ROWS)));
        assert!(!tall_enough(Some(MIN_TERM_ROWS - 1)));
    }

    #[test]
    fn frames_repaint_changed_rows_relative_to_the_cursor() {
        let place = Placement { rows_up: 14, col: 2 };
        let rest = TRUE.rows(Pose::default());
        let blink = TRUE.rows(Pose { lids: Lids::Closed, ..Pose::default() });
        assert_eq!(frame_bytes(&rest, &rest, place), None);
        let bytes = frame_bytes(&rest, &blink, place).unwrap();
        assert!(bytes.starts_with("\x1b7"));
        assert!(bytes.ends_with("\x1b8"));
        // Eyes are on sprite rows 7-8, canvas rows 11-12: terminal rows 5-6.
        let eye_row = (REST_Y as usize + 7) / 2;
        assert!(bytes.contains(&format!("\x1b8\x1b[{}A\x1b[3G", 14 - eye_row)), "{bytes:?}");
        assert!(!bytes.contains('\n'));
        assert!(!bytes.contains("\x1b[14A"));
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

    fn show(frames: &[Vec<String>]) {
        println!();
        for row in 0..ROWS {
            let line: Vec<&str> = frames.iter().map(|f| f[row].as_str()).collect();
            println!("  {}", line.join("  "));
        }
    }

    /// `cargo test preview_frames -- --ignored --nocapture` prints the intro
    /// and the idle poses, for judging the art in a real terminal.
    #[test]
    #[ignore]
    fn preview_frames() {
        let painter = Painter { depth: Depth::TrueColor, canvas: None };
        let intro: Vec<Vec<String>> =
            (0..intro_ms()).step_by(110).map(|t| painter.rows(intro_pose(t).unwrap())).collect();
        for chunk in intro.chunks(4) {
            show(chunk);
        }
        let rest = Pose::default();
        let idle = [
            rest,
            Pose { lids: Lids::Closed, ..rest },
            Pose { look: Look::Left, ..rest },
            Pose { inhale: true, ear: true, ..rest },
            Pose { tail: true, ..rest },
            Pose { lids: Lids::Closed, zs: [Some(zzz(0.2)), Some(zzz(0.7))], ..rest },
        ];
        let frames: Vec<Vec<String>> = idle.iter().map(|&p| painter.rows(p)).collect();
        for chunk in frames.chunks(4) {
            show(chunk);
        }
    }
}
