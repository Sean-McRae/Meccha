//! The inbox by what you do: every item as an action, what it would do, and
//! the keys that settle it, grouped by mission. `/inbox` and `meccha inbox`
//! draw these rows, so the numbers and the counts are the same.

use super::{Item, Kind};
use crate::mission::Reach;
use crate::theme;
use crate::trail::Face;
use chrono::{DateTime, Utc};

#[derive(Clone, Debug)]
pub struct Row {
    pub item: Item,
    /// `Run cargo test`, `May the old table be dropped?`.
    pub action: String,
    /// What it would do or what it waits for.
    pub consequence: String,
    /// The consequence is one to look at twice.
    pub look: bool,
    /// 1, 2, … through everything that needs you, in the order shown.
    pub number: usize,
}

#[derive(Clone, Debug)]
pub struct Group {
    pub title: String,
    pub face: Option<Face>,
    pub rows: Vec<Row>,
}

/// What a person can press on a row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Press {
    Allow,
    Always,
    Deny,
    Open,
}

impl Row {
    pub fn new(item: &Item, now: DateTime<Utc>) -> Row {
        let action = match item.kind {
            // Its short id is for the shell; a person reads the question.
            Kind::Question => item.detail.clone(),
            Kind::Held if item.tool == "Bash" => format!("Run {}", item.detail),
            Kind::Permission if !item.header.is_empty() => item.title.clone(),
            Kind::Permission => format!("Allow {}", item.title),
            Kind::Review => item.title.clone(),
            Kind::Talk => item.title.clone(),
            _ => item.title.clone(),
        };
        let (consequence, look) = match item.kind {
            Kind::Question => (item.when(now).unwrap_or_default(), item.critical),
            Kind::Held if item.reach == Reach::Project => ("stays in this project".to_string(), false),
            // What leaves while something is open may leave without it.
            Kind::Held if !item.open.is_empty() => (format!("{} · not settled yet: {}", item.reason, item.open), true),
            Kind::Held => (item.reason.clone(), item.reach.is_once()),
            Kind::Permission => ("asked in its own window".to_string(), false),
            Kind::Escalation => ("stopped".to_string(), false),
            Kind::Budget => ("out of budget".to_string(), false),
            Kind::Talk => (item.agent.clone(), false),
            Kind::Review => (String::new(), false),
        };
        Row { item: item.clone(), action: visible(&action), consequence: visible(&consequence), look, number: 0 }
    }

    pub fn presses(&self) -> &'static [(char, &'static str, Press)] {
        match self.item.kind {
            Kind::Held if self.item.reach.is_once() => &[('y', "allow", Press::Allow), ('n', "deny", Press::Deny)],
            Kind::Held => &[('y', "allow", Press::Allow), ('a', "always", Press::Always), ('n', "deny", Press::Deny)],
            _ => &[],
        }
    }

    /// What enter does.
    pub fn enter(&self) -> &'static str {
        match self.item.kind {
            Kind::Question => "answer",
            Kind::Held => "read it",
            Kind::Escalation | Kind::Budget => "resume",
            Kind::Permission => "",
            Kind::Talk => "open",
            Kind::Review => "look",
        }
    }
}

/// The text with everything a terminal would hide or reorder made visible:
/// what a person approves is what runs.
pub fn visible(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '\n' => out.push_str(" ⏎ "),
            '\t' => out.push(' '),
            c if c.is_control() || matches!(c as u32, 0x200B..=0x200F | 0x202A..=0x202E | 0x2060..=0x2069 | 0xFEFF | 0xE0000..=0xE007F) => {
                out.push_str(&format!("<U+{:04X}>", c as u32));
            }
            c => out.push(c),
        }
    }
    out
}

/// Everything that needs you by mission, oldest first, and what finished.
pub fn groups(items: &[Item], faces: &[Face], now: DateTime<Utc>) -> (Vec<Group>, Vec<Row>) {
    let mut out: Vec<Group> = Vec::new();
    let mut keys: Vec<(String, String, bool)> = Vec::new();
    for item in items.iter().filter(|i| i.needs_you()) {
        let key = (item.mission.clone(), if item.mission.is_empty() { item.cwd.clone() } else { String::new() }, item.elsewhere);
        let at = keys.iter().position(|k| *k == key).unwrap_or_else(|| {
            let face = faces.iter().filter(|_| !item.elsewhere).find(|f| f.mission == key.0 && (!f.mission.is_empty() || f.cwd == key.1 || key.1.is_empty())).cloned();
            let title = face.as_ref().map(|f| f.goal.clone()).filter(|g| !g.is_empty()).unwrap_or_else(|| match item.mission.is_empty() {
                true if item.elsewhere => "Another session in this project · applied when it goes on".to_string(),
                true => "In this project".to_string(),
                false => item.agent.clone(),
            });
            out.push(Group { title, face, rows: Vec::new() });
            keys.push(key);
            out.len() - 1
        });
        out[at].rows.push(Row::new(item, now));
    }
    let mut n = 0;
    for row in out.iter_mut().flat_map(|g| g.rows.iter_mut()) {
        n += 1;
        row.number = n;
    }
    let finished = items.iter().filter(|i| i.kind == Kind::Review).map(|i| Row::new(i, now)).collect();
    (out, finished)
}

/// `3 need you`, `1 needs you · 2 finished`: worded as the footer words it.
pub fn count(items: &[Item]) -> String {
    let waiting = items.iter().filter(|i| i.needs_you()).count();
    let finished = items.iter().filter(|i| i.kind == Kind::Review).count();
    let mut parts = Vec::new();
    if waiting > 0 {
        parts.push(format!("{waiting} need{} you", if waiting == 1 { "s" } else { "" }));
    }
    if finished > 0 {
        parts.push(format!("{finished} finished"));
    }
    if parts.is_empty() { "nothing needs you".to_string() } else { parts.join(" · ") }
}

