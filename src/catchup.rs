//! "While you were away": a catch-up built from records, never from a model
//! call. Coming back after a while (focus regained, the first key after an
//! idle stretch, or opening `meccha` with daemon missions changed since you
//! last looked), one block sits above the composer:
//!
//! ```text
//! ● While you were away · 2h 14m
//!   ⎿  Needs you   Q3 Store: SQLite or Postgres · default SQLite in 2m · ctrl+g
//!      Met         C2 Parser 2x faster · observed: cargo bench --bench parse
//!      Decided     D2 Cache layout → per file · by 3 advisers · /mission decisions
//!      Changed     7 files · +412 −96 · 3 commits on meccha/perf · /diff mission
//!      At risk     cargo test -p lexer failing since 13:40
//!      Spent       1.2h · 410k tokens
//!      … timeline of 41 events · /catchup
//! ```
//!
//! Rows are harness facts only (criteria transitions with their evidence,
//! decisions, held actions, git since the HEAD recorded when you last
//! looked, checks that went from passing to failing, spend, crashes and
//! restarts), ordered bottom line first, each cut with `…`, never wrapped,
//! and each only when it applies. Agent prose appears only in the full
//! timeline (`/catchup`), labelled as the agent's.
//!
//! The same builder gives the one-row "since you last looked" line of a
//! session view ([`since_last_looked`]) and the digest's bottom line.

use crate::daemon::mission::MissionRecord;
use crate::harness::Mission;
use crate::theme;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

/// What the user had seen when they last looked.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Seen {
    pub at: String,
    /// `git rev-parse HEAD` in the session's directory.
    #[serde(default)]
    pub head: Option<String>,
    /// The local mission: criteria met, checks passing, decisions and log
    /// entries so far.
    #[serde(default)]
    pub met: Vec<String>,
    #[serde(default)]
    pub passing: Vec<String>,
    #[serde(default)]
    pub decisions: usize,
    #[serde(default)]
    pub log: usize,
    /// Daemon missions: id → (events so far, tokens spent, wall ms).
    #[serde(default)]
    pub missions: Vec<(String, usize, u64, u64)>,
}

/// One row: a label (`Needs you`, `Met`, …) and its text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub label: &'static str,
    pub text: String,
}

/// Everything the builder reads, gathered once.
pub struct Now<'a> {
    pub mission: Option<&'a Mission>,
    pub missions: &'a [MissionRecord],
    /// Daemon missions' ledgers by id (loaded from their session dirs).
    pub ledgers: &'a [(String, Mission)],
    pub items: &'a [crate::attention::Item],
    pub cwd: &'a Path,
    pub head: Option<String>,
    pub at: DateTime<Utc>,
}

fn criterion_key(c: &crate::harness::Criterion) -> String {
    if c.id.is_empty() { clip(&c.text, 40) } else { c.id.clone() }
}

fn clip(text: &str, max: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max {
        flat
    } else {
        let cut: String = flat.chars().take(max.saturating_sub(1)).collect();
        format!("{}…", cut.trim_end())
    }
}

fn evidence_short(evidence: &crate::evidence::Evidence) -> String {
    match evidence {
        crate::evidence::Evidence::Command { command, .. } => clip(command, 60),
        other => other.label(),
    }
}

/// Take a snapshot of what the user sees now.
pub fn snapshot(mission: Option<&Mission>, missions: &[MissionRecord], head: Option<String>, at: DateTime<Utc>) -> Seen {
    Seen {
        at: at.to_rfc3339(),
        head,
        met: mission.map(|m| m.criteria.iter().filter(|c| c.is_met()).map(criterion_key).collect()).unwrap_or_default(),
        passing: mission.map(|m| m.measured.checks.iter().filter(|c| c.passed).map(|c| c.label.clone()).collect()).unwrap_or_default(),
        decisions: mission.map(|m| m.ext.decisions.len()).unwrap_or(0),
        log: mission.map(|m| m.ext.logged()).unwrap_or(0),
        missions: missions.iter().map(|m| (m.id.clone(), m.events.len(), m.spend.tokens, m.spend.wall_ms)).collect(),
    }
}

