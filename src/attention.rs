//! One attention model: who must act. Every supervision surface reads this
//! list — the agent panel, the idle footer, the strip above the composer,
//! `ctrl+g`, peeks, notifications, the window title, the catch-up, the
//! digest, `meccha inbox` — so they always agree.
//!
//! An [`Item`] is one thing waiting on the human: a mission question, an
//! action held for them, a permission dialog nobody answered, an
//! escalation, an exhausted budget, or (FYI) a finished mission ready for
//! review. Items come from:
//!
//! - this session's mission ledger ([`set_session`]): pending questions
//!   and held actions, read live from `AppState`;
//! - a permission dialog that is open now ([`permission_waiting`]);
//! - the daemon, for attached sessions ([`set_remote`]; the daemon builds
//!   them with [`from_ledger`] and [`daemon_items`]);
//! - any other [`Feed`] registered with [`register_feed`] (the talk
//!   store's threads waiting on the user, once `/inbox` lands).
//!
//! Nothing here runs or prints when there is no long-running work: no
//! mission, no daemon and no open dialog means [`items`] is empty and every
//! surface stays exactly as it was.
//!
//! For `/inbox`: [`AttentionSource`] is the query behind its "For you" tab
//! ([`Model`] implements it), [`InboxEntry`] is a neutral row shape, and
//! [`resolve`] acts on an item from any surface.

use crate::harness::Mission;
use crate::tools::{AppState, SubagentRecord};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, Weak};

// ── Model ───────────────────────────────────────────────────────────────

/// Where an agent stands, from the human's side: sorted by who must act.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    NeedsYou,
    ReadyForReview,
    Working,
    Paused,
    Asleep,
    Done,
}

impl State {
    /// Sort order: needs you, ready for review, working, paused, asleep, done.
    pub fn rank(self) -> u8 {
        match self {
            State::NeedsYou => 0,
            State::ReadyForReview => 1,
            State::Working => 2,
            State::Paused => 3,
            State::Asleep => 4,
            State::Done => 5,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    #[default]
    Question,
    Held,
    Permission,
    Escalation,
    Budget,
    Review,
    /// A Talk thread waiting on you that is not a mission question or held
    /// action already listed (an agent's ask, a proposal): `/inbox t7`.
    Talk,
}

impl Kind {
    /// The `notification_type` hooks see (Claude Code's names where they
    /// exist, so hook scripts written for it work unchanged).
    pub fn notification_type(self) -> &'static str {
        match self {
            Kind::Question => "question",
            Kind::Held => "held_action",
            Kind::Permission => "permission_prompt",
            Kind::Escalation => "escalation",
            Kind::Budget => "escalation",
            Kind::Review => "mission_done",
            Kind::Talk => "message",
        }
    }
}

/// Only *needs you* may interrupt; FYI goes to the catch-up and digest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    NeedsYou,
    Fyi,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Opt {
    pub label: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
}

/// One thing waiting on the human.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Item {
    /// Stable across refreshes: `q:<mission>:Q3`, `h:<mission>:h1a2`,
    /// `perm:<n>`, `esc:<mission>`, `review:<mission>`.
    pub id: String,
    pub kind: Kind,
    /// The daemon mission id, or "" for this session's own work.
    #[serde(default)]
    pub mission: String,
    /// The agent row it belongs to ([`MAIN`] for this session's agent).
    #[serde(default)]
    pub agent_id: String,
    /// Short display name of that agent (`perf`, `main`).
    #[serde(default)]
    pub agent: String,
    /// One line: `Q3 Store: SQLite or Postgres`, `git push origin x`.
    pub title: String,
    /// The full question or command.
    #[serde(default)]
    pub detail: String,
    /// Why: the held action's classification, the escalation's cause.
    #[serde(default)]
    pub reason: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<Opt>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub default: String,
    /// Question/held ids inside the mission (`Q3`, `h1a2b3c4`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub local_id: String,
    /// RFC 3339.
    pub since: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deadline: Option<String>,
    /// Waits for the human with no deadline (critical, irreversible).
    #[serde(default)]
    pub critical: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cwd: String,
    /// A Talk item that mirrors a ledger question or held action: its kind
    /// and id there, so it is listed once ([`not_listed`]).
    #[serde(skip)]
    pub mirrors: Option<(Kind, String)>,
}

/// The agent row for this session's own agent.
pub const MAIN: &str = "main";

fn parse_time(text: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(text).ok().map(|t| t.with_timezone(&Utc))
}

fn clip(text: &str, max: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max {
        return flat;
    }
    let cut: String = flat.chars().take(max.saturating_sub(1)).collect();
    format!("{}…", cut.trim_end())
}

impl Item {
    pub fn class(&self) -> Class {
        match self.kind {
            Kind::Review => Class::Fyi,
            _ => Class::NeedsYou,
        }
    }

    pub fn needs_you(&self) -> bool {
        self.class() == Class::NeedsYou
    }

    pub fn since_time(&self) -> Option<DateTime<Utc>> {
        parse_time(&self.since)
    }

    /// Seconds until the deadline (negative when passed).
    pub fn remaining_secs(&self, now: DateTime<Utc>) -> Option<i64> {
        self.deadline.as_deref().and_then(parse_time).map(|d| (d - now).num_seconds())
    }

