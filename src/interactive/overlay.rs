//! Commands that only show something open at once while a turn runs, over
//! it, as ctrl+o does. The ones that change something wait for the turn.

use super::{inbox_page::InboxPage, mission_page::MissionPage, supervise};
use crate::page;
use crate::talk;

/// Open `message` over the running turn. False when it is not a command
/// that only shows something (or this terminal cannot host a page): it is
/// queued then, as before.
pub(crate) fn open_live(message: &str) -> bool {
    let mut words = message.split_whitespace();
    let (head, rest) = (words.next().unwrap_or(""), words.collect::<Vec<_>>());
    let color = crate::panel::color();
    let cwd = std::env::current_dir().unwrap_or_default();
    match (head, rest.as_slice()) {
        ("/mission" | "/goal", [] | ["status"]) if crate::attention::session_face().is_some() => {
            let mut page = MissionPage::new(true, &cwd, color);
            if !page::show(&mut page, color) {
                return false;
            }
            if let Some(item) = page.left.open {
                supervise::attend_live_item(Some(item), color);
            }
            true
        }
        ("/mission", ["held"]) | ("/inbox" | "/talk", []) => {
            let mut page = InboxPage::new(true, color);
            if !page::show(&mut page, color) {
                return false;
            }
            let left = page.left;
            for line in &left.lines {
                crate::input::write_stdout(&format!("\n  {line}\n"));
            }
            for command in &left.commands {
                crate::input::queue_command(command);
            }
            if left.history {
                history(&cwd, color);
            } else if let Some(item) = left.open {
                supervise::attend_live_item(Some(item), color);
            }
            true
        }
        ("/inbox" | "/talk", ["history"]) => history(&cwd, color),
        ("/help" | "?", about) => {
            let width = crate::viewer::term::size().0.saturating_sub(1).max(20);
            let entries = super::complete::published();
            let lines = match about {
                [] => super::views::help_lines(width, color),
                ["all"] => super::views::help_all_lines(&entries, width, color),
                [name, ..] => match super::views::help_about(&entries, name, width, color) {
                    Some(lines) => lines,
                    None => return false,
                },
            };
            page::show(&mut page::Text::untitled(lines, color), color)
        }
        ("/digest", [] | ["all"]) => {
            let width = crate::viewer::term::size().0.saturating_sub(1).max(20);
            let Some((title, lines)) = supervise::digest_lines(!rest.is_empty(), width, color) else { return false };
            let shown = page::show(&mut page::Text::new(&title, lines, color), color);
            if shown {
                supervise::digest_read();
            }
            shown
        }
        _ => false,
    }
}

/// Every message between the user and the agents, to read.
fn history(cwd: &std::path::Path, color: bool) -> bool {
    let store = talk::store_for(cwd);
    let live = crate::attention::session_mission().map(|m| m.ext.questions).unwrap_or_default();
    let lines = talk::inbox::overview_lines(&talk::inbox::overview(&store, talk::YOU, &live));
    let width = crate::viewer::term::size().0.saturating_sub(1).max(20);
    let text = talk::inbox::paint(&lines, width.saturating_sub(2), color);
    page::show(&mut page::Text::new("Messages", text.lines().map(|l| format!("  {l}")).collect(), color), color)
}
