//! The voice as bars: the newest at the left, where the speaker's words
//! begin, the older ones on their way to the right, fading like breath.
//! A bar never changes its height, so it travels instead of shimmering.

use crate::theme::{self, color::to_hex};
use crate::voice::{Level, Session};
use meccha_stage::ease;
use std::collections::VecDeque;

/// Levels in one bar: 2 of 20 ms.
const PER_BAR: usize = 2;
const KEPT: usize = 160;
/// Colors on the way from the voice to the background.
const TONES: usize = 8;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Bar {
    height: f32,
    clipped: bool,
}

/// How loud the room and the speaker are: bars show where a sound stands
/// between the two, so a quiet microphone draws the same voice as a loud
/// one.
struct Scale {
    room: f32,
    voice: f32,
}

impl Scale {
    /// The least distance between the two (10 dB): the hiss of an empty
    /// room is not blown up into speech.
    const LEAST: f32 = 0.2;

    fn follow(&mut self, level: &Level) {
        let toward = |from: f32, to: f32, part: f32| from + (to - from) * part;
        // The room is what the sound falls back to; it only slowly turns
        // out to be louder than thought.
        let room = if level.height < self.room { 0.2 } else if level.speech { 0.0 } else { 0.01 };
        self.room = toward(self.room, level.height, room);
        if level.height > self.voice {
            self.voice = toward(self.voice, level.height, 0.5);
        } else if level.speech {
            // Half of the way down in about four seconds of speech.
            self.voice = toward(self.voice, level.height, 0.0035);
        }
        self.voice = self.voice.max(self.room + Self::LEAST);
    }

    fn height(&self, level: f32) -> f32 {
        ((level - self.room) / (self.voice - self.room)).clamp(0.0, 1.0).powf(1.4)
    }
}

#[derive(Default)]
pub(super) struct Wave {
    /// Newest first.
    bars: VecDeque<Bar>,
    scale: Option<Scale>,
    /// Levels read so far, and those of the bar that is being filled.
    read: usize,
    filling: Vec<Level>,
}

const PLAIN: [char; 9] = [' ', '_', '.', ':', '-', '=', '+', '*', '#'];

/// Whether the terminal can be expected to draw block elements: a UTF-8
/// locale, and not the Linux console, whose font has none of the low ones.
pub(crate) fn blocks() -> bool {
    static BLOCKS_OK: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *BLOCKS_OK.get_or_init(|| {
        let set = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
        blocks_in(set("LC_ALL").or_else(|| set("LC_CTYPE")).or_else(|| set("LANG")).as_deref(), set("TERM").as_deref())
    })
}

fn blocks_in(locale: Option<&str>, term: Option<&str>) -> bool {
    let locale = locale.unwrap_or("").to_ascii_lowercase();
    // No locale at all says nothing (macOS over SSH): the rest of the
    // screen is Unicode already.
    let utf8 = locale.is_empty() || locale.contains("utf-8") || locale.contains("utf8");
    utf8 && !matches!(term, Some("linux" | "dumb" | "vt100" | "vt220"))
}

impl Wave {
    pub(super) fn read(&mut self, session: &Session) {
        // The count and the levels are two calls: take them again if a new
        // level came in between, so every level lands in its own bar.
        for _ in 0..4 {
            let count = session.level_count();
            let fresh = session.levels(count - self.read);
            if session.level_count() == count {
                self.feed(count, &fresh);
                return;
            }
        }
    }

    /// `fresh` are the newest of `count` levels since the start.
    fn feed(&mut self, count: usize, fresh: &[Level]) {
        for level in fresh {
            let scale = self.scale.get_or_insert(Scale { room: level.height.min(0.3), voice: 0.0 });
            scale.follow(level);
            self.filling.push(*level);
            if self.filling.len() == PER_BAR {
                let mean = self.filling.iter().map(|l| l.height).sum::<f32>() / PER_BAR as f32;
                let clipped = self.filling.iter().any(|l| l.clipped);
                self.bars.push_front(Bar { height: scale.height(mean), clipped });
                self.bars.truncate(KEPT);
                self.filling.clear();
            }
        }
        self.read = count;
    }