    /// What it is, in one line: `Q3 Store: SQLite or Postgres · default
    /// SQLite in 3m`, `Held: git push origin meccha/perf`.
    pub fn headline(&self, now: DateTime<Utc>) -> String {
        match self.kind {
            Kind::Question => {
                let when = if self.critical {
                    "waits for you".to_string()
                } else {
                    match self.remaining_secs(now) {
                        Some(left) if left > 0 && !self.default.is_empty() => {
                            format!("default {} in {}", self.default, crate::mission::short_duration(left))
                        }
                        _ if !self.default.is_empty() => format!("deciding · default {}", self.default),
                        _ => String::new(),
                    }
                };
                if when.is_empty() {
                    self.title.clone()
                } else {
                    format!("{} · {when}", self.title)
                }
            }
            Kind::Held => format!("Held: {}", self.title),
            Kind::Talk => format!("{} · {}", self.agent, self.title),
            Kind::Permission => format!("Permission: {}", self.title),
            Kind::Escalation => format!("Needs you: {}", self.title),
            Kind::Budget => format!("Budget: {}", self.title),
            Kind::Review => format!("Ready for review · {}", self.title),
        }
    }

    /// The verb `ctrl+g` performs on it.
    pub fn verb(&self) -> &'static str {
        match self.kind {
            Kind::Question => "answer",
            Kind::Held | Kind::Permission => "decide",
            Kind::Escalation | Kind::Budget | Kind::Talk => "open",
            Kind::Review => "review",
        }
    }

    /// Glyph for a list row.
    pub fn glyph(&self) -> &'static str {
        match self.kind {
            Kind::Review => crate::theme::glyph::CHECK,
            _ => "?",
        }
    }

    /// The exact shell command that resolves it from another terminal or a
    /// phone (`meccha answer 3f2a Q3`), for daemon items.
    pub fn reply_command(&self) -> Option<String> {
        if self.mission.is_empty() {
            return None;
        }
        let short: String = self.mission.chars().take(8).collect();
        match self.kind {
            Kind::Question => Some(format!("meccha answer {short} {}", self.local_id)),
            Kind::Held => Some(format!("meccha approve {short} {}", self.local_id)),
            Kind::Escalation | Kind::Budget => Some(format!("meccha daemon resume {short}")),
            Kind::Talk => Some(format!("meccha talk inbox · {}", self.local_id)),
            Kind::Review | Kind::Permission => None,
        }
    }

    /// The slash command that resolves it in the REPL.
    pub fn slash_command(&self) -> String {
        match self.kind {
            Kind::Talk => format!("/inbox {}", self.local_id),
            Kind::Question if self.mission.is_empty() => format!("/answer {}", self.local_id),
            Kind::Held if self.mission.is_empty() => "/mission held".to_string(),
            Kind::Review if self.mission.is_empty() => "/diff mission".to_string(),
            _ => "/subagents".to_string(),
        }
    }
}

// ── Building items from records ─────────────────────────────────────────

/// Items for one mission ledger: pending questions and pending held
/// actions. `mission` is the daemon mission id ("" for this session),
/// `agent_id`/`agent` the row they belong to.
pub fn from_ledger(ledger: &Mission, mission: &str, agent_id: &str, agent: &str, cwd: &str) -> Vec<Item> {
    let mut out = Vec::new();
    let key = if mission.is_empty() { "local" } else { mission };
    for q in ledger.ext.pending_questions() {
        let header = if q.header.trim().is_empty() { String::new() } else { format!("{}: ", q.header.trim()) };
        out.push(Item {
            id: format!("q:{key}:{}:{}", q.id, q.asked_at),
            kind: Kind::Question,
            mission: mission.to_string(),
            agent_id: agent_id.to_string(),
            agent: agent.to_string(),
            title: clip(&format!("{} {header}{}", q.id, q.question.trim()), 200),
            detail: q.question.trim().to_string(),
            reason: if q.blocks.is_empty() { String::new() } else { format!("Blocks {}", q.blocks.join(", ")) },
            options: q.options.iter().map(|o| Opt { label: o.label.clone(), description: o.description.clone() }).collect(),
            default: q.default.clone(),
            local_id: q.id.clone(),
            since: q.asked_at.clone(),
            deadline: (q.status == "pending").then(|| q.deadline_at.clone()),
            critical: q.status == "awaiting_human",
            cwd: cwd.to_string(),
            mirrors: None,
        });
    }
    for h in ledger.ext.pending_held() {
        let command = h.input.get("command").and_then(|v| v.as_str()).map(str::to_string);
        let title = command.clone().unwrap_or_else(|| h.summary.trim_matches('`').to_string());
        out.push(Item {
            id: format!("h:{key}:{}", h.id),
            kind: Kind::Held,
            mission: mission.to_string(),
            agent_id: agent_id.to_string(),
            agent: agent.to_string(),
            title: clip(&title, 200),
            detail: command.unwrap_or_else(|| format!("{} {}", h.tool, h.input)),
            reason: h.reason.clone(),
            options: Vec::new(),
            default: String::new(),
            local_id: h.id.clone(),
            since: h.at.clone(),
            deadline: None,
            critical: true,
            cwd: cwd.to_string(),
            mirrors: None,
        });
    }
    out
}

