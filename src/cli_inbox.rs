//! `meccha inbox | answer | approve | deny`: what needs you, answered from
//! any shell (or a phone running one). The same rows, numbers and counts as
//! `/inbox`: the daemon's missions, what a session in this project asked,
//! and the dialogs open in one.

use crate::attention::rows::{self, Group, Row};
use crate::attention::{Item, Kind};
use crate::cli::CliCommand;
use crate::cli_out;
use crate::daemon::client;
use crate::mission::{Reach, ALWAYS};
use crate::theme;
use crate::trail::Face;
use anyhow::{anyhow, Result};
use chrono::{DateTime, Utc};
use serde_json::json;
use std::path::Path;

struct Inbox {
    items: Vec<Item>,
    faces: Vec<Face>,
    /// What was decided without them and how to change it.
    decided: Vec<String>,
    daemon: bool,
}

fn load(cwd: &Path) -> Inbox {
    let running = client::attention(&crate::daemon::state_dir());
    let daemon = running.is_ok();
    let (mut items, faces, decided) = running.unwrap_or_default();
    let mine = crate::attention::project_items(&crate::talk::store_for(cwd), &cwd.display().to_string());
    // A daemon mission's question is on its project's Talk too.
    let mine: Vec<Item> = mine.into_iter().filter(|m| !items.iter().any(|i| i.kind == m.kind && i.local_id == m.local_id && (i.since == m.since || i.kind == Kind::Held))).collect();
    items.extend(mine);
    items.extend(crate::attention::prompts::open_in(cwd));
    crate::attention::sort(&mut items);
    Inbox { items, faces, decided, daemon }
}

