//! Supervision in the REPL: the watcher that delivers notifications and
//! keeps the window title current, `ctrl+g` (go to the oldest thing that
//! needs you), the panel peek's answers, the catch-up when you come back,
//! and the commands that act on every mission at once (`/pause all`).
//!
//! Nothing here prints, rings or changes the title while there is no
//! long-running work: no mission, no background agents and no daemon
//! means no attention items, no catch-up and no title change for turns
//! under two seconds.

use super::*;
use crate::attention::{self, Item, Kind, Resolution, Routed};
use crate::select::{Choice, Dialog, SelectOutcome, SelectSpec};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

// ── Start, the watcher, turns ───────────────────────────────────────────

/// The REPL's watcher thread (dropped at exit).
pub(crate) struct Watcher {
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Watcher {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
        crate::alerts::write_terminal(&crate::term_status::restore_sequence());
        crate::presence::disable_reporting();
    }
}

fn project_name(cwd: &Path) -> String {
    cwd.file_name().map(|n| n.to_string_lossy().to_string()).filter(|n| !n.is_empty()).unwrap_or_else(|| "meccha".to_string())
}

/// `notify` settings, with config.json's `daemon.notify` as an alias for
/// `desktop` and `command`.
pub(super) fn notify_prefs(agent: &Agent) -> crate::alerts::NotifyPrefs {
    let mut prefs = crate::alerts::NotifyPrefs::default();
    let alias: Option<crate::daemon::notify::NotifySettings> = agent
        .runtime
        .app_config
        .daemon
        .as_ref()
        .and_then(|v| v.get("notify").cloned())
        .and_then(|v| serde_json::from_value(v).ok());
    if let Some(alias) = alias {
        prefs.desktop = alias.desktop;
        prefs.command = alias.command;
    }
    prefs.merge(agent.runtime.loaded.settings.notify.clone());
    prefs
}

/// Notifications and the window title, as the settings say now.
pub(super) fn configure_notices(agent: &Agent) {
    crate::alerts::configure(notify_prefs(agent), &project_name(&agent.runtime.cwd));
    if let Some(terminal) = crate::alerts::terminal() {
        crate::term_status::configure(&agent.runtime.loaded.settings.terminal, &terminal);
    }
}

/// Configure presence, notifications and the title for this REPL, ask the
/// terminal for focus reports, and start the watcher.
pub(crate) fn start(agent: &Agent) -> Watcher {
    let settings = &agent.runtime.loaded.settings;
    crate::presence::set_away_after(settings.missions.away_after());
    configure_notices(agent);
    attention::set_session(&agent.state, &agent.runtime.cwd);
    let mission = agent.state.mission.lock().unwrap().clone();
    crate::catchup::start(mission.as_ref(), &agent.runtime.cwd);
    crate::presence::enable_reporting();
    let stop = Arc::new(AtomicBool::new(false));
    let handle = (crate::live::on() || std::io::stdout().is_terminal()).then(|| {
        let stop = stop.clone();
        let state = agent.state.clone();
        let hooks = agent.runtime.hooks.clone();
        let session_id = agent.session_id.clone();
        let mode = agent.permissions.current_mode().to_string();
        let runtime = tokio::runtime::Handle::try_current().ok();
        std::thread::spawn(move || {
            let mut sent: Option<crate::presence::Presence> = None;
            let mut first = true;
            let mut told: Vec<String> = Vec::new();
            while !stop.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(500));
                let delivered = crate::alerts::tick();
                // The Notification hook, with Claude Code's
                // `notification_type` names.
                if let Some(runtime) = runtime.as_ref() {
                    for alert in delivered {
                        let hooks = hooks.clone();
                        let (session_id, mode) = (session_id.clone(), mode.clone());
                        runtime.spawn(async move {
                            let payload = json!({
                                "message": alert.body,
                                "title": alert.title,
                                "notification_type": alert.kind,
                            });
                            let _ = hooks.run("Notification", &session_id, &mode, &payload, Some(&alert.kind)).await;
                        });
                    }
                }
                let needs = attention::needs_you().len();
                let criteria = state.mission.lock().unwrap().as_ref().filter(|m| m.is_live()).map(|m| (m.done_criteria(), m.criteria.len()));
                crate::term_status::apply(needs, criteria);
                // New daemon items: one muted line above the composer (what
                // was already waiting when the REPL opened is in the footer).
                let lines = crate::alerts::take_announcements();
                match lines.as_slice() {
                    _ if first => {}
                    [] => {}
                    [one] => {
                        crate::composer::say(one);
                    }
                    many => {
                        crate::composer::say(&format!("? {} things need you · ctrl+g to go", many.len()));
                    }
                }
                first = false;
                // Decided on another surface while this session is idle.
                let decided = attention::waiting_decisions();
                told.retain(|t| decided.contains(t));
                for line in decided {
                    if !told.contains(&line) && crate::composer::say(&format!("{} {line} · from another terminal · ctrl+g to continue", theme::glyph::CHECK)) {
                        told.push(line);
                    }
                }
                crate::composer::redraw();
                // Daemon missions: tell the daemon whether someone is here.
                let now = crate::presence::local();
                if sent != Some(now) && crate::daemon::client::attached() {
                    sent = Some(now);
                    crate::daemon::client::report_presence(now);
                }
            }
        })
    });
    Watcher { stop, handle }
}