/// Held actions queued in a session's `held.jsonl` that the ledger does not
/// mirror (daemon permission holds).
pub fn from_held_file(actions: &[crate::daemon::held::HeldAction], known: &[Item], mission: &str, agent_id: &str, agent: &str, cwd: &str) -> Vec<Item> {
    let key = if mission.is_empty() { "local" } else { mission };
    actions
        .iter()
        .filter(|a| !known.iter().any(|k| k.kind == Kind::Held && k.local_id == a.id))
        .map(|a| {
            let command = a.input.get("command").and_then(|v| v.as_str()).map(str::to_string);
            let title = command.clone().unwrap_or_else(|| if a.target.is_empty() { a.tool.clone() } else { format!("{}({})", a.tool, a.target) });
            Item {
                id: format!("h:{key}:{}", a.id),
                kind: Kind::Held,
                mission: mission.to_string(),
                agent_id: agent_id.to_string(),
                agent: agent.to_string(),
                title: clip(&title, 200),
                detail: command.unwrap_or_else(|| format!("{} {}", a.tool, a.input)),
                reason: a.reason.clone(),
                options: Vec::new(),
                default: String::new(),
                local_id: a.id.clone(),
                since: a.at.clone(),
                deadline: None,
                critical: true,
                cwd: cwd.to_string(),
                mirrors: None,
            }
        })
        .collect()
}

/// What the daemon knows about one of its missions, for [`daemon_items`].
pub struct DaemonMission<'a> {
    pub id: &'a str,
    pub goal: &'a str,
    pub status: &'a str,
    pub attention: Option<&'a str>,
    pub updated_at: &'a str,
    pub cwd: &'a str,
    pub ledger: Option<Mission>,
    pub held: Vec<crate::daemon::held::HeldAction>,
    /// The human opened its diff since it finished.
    pub reviewed: bool,
}

/// Items for the daemon's missions: their ledgers' questions and held
/// actions, escalations and budget stops, and finished missions with
/// changes ready for review.
pub fn daemon_items(missions: &[DaemonMission]) -> Vec<Item> {
    let mut out = Vec::new();
    for m in missions {
        let name = short_goal(m.goal);
        let cwd = m.cwd;
        let mut items = m.ledger.as_ref().map(|l| from_ledger(l, m.id, m.id, &name, cwd)).unwrap_or_default();
        let extra = from_held_file(&m.held, &items, m.id, m.id, &name, cwd);
        items.extend(extra);
        if m.status == "needs you" {
            let why = m.attention.unwrap_or("it stopped and waits for you");
            let budget = why.contains("budget");
            items.push(Item {
                id: format!("esc:{}:{}", m.id, m.updated_at),
                kind: if budget { Kind::Budget } else { Kind::Escalation },
                mission: m.id.to_string(),
                agent_id: m.id.to_string(),
                agent: name.clone(),
                title: clip(why, 200),
                detail: why.to_string(),
                reason: String::new(),
                options: Vec::new(),
                default: String::new(),
                local_id: String::new(),
                since: m.updated_at.to_string(),
                deadline: None,
                critical: true,
                cwd: cwd.to_string(),
                mirrors: None,
            });
        }
        if m.status == "done" && !m.reviewed {
            items.push(Item {
                id: format!("review:{}", m.id),
                kind: Kind::Review,
                mission: m.id.to_string(),
                agent_id: m.id.to_string(),
                agent: name.clone(),
                title: clip(m.goal.lines().next().unwrap_or(""), 120),
                detail: m.goal.to_string(),
                reason: String::new(),
                options: Vec::new(),
                default: String::new(),
                local_id: String::new(),
                since: m.updated_at.to_string(),
                deadline: None,
                critical: false,
                cwd: cwd.to_string(),
                mirrors: None,
            });
        }
        out.extend(items);
    }
    out
}

/// A mission's display name: the panel's short name for its goal.
pub fn short_goal(goal: &str) -> String {
    crate::panel::short_names(&[("mission", goal.lines().next().unwrap_or(""))]).pop().unwrap_or_else(|| "mission".into())
}

// ── Sources ─────────────────────────────────────────────────────────────

/// Anything that can add items (the talk store's threads waiting on the
/// user, a test).
pub trait Feed: Send + Sync {
    fn items(&self) -> Vec<Item>;
}

struct Session {
    state: Weak<AppState>,
    cwd: String,
}

static SESSION: Mutex<Option<Session>> = Mutex::new(None);
static REMOTE: Mutex<Vec<Item>> = Mutex::new(Vec::new());
static PERMISSIONS: Mutex<Vec<Item>> = Mutex::new(Vec::new());
static FEEDS: Mutex<Vec<Box<dyn Feed>>> = Mutex::new(Vec::new());
static PERMISSION_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
/// Items the human resolved here whose source has not caught up yet (an
/// answer queued for the running turn, a reply on its way to the daemon).
static RESOLVED: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// This REPL's session: its mission ledger is the local source.
pub fn set_session(state: &Arc<AppState>, cwd: &std::path::Path) {
    *SESSION.lock().unwrap_or_else(|p| p.into_inner()) = Some(Session { state: Arc::downgrade(state), cwd: cwd.display().to_string() });
}

/// The daemon's items, as an attached session last received them.
pub fn set_remote(items: Vec<Item>) {
    *REMOTE.lock().unwrap_or_else(|p| p.into_inner()) = items;
}

pub fn register_feed(feed: Box<dyn Feed>) {
    FEEDS.lock().unwrap_or_else(|p| p.into_inner()).push(feed);
}