pub fn run(command: CliCommand, cwd: &Path, color: bool) -> Result<i32> {
    let inbox = load(cwd);
    let now = Utc::now();
    let dir = crate::config::config_dir().join("prompts");
    let project = cwd.display().to_string();
    match command {
        CliCommand::Inbox { json } => {
            if json {
                cli_out::raw_line(&serde_json::to_string_pretty(&json!({"running": inbox.daemon, "items": inbox.items, "missions": inbox.faces}))?);
            } else {
                rows::remember(&dir, &project, &rows::groups(&inbox.items, &inbox.faces, now).0);
                cli_out::put(&text(&inbox.items, &inbox.faces, now, cli_out::layout_width().unwrap_or(100), color));
                for line in &inbox.decided {
                    cli_out::put(&cli_out::follow_up(line, 2, color));
                }
                if let Some(unseen) = client::waiting_unseen(&crate::daemon::state_dir()).filter(|_| !inbox.daemon) {
                    cli_out::put(&cli_out::follow_up(&unseen, 2, color));
                }
            }
            Ok(0)
        }
        CliCommand::Answer { words } => {
            let numbered = words.first().and_then(|w| w.parse::<usize>().ok()).filter(|_| words.get(1).is_some_and(|w| !is_question(w)));
            // What was decided without them can still be answered: their word
            // replaces the decision.
            let decided = |mission: &str, question: &str, answer: &str, why: anyhow::Error| -> Result<i32> {
                let asked = json!({"op": "answer", "id": mission, "q": question, "text": answer});
                let said = client::request(&crate::daemon::state_dir(), &asked).map_err(|e| if e.to_string().contains("put the mission's id first") { e } else { why })?;
                cli_out::put(&cli_out::check_row(cli_out::Check::Ok, &format!("Answered · {}", said["question"].as_str().unwrap_or(question)), None, &format!("{answer} · it had been decided without you"), color));
                Ok(0)
            };
            let (item, answer) = match numbered {
                Some(n) => {
                    let (shown, answer) = (rows::numbered(&dir, &project, n), words[1..].join(" "));
                    match by_number(&inbox.items, shown.clone(), n, Kind::Question) {
                        Ok(item) => (item, answer),
                        Err(why) => return match shown.as_deref().and_then(question_shown) {
                            Some((mission, question)) if !inbox.items.iter().any(|i| Some(&i.id) == shown.as_ref()) => decided(mission, question, &answer, why),
                            _ => Err(why),
                        },
                    }
                }
                None => {
                    let (mission, question, answer) = answer_words(&words)?;
                    match waiting_item(&inbox.items, Kind::Question, mission, question) {
                        Ok(item) => (item, answer),
                        Err(why) if inbox.items.iter().any(|i| i.kind == Kind::Question && i.local_id.eq_ignore_ascii_case(question)) => return Err(why),
                        Err(why) => return decided(mission.unwrap_or(""), question, &answer, why),
                    }
                }
            };
            let answer = item.chosen(&answer);
            send_answer(item, &answer, cwd)?;
            cli_out::put(&cli_out::check_row(cli_out::Check::Ok, &format!("Answered · {}", item.detail), None, &answer, color));
            Ok(0)
        }
        CliCommand::Approve { ref ids, always } => {
            crate::security::daemon_guard::refuse_from_agent("approve what a mission holds").map_err(|e| anyhow!(e))?;
            if matches!(ids.as_slice(), [all] if all.eq_ignore_ascii_case("all")) {
                return approve_all(&inbox, cwd, always, color);
            }
            for item in named(&inbox, ids, &dir, &project)? {
                if always && item.reach.is_once() {
                    return Err(anyhow!("{} is approved one at a time: it {}", item.title, item.reason));
                }
                decide(item, if always { ALWAYS } else { "approve" }, cwd)?;
                let detail = if always { "and calls like it, for this mission" } else { "it runs once, at the mission's next step" };
                cli_out::put(&cli_out::check_row(cli_out::Check::Ok, &format!("Approved · {}", Row::new(item, now).action), None, detail, color));
                if !item.open.is_empty() && item.reach != Reach::Project {
                    cli_out::put(&cli_out::follow_up(&format!("Not settled yet: {}", item.open), 4, color));
                }
            }
            Ok(0)
        }
        CliCommand::Deny { ref ids } => {
            for item in named(&inbox, ids, &dir, &project)? {
                decide(item, "deny", cwd)?;
                cli_out::put(&cli_out::check_row(cli_out::Check::Ok, &format!("Denied · {}", Row::new(item, now).action), None, "it will not run", color));
            }
            Ok(0)
        }
        _ => Ok(0),
    }
}

/// `approve all`: the commands that stay in their project. What leaves it
/// is always approved one at a time.
fn approve_all(inbox: &Inbox, cwd: &Path, always: bool, color: bool) -> Result<i32> {
    let held: Vec<&Item> = inbox.items.iter().filter(|i| i.kind == Kind::Held).collect();
    let (local, rest): (Vec<&Item>, Vec<&Item>) = held.into_iter().partition(|i| i.reach == Reach::Project);
    for item in &local {
        decide(item, if always { ALWAYS } else { "approve" }, cwd)?;
        cli_out::put(&cli_out::check_row(cli_out::Check::Ok, &format!("Approved · {}", Row::new(item, Utc::now()).action), None, "", color));
    }
    if local.is_empty() {
        cli_out::put(&cli_out::check_row(cli_out::Check::Ok, "No command waits that stays in its project", None, "", color));
    }
    if !rest.is_empty() {
        let n = rest.len();
        cli_out::put(&cli_out::follow_up(&format!("{n} still wait{} and {} approved one at a time · meccha inbox", if n == 1 { "s" } else { "" }, if n == 1 { "is" } else { "are" }), 4, color));
    }
    Ok(0)
}