/// A turn starts: the title says so once it has run 2 s.
pub(crate) fn turn_started(prompt: &str) {
    let label = prompt.lines().find(|l| !l.trim().is_empty()).unwrap_or("working");
    crate::term_status::turn_started(label);
}

/// The mission's status before this turn ("" without one), to print its
/// ending once; `None` between turns.
static MISSION_BEFORE: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// Note the mission status a turn starts with.
pub(crate) fn note_mission_status(agent: &Agent) {
    attention::set_session_dir(&agent.session_dir);
    let status = agent.state.mission.lock().unwrap().as_ref().map(|m| m.status.clone());
    *MISSION_BEFORE.lock().unwrap() = Some(status.unwrap_or_default());
}

/// The review-first block when this turn finished the session's mission.
pub(crate) fn mission_ending(agent: &Agent, color: bool) -> Option<String> {
    let before = MISSION_BEFORE.lock().unwrap().take()?;
    let mission = agent.state.mission.lock().unwrap().clone()?;
    if before == mission.status || !matches!(mission.status.as_str(), "done" | "impossible" | "stopped") {
        return None;
    }
    let review = crate::review::mission_base(&agent.runtime.cwd, &mission).and_then(|base| crate::review::collect(&agent.runtime.cwd, &base, "the mission's base").ok());
    if live::on() {
        crate::finish::say(&mission, review.as_ref());
        return None;
    }
    let rows = crate::finish::card(&mission, review.as_ref(), out_width(), color);
    Some(rows.into_iter().map(|r| format!("{r}\n")).collect())
}

/// A turn ended after `took`: notify when it was long and the user away,
/// and keep `✓ done in …` in the title until they are back.
pub(crate) fn turn_ended(agent: &Agent, took: Duration, failed: bool) {
    let present = crate::presence::local() == crate::presence::Presence::Present;
    let long = took >= Duration::from_secs(30);
    crate::alerts::turn_finished(took, failed);
    crate::term_status::turn_ended(failed, (long && !present).then_some(took));
    // Watching the turn is looking: the catch-up starts from here.
    if present {
        let mission = agent.state.mission.lock().unwrap().clone();
        crate::catchup::mark_seen(mission.as_ref());
    }
}

// ── Coming back ─────────────────────────────────────────────────────────

/// The catch-up block, when one is due (printed above the composer).
pub(crate) fn catchup_block(agent: &Agent, color: bool) -> Option<String> {
    crate::finish::play_missed(color);
    let (rows, away) = crate::catchup::take_ready()?;
    let mission = agent.state.mission.lock().unwrap().clone();
    crate::catchup::mark_seen(mission.as_ref());
    if live::on() {
        say_catchup("While you were away", &rows, away);
        return None;
    }
    Some(crate::catchup::render(&rows, away, composer_width(), color))
}

/// What changed meanwhile, in a live session.
fn say_catchup(title: &str, rows: &[crate::catchup::Row], away: Duration) {
    page::heading(title, &crate::mission::short_duration(away.as_secs() as i64));
    page::facts(&rows.iter().map(|row| (row.label, row.text.clone())).collect::<Vec<_>>());
}

/// On open: the catch-up for daemon missions changed since you last looked,
/// else the digest notice.
pub(crate) fn opening_note(agent: &Agent, color: bool) -> Option<String> {
    let mission = agent.state.mission.lock().unwrap().clone();
    if let Some((rows, away)) = crate::catchup::opening_rows(mission.as_ref()) {
        crate::catchup::mark_seen(mission.as_ref());
        if live::on() {
            say_catchup("While you were away", &rows, away);
            return None;
        }
        let text = crate::catchup::render(&rows, away, composer_width(), color);
        return Some(format!("\n{text}"));
    }
    crate::daemon::digest::unseen(&crate::daemon::state_dir())
        .map(|_| theme::status_note("The daemon wrote a digest of its missions · /digest to read it", color))
}