/// The rows, bottom line first: needs you, met, decided, changed, at risk,
/// spent, and how many timeline events there are. Empty when nothing
/// changed.
pub fn build(seen: &Seen, now: &Now) -> Vec<Row> {
    let mut rows = Vec::new();
    let since = DateTime::parse_from_rfc3339(&seen.at).map(|t| t.with_timezone(&Utc)).unwrap_or(now.at);
    let after = |at: &str| DateTime::parse_from_rfc3339(at).map(|t| t.with_timezone(&Utc) > since).unwrap_or(false);
    // Needs you.
    let needs: Vec<&crate::attention::Item> = now.items.iter().filter(|i| i.needs_you()).collect();
    match needs.as_slice() {
        [] => {}
        [one] => rows.push(Row { label: "Needs you", text: format!("{} · ctrl+g", one.headline(now.at)) }),
        many => rows.push(Row { label: "Needs you", text: format!("{} things · oldest: {} · ctrl+g", many.len(), many[0].headline(now.at)) }),
    }
    // Met: local criteria newly met, with their evidence; daemon missions
    // that finished.
    let mut met: Vec<String> = Vec::new();
    if let Some(m) = now.mission {
        for c in m.criteria.iter().filter(|c| c.is_met() && !seen.met.contains(&criterion_key(c))) {
            let id = if c.id.is_empty() { String::new() } else { format!("{} ", c.id) };
            let evidence = c.belief.evidence.first().map(|e| format!(" · observed: {}", evidence_short(e))).unwrap_or_default();
            met.push(format!("{id}{}{evidence}", clip(&c.text, 60)));
        }
    }
    for m in now.missions {
        let changed = seen.missions.iter().find(|(id, ..)| id == &m.id).map(|(_, events, ..)| m.events.len() > *events).unwrap_or(after(&m.updated_at));
        if changed && m.status == crate::daemon::mission::Status::Done {
            met.push(format!("{} · done", clip(m.goal.lines().next().unwrap_or(""), 60)));
        }
    }
    if let Some(first) = met.first() {
        let more = if met.len() > 1 { format!(" · +{} more", met.len() - 1) } else { String::new() };
        rows.push(Row { label: "Met", text: format!("{first}{more}") });
    }
    // Decided without the user.
    let mut decided: Vec<String> = Vec::new();
    let mut decisions_of = |ledger: &Mission, skip: usize| {
        for d in ledger.ext.decisions.iter().skip(skip) {
            let by = if d.method.is_empty() { String::new() } else { format!(" · by {}", d.method) };
            decided.push(format!("{} {} → {}{by}", d.id, clip(&d.question, 40), clip(&d.decision, 30)));
        }
    };
    if let Some(m) = now.mission {
        decisions_of(m, seen.decisions);
    }
    for (id, ledger) in now.ledgers {
        let skip = if seen.missions.iter().any(|(m, ..)| m == id) {
            ledger.ext.decisions.iter().filter(|d| !after(&d.at)).count()
        } else {
            ledger.ext.decisions.len()
        };
        decisions_of(ledger, skip);
    }
    if let Some(first) = decided.first() {
        let more = if decided.len() > 1 { format!(" · +{} more", decided.len() - 1) } else { String::new() };
        rows.push(Row { label: "Decided", text: format!("{first}{more} · /mission decisions") });
    }
    // Changed: git since the HEAD recorded when the user last looked.
    if let (Some(before), Some(head)) = (seen.head.as_deref(), now.head.as_deref()) {
        if before != head {
            if let Some(text) = git_changes(now.cwd, before, head) {
                rows.push(Row { label: "Changed", text });
            }
        }
    }
    // At risk: checks that went from passing to failing; crashes.
    let mut risk: Vec<String> = Vec::new();
    if let Some(m) = now.mission {
        for c in m.measured.checks.iter().filter(|c| !c.passed && c.skipped.is_empty() && seen.passing.contains(&c.label)) {
            risk.push(format!("{} failing since {}", clip(&c.label, 50), crate::mission::clock(&c.at)));
        }
    }
    for m in now.missions {
        let crashes = m.events.iter().filter(|e| e.kind == "crash" && after(&e.at)).count();
        if crashes > 0 {
            risk.push(format!("{} crashed {crashes}×", clip(m.goal.lines().next().unwrap_or(""), 40)));
        }
    }
    if let Some(first) = risk.first() {
        let more = if risk.len() > 1 { format!(" · +{} more", risk.len() - 1) } else { String::new() };
        rows.push(Row { label: "At risk", text: format!("{first}{more}") });
    }
    // Spent (daemon missions, since the snapshot).
    let (mut tokens, mut wall) = (0u64, 0u64);
    for m in now.missions {
        let (t0, w0) = seen.missions.iter().find(|(id, ..)| id == &m.id).map(|(_, _, t, w)| (*t, *w)).unwrap_or((0, 0));
        tokens += m.spend.tokens.saturating_sub(t0);
        wall += m.spend.wall_ms.saturating_sub(w0);
    }
    if tokens > 0 || wall >= 60_000 {
        let hours = wall as f64 / 3_600_000.0;
        let time = if hours >= 1.0 { format!("{hours:.1}h") } else { crate::mission::short_duration((wall / 1000) as i64) };
        let tokens = format!("{} tokens", theme::format_tokens(tokens as usize));
        // Under a minute of work is not worth a number.
        let text = if wall >= 60_000 { format!("{time} · {tokens}") } else { tokens };
        rows.push(Row { label: "Spent", text });
    }
    // Only a timeline is not worth a block.
    if rows.is_empty() {
        return rows;
    }
    let events = timeline(seen, now).len();
    if events > 0 {
        rows.push(Row { label: "", text: format!("… timeline of {events} event{} · /catchup", if events == 1 { "" } else { "s" }) });
    }
    rows.truncate(7);
    rows
}