/// Answer `item`, asked by a background mission or a session in `cwd`.
pub(crate) fn send_answer(item: &Item, answer: &str, cwd: &Path) -> Result<()> {
    let state_dir = crate::daemon::state_dir();
    if !item.mission.is_empty() {
        client::request(&state_dir, &json!({"op": "answer", "id": item.mission, "q": item.local_id, "text": answer}))?;
        return Ok(());
    }
    let store = crate::talk::store_for(cwd);
    let thread = crate::talk::question_thread(&store, &item.local_id, &item.since).ok_or_else(|| anyhow!("that question no longer waits for you"))?;
    let post = crate::talk::Post {
        author: crate::talk::YOU.into(),
        text: answer.to_string(),
        reply_to: Some(thread),
        data: Some(crate::talk::Data::Answer { question: item.local_id.clone(), answer: answer.to_string() }),
        ..Default::default()
    };
    crate::talk::cli::call(&store, crate::talk::cli::Op::Post { post: Box::new(post) }, Some(&state_dir))?;
    Ok(())
}

/// Approve or deny `item`, held by a background mission or a session in `cwd`.
pub(crate) fn decide(item: &Item, decision: &str, cwd: &Path) -> Result<()> {
    let state_dir = crate::daemon::state_dir();
    if !item.mission.is_empty() {
        client::request(&state_dir, &json!({"op": "held", "id": item.mission, "h": item.local_id, "decision": decision}))?;
        return Ok(());
    }
    let store = crate::talk::store_for(cwd);
    let msg = crate::talk::held_message(&store, &item.local_id).ok_or_else(|| anyhow!("{} is no longer held for you", item.title))?;
    crate::talk::cli::call(&store, crate::talk::cli::Op::Press { who: crate::talk::YOU.into(), msg: msg.id, action: decision.into() }, Some(&state_dir))?;
    Ok(())
}

/// The held actions `ids` name: numbers of the last list, ids, or a
/// mission's id and then one.
fn named<'a>(inbox: &'a Inbox, ids: &[String], dir: &Path, project: &str) -> Result<Vec<&'a Item>> {
    let numbers: Option<Vec<usize>> = ids.iter().map(|i| i.parse::<usize>().ok().filter(|n| *n < 1000)).collect();
    if let Some(numbers) = numbers.filter(|n| !n.is_empty()) {
        return numbers.into_iter().map(|n| by_number(&inbox.items, rows::numbered(dir, project, n), n, Kind::Held)).collect();
    }
    match ids {
        [held] => Ok(vec![waiting_item(&inbox.items, Kind::Held, None, held)?]),
        [mission, held] => Ok(vec![waiting_item(&inbox.items, Kind::Held, Some(mission), held)?]),
        _ => Err(cli_out::error_next("name the held action", "meccha inbox numbers them")),
    }
}

/// The item the last list showed as `n`, if it still waits.
fn by_number(items: &[Item], id: Option<String>, n: usize, kind: Kind) -> Result<&Item> {
    let id = id.ok_or_else(|| cli_out::error_next(format!("no {n} in the last list"), "meccha inbox numbers what waits"))?;
    let item = items.iter().find(|i| i.id == id).ok_or_else(|| cli_out::error_next(format!("{n} no longer waits for you"), "meccha inbox lists what does"))?;
    match (item.kind == kind, kind) {
        (true, _) => Ok(item),
        (_, Kind::Question) => Err(anyhow!("{n} is not a question: {}", item.title)),
        _ => Err(anyhow!("{n} is not a held action: {}", item.title)),
    }
}

/// The mission and question of an inbox id (`q:<mission>:Q1:<since>`).
fn question_shown(id: &str) -> Option<(&str, &str)> {
    let mut parts = id.strip_prefix("q:")?.splitn(3, ':');
    Some((parts.next()?, parts.next()?)).filter(|(mission, q)| *mission != "local" && is_question(q))
}