/// `/catchup [since]`: the block and the full timeline since you last
/// looked (or since `since`: `2h`, `30m`, `1d`).
pub(crate) fn catchup_command(agent: &Agent, args: &str, color: bool) {
    let mission = agent.state.mission.lock().unwrap().clone();
    if let Some(span) = crate::catchup::parse_span(args.trim()) {
        crate::catchup::rewind(span);
    } else if !args.trim().is_empty() {
        out_err_hint(&format!("Not a time span: {}", args.trim()), "/catchup 2h, /catchup 30m, /catchup 1d", color);
        return;
    }
    let rows = crate::catchup::rows_now(mission.as_ref()).unwrap_or_default();
    let timeline = crate::catchup::timeline_now(mission.as_ref());
    if rows.is_empty() && timeline.is_empty() {
        out_note("Nothing changed since you last looked", color);
        return;
    }
    let away = crate::catchup::seen_age().unwrap_or_default();
    let mut rows = rows;
    rows.retain(|r| !r.label.is_empty());
    if live::on() {
        if !rows.is_empty() {
            say_catchup("Since you last looked", &rows, away);
        }
        if !timeline.is_empty() {
            page::heading("Timeline", &pluralize(timeline.len(), "event"));
            page::items(&timeline.iter().map(|line| (String::new(), String::new(), line.clone())).collect::<Vec<_>>());
        }
        page::data("catchup", json!({"changed": rows.iter().map(|row| json!({"label": row.label, "text": row.text})).collect::<Vec<_>>(), "timeline": timeline}));
        return crate::catchup::mark_seen(mission.as_ref());
    }
    if !rows.is_empty() {
        write_out(&crate::catchup::render_titled("Since you last looked", &rows, away, out_width(), color));
    }
    if !timeline.is_empty() {
        out_heading(&format!("Timeline · {} event{}", timeline.len(), if timeline.len() == 1 { "" } else { "s" }), color);
        let room = out_width().saturating_sub(4);
        for line in timeline.iter().rev().take(60).rev() {
            write_out(&format!("  {}\n", theme::paint_hex(theme::MUTED, &theme::truncate_visible(line, room), color)));
        }
    }
    crate::catchup::mark_seen(mission.as_ref());
}

// ── /notify ─────────────────────────────────────────────────────────────

/// `/notify [test]`: how Meccha reaches you when something needs you, and
/// what this terminal supports.
pub(crate) fn notify_command(args: &str, color: bool) {
    if args.trim() == "test" {
        if crate::alerts::test() {
            out_ok("Sent a test notification", color);
        } else {
            out_note("Notifications are off in this session", color);
        }
        return;
    }
    if !args.trim().is_empty() {
        out_usage("/notify · /notify test", color);
        return;
    }
    if live::on() {
        // The program that leads the session knows what waits, and tells.
        let sends = crate::alerts::describe();
        page::heading("Notifications", "This session tells the app that leads it when something needs you, and the app tells you.");
        page::facts(&[("Meccha's own", sends.clone().unwrap_or_else(|| "off in this session".into()))]);
        page::note("/config notify changes what is told.");
        return page::data("notify", json!({"sends": sends, "actions": [page::action("Change it", "/config notify")]}));
    }
    let Some(terminal) = crate::alerts::terminal() else {
        out_note("Notifications are off in this session", color);
        return;
    };
    out_heading("Notifications", color);
    let mut rows: Vec<(&str, String)> = vec![("sends", crate::alerts::describe().unwrap_or_else(|| "off".into()))];
    let mut how = vec![terminal.channel.label().to_string()];
    if terminal.tmux {
        how.push("through tmux".into());
    }
    if terminal.progress {
        how.push("taskbar progress".into());
    }
    rows.push(("terminal", how.join(" · ")));
    rows.push(("presence", if crate::presence::reporting() { "focus reports".to_string() } else { "keystrokes (no focus reports)".to_string() }));
    out_kv(&rows, color);
    write_out("\n");
    out_note("/config notify changes it · /notify test sends one · a command of your own goes under notify.command in settings.json", color);
}

// ── /digest ─────────────────────────────────────────────────────────────

/// `/digest [all]`: bottom line first across the daemon's missions, since
/// you last read it; `all` adds the per-mission detail. Rendered in the
/// command-output grammar, built now (not only the 3 a.m. file).
pub(crate) fn digest_command(args: &str, color: bool) {
    if !matches!(args.trim(), "" | "all") {
        out_usage("/digest · /digest all", color);
        return;
    }
    let all = args.trim() == "all";
    if live::on() {
        return say_digest(all);
    }
    let Some((title, lines)) = digest_lines(all, out_width(), color) else {
        out_note(&crate::cli_out::as_typed("No digest yet · the daemon's missions appear here (meccha daemon start)"), color);
        return;
    };
    out_heading(&title, color);
    for line in lines {
        write_out(&format!("{line}\n"));
    }
    if !all {
        write_out("\n");
        out_note("… per-mission detail · /digest all", color);
    }
    digest_read();
}