/// A permission dialog is open: it is an item until the guard drops.
pub struct PermissionWait {
    id: String,
}

impl Drop for PermissionWait {
    fn drop(&mut self) {
        PERMISSIONS.lock().unwrap_or_else(|p| p.into_inner()).retain(|i| i.id != self.id);
    }
}

/// Register the open permission dialog for `target` (`Bash(cargo bench)`)
/// asked by `agent` ("" for the main agent).
pub fn permission_waiting(target: &str, agent: &str) -> PermissionWait {
    let id = format!("perm:{}", PERMISSION_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
    let item = Item {
        id: id.clone(),
        kind: Kind::Permission,
        mission: String::new(),
        agent_id: if agent.is_empty() { MAIN.to_string() } else { agent.to_string() },
        agent: if agent.is_empty() { MAIN.to_string() } else { agent.to_string() },
        title: clip(target, 200),
        detail: target.to_string(),
        reason: String::new(),
        options: Vec::new(),
        default: String::new(),
        local_id: String::new(),
        since: crate::daemon::now_iso(),
        deadline: None,
        critical: true,
        cwd: String::new(),
        mirrors: None,
    };
    PERMISSIONS.lock().unwrap_or_else(|p| p.into_inner()).push(item);
    PermissionWait { id }
}

/// This REPL's mission ledger (a copy), when it has one.
pub fn session_mission() -> Option<Mission> {
    let state = SESSION.lock().unwrap_or_else(|p| p.into_inner()).as_ref().and_then(|s| s.state.upgrade())?;
    let guard = state.mission.lock().unwrap_or_else(|p| p.into_inner());
    guard.clone()
}

fn local_items() -> Vec<Item> {
    let (state, cwd) = {
        let guard = SESSION.lock().unwrap_or_else(|p| p.into_inner());
        match guard.as_ref() {
            Some(s) => (s.state.upgrade(), s.cwd.clone()),
            None => (None, String::new()),
        }
    };
    let Some(state) = state else { return Vec::new() };
    let guard = state.mission.lock().unwrap_or_else(|p| p.into_inner());
    let Some(mission) = guard.as_ref() else { return Vec::new() };
    let mut items = from_ledger(mission, "", MAIN, MAIN, &cwd);
    if let Some(review) = local_review(mission, &cwd) {
        items.push(review);
    }
    items
}

/// A finished local mission whose changes the user has not opened yet.
fn local_review(mission: &Mission, cwd: &str) -> Option<Item> {
    if mission.status != "done" || mission.base_commit.is_empty() {
        return None;
    }
    let id = format!("review:local:{}", mission.created_at);
    if viewed(&id) {
        return None;
    }
    Some(Item {
        id,
        kind: Kind::Review,
        mission: String::new(),
        agent_id: MAIN.to_string(),
        agent: MAIN.to_string(),
        title: clip(mission.goal.lines().next().unwrap_or(""), 100),
        detail: mission.goal.clone(),
        reason: String::new(),
        options: Vec::new(),
        default: String::new(),
        local_id: String::new(),
        since: mission.updated_at.clone(),
        deadline: None,
        critical: false,
        cwd: cwd.to_string(),
        mirrors: None,
    })
}

/// Every item, needs-you first (oldest first: it has waited longest), then
/// FYI (newest first).
pub fn items() -> Vec<Item> {
    let mut all = local_items();
    all.extend(PERMISSIONS.lock().unwrap_or_else(|p| p.into_inner()).iter().cloned());
    all.extend(REMOTE.lock().unwrap_or_else(|p| p.into_inner()).iter().cloned());
    for feed in FEEDS.lock().unwrap_or_else(|p| p.into_inner()).iter() {
        all.extend(feed.items());
    }
    let cwd = SESSION.lock().unwrap_or_else(|p| p.into_inner()).as_ref().map(|s| s.cwd.clone());
    if let Some(cwd) = cwd {
        let talk = talk_items(&crate::talk::store_for(std::path::Path::new(&cwd)), &cwd);
        all.extend(not_listed(talk, &all));
    }
    {
        let mut resolved = RESOLVED.lock().unwrap_or_else(|p| p.into_inner());
        // Forget resolutions once their item is gone from every source.
        resolved.retain(|id| all.iter().any(|i| &i.id == id));
        all.retain(|i| !resolved.contains(&i.id));
    }
    sort(&mut all);
    all.dedup_by(|a, b| a.id == b.id);
    all
}

// ── Talk ────────────────────────────────────────────────────────────────

/// Open Talk threads waiting on you (`/inbox`'s "For you" that wait for a
/// reply). A mission question or held action keeps the id it has in the
/// ledger (`local_id` Q3 / h1a2), so [`not_listed`] drops the copy Talk
/// mirrors; the rest are [`Kind::Talk`] items that open the thread. Text is
/// shown with secret stand-ins, as `/inbox` shows it. Nothing when the
/// project has no store.
pub fn talk_items(store: &crate::talk::Store, cwd: &str) -> Vec<Item> {
    use crate::talk::Data;
    if !store.exists() {
        return Vec::new();
    }
    let shown = |t: &str| crate::security::secrets::redact(t).into_owned();
    store.read(|f| {
        f.threads
            .values()
            .filter(|t| t.is_open() && t.waiting_on.as_ref().is_some_and(|(who, _)| who == crate::talk::YOU))
            .map(|t| {
                let top = f.messages.get(&t.id);
                let what = t.waiting_on.as_ref().map(|(_, what)| what.clone()).unwrap_or_default();
                let title = t.title.clone().or_else(|| top.map(|m| m.text.clone())).unwrap_or_default();
                let mirrors = match top.and_then(|m| m.data.as_ref()) {
                    Some(Data::Ask { question }) => Some((Kind::Question, question.id.clone())),
                    Some(Data::Held { action }) => Some((Kind::Held, action.id.clone())),
                    _ => None,
                };
                Item {
                    id: format!("talk:{}", t.id),
                    kind: Kind::Talk,
                    agent: top.map(|m| format!("@{}", m.author)).unwrap_or_default(),
                    title: clip(&shown(&title), 100),
                    detail: shown(if what.is_empty() { &title } else { &what }),
                    local_id: format!("t{}", t.id),
                    since: t.last_activity.clone(),
                    cwd: cwd.to_string(),
                    mirrors,
                    ..Default::default()
                }
            })
            .collect()
    })
}

/// Talk items not already listed by another source: a question or held
/// action Talk mirrors from a mission ledger or the daemon shows once.
pub fn not_listed(talk: Vec<Item>, listed: &[Item]) -> Vec<Item> {
    talk.into_iter()
        .filter(|t| !t.mirrors.as_ref().is_some_and(|(kind, id)| listed.iter().any(|i| i.kind == *kind && &i.local_id == id)))
        .collect()
}

/// The human acted on `id`: hide it until its source drops it.
pub fn mark_resolved(id: &str) {
    let mut resolved = RESOLVED.lock().unwrap_or_else(|p| p.into_inner());
    if !resolved.iter().any(|r| r == id) {
        resolved.push(id.to_string());
    }
}

/// Needs-you first, oldest first; FYI after, newest first.
pub fn sort(items: &mut [Item]) {
    items.sort_by(|a, b| {
        let class = |i: &Item| if i.needs_you() { 0 } else { 1 };
        class(a).cmp(&class(b)).then_with(|| {
            if a.needs_you() {
                a.since.cmp(&b.since)
            } else {
                b.since.cmp(&a.since)
            }
        })
    });
}

/// Only what needs the human, oldest first.
pub fn needs_you() -> Vec<Item> {
    items().into_iter().filter(Item::needs_you).collect()
}

/// The item that has waited longest.
pub fn oldest() -> Option<Item> {
    needs_you().into_iter().next()
}

pub fn find(id: &str) -> Option<Item> {
    items().into_iter().find(|i| i.id == id)
}

/// The first item an agent row carries (the panel shows it on the row).
pub fn for_agent(agent_id: &str) -> Option<Item> {
    items().into_iter().find(|i| i.agent_id == agent_id)
}

// ── Viewed, notified, unread ────────────────────────────────────────────

#[derive(Default)]
struct Marks {
    viewed: HashSet<String>,
    /// Agent id → finished entries seen when the user last looked.
    seen_entries: HashMap<String, usize>,
    /// Agent id → when the user last looked (for "since you last looked").
    seen_at: HashMap<String, DateTime<Utc>>,
}

static MARKS: Mutex<Option<Marks>> = Mutex::new(None);

fn with_marks<T>(f: impl FnOnce(&mut Marks) -> T) -> T {
    let mut guard = MARKS.lock().unwrap_or_else(|p| p.into_inner());
    f(guard.get_or_insert_with(Marks::default))
}

/// The user looked at item `id` (a peek, a dialog, `/diff mission`): its
/// notification is cleared and it is never notified again.
pub fn mark_viewed(id: &str) {
    with_marks(|m| {
        m.viewed.insert(id.to_string());
    });
    crate::alerts::cleared(id);
}

pub fn viewed(id: &str) -> bool {
    with_marks(|m| m.viewed.contains(id))
}

/// Entries of a record that count as finished blocks (prose, tool results,
/// notices), for unread markers.
pub fn finished_entries(record: &SubagentRecord) -> usize {
    record.entries.iter().filter(|e| matches!(e.kind.as_str(), "text" | "tool_result" | "notice")).count()
}

/// The user opened agent `id`'s session view: it is read up to now.
pub fn mark_agent_seen(record: &SubagentRecord) {
    let n = finished_entries(record);
    with_marks(|m| {
        m.seen_entries.insert(record.id.clone(), n);
        m.seen_at.insert(record.id.clone(), Utc::now());
    });
}

/// The agent finished blocks since the user last looked. Agents never
/// opened are unread only once they have something finished and are not
/// the ones this turn just spawned (those are on screen anyway).
pub fn unread(record: &SubagentRecord) -> bool {
    let n = finished_entries(record);
    with_marks(|m| match m.seen_entries.get(&record.id) {
        Some(seen) => n > *seen,
        None => false,
    })
}

/// When the user last opened agent `id`, and how many finished entries it
/// had then.
pub fn last_seen(id: &str) -> Option<(DateTime<Utc>, usize)> {
    with_marks(|m| Some((*m.seen_at.get(id)?, *m.seen_entries.get(id)?)))
}

// ── Summary for footers and the strip ───────────────────────────────────

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    pub needs_you: usize,
    pub review: usize,
    pub running: usize,
    pub asleep: usize,
}