fn is_question(w: &str) -> bool {
    w.strip_prefix(['Q', 'q']).is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// `[MISSION] Q3 <answer…>` apart: the first word that is a question id
/// (among the first two) splits it.
fn answer_words(words: &[String]) -> Result<(Option<&str>, &str, String)> {
    let (mission, rest) = match words {
        [q, rest @ ..] if is_question(q) => (None, (q, rest)),
        [m, q, rest @ ..] if is_question(q) => (Some(m.as_str()), (q, rest)),
        _ => return Err(cli_out::error_next("name the question first: meccha answer 3 <answer>", "meccha inbox numbers them")),
    };
    let answer = rest.1.join(" ");
    if answer.trim().is_empty() {
        return Err(anyhow!("an answer needs text: an option label or your own words"));
    }
    Ok((mission, rest.0, answer))
}

/// The one waiting item of `kind` that `raw` names, in `mission` (an id or
/// the start of one) when given.
fn waiting_item<'a>(items: &'a [Item], kind: Kind, mission: Option<&str>, raw: &str) -> Result<&'a Item> {
    let there: Vec<&Item> = items.iter().filter(|i| i.kind == kind && mission.is_none_or(|m| i.mission.starts_with(m))).collect();
    let mut found: Vec<&Item> = there.iter().copied().filter(|i| i.local_id.eq_ignore_ascii_case(raw)).collect();
    if found.is_empty() {
        if let Some(id) = crate::daemon::held::named(there.iter().map(|i| i.local_id.as_str()), raw).filter(|_| kind == Kind::Held) {
            found = there.into_iter().filter(|i| i.local_id == id).collect();
        }
    }
    let what = if kind == Kind::Question { "question" } else { "held action" };
    match found.as_slice() {
        [one] => Ok(one),
        [] => {
            let place = mission.map(|m| format!(" in mission {m}")).unwrap_or_default();
            Err(cli_out::error_next(format!("no {what} {raw} waits for you{place}"), "meccha inbox lists what does"))
        }
        many => {
            let ids: Vec<String> = many.iter().map(|i| if i.mission.is_empty() { "this project".to_string() } else { i.mission.chars().take(8).collect() }).collect();
            Err(cli_out::error_next(format!("{} missions have a {what} {raw} ({})", many.len(), ids.join(", ")), "put the mission's id first"))
        }
    }
}

/// `meccha inbox`: one row per thing, by mission, and how to settle them.
fn text(items: &[Item], faces: &[Face], now: DateTime<Utc>, width: usize, color: bool) -> String {
    let (groups, finished) = rows::groups(items, faces, now);
    if groups.is_empty() && finished.is_empty() {
        return cli_out::check_row(cli_out::Check::Ok, "Nothing needs you", None, "", color);
    }
    let muted = |t: &str| theme::paint_hex(theme::MUTED, t, color);
    let mut out = cli_out::title(&format!("Inbox · {}", rows::count(items)), color);
    for (i, group) in groups.iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        out.push_str(&format!("{}\n", rows::heading(group, width, false, now, color)));
        for row in &group.rows {
            row_text(row, width, color, &mut out);
        }
    }
    if !finished.is_empty() {
        out.push_str(&format!("{}  {}\n", if groups.is_empty() { "" } else { "\n" }, muted("Finished")));
        for row in &finished {
            out.push_str(&format!("  {}  {}\n", theme::paint_hex(theme::SUCCESS, theme::glyph::CHECK, color), theme::truncate_visible(&row.action, width.saturating_sub(5))));
        }
    }
    if let Some(next) = next(&groups) {
        out.push_str(&format!("\n{}", cli_out::next_step_at(&next, 2, Some(width), color)));
    } else if !finished.is_empty() {
        out.push_str(&format!("\n{}", cli_out::next_step_at("open `meccha` there, then /diff mission", 2, Some(width), color)));
    }
    out
}

