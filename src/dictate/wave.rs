//! The waveform: the last seconds of sound as bars that move one column
//! every tenth of a second. A bar never changes once the next one starts,
//! so it scrolls instead of shimmering.

use crate::theme;
use crate::voice::{Level, Session};
use std::collections::VecDeque;

/// Levels in one bar: 5 of 20 ms.
const PER_BAR: usize = 5;
const KEPT: usize = 64;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Bar {
    height: f32,
    speech: bool,
    clipped: bool,
}

#[derive(Default)]
pub(super) struct Wave {
    bars: VecDeque<Bar>,
    /// Levels read so far.
    read: usize,
}

const BLOCKS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
const PLAIN: [char; 8] = ['_', '.', ':', '-', '=', '+', '*', '#'];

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
        for (n, level) in fresh.iter().enumerate() {
            let index = count - fresh.len() + n;
            if index % PER_BAR == 0 || self.bars.is_empty() {
                if self.bars.len() == KEPT {
                    self.bars.pop_front();
                }
                self.bars.push_back(Bar::default());
            }
            if let Some(bar) = self.bars.back_mut() {
                bar.height = bar.height.max(level.height);
                bar.speech |= level.speech;
                bar.clipped |= level.clipped;
            }
        }
        self.read = count;
    }

    /// The newest bars, right-aligned over a flat line `width` wide.
    pub(super) fn paint(&self, width: usize, blocks: bool, color: bool) -> String {
        let ramp = if blocks { BLOCKS } else { PLAIN };
        let from = self.bars.len().saturating_sub(width);
        let flat = width - (self.bars.len() - from);
        let mut out = String::new();
        let mut run = String::new();
        let mut run_hex = theme::MUTED;
        let bars = std::iter::repeat_n(Bar::default(), flat).chain(self.bars.iter().skip(from).copied());
        for bar in bars {
            let hex = match bar {
                Bar { clipped: true, .. } => theme::WARNING,
                Bar { speech: true, .. } => theme::MODE_VOICE,
                _ => theme::MUTED,
            };
            if hex != run_hex && !run.is_empty() {
                out.push_str(&theme::paint_hex(run_hex, &run, color));
                run.clear();
            }
            run_hex = hex;
            run.push(ramp[((bar.height.clamp(0.0, 1.0) * 7.0).round() as usize).min(7)]);
        }
        out.push_str(&theme::paint_hex(run_hex, &run, color));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn level(height: f32) -> Level {
        Level { height, speech: height > 0.3, clipped: false }
    }

    #[test]
    fn a_bar_keeps_its_height_while_it_scrolls() {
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
        let before: String = steady.paint(20, true, false).chars().skip(1).collect();
        steady.feed(205, &[level(1.0); 5]);
        assert_eq!(steady.paint(20, true, false), format!("{before}█"));
    }

    #[test]
    fn the_wave_always_fills_its_width() {
        let mut wave = Wave::default();
        assert_eq!(wave.paint(6, true, false), "▁▁▁▁▁▁");
        wave.feed(5, &[level(0.5); 5]);
        assert_eq!(wave.paint(6, false, false), "_____=");
        assert_eq!(wave.paint(1, true, false).chars().count(), 1);
    }

    #[test]
    fn blocks_need_a_unicode_terminal() {
        assert!(blocks_in(Some("en_US.UTF-8"), Some("xterm-256color")) && blocks_in(None, None));
        assert!(!blocks_in(Some("C"), Some("xterm")) && !blocks_in(Some("en_US.UTF-8"), Some("linux")));
    }
}
