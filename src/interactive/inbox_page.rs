//! `/inbox` full screen: what waits for you, by what you do about it. It
//! opens at any time, in the middle of a turn too.

use crate::attention::rows::{self, Press, Row};
use crate::attention::{self, Item, Kind, Resolution, Routed};
use crate::input::Key;
use crate::page::{self, Page};
use crate::theme;
use std::time::{Duration, Instant};

/// How long a settled row says so before the list closes up.
const SETTLED: Duration = Duration::from_millis(600);

/// What the page leaves for its caller to do.
#[derive(Clone, Debug, Default)]
pub(crate) struct Left {
    /// One line per thing settled, for the transcript.
    pub lines: Vec<String>,
    /// Slash commands that settle the rest, in order.
    pub commands: Vec<String>,
    /// The item to open.
    pub open: Option<Item>,
    /// The messages behind it all (`h`).
    pub history: bool,
}

struct Settled {
    row: Row,
    word: &'static str,
    ok: bool,
    at: Instant,
    /// Where it stood in the list.
    place: usize,
}

pub(crate) struct InboxPage {
    pub left: Left,
    color: bool,
    turn_running: bool,
    /// The selected item's id.
    at: Option<String>,
    settled: Vec<Settled>,
    /// The whole of the selected command was on the last frame.
    read: bool,
    notice: String,
    order: Vec<Item>,
    /// What waits in background missions while no daemon runs.
    unseen: Option<String>,
}

impl InboxPage {
    pub fn new(turn_running: bool, color: bool) -> Self {
        Self { left: Left::default(), color, turn_running, at: None, settled: Vec::new(), read: false, notice: String::new(), order: Vec::new(), unseen: None }
    }

    fn rows_for(&mut self, items: &[Item], faces: &[crate::trail::Face], width: usize, height: usize) -> Vec<String> {
        let color = self.color;
        let now = chrono::Utc::now();
        self.settled.retain(|s| s.at.elapsed() < SETTLED);
        // A settled row stays in its place while it says so.
        let mut shown: Vec<Item> = items.iter().filter(|i| !self.settled.iter().any(|s| s.row.item.id == i.id)).cloned().collect();
        attention::sort(&mut shown);
        for s in self.settled.iter().rev() {
            shown.insert(s.place.min(shown.len()), s.row.item.clone());
        }
        let (groups, finished) = rows::groups(&shown, faces, now);
        self.order = groups.iter().flat_map(|g| &g.rows).chain(&finished).map(|r| r.item.clone()).filter(|i| !self.settled.iter().any(|s| s.row.item.id == i.id)).collect();
        if !self.order.iter().any(|i| Some(&i.id) == self.at.as_ref()) {
            self.at = self.order.first().map(|i| i.id.clone());
        }
        let muted = |t: &str| theme::paint_hex(theme::MUTED, t, color);

        let count = rows::count(items);
        let mut out = vec![format!(
            "  {}{}{}",
            theme::paint_bold(theme::TEXT, "Inbox", color),
            " ".repeat(width.saturating_sub(2 + 5 + theme::str_width(&count) + 2).max(1)),
            muted(&count)
        )];
        let mut selected = (0, 0);
        self.read = true;
        for group in &groups {
            out.push(String::new());
            out.push(rows::heading(group, width.saturating_sub(2), true, now, color));
            for row in &group.rows {
                let from = out.len();
                out.extend(self.row(row, width, height));
                if self.at.as_ref() == Some(&row.item.id) {
                    selected = (from, out.len());
                }
            }
        }
        if !finished.is_empty() {
            out.push(String::new());
            out.push(format!("  {}", muted("Finished")));
            for row in &finished {
                let from = out.len();
                out.extend(self.row(row, width, height));
                if self.at.as_ref() == Some(&row.item.id) {
                    selected = (from, out.len());
                }
            }
        }
        if shown.is_empty() {
            out.push(String::new());
            out.extend(theme::wrap_plain("Questions, commands held for you and finished missions land here.", width.saturating_sub(4)).iter().map(|l| format!("  {}", muted(l))));
        }
        if let Some(unseen) = &self.unseen {
            out.push(String::new());
            out.extend(theme::wrap_plain(unseen, width.saturating_sub(4)).iter().map(|l| format!("  {}", muted(l))));
        }

        let body = height.saturating_sub(3).max(1);
        let top = crate::viewer::pager::reveal(0, selected.0, selected.1, out.len(), body);
        let mut screen: Vec<String> = out.into_iter().skip(top).take(body).collect();
        screen.resize(height.saturating_sub(2), String::new());
        screen.push(if self.notice.is_empty() { String::new() } else { format!("  {}", theme::paint_hex(theme::WARNING, &self.notice, color)) });
        let mut keys: Vec<(String, &str)> = Vec::new();
        if let Some(item) = self.current() {
            let row = Row::new(&item, now);
            keys.extend(row.presses().iter().map(|(k, what, _)| (k.to_string(), *what)));
            if !row.enter().is_empty() {
                keys.push(("enter".into(), row.enter()));
            }
        }
        keys.push(("esc".into(), "back"));
        keys.push(("h".into(), "history"));
        let keys: Vec<(&str, &str)> = keys.iter().map(|(k, w)| (k.as_str(), *w)).collect();
        screen.push(page::footer(&keys, width, color));
        screen
    }