/// A group's heading: the mission's name, then its trail and time on the
/// right (`aligned`: a full-screen page) or following it.
pub fn heading(group: &Group, width: usize, aligned: bool, now: DateTime<Utc>, color: bool) -> String {
    let name = |room: usize| theme::paint_bold(theme::TEXT, &theme::truncate_visible(&visible(&group.title), room), color);
    let Some(face) = group.face.as_ref() else { return format!("  {}", name(width.saturating_sub(2))) };
    let time = crate::mission::short_duration(face.secs(now));
    let trail = if width >= 70 { face.trail(18, None, color) } else { theme::paint_hex(theme::MUTED, &face.count().unwrap_or_default(), color) };
    let right = if theme::visible_width(&trail) == 0 { theme::paint_hex(theme::MUTED, &time, color) } else { format!("{trail}  {}", theme::paint_hex(theme::MUTED, &format!("{time:>6}"), color)) };
    let right_w = theme::visible_width(&right);
    let room = width.saturating_sub(right_w + 5).max(8);
    let name = name(room);
    if aligned {
        format!("  {}  {right}", theme::pad_visible(&name, room))
    } else {
        format!("  {name}   {right}")
    }
}

// ── Numbers a person types back ─────────────────────────────────────────

/// Remember what `meccha inbox` numbered for `project`, so that `approve 2`
/// means the row that was shown as 2, also when the list has moved on.
pub fn remember(dir: &std::path::Path, project: &str, groups: &[Group]) {
    let ids: Vec<&str> = groups.iter().flat_map(|g| &g.rows).map(|r| r.item.id.as_str()).collect();
    let _ = std::fs::create_dir_all(dir);
    let _ = std::fs::write(numbers_path(dir, project), serde_json::to_string(&ids).unwrap_or_default());
}

/// The item shown as number `n` in the last list for `project`.
pub fn numbered(dir: &std::path::Path, project: &str, n: usize) -> Option<String> {
    let ids: Vec<String> = serde_json::from_str(&std::fs::read_to_string(numbers_path(dir, project)).ok()?).ok()?;
    ids.get(n.checked_sub(1)?).cloned()
}

fn numbers_path(dir: &std::path::Path, project: &str) -> std::path::PathBuf {
    dir.join(format!("shown-{}.json", crate::context::encode_project_dir(std::path::Path::new(project))))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str, kind: Kind, mission: &str, detail: &str, since: &str) -> Item {
        Item { id: id.into(), kind, mission: mission.into(), agent: "make-tests".into(), title: detail.into(), detail: detail.into(), since: since.into(), tool: if kind == Kind::Held { "Bash".into() } else { String::new() }, ..Default::default() }
    }

    #[test]
    fn rows_say_what_would_happen_and_only_local_commands_offer_always() {
        let now = Utc::now();
        let mut push = item("h:m1:a", Kind::Held, "m1", "git push origin main", "2026-12-24T10:00:00Z");
        push.reason = "pushes to a remote".into();
        let mut test = item("h:m1:b", Kind::Held, "m1", "cargo test", "2026-12-24T10:02:00Z");
        test.reach = Reach::Project;
        let ask = item("q:m2:Q1", Kind::Question, "m2", "May the old table be dropped?", "2026-12-24T10:01:00Z");
        let done = item("review:m3", Kind::Review, "m3", "Write the changelog", "2026-12-24T09:00:00Z");
        let mut other = item("h::c", Kind::Held, "", "make", "2026-12-24T10:03:00Z");
        other.elsewhere = true;
        let face = Face { mission: "m1".into(), goal: "Make the tests pass".into(), started_at: "2026-12-24T10:00:00Z".into(), ..Default::default() };
        let (groups, finished) = groups(&[push, ask, test, done, other], &[face], now);
        assert_eq!(groups.iter().map(|g| g.title.as_str()).collect::<Vec<_>>(), ["Make the tests pass", "make-tests", "Another session in this project · applied when it goes on"]);
        assert!(groups[2].face.is_none());
        let rows = &groups[0].rows;
        assert_eq!((rows[0].action.as_str(), rows[0].consequence.as_str(), rows[0].number), ("Run git push origin main", "pushes to a remote", 1));
        assert_eq!((rows[1].consequence.as_str(), rows[1].number), ("stays in this project", 2));
        assert!(rows[0].presses().iter().all(|p| p.2 != Press::Always) && rows[1].presses().iter().any(|p| p.2 == Press::Always));
        assert_eq!((groups[1].rows[0].number, groups[1].rows[0].enter()), (3, "answer"));
        assert_eq!(finished.len(), 1);
    }

    #[test]
    fn a_number_means_the_row_that_was_shown() {
        let dir = tempfile::tempdir().unwrap();
        let now = Utc::now();
        let (a, b) = (item("h:m1:a", Kind::Held, "m1", "x", "2026-12-24T10:00:00Z"), item("h:m1:b", Kind::Held, "m1", "y", "2026-12-24T10:01:00Z"));
        remember(dir.path(), "/p", &groups(&[a, b], &[], now).0);
        assert_eq!(numbered(dir.path(), "/p", 2).as_deref(), Some("h:m1:b"));
        assert_eq!((numbered(dir.path(), "/p", 0), numbered(dir.path(), "/p", 3), numbered(dir.path(), "/other", 1)), (None, None, None));
    }

    #[test]
    fn hidden_characters_are_shown() {
        assert_eq!(visible("rm \u{202e}x\u{200b}\u{1b}[2K"), "rm <U+202E>x<U+200B><U+001B>[2K");
    }
}