/// The digest's title and rows; `None` before the first background mission.
pub(crate) fn digest_lines(all: bool, width: usize, color: bool) -> Option<(String, Vec<String>)> {
    let Digest { title, view, detail } = digest(all)?;
    let mut lines = view.render(width, color);
    if all {
        lines.push(String::new());
        if let Some(detail) = detail {
            lines.extend(crate::viewer::lines::markdown(&detail, width.saturating_sub(2), color).iter().map(|l| format!("  {l}")));
        } else {
            lines.push(format!("  {}", theme::paint_hex(theme::MUTED, "No mission changed since you last read it", color)));
        }
    }
    Some((title, lines))
}

fn say_digest(all: bool) {
    let Some(Digest { title, view, detail }) = digest(all) else {
        return page::note("No digest yet · missions that run in the background appear here.");
    };
    page::heading(&title, &view.summary);
    for (title, rows) in [("Needs you", &view.needs), ("Ready for review", &view.review), ("At risk", &view.at_risk)] {
        if !rows.is_empty() {
            page::say(&format!("### {title}"));
            page::items(rows);
        }
    }
    match detail {
        Some(detail) => page::say(&detail),
        None if all => page::note("No mission changed since you last read it"),
        None => page::note("/digest all adds the detail of each mission."),
    }
    let rows = |rows: &[(String, String, String)]| rows.iter().map(|(_, name, text)| json!({"mission": name, "text": text})).collect::<Vec<_>>();
    page::data("digest", json!({"summary": view.summary, "needs_you": rows(&view.needs), "review": rows(&view.review), "at_risk": rows(&view.at_risk)}));
    digest_read();
}

struct Digest {
    title: String,
    view: crate::catchup::ForYou,
    /// Each mission, in Markdown, when it was asked for.
    detail: Option<String>,
}

fn digest(all: bool) -> Option<Digest> {
    let state_dir = crate::daemon::state_dir();
    let missions = crate::daemon::mission::load_all(&state_dir);
    if missions.is_empty() {
        return None;
    }
    let now = chrono::Utc::now();
    let read = std::fs::read_to_string(digest_read_path(&state_dir))
        .ok()
        .and_then(|t| chrono::DateTime::parse_from_rfc3339(t.trim()).ok())
        .map(|t| t.with_timezone(&chrono::Utc));
    let since = read.unwrap_or_else(|| now - chrono::Duration::days(1));
    let ledgers: Vec<(String, crate::harness::Mission)> = missions
        .iter()
        .filter_map(|m| m.session_dir.as_deref().and_then(|d| crate::harness::SessionState::load(d).mission).map(|l| (m.id.clone(), l)))
        .collect();
    let local = chrono::Local::now();
    let usd = crate::daemon::budget::DayLedger::load(&state_dir, local).total.usd;
    let view = crate::catchup::for_you(&missions, &ledgers, usd, now);
    let ago = crate::mission::short_duration((now - since).num_seconds().max(0));
    let window = if read.is_some() { format!("since you last read it ({ago})") } else { "the last 24h".to_string() };
    let detail = all.then(|| crate::daemon::digest::build(&state_dir, &missions, since, local)).flatten();
    let detail = detail.map(|text| text.split_once("\n## Missions\n").map(|(_, rest)| rest.to_string()).unwrap_or(text));
    Some(Digest { title: format!("Digest · {} · {window}", local.format("%a %-d %b")), view, detail })
}

fn digest_read_path(state_dir: &std::path::Path) -> std::path::PathBuf {
    crate::daemon::digest::digests_dir(state_dir).join(".read")
}

/// The digest was read: the next one starts from here.
pub(crate) fn digest_read() {
    let state_dir = crate::daemon::state_dir();
    let _ = std::fs::create_dir_all(crate::daemon::digest::digests_dir(&state_dir));
    let _ = std::fs::write(digest_read_path(&state_dir), chrono::Utc::now().to_rfc3339());
    if let Some(latest) = crate::daemon::digest::latest(&state_dir) {
        crate::daemon::digest::mark_seen(&state_dir, &latest);
    }
}

// ── /diff mission ───────────────────────────────────────────────────────