/// Every event since the snapshot, oldest first: the mission log (agent
/// entries labelled as claims) and daemon mission events.
pub fn timeline(seen: &Seen, now: &Now) -> Vec<String> {
    let since = DateTime::parse_from_rfc3339(&seen.at).map(|t| t.with_timezone(&Utc)).ok();
    let after = |at: &str| match (since, DateTime::parse_from_rfc3339(at)) {
        (Some(since), Ok(t)) => t.with_timezone(&Utc) > since,
        _ => false,
    };
    let mut out: Vec<(String, String)> = Vec::new();
    if let Some(m) = now.mission {
        for entry in m.ext.log.iter().skip(seen.log.saturating_sub(m.ext.log_dropped)) {
            let who = if entry.by == "agent" { " (agent-claimed)" } else { "" };
            out.push((entry.at.clone(), format!("{} {}{who}: {}", crate::mission::clock(&entry.at), entry.kind, clip(&entry.text, 100))));
        }
    }
    for m in now.missions {
        let name = crate::attention::short_goal(&m.goal);
        for e in m.events.iter().filter(|e| after(&e.at) && !yours_or_churn(&e.kind, &e.text)) {
            out.push((e.at.clone(), format!("{} {name} {}: {}", crate::mission::clock(&e.at), e.kind, clip(&e.text, 100))));
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out.into_iter().map(|(_, line)| line).collect()
}

/// What the user did themselves (answered, approved, paused, resumed,
/// steered, opened the review) is not news on coming back, and a status
/// change to running repeats the wake beside it.
fn yours_or_churn(kind: &str, text: &str) -> bool {
    matches!(kind, "answer" | "held" | "reviewed" | "steer")
        || (kind == "status" && (text.starts_with("running") || text.contains("paused by you")))
        || (kind == "wake" && text.starts_with("The human "))
}

/// `7 files · +412 −96 · 3 commits on meccha/perf · /diff mission`.
pub fn git_changes(cwd: &Path, from: &str, to: &str) -> Option<String> {
    let git = |args: &[&str]| -> Option<String> {
        let out = crate::security::gitcfg::command(cwd).args(crate::security::gitcfg::args(args)).stderr(std::process::Stdio::null()).output().ok()?;
        out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
    };
    let range = format!("{from}..{to}");
    let commits: usize = git(&["rev-list", "--count", &range])?.parse().ok()?;
    let stat = git(&["diff", "--shortstat", &range]).unwrap_or_default();
    let branch = git(&["rev-parse", "--abbrev-ref", "HEAD"]).filter(|b| b != "HEAD");
    let mut parts = Vec::new();
    if let Some(short) = shortstat(&stat) {
        parts.push(short);
    }
    if commits > 0 {
        let on = branch.map(|b| format!(" on {b}")).unwrap_or_default();
        parts.push(format!("{commits} commit{}{on}", if commits == 1 { "" } else { "s" }));
    }
    if parts.is_empty() {
        return None;
    }
    parts.push("/diff mission".to_string());
    Some(parts.join(" · "))
}

/// `7 files changed, 412 insertions(+), 96 deletions(-)` → `7 files · +412 −96`.
pub fn shortstat(stat: &str) -> Option<String> {
    let num = |word: &str| -> Option<u64> {
        stat.split(',').find(|part| part.contains(word)).and_then(|part| part.split_whitespace().next()).and_then(|n| n.parse().ok())
    };
    let files = num("file")?;
    let plus = num("insertion").unwrap_or(0);
    let minus = num("deletion").unwrap_or(0);
    Some(format!("{files} file{} · +{plus} −{minus}", if files == 1 { "" } else { "s" }))
}

/// The block: header and `⎿` rows with a label column. Each row is cut to
/// `width`, never wrapped.
pub fn render(rows: &[Row], away: Duration, width: usize, color: bool) -> String {
    render_titled("While you were away", rows, away, width, color)
}

/// [`render`] under another title: `/catchup` is asked for by someone who
/// is here.
pub fn render_titled(title: &str, rows: &[Row], away: Duration, width: usize, color: bool) -> String {
    if rows.is_empty() {
        return String::new();
    }
    let away = crate::mission::short_duration(away.as_secs() as i64);
    let mut out = format!(
        "{} {}\n",
        theme::paint_hex(theme::BRAND, "●", color),
        theme::paint_hex(theme::TEXT, &format!("{title} · {away}"), color)
    );
    let label_w = rows.iter().map(|r| r.label.len()).max().unwrap_or(0);
    for (i, row) in rows.iter().enumerate() {
        let lead = if i == 0 { format!("  {}  ", theme::paint_hex(theme::MUTED, theme::glyph::RESULT, color)) } else { "     ".to_string() };
        let room = width.saturating_sub(5 + label_w + 3).max(10);
        let text = theme::truncate_visible(&row.text, room);
        let (label_hex, text_hex) = match row.label {
            "Needs you" => (theme::LAVENDER, theme::LAVENDER),
            "At risk" => (theme::WARNING, theme::TEXT),
            "" => (theme::MUTED, theme::MUTED),
            _ => (theme::MUTED, theme::TEXT),
        };
        if row.label.is_empty() {
            out.push_str(&format!("{lead}{}\n", theme::paint_hex(text_hex, &text, color)));
        } else {
            let pad = " ".repeat(label_w - row.label.len() + 3);
            out.push_str(&format!("{lead}{}{pad}{}\n", theme::paint_hex(label_hex, row.label, color), theme::paint_hex(text_hex, &text, color)));
        }
    }
    out
}

/// One muted row for a session view the user opens again after it moved
/// on: `· Since you last looked (14m) · 23 tool calls · edited lexer.rs,
/// parser.rs · tests 41→63 passing`. `None` when nothing finished since.
pub fn since_last_looked(record: &crate::tools::SubagentRecord, seen_at: DateTime<Utc>, seen_entries: usize, now: DateTime<Utc>) -> Option<String> {
    let finished: Vec<&crate::tools::SubagentEntry> = record.entries.iter().filter(|e| matches!(e.kind.as_str(), "text" | "tool_result" | "notice")).collect();
    if finished.len() <= seen_entries {
        return None;
    }
    let mut seen_finished = 0usize;
    let mut tools = 0usize;
    let mut edited: Vec<String> = Vec::new();
    for e in &record.entries {
        if matches!(e.kind.as_str(), "text" | "tool_result" | "notice") {
            seen_finished += 1;
        }
        if seen_finished < seen_entries {
            continue;
        }
        if e.kind == "tool" {
            tools += 1;
            if matches!(e.name.as_deref(), Some("Edit" | "Write" | "MultiEdit")) {
                let name = e.text.rsplit('/').next().unwrap_or(&e.text).split_whitespace().next().unwrap_or("").to_string();
                if !name.is_empty() && !edited.contains(&name) {
                    edited.push(name);
                }
            }
        }
    }
    let away = crate::mission::short_duration((now - seen_at).num_seconds().max(0));
    let mut parts = vec![format!("Since you last looked ({away})")];
    if tools > 0 {
        parts.push(format!("{tools} tool call{}", if tools == 1 { "" } else { "s" }));
    }
    if !edited.is_empty() {
        let shown: Vec<&str> = edited.iter().take(3).map(String::as_str).collect();
        let more = if edited.len() > 3 { format!(" +{}", edited.len() - 3) } else { String::new() };
        parts.push(format!("edited {}{more}", shown.join(", ")));
    }
    if tools == 0 && edited.is_empty() {
        parts.push(format!("{} new block{}", finished.len() - seen_entries, if finished.len() - seen_entries == 1 { "" } else { "s" }));
    }
    Some(format!("· {}", parts.join(" · ")))
}

// ── The REPL's catch-up state ───────────────────────────────────────────

struct State {
    seen: Seen,
    cwd: PathBuf,
    /// `presence::returns()` when the last catch-up was offered.
    offered_at_return: u64,
    /// Rows built for the composer to print (see [`due`]).
    ready: Option<(Vec<Row>, Duration)>,
    /// A saved look at the daemon's missions existed at start (a first
    /// open has nothing to compare with).
    baseline: bool,
}

/// What changed since the saved look at the daemon's missions, for the
/// block on open: only with a saved look, and only when something besides
/// what needs you (the footer says that) and the spend changed.
pub fn opening_rows(mission: Option<&Mission>) -> Option<(Vec<Row>, Duration)> {
    let baseline = STATE.lock().unwrap_or_else(|p| p.into_inner()).as_ref().is_some_and(|s| s.baseline);
    if !baseline {
        return None;
    }
    let rows = rows_now(mission)?;
    if !rows.iter().any(|r| !matches!(r.label, "Needs you" | "Spent" | "")) {
        return None;
    }
    Some((rows, seen_age().unwrap_or_default()))
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

/// The HEAD of `cwd`, when it is a git repository.
pub fn head(cwd: &Path) -> Option<String> {
    let out = crate::security::gitcfg::command(cwd).args(["rev-parse", "HEAD"]).stderr(std::process::Stdio::null()).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Daemon missions and their ledgers, read from disk (no socket needed).
pub fn daemon_missions() -> (Vec<MissionRecord>, Vec<(String, Mission)>) {
    let dir = crate::daemon::state_dir();
    if !crate::daemon::mission::missions_dir(&dir).is_dir() {
        return (Vec::new(), Vec::new());
    }
    let recent = |m: &MissionRecord| {
        DateTime::parse_from_rfc3339(&m.updated_at).map(|t| (Utc::now() - t.with_timezone(&Utc)).num_hours() < 72).unwrap_or(false)
    };
    let missions: Vec<MissionRecord> = crate::daemon::mission::load_all(&dir).into_iter().filter(|m| !m.status.is_finished() || recent(m)).collect();
    let ledgers = missions
        .iter()
        .filter_map(|m| m.session_dir.as_deref().and_then(|d| crate::harness::SessionState::load(d).mission).map(|l| (m.id.clone(), l)))
        .collect();
    (missions, ledgers)
}

fn seen_path() -> PathBuf {
    crate::daemon::state_dir().join("seen.json")
}

/// Start tracking for this REPL: the daemon missions as last seen (saved
/// between sessions), this session as of now.
pub fn start(mission: Option<&Mission>, cwd: &Path) {
    let (missions, _) = daemon_missions();
    let mut seen = snapshot(mission, &missions, head(cwd), Utc::now());
    let saved = crate::daemon::read_durable::<Seen>(&seen_path());
    let baseline = saved.is_some();
    if let Some(saved) = saved {
        seen.missions = saved.missions;
        seen.at = saved.at;
    }
    *STATE.lock().unwrap_or_else(|p| p.into_inner()) =
        Some(State { seen, cwd: cwd.to_path_buf(), offered_at_return: crate::presence::returns(), ready: None, baseline });
}

/// The user looked: everything up to now is seen.
pub fn mark_seen(mission: Option<&Mission>) {
    let mut guard = STATE.lock().unwrap_or_else(|p| p.into_inner());
    let Some(state) = guard.as_mut() else { return };
    let (missions, _) = daemon_missions();
    state.seen = snapshot(mission, &missions, head(&state.cwd), Utc::now());
    state.ready = None;
    if !missions.is_empty() {
        if let Ok(bytes) = serde_json::to_vec(&state.seen) {
            state.baseline = crate::daemon::write_durable(&seen_path(), &bytes).is_ok() || state.baseline;
        }
    }
}

/// Long-running work exists: a live local mission, background agents, or
/// daemon missions.
fn long_running(mission: Option<&Mission>, missions: &[MissionRecord]) -> bool {
    mission.is_some_and(Mission::is_live) || crate::panel::running_agents() > 0 || !missions.is_empty()
}

/// Rows to show now, built from the records, if any changed since the
/// user last looked. `mission` is this session's ledger.
pub fn rows_now(mission: Option<&Mission>) -> Option<Vec<Row>> {
    let (seen, cwd) = {
        let guard = STATE.lock().unwrap_or_else(|p| p.into_inner());
        let state = guard.as_ref()?;
        (state.seen.clone(), state.cwd.clone())
    };
    let (missions, ledgers) = daemon_missions();
    if !long_running(mission, &missions) {
        return None;
    }
    let items = crate::attention::items();
    let now = Now { mission, missions: &missions, ledgers: &ledgers, items: &items, cwd: &cwd, head: head(&cwd), at: Utc::now() };
    let rows = build(&seen, &now);
    (!rows.is_empty()).then_some(rows)
}

/// The full timeline since the user last looked (`/catchup`).
pub fn timeline_now(mission: Option<&Mission>) -> Vec<String> {
    let (seen, cwd) = {
        let guard = STATE.lock().unwrap_or_else(|p| p.into_inner());
        let Some(state) = guard.as_ref() else { return Vec::new() };
        (state.seen.clone(), state.cwd.clone())
    };
    let (missions, ledgers) = daemon_missions();
    let items = crate::attention::items();
    let now = Now { mission, missions: &missions, ledgers: &ledgers, items: &items, cwd: &cwd, head: head(&cwd), at: Utc::now() };
    timeline(&seen, &now)
}

/// The user came back after at least `awayAfterSecs` and something
/// changed: build the block once per return and keep it for the composer.
/// Cheap when nothing is long-running.
pub fn due(mission: Option<&Mission>) -> bool {
    let returns = crate::presence::returns();
    let away = crate::presence::last_away();
    {
        let mut guard = STATE.lock().unwrap_or_else(|p| p.into_inner());
        let Some(state) = guard.as_mut() else { return false };
        if state.ready.is_some() {
            return true;
        }
        if returns == state.offered_at_return || away < crate::presence::away_after() {
            return false;
        }
        state.offered_at_return = returns;
    }
    let Some(rows) = rows_now(mission) else { return false };
    if let Some(state) = STATE.lock().unwrap_or_else(|p| p.into_inner()).as_mut() {
        state.ready = Some((rows, away));
    }
    true
}

/// [`due`] for this REPL's own session (the composer's key handler has no
/// agent at hand).
pub fn due_now() -> bool {
    due(crate::attention::session_mission().as_ref())
}

/// How long since the user last looked.
pub fn seen_age() -> Option<Duration> {
    let guard = STATE.lock().unwrap_or_else(|p| p.into_inner());
    let at = DateTime::parse_from_rfc3339(&guard.as_ref()?.seen.at).ok()?.with_timezone(&Utc);
    Some(Duration::from_secs((Utc::now() - at).num_seconds().max(0) as u64))
}

/// `/catchup 2h`: look back `span` instead of to the last look. The state
/// then is rebuilt from timestamps: log entries, decisions and events
/// before it, and the commit HEAD was at.
pub fn rewind(span: Duration) {
    let mut guard = STATE.lock().unwrap_or_else(|p| p.into_inner());
    let Some(state) = guard.as_mut() else { return };
    let at = Utc::now() - chrono::Duration::seconds(span.as_secs() as i64);
    let before = |stamp: &str| DateTime::parse_from_rfc3339(stamp).map(|t| t.with_timezone(&Utc) <= at).unwrap_or(true);
    let mission = crate::attention::session_mission();
    let (missions, _) = daemon_missions();
    state.seen.at = at.to_rfc3339();
    state.seen.log = mission.as_ref().map(|m| m.ext.log_dropped + m.ext.log.iter().filter(|e| before(&e.at)).count()).unwrap_or(0);
    state.seen.decisions = mission.as_ref().map(|m| m.ext.decisions.iter().filter(|d| before(&d.at)).count()).unwrap_or(0);
    state.seen.met.clear();
    state.seen.missions = missions.iter().map(|m| (m.id.clone(), m.events.iter().filter(|e| before(&e.at)).count(), 0, 0)).collect();
    let stamp = at.to_rfc3339();
    state.seen.head = crate::security::gitcfg::command(&state.cwd)
        .args(["rev-list", "-1", &format!("--before={stamp}"), "HEAD"])
        .stderr(std::process::Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|h| !h.is_empty());
}

/// `/catchup 2h`, `/diff since 30m`: a span of `s`, `m`, `h` or `d`.
pub fn parse_span(text: &str) -> Option<Duration> {
    if text.is_empty() {
        return None;
    }
    let (num, unit) = text.split_at(text.find(|c: char| !c.is_ascii_digit())?);
    let n: u64 = num.parse().ok()?;
    let secs = match unit {
        "s" => n,
        "m" => n * 60,
        "h" => n * 3600,
        "d" => n * 86_400,
        _ => return None,
    };
    Some(Duration::from_secs(secs))
}

/// The block [`due`] built, taken once.
/// The block folded to one line, for when the user came back typing (the
/// block would cut into what they type): `● While you were away · 2h ·
/// needs you, met, changed · /catchup`.
pub fn one_line(rows: &[Row], away: Duration) -> String {
    let labels: Vec<String> = rows.iter().filter(|r| !r.label.is_empty() && r.label != "Spent").map(|r| r.label.to_lowercase()).collect();
    let what = if labels.is_empty() { "spend".to_string() } else { labels.join(", ") };
    format!("● While you were away · {} · {what} · /catchup", crate::mission::short_duration(away.as_secs() as i64))
}

pub fn take_ready() -> Option<(Vec<Row>, Duration)> {
    STATE.lock().unwrap_or_else(|p| p.into_inner()).as_mut().and_then(|s| s.ready.take())
}

// ── Digest v2: for you, bottom line first ───────────────────────────────

/// What the digest leads with across missions: one summary line, then what
/// needs the human, what is ready for review, and what is at risk.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ForYou {
    /// `2 need you · 1 ready for review · 3 running · 1 asleep · $4.10 today`.
    pub summary: String,
    /// (glyph, mission name, text) rows per section.
    pub needs: Vec<(String, String, String)>,
    pub review: Vec<(String, String, String)>,
    pub at_risk: Vec<(String, String, String)>,
}

/// Without observed progress for this long, a running mission is at risk.
const STALL_SECS: i64 = 6 * 3600;
/// The "for you" block stays short: people read the first lines.
const FOR_YOU_WORDS: usize = 100;

fn words(text: &str) -> usize {
    text.split_whitespace().count()
}

/// The "for you" block for the daemon's missions (harness facts only).
pub fn for_you(missions: &[MissionRecord], ledgers: &[(String, Mission)], usd_today: f64, now: DateTime<Utc>) -> ForYou {
    use crate::daemon::mission::Status;
    let views: Vec<crate::attention::DaemonMission> = missions
        .iter()
        .map(|r| crate::attention::DaemonMission {
            id: &r.id,
            goal: &r.goal,
            status: match r.status {
                Status::NeedsHuman => "needs you",
                Status::Done => "done",
                Status::Parked => "parked",
                Status::Stopped => "stopped",
                _ => "running",
            },
            attention: r.attention.as_deref(),
            updated_at: &r.updated_at,
            cwd: r.cwd.to_str().unwrap_or(""),
            ledger: ledgers.iter().find(|(id, _)| *id == r.id).map(|(_, l)| l.clone()),
            held: r.session_dir.as_deref().map(crate::daemon::held::pending).unwrap_or_default(),
            reviewed: r.events.iter().any(|e| e.kind == "reviewed"),
        })
        .collect();
    let mut items = crate::attention::daemon_items(&views);
    crate::attention::sort(&mut items);
    let mut out = ForYou::default();
    let mut budget = FOR_YOU_WORDS;
    let mut push = |list: &mut Vec<(String, String, String)>, glyph: &str, name: String, text: String| {
        let cost = words(&name) + words(&text);
        if cost <= budget || list.is_empty() {
            budget = budget.saturating_sub(cost);
            list.push((glyph.to_string(), name, text));
        }
    };
    for item in items.iter().filter(|i| i.needs_you()) {
        let waited = item.since_time().map(|t| (now - t).num_seconds().max(0)).unwrap_or(0);
        let mut text = item.headline(now);
        if waited >= 60 {
            text.push_str(&format!(" · waiting {}", crate::mission::short_duration(waited)));
        }
        if let Some(reply) = item.reply_command() {
            text.push_str(&format!(" · ctrl+g or {reply}"));
        }
        push(&mut out.needs, "?", item.agent.clone(), text);
    }
    for item in items.iter().filter(|i| i.kind == crate::attention::Kind::Review) {
        let ledger = ledgers.iter().find(|(id, _)| *id == item.mission).map(|(_, l)| l);
        let mut text = item.title.clone();
        if let Some(l) = ledger.filter(|l| !l.criteria.is_empty()) {
            text.push_str(&format!(" · {} of {} met", l.criteria.iter().filter(|c| c.is_met()).count(), l.criteria.len()));
        }
        text.push_str(" · /diff mission");
        push(&mut out.review, crate::theme::glyph::CHECK, item.agent.clone(), text);
    }
    for record in missions.iter().filter(|m| matches!(m.status, Status::Running | Status::Parked | Status::Queued)) {
        let ledger = ledgers.iter().find(|(id, _)| *id == record.id).map(|(_, l)| l);
        let started = DateTime::parse_from_rfc3339(&record.created_at).map(|t| t.with_timezone(&Utc)).unwrap_or(now);
        let last = ledger
            .and_then(|l| l.measured.last_progress.as_ref())
            .and_then(|p| DateTime::parse_from_rfc3339(&p.at).ok())
            .map(|t| t.with_timezone(&Utc))
            .unwrap_or(started);
        let quiet = (now - last).num_seconds();
        let crashes = record.events.iter().filter(|e| e.kind == "crash").count();
        let mut parts = Vec::new();
        if record.status == Status::Running && quiet >= STALL_SECS {
            parts.push(format!("no observed progress for {}", crate::mission::short_duration(quiet)));
        }
        if crashes > 0 {
            parts.push(format!("{crashes} crash{}", if crashes == 1 { "" } else { "es" }));
        }
        if !parts.is_empty() {
            parts.push("/mission".into());
            push(&mut out.at_risk, "⚠", crate::attention::short_goal(&record.goal), parts.join(" · "));
        }
    }
    let count = |s: Status| missions.iter().filter(|m| m.status == s).count();
    let needs = items.iter().filter(|i| i.needs_you()).count();
    let mut summary = Vec::new();
    if needs > 0 {
        summary.push(format!("{needs} need{} you", if needs == 1 { "s" } else { "" }));
    }
    if !out.review.is_empty() {
        summary.push(format!("{} ready for review", items.iter().filter(|i| i.kind == crate::attention::Kind::Review).count()));
    }
    for (n, word) in [(count(Status::Running), "running"), (count(Status::Parked), "asleep"), (count(Status::Done), "done")] {
        if n > 0 {
            summary.push(format!("{n} {word}"));
        }
    }
    if usd_today > 0.0 {
        summary.push(format!("${usd_today:.2} today"));
    }
    out.summary = if summary.is_empty() { "Nothing running".to_string() } else { summary.join(" · ") };
    out
}

impl ForYou {
    /// As markdown, for the digest file.
    pub fn markdown(&self) -> String {
        let mut out = format!("{}\n", self.summary);
        for (title, rows) in [("Needs you", &self.needs), ("Ready for review", &self.review), ("At risk", &self.at_risk)] {
            if rows.is_empty() {
                continue;
            }
            out.push_str(&format!("\n## {title}\n"));
            for (glyph, name, text) in rows {
                out.push_str(&format!("- {glyph} {name} · {text}\n"));
            }
        }
        out
    }

    /// Rendered rows (command output grammar), each cut to `width`.
    pub fn render(&self, width: usize, color: bool) -> Vec<String> {
        let mut out = vec![format!("  {}", theme::paint_hex(theme::TEXT, &theme::truncate_visible(&self.summary, width.saturating_sub(2)), color))];
        let name_w = [&self.needs, &self.review, &self.at_risk].iter().flat_map(|l| l.iter()).map(|(_, n, _)| theme::str_width(n)).max().unwrap_or(0).min(16);
        for (title, rows, hex) in [("Needs you", &self.needs, theme::LAVENDER), ("Ready for review", &self.review, theme::SUCCESS), ("At risk", &self.at_risk, theme::WARNING)] {
            if rows.is_empty() {
                continue;
            }
            out.push(String::new());
            out.push(format!("  {}", theme::paint_bold(theme::TEXT, title, color)));
            for (glyph, name, text) in rows {
                let name = theme::pad_visible(&theme::paint_hex(theme::TEXT, &theme::truncate_visible(name, name_w), color), name_w);
                let room = width.saturating_sub(4 + 2 + name_w + 2);
                out.push(format!("    {} {name}  {}", theme::paint_hex(hex, glyph, color), theme::paint_hex(theme::MUTED, &theme::truncate_visible(text, room), color)));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::{Criterion, Mission};

    fn now<'a>(mission: Option<&'a Mission>, items: &'a [crate::attention::Item], cwd: &'a Path) -> Now<'a> {
        Now { mission, missions: &[], ledgers: &[], items, cwd, head: None, at: Utc::now() }
    }

    #[test]
    fn coming_back_typing_gets_one_line_that_names_what_changed() {
        let rows = vec![
            Row { label: "Needs you", text: "Q3 Store · ctrl+g".into() },
            Row { label: "Changed", text: "4 files · +120 −8".into() },
            Row { label: "Spent", text: "12k tokens".into() },
            Row { label: "", text: "… timeline of 3 events · /catchup".into() },
        ];
        let line = one_line(&rows, Duration::from_secs(7500));
        assert_eq!(line, "● While you were away · 2h 5m · needs you, changed · /catchup");
    }

    #[test]
    fn nothing_changed_means_no_block() {
        let mission = Mission::new("Speed up the parser");
        let seen = snapshot(Some(&mission), &[], None, Utc::now());
        let cwd = PathBuf::from("/nonexistent");
        assert!(build(&seen, &now(Some(&mission), &[], &cwd)).is_empty());
        assert_eq!(render(&[], Duration::from_secs(900), 80, false), "");
    }

    #[test]
    fn rows_come_bottom_line_first_and_never_wrap() {
        let mut mission = Mission::new("Speed up the parser");
        mission.criteria.push(Criterion { id: "C2".into(), ..Criterion::new("Parser 2x faster") });
        let seen = snapshot(Some(&mission), &[], None, Utc::now() - chrono::Duration::hours(2));
        // Met since: the criterion gains observed evidence.
        mission.criteria[0].status = "done".into();
        let evidence = crate::evidence::Evidence::Command {
            command: "cargo bench --bench parse".into(),
            exit_code: Some(0),
            excerpt: String::new(),
            call_id: String::new(),
            by_harness: true,
        };
        mission.criteria[0].belief = crate::evidence::Belief::with_evidence("b1", "Parser 2x faster", vec![evidence], false);
        mission.ext.decisions.push(crate::mission::DecisionRecord {
            id: "D2".into(),
            question: "Cache layout".into(),
            decision: "per file".into(),
            method: "3 advisers".into(),
            at: crate::daemon::now_iso(),
            ..Default::default()
        });
        let items = vec![crate::attention::tests::question("Q3", "2026-12-23T09:00:00Z")];
        let cwd = PathBuf::from("/nonexistent");
        let rows = build(&seen, &now(Some(&mission), &items, &cwd));
        let labels: Vec<&str> = rows.iter().map(|r| r.label).collect();
        assert_eq!(labels, ["Needs you", "Met", "Decided"]);
        assert!(rows[1].text.starts_with("C2 Parser 2x faster · observed:"), "{:?}", rows[1]);
        assert_eq!(rows[2].text, "D2 Cache layout → per file · by 3 advisers · /mission decisions");
        let block = render(&rows, Duration::from_secs(2 * 3600 + 14 * 60), 60, false);
        assert!(block.starts_with("● While you were away · 2h 14m\n"), "{block}");
        assert!(block.contains("  ⎿  Needs you   Q3 Store"), "{block}");
        for line in block.lines() {
            assert!(theme::visible_width(line) <= 60, "{line:?}");
        }
    }

    #[test]
    fn a_check_that_starts_failing_is_at_risk_and_git_stats_read_short() {
        let mut mission = Mission::new("x");
        let run = |passed: bool| crate::harness::CheckRun { label: "C1 cargo test -p lexer".into(), passed, at: "2026-12-23T13:40:00Z".into(), ..Default::default() };
        mission.measured.record_check(run(true));
        let seen = snapshot(Some(&mission), &[], None, Utc::now());
        mission.measured.record_check(run(false));
        let cwd = PathBuf::from("/nonexistent");
        let rows = build(&seen, &now(Some(&mission), &[], &cwd));
        assert_eq!(rows[0].label, "At risk");
        assert!(rows[0].text.starts_with("C1 cargo test -p lexer failing since"), "{rows:?}");
        assert_eq!(shortstat(" 7 files changed, 412 insertions(+), 96 deletions(-)").unwrap(), "7 files · +412 −96");
        assert_eq!(shortstat(" 1 file changed, 3 insertions(+)").unwrap(), "1 file · +3 −0");
    }

    #[test]
    fn the_timeline_leaves_out_what_you_did_yourself() {
        use crate::daemon::mission::{Event, MissionSpec};
        let mut record = MissionRecord::new(&MissionSpec { goal: "Speed up the parser".into(), cwd: "/tmp".into(), ..Default::default() });
        let seen = snapshot(None, &[], None, Utc::now() - chrono::Duration::minutes(30));
        let at = (Utc::now() - chrono::Duration::minutes(5)).to_rfc3339();
        let event = |kind: &str, text: &str| Event { at: at.clone(), kind: kind.into(), text: text.into() };
        record.events = vec![
            event("status", "stopped: paused by you"),
            event("wake", "The human resumed the mission"),
            event("status", "running: woken"),
            event("answer", "Q1 answered by the human: SQLite"),
            event("wake", "timer fired"),
            event("status", "needs you: its turn ended with the goal still open"),
        ];
        let records = [record];
        let cwd = PathBuf::from("/nonexistent");
        let mut now = now(None, &[], &cwd);
        now.missions = &records;
        let lines = timeline(&seen, &now);
        assert_eq!(lines.len(), 2, "{lines:#?}");
        assert!(lines[0].ends_with("wake: timer fired") && lines[1].contains("status: needs you"), "{lines:#?}");
    }

    #[test]
    fn since_you_last_looked_counts_what_happened() {
        use crate::tools::SubagentEntry;
        let mut record = crate::tools::SubagentRecord {
            id: "a1".into(),
            agent_type: "general".into(),
            description: "lexer".into(),
            model: String::new(),
            parent_id: String::new(),
            status: "running".into(),
            started_at: String::new(),
            duration_ms: 0,
            turns: 0,
            tool_calls: 0,
            thinking: String::new(),
            report: String::new(),
            entries: Vec::new(),
            prompt: String::new(),
            session_dir: String::new(),
            called: String::new(),
        };
        record.entries.push(SubagentEntry::new("text", None, "start".into(), false));
        let seen = 1;
        record.entries.push(SubagentEntry::new("tool", Some("Edit".into()), "src/lexer.rs".into(), false));
        record.entries.push(SubagentEntry::new("tool_result", None, "ok".into(), false));
        record.entries.push(SubagentEntry::new("tool", Some("Write".into()), "src/parser.rs".into(), false));
        record.entries.push(SubagentEntry::new("tool_result", None, "ok".into(), false));
        let at = Utc::now() - chrono::Duration::minutes(14);
        let row = since_last_looked(&record, at, seen, Utc::now()).unwrap();
        assert_eq!(row, "· Since you last looked (14m) · 2 tool calls · edited lexer.rs, parser.rs");
        assert!(since_last_looked(&record, at, 5, Utc::now()).is_none());
    }

    #[test]
    fn the_digest_leads_with_what_needs_you_and_stays_short() {
        use crate::daemon::mission::{MissionSpec, Status};
        let dir = tempfile::tempdir().unwrap();
        let spec = |goal: &str| MissionSpec { goal: goal.into(), cwd: dir.path().into(), ledger: false, ..Default::default() };
        let mut stuck = MissionRecord::new(&spec("Port the renderer"));
        stuck.set_status(Status::NeedsHuman, "crashed three times");
        stuck.attention = Some("crashed three times".into());
        let mut slow = MissionRecord::new(&spec("Speed up the parser"));
        slow.created_at = (Utc::now() - chrono::Duration::hours(9)).to_rfc3339();
        slow.set_status(Status::Running, "");
        slow.event("crash", "panicked");
        let now = Utc::now();
        let view = for_you(&[stuck, slow], &[], 4.1, now);
        assert_eq!(view.summary, "1 needs you · 1 running · $4.10 today");
        assert_eq!(view.needs.len(), 1);
        assert!(view.needs[0].2.starts_with("crashed three times"), "the section says it needs you: {:?}", view.needs);
        assert!(view.at_risk[0].2.starts_with("no observed progress for 9h · 1 crash"), "{:?}", view.at_risk);
        let text = view.markdown();
        let order: Vec<usize> = ["Needs you", "At risk"].iter().map(|h| text.find(&format!("## {h}")).unwrap()).collect();
        assert!(order[0] < order[1], "{text}");
        assert!(words(&text) <= FOR_YOU_WORDS + 20, "{text}");
        // Rendered rows never wrap.
        for row in view.render(40, false) {
            assert!(crate::theme::str_width(&row) <= 40, "{row}");
        }
    }
}