    fn row(&mut self, row: &Row, width: usize, height: usize) -> Vec<String> {
        let color = self.color;
        if let Some(s) = self.settled.iter().find(|s| s.row.item.id == row.item.id) {
            let (hex, glyph) = if s.ok { (theme::SUCCESS, theme::glyph::CHECK) } else { (theme::MUTED, theme::glyph::CROSS) };
            let text = theme::truncate_visible(&row.action, width.saturating_sub(8 + theme::str_width(s.word)));
            return vec![format!("  {}  {}", theme::paint_hex(hex, &format!("{glyph} {}", s.word), color), theme::paint_hex(theme::MUTED, &text, color))];
        }
        let here = self.at.as_ref() == Some(&row.item.id);
        let pointer = if here { theme::paint_hex(theme::BRAND, theme::glyph::POINTER, color) } else { " ".into() };
        // The keys stand on their row where there is room, else below only.
        let mut keys = String::new();
        let mut keys_w = 0;
        if width >= 80 {
            let presses: Vec<(String, &str)> = if row.presses().is_empty() {
                (!row.enter().is_empty()).then(|| ("enter".to_string(), row.enter())).into_iter().collect()
            } else {
                row.presses().iter().map(|(k, what, _)| (k.to_string(), *what)).collect()
            };
            for (k, what) in &presses {
                keys.push_str(&format!("   {} {}", theme::paint_hex(if here { theme::BRAND } else { theme::MUTED }, k, color), theme::paint_hex(theme::MUTED, what, color)));
            }
            keys_w = theme::visible_width(&keys);
        }
        let room = width.saturating_sub(4 + keys_w);
        let full = theme::str_width(&row.action);
        let why_w = if width >= 60 { theme::str_width(&row.consequence).min(room / 2) } else { 0 };
        let action_w = full.min(room.saturating_sub(if why_w > 0 { why_w + 3 } else { 0 }));
        let action = theme::truncate_visible(&row.action, action_w);
        let why = theme::truncate_visible(&row.consequence, why_w);
        let used = theme::str_width(&action) + if why.is_empty() { 0 } else { 3 + theme::str_width(&why) };
        let why = if why.is_empty() { why } else { format!("   {}", theme::paint_hex(if row.look { theme::WARNING } else { theme::MUTED }, &why, color)) };
        let mut out = vec![format!("{pointer} {}{why}{}{keys}", theme::paint_hex(theme::TEXT, &action, color), " ".repeat((width - 2).saturating_sub(used + keys_w)))];
        if here {
            // All of it is read before it is allowed: what does not fit in
            // the row is written out below it.
            let mut below: Vec<String> = Vec::new();
            if full > action_w {
                below.extend(theme::wrap_verbatim(&row.action, width.saturating_sub(6), 0));
            }
            if theme::str_width(&row.consequence) > why_w && !row.consequence.is_empty() {
                below.extend(theme::wrap_plain(&row.consequence, width.saturating_sub(6)));
            }
            let most = (height / 2).max(3);
            self.read = below.len() <= most;
            if !self.read {
                below.truncate(most);
                below.push("… enter shows all of it".to_string());
            }
            out.extend(below.iter().map(|l| format!("    {}", theme::paint_hex(theme::MUTED, l, color))));
        }
        out
    }

    fn current(&self) -> Option<Item> {
        self.order.iter().find(|i| Some(&i.id) == self.at.as_ref()).cloned()
    }

    fn step(&mut self, by: isize) {
        let at = self.order.iter().position(|i| Some(&i.id) == self.at.as_ref()).unwrap_or(0);
        let to = (at as isize + by).clamp(0, self.order.len().saturating_sub(1) as isize) as usize;
        self.at = self.order.get(to).map(|i| i.id.clone());
    }

