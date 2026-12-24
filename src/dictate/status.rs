//! The row under a field that is listening. Filled dot: the microphone is
//! open. Hollow dot: it is not.
//!
//! ```text
//!   ○ Opening the microphone… · esc to cancel
//!   ● Listening   ▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁ 0:02 · ctrl+t to finish · esc to cancel
//!   ● Hearing you ▁▁▂▅▇▆▄▂▅▇█▆▃▂▁▂▄▆▇▅▃ 0:07 · ctrl+t to finish · esc to cancel
//!   ○ Finishing… · esc to cancel
//! ```

use super::*;

/// The narrowest and widest waveform.
const WAVE: std::ops::RangeInclusive<usize> = 8..=32;

impl Dictation {
    /// The status under the field, each row at most `width` wide. `right`
    /// (the permission mode) is kept while it fits.
    pub(crate) fn rows(&self, width: usize, right: Option<&str>, color: bool) -> Vec<String> {
        self.rows_at(Instant::now(), width, right, color, wave::blocks())
    }

    pub(super) fn rows_at(&self, now: Instant, width: usize, right: Option<&str>, color: bool, blocks: bool) -> Vec<String> {
        let muted = |text: &str| theme::paint_hex(theme::MUTED, text, color);
        let esc = ("esc", "to cancel");
        if !self.open() {
            let label = if self.state == State::Finishing { "Finishing…" } else { "Opening the microphone…" };
            let row = format!("  {} · {}", muted(&format!("○ {label}")), theme::key_hints(&[esc], color));
            return vec![place(&row, right, width)];
        }
        let hearing = self.state == State::Speech || (self.heard && now.duration_since(self.spoke) < HEARING);
        let label = if hearing { "Hearing you" } else { "Listening" };
        let dot = theme::paint_bold(theme::MODE_VOICE, "●", color);
        let label_hex = if hearing { theme::MODE_VOICE } else { theme::TEXT };
        let sep = muted(" · ");
        if let Some(notice) = &self.notice {
            let head = format!("  {dot} {}", theme::paint_hex(label_hex, label, color));
            let room = width.saturating_sub(theme::visible_width(&head) + 3);
            if theme::str_width(&notice.message) <= room {
                return vec![format!("{head}{sep}{}", theme::paint_hex(theme::WARNING, &notice.message, color))];
            }
        }
        let head = format!("  {dot} {}", theme::paint_hex(label_hex, &format!("{label:<11}"), color));
        let time = self.since.map(|at| now.duration_since(at).as_secs()).unwrap_or(0);
        let time = muted(&format!("{}:{:02}", time / 60, time % 60));
        let moving = self.settings.animation && !still();
        let finish = if self.settings.send { "to send" } else { "to finish" };
        let held = self.press.is_some_and(|p| !p.released && (p.repeating || RELEASES.load(Ordering::SeqCst)));
        let talk = if held { ("release", finish) } else { ("ctrl+t", finish) };
        let waiting = WAITING.load(Ordering::SeqCst) > 0;
        let tail = |esc_too: bool| {
            let hints = if esc_too { vec![talk, esc] } else { vec![talk] };
            let hints = theme::key_hints(&hints, color);
            if waiting {
                format!("{}{sep}{hints}", theme::paint_hex(theme::LAVENDER, "Meccha needs you", color))
            } else {
                hints
            }
        };
        // Most to least: everything, without the esc hint, without the mode.
        let right_w = right.map(|r| theme::visible_width(r) + 2).unwrap_or(0);
        let fixed = theme::visible_width(&head) + theme::visible_width(&time) + if moving { 2 } else { 1 };
        let least = if moving { *WAVE.start() } else { 0 };
        let choices = [(tail(true), right_w), (tail(false), right_w), (tail(true), 0), (tail(false), 0)];
        let fits = choices.iter().find(|(tail, right)| fixed + least + 3 + theme::visible_width(tail) + right <= width);
        let (tail, right_w) = fits.unwrap_or(&choices[3]);
        let room = width.saturating_sub(fixed + 3 + theme::visible_width(tail) + right_w);
        let mut row = format!("{head} ");
        if moving && room > 0 {
            row.push_str(&self.wave.paint(room.min(*WAVE.end()), blocks, color));
            row.push(' ');
        }
        row.push_str(&time);
        row.push_str(&sep);
        row.push_str(tail);
        let row = place(&row, right.filter(|_| *right_w > 0), width);
        let mut rows = vec![theme::truncate_visible(&row, width)];
        if let Some(notice) = &self.notice {
            rows.extend(message_rows(&notice.message, theme::WARNING, width, color));
        }
        rows
    }
}

/// `row` with `right` at the right edge, when both fit.
fn place(row: &str, right: Option<&str>, width: usize) -> String {
    let used = theme::visible_width(row);
    match right {
        Some(right) if used + theme::visible_width(right) + 2 <= width => {
            format!("{row}{}{right}", " ".repeat(width - used - theme::visible_width(right)))
        }
        _ => row.to_string(),
    }
}

/// `MECCHA_NO_ANIMATION` stops every animation, this one too.
fn still() -> bool {
    std::env::var("MECCHA_NO_ANIMATION").is_ok_and(|v| !v.is_empty() && v != "0")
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

/// What stands in place of the footer once a dictation is over: its note,
/// or the words to check. `None`: the ordinary footer.
pub(crate) fn after_rows(text: &str, doubts: &words::Doubts, right: Option<&str>, width: usize, color: bool) -> Option<Vec<String>> {
    if let Some(note) = note(text).filter(|_| doubts.picked().is_none()) {
        let mut rows = message_rows(&note.text, note.hex, width, color);
        if rows.len() == 1 {
            rows[0] = place(&rows[0], right, width);
        }
        return Some(rows);
    }
    let mut doubts = doubts.clone();
    doubts.follow(text);
    let hint = words::hint(&doubts);
    if WAITING.load(Ordering::SeqCst) > 0 && !text.trim().is_empty() {
        let hint = format!(" · {}", hint.unwrap_or_else(|| "enter to send this first".into()));
        let row = format!("  {}{}", theme::paint_hex(theme::LAVENDER, "Meccha needs you", color), theme::paint_hex(theme::MUTED, &hint, color));
        return Some(vec![place(&theme::truncate_visible(&row, width), right, width)]);
    }
    Some(vec![place(&format!("  {}", theme::paint_hex(theme::MUTED, &hint?, color)), right, width)])
}