/// Count items and agents: `agents` are (id, status) of the session's
/// subagent records (daemon missions included when attached).
pub fn summarize(items: &[Item], agents: &[(String, String)]) -> Summary {
    let needing: HashSet<&str> = items.iter().filter(|i| i.needs_you()).map(|i| i.agent_id.as_str()).collect();
    Summary {
        needs_you: items.iter().filter(|i| i.needs_you()).count(),
        review: items.iter().filter(|i| i.kind == Kind::Review).count(),
        running: agents.iter().filter(|(id, status)| status == "running" && !needing.contains(id.as_str())).count(),
        asleep: agents.iter().filter(|(_, status)| status == "parked").count(),
    }
}

/// [`summarize`] for this session now.
pub fn summary_now(items: &[Item]) -> Summary {
    summarize(items, &crate::panel::agent_statuses())
}

/// `/inbox` exists (the talk team's command, once merged): attention
/// lines point to it.
pub fn inbox_available() -> bool {
    crate::interactive::complete::command_exists("/inbox")
}

/// [`attention_line`] painted: what needs you in LAVENDER, hints MUTED.
pub fn styled_line(items: &[Item], now: DateTime<Utc>, color: bool) -> Option<String> {
    let line = attention_line(items, now, inbox_available())?;
    let needs = items.iter().any(Item::needs_you);
    let hex = if needs { crate::theme::LAVENDER } else { crate::theme::SUCCESS };
    // The hint tail (`ctrl+g to …`, `/inbox`, a slash command) is muted.
    let cut = ["ctrl+g", "/diff", "/subagents", "/answer", "/mission"]
        .iter()
        .filter_map(|h| line.find(&format!(" · {h}")))
        .min()
        .unwrap_or(line.len());
    let (head, tail) = line.split_at(cut);
    Some(format!("{}{}", crate::theme::paint_hex(hex, head, color), crate::theme::paint_hex(crate::theme::MUTED, tail, color)))
}