/// The mission whose changes `/diff mission` shows: this session's, else
/// the newest daemon mission in this directory; with its base commit and
/// the attention id its review item carries.
fn review_target(agent: &Agent) -> Option<(String, String, Option<String>)> {
    let cwd = &agent.runtime.cwd;
    if let Some(mission) = agent.state.mission.lock().unwrap().clone() {
        if let Some(base) = crate::review::mission_base(cwd, &mission) {
            return Some((base, crate::attention::short_goal(&mission.goal), Some(format!("review:local:{}", mission.created_at))));
        }
    }
    let (records, ledgers) = crate::catchup::daemon_missions();
    let mut here: Vec<_> = records.iter().filter(|r| r.cwd == *cwd).collect();
    here.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    for record in here {
        let Some((_, mission)) = ledgers.iter().find(|(id, _)| *id == record.id) else { continue };
        if let Some(base) = crate::review::mission_base(cwd, mission) {
            return Some((base, crate::attention::short_goal(&record.goal), Some(format!("review:{}", record.id))));
        }
    }
    None
}

/// `/diff mission` and `/diff since <ref>`: what changed, grouped by
/// directory, protected files flagged and noise collapsed; then the hunks
/// in the viewer (enter expands a file), or inline without one.
pub(crate) fn diff_review(agent: &Agent, args: &str, color: bool) {
    let cwd = agent.runtime.cwd.clone();
    let (base, label, review_id) = if let Some(rest) = args.strip_prefix("since") {
        match crate::review::resolve_since(&cwd, rest) {
            Ok((base, label)) => (base, label, None),
            Err(_) if rest.trim().is_empty() => {
                out_usage("/diff since <ref> · /diff mission", color);
                return;
            }
            Err(err) => {
                out_err(&err, color);
                return;
            }
        }
    } else {
        match review_target(agent) {
            Some((base, label, id)) => (base, format!("mission {label}"), id),
            None => {
                out_err_hint("No mission with a base commit here", "/diff since <ref> compares with any commit", color);
                return;
            }
        }
    };
    let review = match crate::review::collect(&cwd, &base, &label) {
        Ok(review) => review,
        Err(err) => {
            out_err(&err, color);
            return;
        }
    };
    // Opening the diff is the review.
    if let Some(id) = review_id {
        crate::attention::mark_viewed(&id);
        if let Some(mission) = id.strip_prefix("review:").filter(|m| !m.starts_with("local:")) {
            let _ = crate::daemon::client::request(&crate::daemon::state_dir(), &serde_json::json!({"op": "reviewed", "id": mission}));
        }
    }
    if review.files.is_empty() {
        out_note(&format!("No changes since {label}"), color);
        return;
    }
    if live::on() {
        let files: Vec<FileDiff> = review
            .files
            .iter()
            .map(|f| FileDiff { path: f.path.clone(), status: f.status, adds: f.adds, dels: f.dels, body: if f.noise { String::new() } else { f.body.clone() }, binary: f.binary })
            .collect();
        let hidden = (review.hidden > 0).then(|| format!("{} not shown (binary or cache)", pluralize(review.hidden, "untracked file")));
        let guarded: Vec<String> = review.files.iter().filter_map(|f| f.protected.map(|kind| format!("{} is a {kind} file", f.path))).collect();
        say_files(&files, hidden.as_deref(), &format!("Changes since {label}"), files.iter().map(|f| f.adds).sum(), files.iter().map(|f| f.dels).sum(), true);
        for line in guarded {
            out_warn(&line, color);
        }
        return;
    }
    let width = out_width();
    let short: String = base.chars().take(8).collect();
    out_heading_with("Diff", &format!("since {label} ({short}) · {}", crate::review::summary(&review)), color);
    for row in crate::review::file_rows(&review, width, color) {
        write_out(&format!("{row}\n"));
    }
    if review.hidden > 0 {
        out_note(&format!("{} not shown (binary or cache)", pluralize(review.hidden, "untracked file")), color);
    }
    if !crate::viewer::open_review(&review, &cwd, color) {
        out_note("/diff <path> shows a file in full", color);
    }
}

// ── ctrl+g ──────────────────────────────────────────────────────────────

/// What a dialog decided about an item.
enum Decision {
    Resolve(Resolution),
    Later,
}