fn row_text(row: &Row, width: usize, color: bool, out: &mut String) {
    let number = format!("{:>3}  ", row.number);
    let room = width.saturating_sub(5);
    let hex = if row.look { theme::WARNING } else { theme::MUTED };
    // A command is written out in full: it is approved from here.
    let lines = theme::wrap_verbatim(&row.action, room, 0);
    let why = if row.item.local_id.is_empty() { row.consequence.clone() } else { format!("{} · {}", row.consequence, row.item.local_id) };
    let why = why.trim_start_matches(" · ");
    let last = lines.last().map_or(0, |l| theme::str_width(l));
    for (i, line) in lines.iter().enumerate() {
        let lead = if i == 0 { theme::paint_hex(theme::WARNING, &number, color) } else { " ".repeat(5) };
        out.push_str(&format!("{lead}{line}"));
        if i + 1 < lines.len() {
            out.push('\n');
        }
    }
    if last + 3 + theme::str_width(why) <= room {
        out.push_str(&format!("   {}\n", theme::paint_hex(hex, why, color)));
    } else {
        out.push('\n');
        for line in theme::wrap_plain(why, room) {
            out.push_str(&format!("     {}\n", theme::paint_hex(hex, &line, color)));
        }
    }
}

/// The commands that settle what is listed.
fn next(groups: &[Group]) -> Option<String> {
    let rows: Vec<&Row> = groups.iter().flat_map(|g| &g.rows).collect();
    let mut parts = Vec::new();
    // What is still open comes before what would send it out.
    let waits = |r: &&&Row| r.item.kind == Kind::Held && (r.item.open.is_empty() || r.item.reach == Reach::Project);
    let asks = rows.iter().find(|r| r.item.kind == Kind::Question);
    if let Some(held) = rows.iter().find(waits).or_else(|| rows.iter().find(|r| r.item.kind == Kind::Held && asks.is_none())) {
        parts.push(format!("meccha approve {} (or deny)", held.number));
        let local = rows.iter().filter(|r| r.item.reach == Reach::Project).count();
        if local > 1 {
            parts.push(format!("meccha approve all ({local} that stay in their project)"));
        }
    }
    if let Some(q) = asks {
        parts.push(format!("meccha answer {} <your answer>", q.number));
    }
    if let Some(e) = rows.iter().find(|r| matches!(r.item.kind, Kind::Escalation | Kind::Budget)) {
        parts.extend(e.item.shell_command());
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn held(id: &str, command: &str, reach: Reach, since: DateTime<Utc>) -> Item {
        Item { id: format!("h:a81b7700:{id}"), kind: Kind::Held, mission: "a81b7700".into(), agent: "release".into(), tool: "Bash".into(), title: command.into(), detail: command.into(), reason: "pushes to a remote".into(), local_id: id.into(), since: since.to_rfc3339(), reach, ..Default::default() }
    }

    #[test]
    fn the_list_numbers_what_waits_and_says_how_to_settle_it() {
        let now = Utc::now();
        let question = Item {
            id: "q:3f2a9c01:Q3".into(),
            kind: Kind::Question,
            mission: "3f2a9c01aa".into(),
            agent: "perf".into(),
            title: "Q3 Store: SQLite or Postgres".into(),
            detail: "SQLite or Postgres?".into(),
            local_id: "Q3".into(),
            since: (now - chrono::Duration::hours(3)).to_rfc3339(),
            critical: true,
            ..Default::default()
        };
        let secs = |s| now - chrono::Duration::seconds(s);
        let items = [question, held("h1", "git push origin main", Reach::Once, secs(30)), held("h2", "cargo test", Reach::Project, secs(20)), held("h3", "npm test", Reach::Project, secs(10))];
        let shown = text(&items, &[], now, 100, false);
        assert!(shown.trim_start().starts_with("Inbox · 4 need you"), "{shown}");
        assert!(shown.contains("  1  SQLite or Postgres?   waits for you · Q3"), "{shown}");
        assert!(shown.contains("  2  Run git push origin main   pushes to a remote · h1"), "{shown}");
        // The next step breaks between commands, never inside one.
        for command in ["→ meccha approve 2 (or deny)", "meccha approve all (2 that stay in their project)", "meccha answer 1 <your answer>"] {
            assert!(shown.contains(command), "{command}: {shown}");
        }
        // Narrow: nothing is cut off a command.
        let long = held("h9", &format!("cargo test {}", "--features x ".repeat(12)), Reach::Project, now);
        let narrow = text(std::slice::from_ref(&long), &[], now, 60, false);
        assert_eq!(narrow.matches("--features x").count() + narrow.matches("--features\n").count(), 12, "{narrow}");
        assert!(narrow.lines().all(|l| theme::str_width(l) <= 60), "{narrow}");
        assert!(text(&[], &[], now, 100, false).contains("Nothing needs you"));
        assert!(by_number(&items, Some("q:3f2a9c01:Q3".into()), 1, Kind::Held).unwrap_err().to_string().contains("not a held action"));
        assert!(by_number(&items, Some("gone".into()), 2, Kind::Held).unwrap_err().to_string().contains("no longer waits"));
    }

    #[test]
    fn what_would_leave_is_not_offered_before_what_is_open() {
        let now = Utc::now();
        let mut push = held("h1", "git push origin main", Reach::Once, now);
        push.open = "The opening date".into();
        let ask = Item { id: "q:a81b7700:Q0:x".into(), kind: Kind::Question, mission: "a81b7700".into(), detail: "The opening date".into(), local_id: "Q0".into(), critical: true, ..Default::default() };
        let shown = text(&[push.clone(), ask], &[], now, 100, false);
        assert!(shown.contains("not settled yet: The opening date"), "{shown}");
        assert!(shown.contains("→ meccha answer 2 <your answer>") && !shown.contains("meccha approve"), "{shown}");
        assert!(text(&[push], &[], now, 100, false).contains("meccha approve 1 (or deny)"), "their word still settles it");
        assert_eq!(question_shown("q:a81b7700:Q1:2026-12-25T10:00:00Z"), Some(("a81b7700", "Q1")));
        assert!(question_shown("h:a81b7700:h1").is_none() && question_shown("q:local:Q1:x").is_none());
    }

    #[test]
    fn answer_and_approve_take_a_mission_only_when_two_have_the_same_id() {
        let words = |t: &str| t.split(' ').map(str::to_string).collect::<Vec<_>>();
        assert_eq!(answer_words(&words("Q3 use SQLite")).unwrap(), (None, "Q3", "use SQLite".to_string()));
        assert_eq!(answer_words(&words("3f2a q3 2")).unwrap(), (Some("3f2a"), "q3", "2".to_string()));
        assert!(answer_words(&words("SQLite please")).unwrap_err().to_string().contains("name the question first"));
        assert!(answer_words(&words("3f2a Q3")).unwrap_err().to_string().contains("needs text"));
        let item = |kind, mission: &str, id: &str| Item { kind, mission: mission.into(), local_id: id.into(), ..Default::default() };
        let items = [item(Kind::Question, "", "Q1"), item(Kind::Question, "3f2a9c", "Q1"), item(Kind::Question, "3f2a9c", "Q2"), item(Kind::Held, "", "h3f2a9c1e")];
        assert_eq!(waiting_item(&items, Kind::Question, None, "q2").unwrap().mission, "3f2a9c");
        assert_eq!(waiting_item(&items, Kind::Question, Some("3f"), "Q1").unwrap().mission, "3f2a9c");
        let both = waiting_item(&items, Kind::Question, None, "Q1").unwrap_err().to_string();
        assert!(both.contains("2 missions have a question Q1") && both.contains("this project"), "{both}");
        assert_eq!(waiting_item(&items, Kind::Held, None, "h3f").unwrap().local_id, "h3f2a9c1e");
        assert!(waiting_item(&items, Kind::Held, None, "h9").unwrap_err().to_string().contains("meccha inbox lists"));
    }
}