/// The idle footer's left text, or `None` to keep the usual one:
/// `1 needs you · ctrl+g to go · 2 running · ↓ to view`.
pub fn footer_text(summary: &Summary) -> Option<String> {
    if summary.needs_you == 0 {
        return None;
    }
    let mut parts = vec![format!("{} need{} you", summary.needs_you, if summary.needs_you == 1 { "s" } else { "" }), "ctrl+g to go".to_string()];
    if summary.running > 0 {
        parts.push(format!("{} running", summary.running));
    }
    if summary.running > 0 || summary.asleep > 0 {
        parts.push("↓ to view".to_string());
    }
    Some(parts.join(" · "))
}

/// The one attention line (strip and live region): the item itself when
/// exactly one waits, else a count. `inbox` adds `/inbox` when that
/// command exists.
pub fn attention_line(items: &[Item], now: DateTime<Utc>, inbox: bool) -> Option<String> {
    let needing: Vec<&Item> = items.iter().filter(|i| i.needs_you()).collect();
    let review: Vec<&Item> = items.iter().filter(|i| i.kind == Kind::Review).collect();
    let tail = if inbox { " · /inbox" } else { "" };
    match needing.as_slice() {
        [] => match review.as_slice() {
            [] => None,
            [one] => Some(format!("{} {} · {}", one.glyph(), one.headline(now), one.slash_command())),
            many => Some(format!("{} {} ready for review · /subagents{tail}", crate::theme::glyph::CHECK, many.len())),
        },
        [one] => {
            let agent = if one.agent.is_empty() || one.agent == MAIN { String::new() } else { format!("{} · ", one.agent) };
            Some(format!("? {agent}{} · ctrl+g to {}{tail}", one.headline(now), one.verb()))
        }
        many => Some(format!("{} need you · ctrl+g to go{tail}", many.len())),
    }
}

// ── Acting on an item from any surface ──────────────────────────────────

/// What the human decided.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Resolution {
    /// An option label or free text.
    Answer(String),
    Approve,
    Deny,
}

/// How a resolution was carried out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Routed {
    /// Queued for this session's running turn (applied at its next step).
    Queued,
    /// Sent to the daemon, which applied it.
    Sent,
    /// Needs this session's agent between turns: run this slash command.
    Command(String),
}

/// Resolve item `id` from any surface (a peek key, `ctrl+g`, the inbox).
/// `turn_running`: this session's main agent is mid-turn (its live queues
/// take answers at once).
pub fn resolve(item: &Item, resolution: &Resolution, turn_running: bool) -> anyhow::Result<Routed> {
    let routed = route(item, resolution, turn_running)?;
    mark_viewed(&item.id);
    if !matches!(routed, Routed::Command(_)) {
        mark_resolved(&item.id);
    }
    Ok(routed)
}