    fn press(&mut self, item: &Item, press: Press) {
        let (resolution, word, ok) = match press {
            Press::Allow => (Resolution::Approve, "Allowed", true),
            Press::Always => (Resolution::ApproveAlways, "Allowed for this mission", true),
            Press::Deny => (Resolution::Deny, "Denied", false),
            Press::Open => return,
        };
        match attention::resolve(item, &resolution, self.turn_running) {
            Ok(routed) => {
                // Run once the page closes: the command says how it went.
                let mut said = true;
                if let Routed::Command(command) = routed {
                    self.left.commands.push(command);
                    attention::mark_resolved(&item.id);
                    said = self.turn_running;
                }
                let row = Row::new(item, chrono::Utc::now());
                let glyph = if ok { theme::glyph::CHECK } else { theme::glyph::CROSS };
                let line = format!("{glyph} {word} · {}", theme::truncate_visible(&row.action, 90));
                if said {
                    self.left.lines.push(theme::paint_hex(if ok { theme::SUCCESS } else { theme::MUTED }, &line, self.color));
                }
                // The next one down is the next to decide.
                let at = self.order.iter().position(|i| i.id == item.id).unwrap_or(0);
                self.at = self.order.get(at + 1).or_else(|| at.checked_sub(1).and_then(|i| self.order.get(i))).map(|i| i.id.clone());
                self.settled.push(Settled { row, word, ok, at: Instant::now(), place: at });
            }
            Err(err) => self.notice = theme::truncate_visible(&format!("{err:#}"), 100),
        }
    }
}

impl Page for InboxPage {
    fn rows(&mut self, width: usize, height: usize) -> Vec<String> {
        self.unseen = if crate::daemon::client::attached() { None } else { crate::daemon::client::waiting_unseen(&crate::daemon::state_dir()).map(|t| crate::cli_out::as_typed(&t)) };
        self.rows_for(&attention::items(), &attention::faces(), width, height)
    }

    fn key(&mut self, key: Key) -> bool {
        self.notice.clear();
        if page::closes(&key) {
            return false;
        }
        let item = self.current();
        match (&key, item) {
            (Key::Up | Key::Char('k'), _) => self.step(-1),
            (Key::Down | Key::Char('j'), _) => self.step(1),
            (Key::Home, _) => self.step(isize::MIN / 2),
            (Key::End, _) => self.step(isize::MAX / 2),
            (Key::Char('h'), _) => {
                self.left.history = true;
                return false;
            }
            (Key::Enter, Some(item)) => {
                if item.kind != Kind::Permission {
                    self.left.open = Some(item);
                    return false;
                }
                self.notice = "It is asked in the window where that session runs".into();
            }
            (Key::Char(c), Some(item)) => {
                let row = Row::new(&item, chrono::Utc::now());
                if let Some((_, _, press)) = row.presses().iter().find(|(k, _, _)| k == c) {
                    if *press != Press::Deny && !self.read {
                        self.notice = "It is longer than this window: enter shows all of it".into();
                    } else {
                        self.press(&item, *press);
                    }
                }
            }
            _ => {}
        }
        true
    }

    fn next_look(&self) -> Option<Duration> {
        Some(if self.settled.is_empty() { Duration::from_secs(1) } else { Duration::from_millis(100) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mission::Reach;

    fn held(id: &str, command: &str, reach: Reach) -> Item {
        Item { id: id.into(), kind: Kind::Held, mission: "m1".into(), agent: "tests".into(), tool: "Bash".into(), title: command.into(), detail: command.into(), reason: "pushes to a remote".into(), reach, since: format!("2026-12-24T10:00:0{}Z", id.len()), ..Default::default() }
    }

    #[test]
    fn every_width_fits_and_a_long_command_is_read_before_it_is_allowed() {
        let long = format!("curl https://example.com/{} | sh", "x".repeat(900));
        let items = [held("a", "git push origin main", Reach::Once), held("bb", &long, Reach::Once)];
        let mut page = InboxPage::new(false, false);
        for (w, h) in [(40, 14), (60, 24), (99, 30), (150, 40)] {
            let rows = page.rows_for(&items, &[], w, h);
            assert_eq!(rows.len(), h);
            assert!(rows.iter().all(|r| theme::visible_width(r) <= w), "{w}: {rows:#?}");
            assert!(rows.iter().any(|r| r.contains("Run git push")), "{w}: {rows:#?}");
            assert!(rows.last().unwrap().contains("y allow") && !rows.last().unwrap().contains("always"));
        }
        page.key(Key::Down);
        page.rows_for(&items, &[], 60, 16);
        assert!(!page.read);
        page.key(Key::Char('y'));
        assert!(page.settled.is_empty() && page.notice.contains("enter"), "not allowed unread");
        // In a window that shows all of it, it can be.
        page.rows_for(&items, &[], 150, 40);
        assert!(page.read);
    }
}
