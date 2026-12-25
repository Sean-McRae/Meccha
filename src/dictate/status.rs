//! What a field that is listening shows beside its text: the line above it
//! in the color of the voice with the bars rising from it, and the row
//! below. Filled dot: the microphone is open. Hollow dot: it is not.
//!
//! ```text
//!   ○ Opening the microphone…                                  esc to cancel
//!   ● Listening   0:02                      enter to finish · esc to cancel
//!   ● Hearing you 0:07                      enter to finish · esc to cancel
//!   ○ Finishing…                                               esc to cancel
//! ```

use super::*;
use crate::line;

/// The narrowest and widest waveform inside the row.
const WAVE: std::ops::RangeInclusive<usize> = 8..=32;

impl Dictation {
    /// What the line above the field shows.
    pub(crate) fn line(&self) -> line::State {
        match (self.state, self.since) {
            (State::Finishing, _) => line::State::Finishing { since: self.finishing_since.unwrap_or(self.spoke) },
            (_, Some(opened)) if self.open() => line::State::Voice { opened, spoke: self.spoke },
            _ => line::State::Rest,
        }
    }

    fn moving(&self) -> bool {
        self.settings.animation && crate::motion::travels()
    }

    /// The bars that rise from that line, for the row above it.
    pub(crate) fn bars(&self, width: usize, color: bool) -> Option<String> {
        (self.open() && self.moving()).then(|| self.wave.paint(width, wave::blocks(), color))
    }

    /// The rows under the field, each at most `width` wide. `wave`: with a
    /// small waveform, where there is no line for the bars to rise from.
    pub(crate) fn rows(&self, width: usize, wave: bool, color: bool) -> Vec<String> {
        self.rows_at(Instant::now(), width, wave.then(wave::blocks), color)
    }

    pub(super) fn rows_at(&self, now: Instant, width: usize, wave: Option<bool>, color: bool) -> Vec<String> {
        let muted = |text: &str| theme::paint_hex(theme::MUTED, text, color);
        let esc = ("esc", "to cancel");
        let mut rows = if !self.open() {
            let label = if self.state == State::Finishing { "○ Finishing…" } else { "○ Opening the microphone…" };
            vec![sides(&format!("  {}", muted(label)), &theme::key_hints(&[esc], color), width)]
        } else {
            let hearing = self.state == State::Speech || (self.heard && now.duration_since(self.spoke) < HEARING);
            let (label, hex) = if hearing { ("Hearing you", theme::MODE_VOICE) } else { ("Listening", theme::TEXT) };
            let dot = theme::paint_bold(theme::MODE_VOICE, "●", color);
            let time = self.since.map(|at| now.duration_since(at).as_secs()).unwrap_or(0);
            let time = muted(&format!("{}:{:02}", time / 60, time % 60));
            let head = format!("  {dot} {}", theme::paint_hex(hex, &format!("{label:<11}"), color));
            let finish = if self.settings.send { "to send" } else { "to finish" };
            let held = self.press.is_some_and(|p| !p.released && (p.repeating || RELEASES.load(Ordering::SeqCst)));
            let done = if held { ("release", finish) } else { ("enter", finish) };
            let waiting = WAITING.load(Ordering::SeqCst) > 0;
            let keys = |hints: &[(&str, &str)]| {
                let hints = theme::key_hints(hints, color);
                if waiting { format!("{}{}{hints}", theme::paint_hex(theme::AMBER, "Meccha needs you", color), muted(" · ")) } else { hints }
            };
            // Most to least: everything, without the esc hint, the clock alone.
            let fixed = theme::visible_width(&head) + 1 + theme::visible_width(&time) + 2;
            let least = if wave.is_some() && self.moving() { *WAVE.start() + 1 } else { 0 };
            let fits = |keys: &String| fixed + least + theme::visible_width(keys) <= width;
            let right = [keys(&[done, esc]), keys(&[done])].into_iter().find(fits).unwrap_or_default();
            let mut left = format!("{head} ");
            if let Some(blocks) = wave.filter(|_| self.moving()) {
                let room = width.saturating_sub(fixed + theme::visible_width(&right) + 1);
                if room > 0 {
                    left.push_str(&self.wave.paint(room.min(*WAVE.end()), blocks, color));
                    left.push(' ');
                }
            }
            left.push_str(&time);
            vec![sides(&left, &right, width)]
        };
        if let Some(notice) = &self.notice {
            rows.extend(message_rows(&notice.message, theme::WARNING, width, color));
        }
        rows
    }
}

/// `right` at the right edge, when both fit.
fn sides(left: &str, right: &str, width: usize) -> String {
    let used = theme::visible_width(left) + theme::visible_width(right);
    if used + 2 > width {
        return theme::truncate_visible(left, width);
    }
    format!("{left}{}{right}", " ".repeat(width - used))
}

/// A sentence under a field, wrapped: its last words say what to do.
pub(crate) fn message_rows(text: &str, hex: &str, width: usize, color: bool) -> Vec<String> {
    let (lead, body) = match hex {
        theme::MUTED => ("  ", width.saturating_sub(2)),
        _ => ("  ⚠ ", width.saturating_sub(4)),
    };
    theme::wrap_plain(text, body.max(10))
        .into_iter()
        .enumerate()
        .map(|(n, part)| {
            let lead = if n == 0 { lead.to_string() } else { " ".repeat(theme::str_width(lead)) };
            theme::paint_hex(hex, &format!("{lead}{part}"), color)
        })
        .collect()
}

/// What stands in place of the prompt's footer once a dictation is over:
/// its note, or the words to check. `None`: the ordinary footer.
pub(crate) fn after_rows(text: &str, doubts: &words::Doubts, width: usize, color: bool) -> Option<Vec<String>> {
    let mut doubts = doubts.clone();
    doubts.follow(text);
    let hint = words::hint(&doubts);
    if let Some(note) = note(text).filter(|_| doubts.picked().is_none()) {
        let next = if note.landed { " · enter to send" } else { "" };
        return Some(message_rows(&format!("{}{next}", note.text), note.hex, width, color));
    }
    if WAITING.load(Ordering::SeqCst) > 0 && !text.trim().is_empty() {
        let hint = format!(" · {}", hint.unwrap_or_else(|| "enter to send this first".into()));
        let row = format!("  {}{}", theme::paint_hex(theme::AMBER, "Meccha needs you", color), theme::paint_hex(theme::MUTED, &hint, color));
        return Some(vec![theme::truncate_visible(&row, width)]);
    }
    Some(vec![format!("  {}", theme::paint_hex(theme::MUTED, &hint?, color))])
}