fn route(item: &Item, resolution: &Resolution, turn_running: bool) -> anyhow::Result<Routed> {
    if item.kind == Kind::Talk {
        return Ok(Routed::Command(item.slash_command()));
    }
    if !item.mission.is_empty() {
        let dir = crate::daemon::state_dir();
        let body = match (item.kind, resolution) {
            (Kind::Question, Resolution::Answer(text)) => {
                serde_json::json!({"op": "answer", "id": item.mission, "q": item.local_id, "text": text})
            }
            (Kind::Held, Resolution::Approve) => serde_json::json!({"op": "held", "id": item.mission, "h": item.local_id, "decision": "approve"}),
            (Kind::Held, Resolution::Deny) => serde_json::json!({"op": "held", "id": item.mission, "h": item.local_id, "decision": "deny"}),
            (Kind::Escalation | Kind::Budget, _) => serde_json::json!({"op": "resume", "id": item.mission}),
            _ => anyhow::bail!("that does not apply to {}", item.headline(Utc::now())),
        };
        crate::daemon::client::request(&dir, &body)?;
        return Ok(Routed::Sent);
    }
    match (item.kind, resolution) {
        // A reply in the question's Talk thread: the agent reads it at its
        // next step.
        (Kind::Question, Resolution::Answer(text)) if turn_running && crate::mission::answer(crate::mission::MAIN, &item.local_id, text).is_ok() => Ok(Routed::Queued),
        (Kind::Question, Resolution::Answer(text)) => Ok(Routed::Command(format!("/answer {} {text}", item.local_id))),
        (Kind::Held, Resolution::Approve) => Ok(Routed::Command(format!("/mission approve {}", item.local_id))),
        (Kind::Held, Resolution::Deny) => Ok(Routed::Command(format!("/mission deny {}", item.local_id))),
        _ => anyhow::bail!("that does not apply to {}", item.headline(Utc::now())),
    }
}

// ── The inbox adapter ───────────────────────────────────────────────────

/// The query behind `/inbox`'s "For you" tab.
pub trait AttentionSource {
    fn attention_items(&self) -> Vec<Item>;
}

/// The process-wide model.
pub struct Model;

impl AttentionSource for Model {
    fn attention_items(&self) -> Vec<Item> {
        items()
    }
}

/// A neutral row for an inbox: who, what, since, how to act. No styling.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct InboxEntry {
    pub id: String,
    pub from: String,
    pub subject: String,
    pub body: String,
    pub since: String,
    pub waiting_on_you: bool,
    /// Option labels a reply can pick from (questions).
    pub choices: Vec<String>,
    /// How to resolve it from a shell, when one exists.
    pub reply: Option<String>,
}

impl From<&Item> for InboxEntry {
    fn from(item: &Item) -> Self {
        InboxEntry {
            id: item.id.clone(),
            from: item.agent.clone(),
            subject: item.headline(Utc::now()),
            body: item.detail.clone(),
            since: item.since.clone(),
            waiting_on_you: item.needs_you(),
            choices: item.options.iter().map(|o| o.label.clone()).collect(),
            reply: item.reply_command(),
        }
    }
}

