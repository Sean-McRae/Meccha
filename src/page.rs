//! A full-screen page over whatever is running: `/mission`, `/inbox` and
//! `/digest` open in one, idle or in the middle of a turn, as ctrl+o does.
//! The turn keeps working underneath and its output waits for the page to
//! close.

use crate::input::Key;
use std::time::Duration;

/// One page: its rows for a screen of this size, and what a key does.
pub trait Page {
    fn rows(&mut self, width: usize, height: usize) -> Vec<String>;
    /// False closes the page.
    fn key(&mut self, key: Key) -> bool;
    /// When to draw again without a key: soon while something moves, about
    /// once a second while a clock or live data is shown, never (`None`)
    /// for a page that cannot change.
    fn next_look(&self) -> Option<Duration> {
        Some(Duration::from_secs(1))
    }
}

/// Show `page` until it closes. False when this terminal cannot host one.
pub fn show(page: &mut dyn Page, color: bool) -> bool {
    if !crate::viewer::available() {
        return false;
    }
    crate::panel::over_the_turn(|| run(page, color))
}

fn run(page: &mut dyn Page, color: bool) -> bool {
    use crate::viewer::term;
    let Some(screen) = term::Screen::enter() else { return false };
    let mut drawn: Vec<String> = Vec::new();
    let mut size = (0, 0);
    let mut look = std::time::Instant::now();
    loop {
        let now_size = term::size();
        if now_size != size || look.elapsed() >= page.next_look().unwrap_or(Duration::MAX) || drawn.is_empty() {
            look = std::time::Instant::now();
            let (cols, height) = now_size;
            // The last column stays free, so nothing wraps.
            let mut rows = page.rows(cols.saturating_sub(1).max(20), height.max(4));
            rows.truncate(height);
            // Only what changed is written.
            if rows != drawn || now_size != size {
                screen.draw(&rows, color);
                drawn = rows;
            }
            size = now_size;
        }
        if crate::viewer::close_requested() {
            break;
        }
        let wait = page.next_look().unwrap_or(Duration::from_secs(1)).min(Duration::from_millis(250));
        match crate::input::read_key(wait) {
            Err(()) => break,
            Ok(None) => {}
            Ok(Some(Key::Ctrl('z'))) => {
                if screen.suspend() {
                    drawn.clear();
                }
            }
            Ok(Some(key)) => {
                if !page.key(key) {
                    break;
                }
                // The key's effect is on screen before the next one is read.
                size = (0, 0);
            }
        }
    }
    drop(screen);
    true
}

/// Lines to read, scrolled with the arrows; esc closes.
pub struct Text {
    pub title: String,
    pub lines: Vec<String>,
    pub color: bool,
    top: usize,
    height: usize,
}

impl Text {
    pub fn new(title: &str, lines: Vec<String>, color: bool) -> Self {
        Self { title: title.to_string(), lines, color, top: 0, height: 20 }
    }

    /// Lines that bring their own title.
    pub fn untitled(lines: Vec<String>, color: bool) -> Self {
        Self::new("", lines, color)
    }
}

/// How far a page of `total` lines in `height` rows moves for `key`.
pub fn scrolled(key: &Key, top: usize, total: usize, height: usize) -> Option<usize> {
    use crate::viewer::pager::{max_top, scrolled};
    let by = |n: isize| scrolled(top, n, total, height);
    Some(match key {
        Key::Up | Key::Char('k') | Key::Mouse { button: 64, .. } => by(-1),
        Key::Down | Key::Char('j') | Key::Mouse { button: 65, .. } => by(1),
        Key::PageUp => by(-(height as isize - 1).max(1)),
        Key::PageDown | Key::Char(' ') => by((height as isize - 1).max(1)),
        Key::Home => 0,
        Key::End => max_top(total, height),
        _ => return None,
    })
}

/// Keys that close any page.
pub fn closes(key: &Key) -> bool {
    matches!(key, Key::Esc | Key::Char('q') | Key::Ctrl('c' | 'd'))
}

/// The bottom row: keys and what they do, dropped from the end when narrow.
pub fn footer(keys: &[(&str, &str)], width: usize, color: bool) -> String {
    use crate::theme;
    let mut out = String::from("  ");
    let mut used = 2;
    for (i, (key, what)) in keys.iter().enumerate() {
        let gap = if i == 0 { "" } else { " · " };
        let w = theme::str_width(gap) + theme::str_width(key) + 1 + theme::str_width(what);
        if used + w > width {
            break;
        }
        used += w;
        out.push_str(&theme::paint_hex(theme::SUBTLE, gap, color));
        out.push_str(&theme::paint_hex(theme::BRAND, key, color));
        out.push_str(&theme::paint_hex(theme::MUTED, &format!(" {what}"), color));
    }
    out
}

impl Page for Text {
    fn rows(&mut self, width: usize, height: usize) -> Vec<String> {
        use crate::theme;
        let titled = !self.title.is_empty();
        self.height = height.saturating_sub(if titled { 4 } else { 2 }).max(1);
        self.top = self.top.min(crate::viewer::pager::max_top(self.lines.len(), self.height));
        let mut out = if titled { vec![format!("  {}", theme::paint_bold(theme::TEXT, &self.title, self.color)), String::new()] } else { Vec::new() };
        out.extend(self.lines.iter().skip(self.top).take(self.height).map(|l| theme::truncate_visible(l, width)));
        out.resize(height - 1, String::new());
        let mut keys = vec![("esc", "back")];
        if self.lines.len() > self.height {
            keys.insert(0, ("↑↓", "scroll"));
        }
        out.push(footer(&keys, width, self.color));
        out
    }

    fn key(&mut self, key: Key) -> bool {
        if let Some(top) = scrolled(&key, self.top, self.lines.len(), self.height) {
            self.top = top;
        }
        !closes(&key)
    }

    fn next_look(&self) -> Option<Duration> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_page_fits_scrolls_and_closes() {
        let mut page = Text::new("Digest", (0..50).map(|i| format!("line {i}")).collect(), false);
        let rows = page.rows(40, 12);
        assert_eq!(rows.len(), 12);
        assert!(rows[2].starts_with("line 0") && rows[11].contains("↑↓ scroll · esc back"));
        assert!(page.key(Key::End));
        assert!(page.rows(40, 12).iter().any(|r| r == "line 49"));
        assert!(!page.key(Key::Esc));
        // Narrow: keys drop from the end, never mid-word.
        assert_eq!(footer(&[("y", "allow"), ("n", "deny")], 12, false), "  y allow");
    }
}