    /// The bars, `width` columns of them.
    pub(super) fn paint(&self, width: usize, blocks: bool, color: bool) -> String {
        // The theme's own glyphs, and nothing for silence.
        let ramp = |step: usize| match step {
            _ if !blocks => PLAIN[step],
            0 => ' ',
            step => theme::voice_ramp()[step - 1],
        };
        let few = theme::monochrome() || theme::depth() == theme::Depth::Ansi16;
        let tones = if few { 1 } else if theme::depth() == theme::Depth::Ansi256 { TONES / 2 } else { TONES };
        let mut out = String::new();
        let mut run = (String::new(), None);
        for column in 0..width {
            let bar = self.bars.get(column).copied().unwrap_or_default();
            let glyph = ramp((bar.height * 8.0).round() as usize);
            let look = (bar.clipped, column * tones / width.max(1));
            // A space has no color of its own.
            if run.1 != Some(look) && glyph != ' ' {
                if let Some(look) = run.1 {
                    out.push_str(&tint(look, tones, &std::mem::take(&mut run.0), color));
                }
                run.1 = Some(look);
            }
            run.0.push(glyph);
        }
        out.push_str(&match run.1 {
            Some(look) => tint(look, tones, &run.0, color),
            None => run.0,
        });
        out
    }
}

fn tint((clipped, tone): (bool, usize), tones: usize, text: &str, color: bool) -> String {
    let role = if clipped { theme::WARNING } else { theme::MODE_VOICE };
    if tone == 0 {
        return theme::paint_hex(role, text, color);
    }
    // The oldest are nearly gone, but not quite.
    let faded = ease::mix(theme::rgb(role), theme::rgb(theme::BACKDROP), tone as f32 / tones as f32 * 0.85);
    theme::paint_hex(&to_hex(faded), text, color)
}

#[cfg(test)]
mod tests {
    use super::*;

    const BLOCKS: [char; 9] = [' ', '▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];

    fn level(height: f32) -> Level {
        Level { height, speech: height > 0.3, clipped: false }
    }

    /// Something like speech at a loudness: syllables over a quiet room.
    fn speech(loud: f32, room: f32) -> Vec<Level> {
        let syllable = |n: usize| ((n as f32 / 9.0).sin().abs() * (0.6 + 0.4 * (n as f32 / 41.0).sin())).powi(2);
        let level = |n: usize| {
            let said = n % 140 < 100;
            Level { height: if said { room + (loud - room) * syllable(n) } else { room }, speech: said, clipped: false }
        };
        (0..600).map(level).collect()
    }

    #[test]
    fn a_bar_keeps_its_height_while_it_travels() {
        let all: Vec<Level> = (0..200).map(|n| level(((n * 37) % 100) as f32 / 100.0)).collect();
        // However the levels are cut up between frames, the bars are the same.
        let mut steady = Wave::default();
        steady.feed(200, &all);
        let mut uneven = Wave::default();
        let mut at = 0;
        for step in [1, 3, 7, 2, 11, 4].iter().cycle() {
            let to = (at + step).min(200);
            uneven.feed(to, &all[at..to]);
            at = to;
            if at == 200 {
                break;
            }
        }
        assert_eq!(steady.paint(20, true, false), uneven.paint(20, true, false));
        let before: String = steady.paint(20, true, false).chars().take(19).collect();
        steady.feed(202, &[level(1.0); 2]);
        assert_eq!(steady.paint(20, true, false), format!("█{before}"));
    }

    #[test]
    fn a_quiet_microphone_draws_the_same_voice_as_a_loud_one() {
        for (loud, room) in [(0.95, 0.35), (0.6, 0.1), (0.35, 0.02)] {
            let mut wave = Wave::default();
            wave.feed(600, &speech(loud, room));
            let drawn = wave.paint(120, true, false);
            let share = |glyph: char| drawn.chars().filter(|c| *c == glyph).count() as f32 / 120.0;
            let used = BLOCKS[1..].iter().filter(|b| share(**b) > 0.0).count();
            assert!(used >= 7, "{loud}: {used} heights\n{drawn}");
            assert!(BLOCKS[1..].iter().all(|b| share(*b) < 0.35), "{loud}\n{drawn}");
        }
        // An empty room stays flat.
        let mut wave = Wave::default();
        let hiss: Vec<Level> = (0..400).map(|n| Level { height: 0.1 + 0.02 * (n as f32).sin(), speech: false, clipped: false }).collect();
        wave.feed(400, &hiss);
        assert!(wave.paint(60, true, false).chars().all(|c| matches!(c, ' ' | '▁')), "{}", wave.paint(60, true, false));
    }

    #[test]
    fn the_wave_always_fills_its_width() {
        let mut wave = Wave::default();
        assert_eq!(wave.paint(6, true, false), "      ");
        wave.feed(2, &[level(1.0); 2]);
        assert_eq!(wave.paint(6, false, false), "#     ");
        assert_eq!(wave.paint(1, true, false).chars().count(), 1);
    }

    #[test]
    fn blocks_need_a_unicode_terminal() {
        assert!(blocks_in(Some("en_US.UTF-8"), Some("xterm-256color")) && blocks_in(None, None));
        assert!(!blocks_in(Some("C"), Some("xterm")) && !blocks_in(Some("en_US.UTF-8"), Some("linux")));
    }
}