/// Test helper: forget every source.
#[cfg(test)]
pub fn reset_for_tests() {
    *SESSION.lock().unwrap() = None;
    REMOTE.lock().unwrap().clear();
    PERMISSIONS.lock().unwrap().clear();
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn question(id: &str, since: &str) -> Item {
        Item {
            id: format!("q:test:{id}"),
            kind: Kind::Question,
            mission: String::new(),
            agent_id: MAIN.into(),
            agent: MAIN.into(),
            title: format!("{id} Store: SQLite or Postgres"),
            detail: "Which store should the cache use?".into(),
            reason: "Blocks C3".into(),
            options: vec![Opt { label: "SQLite".into(), description: "one file".into() }, Opt { label: "Postgres".into(), description: String::new() }],
            default: "SQLite".into(),
            local_id: id.into(),
            since: since.into(),
            deadline: Some("2099-01-01T00:00:00Z".into()),
            critical: false,
            cwd: String::new(),
            mirrors: None,
        }
    }

    #[test]
    fn talk_threads_waiting_on_you_are_listed_once_and_open_their_thread() {
        use crate::talk::{Identity, Post, Store, YOU};
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path().join(".meccha/talk"));
        store.join(Identity::agent("steward", "", "you")).unwrap();
        // A mission question Talk mirrors, and an agent's own ask.
        let q = crate::mission::PendingQuestion { id: "Q3".into(), header: "Store".into(), question: "SQLite or Postgres?".into(), default: "SQLite".into(), ..Default::default() };
        crate::talk::post_question(&store, "steward", &q).unwrap();
        let token = crate::security::secrets::unique("ghp_attention");
        let standin = crate::security::secrets::register("ATTENTION_TALK_TEST_TOKEN", &token, "environment").expect("a secret");
        store
            .post(Post {
                author: "steward".into(),
                text: format!("Can I rotate {token} before the release?"),
                to: vec![YOU.into()],
                waiting_on: Some((YOU.into(), "a yes or no".into())),
                ..Default::default()
            })
            .unwrap();
        let talk = talk_items(&store, "/w");
        assert_eq!(talk.len(), 2, "{talk:#?}");
        // With the ledger's Q3 listed, Talk's copy is dropped.
        let listed = vec![question("Q3", "2026-12-23T10:00:00Z")];
        let shown = not_listed(talk.clone(), &listed);
        assert_eq!(shown.len(), 1, "{shown:#?}");
        let ask = &shown[0];
        assert_eq!(ask.kind, Kind::Talk);
        assert!(ask.needs_you());
        assert!(ask.slash_command().starts_with("/inbox t"), "{}", ask.slash_command());
        assert!(!ask.title.contains(&token) && ask.title.contains(&standin), "{}", ask.title);
        assert!(ask.headline(Utc::now()).starts_with("@steward · "));
        // Without it (no ledger here), the mirrored question shows from Talk.
        assert_eq!(not_listed(talk, &[]).len(), 2);
    }

    #[test]
    fn needs_you_sorts_first_oldest_first_and_review_is_fyi() {
        let mut review = question("R", "2026-12-23T12:00:00Z");
        review.kind = Kind::Review;
        review.id = "review:x".into();
        let mut items = vec![review.clone(), question("Q2", "2026-12-23T11:00:00Z"), question("Q1", "2026-12-23T10:00:00Z")];
        sort(&mut items);
        assert_eq!(items.iter().map(|i| i.local_id.as_str()).collect::<Vec<_>>(), ["Q1", "Q2", "R"]);
        assert_eq!(review.class(), Class::Fyi);
        assert!(State::NeedsYou.rank() < State::ReadyForReview.rank());
        assert!(State::ReadyForReview.rank() < State::Working.rank());
        assert!(State::Asleep.rank() < State::Done.rank());
    }

    #[test]
    fn headlines_say_what_and_when() {
        let now = parse_time("2026-12-23T10:00:00Z").unwrap();
        let mut q = question("Q3", "2026-12-23T09:00:00Z");
        q.deadline = Some("2026-12-23T10:03:00Z".into());
        assert_eq!(q.headline(now), "Q3 Store: SQLite or Postgres · default SQLite in 3m");
        q.critical = true;
        assert_eq!(q.headline(now), "Q3 Store: SQLite or Postgres · waits for you");
        let mut h = question("h1", "x");
        h.kind = Kind::Held;
        h.title = "git push origin meccha/perf".into();
        assert_eq!(h.headline(now), "Held: git push origin meccha/perf");
        h.mission = "3f2a9c1e77aa".into();
        assert_eq!(h.reply_command().unwrap(), "meccha approve 3f2a9c1e h1");
    }

    #[test]
    fn the_footer_and_attention_line_stay_quiet_without_items() {
        assert_eq!(footer_text(&Summary::default()), None);
        assert_eq!(attention_line(&[], Utc::now(), false), None);
        let s = Summary { needs_you: 1, review: 0, running: 2, asleep: 0 };
        assert_eq!(footer_text(&s).unwrap(), "1 needs you · ctrl+g to go · 2 running · ↓ to view");
        let now = parse_time("2026-12-23T10:00:00Z").unwrap();
        let one = vec![question("Q3", "2026-12-23T09:00:00Z")];
        let line = attention_line(&one, now, false).unwrap();
        assert!(line.starts_with("? Q3 Store: SQLite or Postgres · default SQLite in") && line.ends_with("ctrl+g to answer"), "{line}");
        let two = vec![question("Q3", "a"), question("Q4", "b")];
        assert_eq!(attention_line(&two, now, true).unwrap(), "2 need you · ctrl+g to go · /inbox");
    }

    #[test]
    fn a_ledger_yields_questions_and_held_actions() {
        let mut mission = Mission::new("Speed up the parser");
        let q = crate::mission::PendingQuestion {
            id: "Q1".into(),
            header: "Store".into(),
            question: "SQLite or Postgres?".into(),
            options: vec![crate::mission::QOption { label: "SQLite".into(), ..Default::default() }],
            default: "SQLite".into(),
            impact: "divergent".into(),
            status: "pending".into(),
            asked_at: "2026-12-23T10:00:00Z".into(),
            deadline_at: "2026-12-23T10:05:00Z".into(),
            ..Default::default()
        };
        mission.ext.questions.push(q);
        mission.ext.held.push(crate::mission::HeldAction {
            id: "H1".into(),
            tool: "Bash".into(),
            input: serde_json::json!({"command": "git push origin main"}),
            summary: "`git push origin main`".into(),
            reason: "pushes to a remote".into(),
            at: "2026-12-23T10:01:00Z".into(),
            status: "pending".into(),
            result: String::new(),
        });
        let items = from_ledger(&mission, "m1", "m1", "perf", "/w");
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].title, "Q1 Store: SQLite or Postgres?");
        assert_eq!(items[1].title, "git push origin main");
        assert_eq!(items[1].reply_command().unwrap(), "meccha approve m1 H1");
        let entry = InboxEntry::from(&items[0]);
        assert!(entry.waiting_on_you && entry.choices == ["SQLite"]);
    }

    #[test]
    fn daemon_escalations_budgets_and_reviews() {
        let missions = vec![
            DaemonMission { id: "a1", goal: "Port the renderer", status: "needs you", attention: Some("it crashed 3 times within 1h"), updated_at: "2026-12-23T10:00:00Z", cwd: "/w", ledger: None, held: vec![], reviewed: false },
            DaemonMission { id: "b2", goal: "Big job", status: "needs you", attention: Some("the mission budget is used up"), updated_at: "2026-12-23T10:00:00Z", cwd: "/w", ledger: None, held: vec![], reviewed: false },
            DaemonMission { id: "c3", goal: "Rewrite the CLI help", status: "done", attention: None, updated_at: "2026-12-23T10:00:00Z", cwd: "/w", ledger: None, held: vec![], reviewed: false },
            DaemonMission { id: "d4", goal: "Reviewed", status: "done", attention: None, updated_at: "2026-12-23T10:00:00Z", cwd: "/w", ledger: None, held: vec![], reviewed: true },
        ];
        let items = daemon_items(&missions);
        let kinds: Vec<Kind> = items.iter().map(|i| i.kind).collect();
        assert_eq!(kinds, [Kind::Escalation, Kind::Budget, Kind::Review]);
    }
}