/// The `Held action` frame: the exact command, why, and three answers.
fn held_dialog(item: &Item, color: bool) -> Option<Decision> {
    let mut dialog = Dialog::open(color)?;
    let mut answers = vec![("Yes, run it as me", Decision::Resolve(Resolution::Approve))];
    if !item.reach.is_once() {
        answers.push(("Yes, and calls like it for this mission", Decision::Resolve(Resolution::ApproveAlways)));
    }
    answers.push(("No, deny", Decision::Resolve(Resolution::Deny)));
    answers.push(("Not now", Decision::Later));
    let choices = answers.iter().map(|(label, act)| if matches!(act, Decision::Later) { Choice::new(*label).closes() } else { Choice::new(*label) }).collect();
    let mut spec = SelectSpec::new(choices, color);
    spec.asks = true;
    spec.title = Some(if item.agent.is_empty() || item.agent == attention::MAIN { "Held action".to_string() } else { format!("Held action · {}", item.agent) });
    spec.type_to_edit = false;
    spec.opened_by_key = true;
    let detail = item.detail.clone();
    let reason = item.reason.clone();
    spec.body = Some(Box::new(move |width| {
        let mut lines: Vec<String> = theme::wrap_plain(&detail, width.saturating_sub(2)).into_iter().map(|l| theme::paint_hex(theme::TEXT, &l, color)).collect();
        if !reason.is_empty() {
            lines.push(String::new());
            for l in theme::wrap_plain(&format!("Why it was held: {reason}"), width) {
                lines.push(theme::paint_hex(theme::MUTED, &l, color));
            }
        }
        lines
    }));
    spec.question = Some("Run it?".to_string());
    let outcome = dialog.select(&spec);
    Some(match outcome {
        SelectOutcome::Chosen { index, .. } if index < answers.len() => answers.swap_remove(index).1,
        _ => Decision::Later,
    })
}

/// A question's options, plus a row to type an answer.
fn question_dialog(item: &Item, color: bool) -> Option<Decision> {
    let mut dialog = Dialog::open(color)?;
    let mut choices: Vec<Choice> = item
        .options
        .iter()
        .map(|o| Choice::new(o.label.clone()).describe(o.description.clone()))
        .collect();
    let other = choices.len();
    choices.push(Choice::new("Other").editable("Type your answer"));
    let mut spec = SelectSpec::new(choices, color);
    let who = if item.agent.is_empty() || item.agent == attention::MAIN { String::new() } else { format!(" · {}", item.agent) };
    spec.title = Some(format!("{}{who}", format!("{} {}", item.local_id, item.header).trim_end()));
    spec.question = Some(if item.default.is_empty() { item.detail.clone() } else { format!("{} (default: {})", item.detail, item.default) });
    spec.opened_by_key = true;
    let reason = item.reason.clone();
    if !reason.is_empty() {
        spec.body = Some(Box::new(move |width| theme::wrap_plain(&reason, width).into_iter().map(|l| theme::paint_hex(theme::MUTED, &l, color)).collect()));
    }
    let outcome = dialog.select(&spec);
    Some(match outcome {
        SelectOutcome::Chosen { index, text } if index == other && !text.trim().is_empty() => Decision::Resolve(Resolution::Answer(text.trim().to_string())),
        SelectOutcome::Chosen { index, .. } if index < item.options.len() => Decision::Resolve(Resolution::Answer(item.options[index].label.clone())),
        _ => Decision::Later,
    })
}

/// An escalation or budget stop: resume it, or later.
fn escalation_dialog(item: &Item, color: bool) -> Option<Decision> {
    let mut dialog = Dialog::open(color)?;
    let mut spec = SelectSpec::new(vec![Choice::new("Resume it"), Choice::new("Not now").closes()], color);
    spec.title = Some(format!("Needs you · {}", item.agent));
    spec.question = Some(item.detail.clone());
    spec.type_to_edit = false;
    spec.opened_by_key = true;
    let outcome = dialog.select(&spec);
    Some(match outcome {
        SelectOutcome::Chosen { index: 0, .. } => Decision::Resolve(Resolution::Answer(String::new())),
        _ => Decision::Later,
    })
}

fn clip_title(item: &Item) -> String {
    theme::truncate_visible(&item.title, 60)
}

/// The one-line outcome of acting on an item.
pub(super) fn outcome_text(item: &Item, resolution: &Resolution, routed: &Routed) -> String {
    let to = if item.agent.is_empty() || item.agent == attention::MAIN { String::new() } else { format!(" · sent to {}", item.agent) };
    match (resolution, routed) {
        (_, Routed::Command(command)) if item.kind == Kind::Talk => format!("{command} opens after this turn"),
        (Resolution::Answer(text), _) if item.kind == Kind::Question => format!("Answered {} · {text}{to}", item.local_id),
        (Resolution::Approve, Routed::Queued) => format!("Approved · it runs at the next step · {}", clip_title(item)),
        (Resolution::Approve, Routed::Command(_)) => format!("Approved · it runs after this turn · {}", clip_title(item)),
        (Resolution::ApproveAlways, _) => format!("Allowed for this mission{to} · {}", clip_title(item)),
        (Resolution::Approve, _) => format!("Approved{to} · {}", clip_title(item)),
        (Resolution::Deny, _) => format!("Denied{to} · {}", clip_title(item)),
        _ => format!("Resumed {}", item.agent),
    }
}

/// Go on with what was decided on another surface: a mission that paused for
/// it resumes. False when nothing was decided there.
pub(crate) async fn continue_with_decisions(agent: &mut Agent, verbose: bool, color: bool) -> bool {
    if attention::waiting_decisions().is_empty() {
        return false;
    }
    let status = agent.state.mission.lock().unwrap().as_ref().map(|m| (m.is_live(), m.status == "paused"));
    match status {
        Some((true, _)) => {}
        Some((_, true)) => {
            agent.apply_control(&None, crate::mission::Control::Resume);
        }
        _ => return false,
    }
    run_command_turn(agent, "", "<mission_resume>\nThe user answered what waited for them, from another terminal; it is delivered with this message. Continue the mission with it.\n</mission_resume>", verbose, color).await;
    true
}

/// `ctrl+g` in the idle composer: open the oldest item that needs you.
/// Local questions and held actions go through `/answer` and `/mission
/// approve|deny` (the agent runs them between turns); daemon items are
/// sent to the daemon.
pub(crate) async fn attend(agent: &mut Agent, verbose: bool, color: bool) -> Result<bool> {
    let Some(item) = attention::oldest() else {
        // Decided on another surface: the mission goes on with it.
        if continue_with_decisions(agent, verbose, color).await {
            return Ok(false);
        }
        out_note("Nothing needs you", color);
        return Ok(false);
    };
    attend_item(agent, item, verbose, color).await
}

/// Open one item: its dialog, its thread or its changes.
pub(crate) async fn attend_item(agent: &mut Agent, item: Item, verbose: bool, color: bool) -> Result<bool> {
    attention::mark_viewed(&item.id);
    let local = item.mission.is_empty() && !item.elsewhere;
    match item.kind {
        // The questions dialog this session already has.
        Kind::Question if local => return handle_slash(agent, "/answer", color, verbose).await,
        Kind::Permission => {
            out_note("A permission dialog is waiting in the running turn", color);
            return Ok(false);
        }
        Kind::Review => {
            return handle_slash(agent, "/diff mission", color, verbose).await;
        }
        // A Talk thread waiting on you: `/inbox t7` opens it.
        Kind::Talk => return handle_slash(agent, &item.slash_command(), color, verbose).await,
        _ => {}
    }
    let decision = match item.kind {
        Kind::Question => question_dialog(&item, color),
        Kind::Held => held_dialog(&item, color),
        _ => escalation_dialog(&item, color),
    };
    let Some(Decision::Resolve(resolution)) = decision else { return Ok(false) };
    match attention::resolve(&item, &resolution, false) {
        Ok(Routed::Command(command)) => handle_slash(agent, &command, color, verbose).await,
        Ok(routed) => {
            out_ok(&outcome_text(&item, &resolution, &routed), color);
            Ok(false)
        }
        Err(err) => {
            out_err(&format!("{err:#}"), color);
            Ok(false)
        }
    }
}

/// `ctrl+g` in the live composer (a turn is running): the dialog opens over
/// the live region. Answers to this session's questions reach the agent at
/// its next step; the agent does what was approved after the turn.
pub(crate) fn attend_live(color: bool) {
    attend_live_item(None, color);
}

/// [`attend_live`] for one item, or the oldest.
pub(crate) fn attend_live_item(item: Option<Item>, color: bool) {
    static OPEN: AtomicBool = AtomicBool::new(false);
    if OPEN.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(move || {
        if let Some(item) = item.or_else(attention::oldest) {
            attention::mark_viewed(&item.id);
            let decision = match item.kind {
                Kind::Question => question_dialog(&item, color),
                Kind::Held => held_dialog(&item, color),
                Kind::Escalation | Kind::Budget => escalation_dialog(&item, color),
                // A Talk thread opens after the turn.
                Kind::Talk => Some(Decision::Resolve(Resolution::Approve)),
                _ => None,
            };
            if let Some(Decision::Resolve(resolution)) = decision {
                act(&item, &resolution, color);
            }
        }
        OPEN.store(false, Ordering::SeqCst);
    });
}

/// Act on an item mid-turn and leave one outcome line in the transcript, a
/// block of its own: what is above it is the agent's.
fn act(item: &Item, resolution: &Resolution, color: bool) {
    let line = match attention::resolve(item, resolution, true) {
        Ok(Routed::Command(command)) => {
            crate::input::queue_command(&command);
            attention::mark_resolved(&item.id);
            outcome_text(item, resolution, &Routed::Command(command))
        }
        Ok(routed) => outcome_text(item, resolution, &routed),
        Err(err) => {
            write_out("\n");
            return out_err(&format!("{err:#}"), color);
        }
    };
    write_out("\n");
    out_ok(&line, color);
}

/// A digit in an open question peek: answer with that option.
pub(crate) fn peek_answer(digit: usize, color: bool) -> bool {
    let Some(item) = peek_item() else { return false };
    if item.kind != Kind::Question {
        return false;
    }
    let Some(option) = item.options.get(digit.wrapping_sub(1)) else { return false };
    crate::panel::close_peek();
    act(&item, &Resolution::Answer(option.label.clone()), color);
    true
}

/// `y` or `n` in an open held-action peek whose whole command is visible.
pub(crate) fn peek_decide(approve: bool, color: bool) -> bool {
    let Some(item) = peek_item() else { return false };
    if item.kind != Kind::Held || theme::wrap_plain(&item.detail, crate::input::screen_cols().saturating_sub(8)).len() > 3 {
        return false;
    }
    crate::panel::close_peek();
    act(&item, if approve { &Resolution::Approve } else { &Resolution::Deny }, color);
    true
}

fn peek_item() -> Option<Item> {
    let id = match crate::panel::peek_target()? {
        crate::panel::Target::Main => attention::MAIN.to_string(),
        crate::panel::Target::Agent(id) => id,
    };
    attention::for_agent(&id)
}

// ── Every mission at once ───────────────────────────────────────────────

/// `/pause all` and `/resume all`: this session's mission and every daemon
/// mission. Pausing takes effect at each mission's next step.
pub(crate) async fn all_missions(agent: &mut Agent, pause: bool, verbose: bool, color: bool) -> Result<()> {
    let mut count = 0usize;
    let local_live = agent.state.mission.lock().unwrap().as_ref().map(|m| (m.is_live(), m.status.clone()));
    let mut resumed_local = false;
    match local_live {
        Some((true, _)) if pause => {
            if agent.apply_control(&None, crate::mission::Control::Pause).is_some() {
                count += 1;
            }
        }
        Some((_, status)) if !pause && status == "paused" => {
            if agent.apply_control(&None, crate::mission::Control::Resume).is_none() {
                count += 1;
                resumed_local = true;
            }
        }
        _ => {}
    }
    let remote = crate::daemon::client::all_missions(&crate::daemon::state_dir(), pause).unwrap_or(0);
    count += remote;
    let noun = |n: usize| if n == 1 { "mission".to_string() } else { "missions".to_string() };
    if count == 0 {
        out_note(if pause { "No mission is running" } else { "No mission is paused" }, color);
    } else if pause {
        out_ok_hint(&format!("Paused {count} {}", noun(count)), "/resume all", color);
    } else {
        out_ok(&format!("Resumed {count} {}", noun(count)), color);
    }
    if resumed_local {
        run_command_turn(agent, "", "<mission_resume>\nThe user resumed the mission. Continue from the ledger: re-read it, check the workspace, then take the next step.\n</mission_resume>", verbose, color).await;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spans_parse() {
        assert_eq!(crate::catchup::parse_span("2h"), Some(Duration::from_secs(7200)));
        assert_eq!(crate::catchup::parse_span("30m"), Some(Duration::from_secs(1800)));
        assert_eq!(crate::catchup::parse_span("1d"), Some(Duration::from_secs(86_400)));
        assert_eq!(crate::catchup::parse_span("soon"), None);
        assert_eq!(crate::catchup::parse_span(""), None);
    }

    #[test]
    fn outcome_lines_say_what_happened() {
        let item = crate::attention::tests::question("Q3", "2026-12-23T10:00:00Z");
        assert_eq!(outcome_text(&item, &Resolution::Answer("SQLite".into()), &Routed::Queued), "Answered Q3 · SQLite");
        let mut held = item.clone();
        held.kind = Kind::Held;
        held.local_id = "h1".into();
        held.title = "git push".into();
        held.agent = "perf".into();
        assert_eq!(outcome_text(&held, &Resolution::Approve, &Routed::Sent), "Approved · sent to perf · git push");
        assert_eq!(outcome_text(&held, &Resolution::Approve, &Routed::Queued), "Approved · it runs at the next step · git push");
        assert_eq!(outcome_text(&held, &Resolution::Approve, &Routed::Command("/mission approve h1".into())), "Approved · it runs after this turn · git push");
    }
}
