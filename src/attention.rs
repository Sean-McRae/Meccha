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
//! For `/inbox`: [`AttentionSource`] is the query behind its "Needs you" tab
//! ([`Model`] implements it), [`InboxEntry`] is a neutral row shape, and
//! [`resolve`] acts on an item from any surface.

pub mod prompts;
pub mod rows;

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
    /// A question's short name (`Store`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub header: String,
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
    /// Another session of this project asked it: it is answered there.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub elsewhere: bool,
    /// What the mission of a held action has not settled yet: what is about
    /// to leave may still lack it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub open: String,
    /// The tool a held action calls.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub tool: String,
    /// How far an approval of a held action may go.
    #[serde(default, skip_serializing_if = "crate::mission::Reach::is_once")]
    pub reach: crate::mission::Reach,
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
            Kind::Question => match self.when(now) {
                Some(when) => format!("{} · {when}", self.title),
                None => self.title.clone(),
            },
            Kind::Held => format!("Held: {}", self.title),
            Kind::Talk => format!("{} · {}", self.agent, self.title),
            // A question in its own dialog, not the mission's.
            Kind::Permission if !self.header.is_empty() => format!("{}: {}", self.header, self.title),
            Kind::Permission => format!("Permission: {}", self.title),
            Kind::Escalation | Kind::Budget => self.title.clone(),
            Kind::Review => format!("Ready for review · {}", self.title),
        }
    }

    /// What becomes of a question no one answers: `likely SQLite in 3m`.
    fn when(&self, now: DateTime<Utc>) -> Option<String> {
        if self.kind != Kind::Question {
            return None;
        }
        if self.critical {
            return Some("waits for you".to_string());
        }
        match self.remaining_secs(now) {
            None if self.default.is_empty() => None,
            Some(left) if left > 0 => Some(crate::mission::outlook(&self.default, &crate::mission::short_duration(left))),
            _ => Some(crate::mission::outlook(&self.default, "")),
        }
    }

    /// [`Item::headline`] in at most `room` columns: the subject is cut, not
    /// the time it has left.
    pub fn headline_in(&self, now: DateTime<Utc>, room: usize) -> String {
        let full = self.headline(now);
        if crate::theme::str_width(&full) <= room {
            return full;
        }
        match self.when(now) {
            Some(when) => {
                let left = room.saturating_sub(crate::theme::str_width(&when) + 3).max(12);
                format!("{} · {when}", crate::theme::truncate_visible(&self.title, left))
            }
            None => crate::theme::truncate_visible(&full, room.max(12)),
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
        (!self.mission.is_empty()).then(|| self.shell_command()).flatten()
    }

    /// [`Item::reply_command`], also for what a session in this folder
    /// asked (`meccha answer Q3`, run in the project).
    pub fn shell_command(&self) -> Option<String> {
        let short: String = self.mission.chars().take(8).chain((!self.mission.is_empty()).then_some(' ')).collect();
        match self.kind {
            Kind::Question => Some(format!("meccha answer {short}{}", self.local_id)),
            Kind::Held => Some(format!("meccha approve {short}{}", self.local_id)),
            Kind::Escalation | Kind::Budget => Some(format!("meccha daemon resume {}", short.trim_end())),
            Kind::Talk => Some(format!("meccha talk read {}", self.local_id)),
            Kind::Review | Kind::Permission => None,
        }
    }

    /// The slash command that resolves it in the REPL.
    /// An answer as the person means it: an option's number or label (any
    /// case) is that option, anything else their own words.
    pub fn chosen(&self, answer: &str) -> String {
        let answer = answer.trim();
        let numbered = answer.parse::<usize>().ok().and_then(|n| self.options.get(n.wrapping_sub(1)));
        numbered.or_else(|| self.options.iter().find(|o| o.label.eq_ignore_ascii_case(answer))).map_or_else(|| answer.to_string(), |o| o.label.clone())
    }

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
    let place = Item { mission: mission.to_string(), agent_id: agent_id.to_string(), agent: agent.to_string(), cwd: cwd.to_string(), ..Default::default() };
    let questions = ledger.ext.pending_questions().into_iter().map(|q| question_item(q, place.clone()));
    let open = unsettled(ledger);
    let held = ledger.ext.pending_held().into_iter().map(|h| Item { open: open.clone(), ..held_item(h, place.clone()) });
    questions.chain(held).collect()
}

/// The id under which what a mission says it cannot go on without is
/// answered (its questions start at Q1).
pub const IN_THE_WAY: &str = "Q0";

/// What the mission itself says it cannot go on without, when it did not ask
/// that as a question. Empty while it works or has a question open.
pub fn in_the_way(ledger: &Mission) -> String {
    if ledger.status != "blocked" || !ledger.ext.pending_questions().is_empty() {
        return String::new();
    }
    ledger.blockers.iter().map(|b| b.trim()).filter(|b| !b.is_empty()).collect::<Vec<_>>().join("; ")
}

/// What is not settled in a mission, in a line: what it cannot go on
/// without, what it still asks, what was decided without the user.
fn unsettled(ledger: &Mission) -> String {
    let blocked = Some(in_the_way(ledger)).filter(|b| !b.is_empty());
    let asked = ledger.ext.pending_questions().into_iter().map(|q| q.question.trim().to_string());
    let decided = ledger.ext.questions.iter().filter(|q| q.status == "decided").map(|q| format!("{} decided without you: {}", q.question.trim(), q.answer));
    clip(&blocked.into_iter().chain(asked).chain(decided).collect::<Vec<_>>().join("; "), 200)
}

/// A pending question as an item of the mission and agent in `place`.
fn question_item(q: &crate::mission::PendingQuestion, place: Item) -> Item {
    let key = if place.mission.is_empty() { "local" } else { &place.mission };
    let header = if q.header.trim().is_empty() { String::new() } else { format!("{}: ", q.header.trim()) };
    Item {
        id: format!("q:{key}:{}:{}", q.id, q.asked_at),
        kind: Kind::Question,
        title: clip(&format!("{} {header}{}", q.id, q.question.trim()), 200),
        header: q.header.trim().to_string(),
        detail: q.question.trim().to_string(),
        reason: if q.blocks.is_empty() { String::new() } else { format!("Blocks {}", q.blocks.join(", ")) },
        options: q.options.iter().map(|o| Opt { label: o.label.clone(), description: o.description.clone() }).collect(),
        default: q.default.clone(),
        local_id: q.id.clone(),
        since: q.asked_at.clone(),
        deadline: (q.status == "pending").then(|| q.deadline_at.clone()),
        critical: q.status == "awaiting_human",
        ..place
    }
}

/// A call that is not a shell command, by what it acts on.
fn tool_title(tool: &str, input: &serde_json::Value) -> String {
    let target = crate::permissions::permission_target_full(tool, input);
    if target.is_empty() { format!("{tool} {input}") } else { format!("{tool} {target}") }
}

/// A held action as an item of the mission and agent in `place`.
fn held_item(h: &crate::mission::HeldAction, place: Item) -> Item {
    let key = if place.mission.is_empty() { "local" } else { &place.mission };
    let command = h.input.get("command").and_then(|v| v.as_str()).map(str::to_string);
    let title = command.clone().unwrap_or_else(|| tool_title(&h.tool, &h.input));
    Item {
        id: format!("h:{key}:{}", h.id),
        kind: Kind::Held,
        title: clip(&title, 200),
        detail: command.unwrap_or_else(|| format!("{} {}", h.tool, h.input)),
        tool: h.tool.clone(),
        reason: h.reason.clone(),
        local_id: h.id.clone(),
        since: h.at.clone(),
        critical: true,
        reach: h.reach.for_call(&h.tool, &h.input, std::path::Path::new(&place.cwd)),
        ..place
    }
}

/// What waits for you on a project's Talk, from any session in it: its
/// questions and held actions as such (their mission is "", so they are
/// answered from the project), other threads as [`Kind::Talk`]. For a shell
/// (`meccha inbox`), which has no session of its own.
pub fn project_items(store: &crate::talk::Store, cwd: &str) -> Vec<Item> {
    as_asked(store, talk_items(store, cwd), cwd)
}

/// Talk items that carry a question or a held action, as that.
fn as_asked(store: &crate::talk::Store, items: Vec<Item>, cwd: &str) -> Vec<Item> {
    use crate::talk::Data;
    let shown = |t: &str| crate::security::secrets::redact(t).into_owned();
    items
        .into_iter()
        .map(|item| {
            let place = Item { agent: item.agent.clone(), cwd: cwd.to_string(), ..Default::default() };
            let top = crate::talk::cli::parse_id(&item.local_id).ok().and_then(|id| store.message(id));
            let asked = match top.and_then(|m| m.data) {
                Some(Data::Ask { question }) => question_item(&question, place),
                Some(Data::Held { action }) => held_item(&action, place),
                _ => return item,
            };
            Item { title: shown(&asked.title), detail: shown(&asked.detail), reason: shown(&asked.reason), ..asked }
        })
        .collect()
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
                header: String::new(),
                detail: command.unwrap_or_else(|| format!("{} {}", a.tool, a.input)),
                reason: a.reason.clone(),
                options: Vec::new(),
                default: String::new(),
                local_id: a.id.clone(),
                since: a.at.clone(),
                deadline: None,
                critical: true,
                cwd: cwd.to_string(),
                tool: a.tool.clone(),
                reach: a.reach.for_call(&a.tool, &a.input, std::path::Path::new(cwd)),
                ..Default::default()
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
        // A stopped mission waits for nothing: resuming it brings its
        // questions and held actions back.
        let mut items = Vec::new();
        if m.status != "stopped" {
            items = m.ledger.as_ref().map(|l| from_ledger(l, m.id, m.id, &name, cwd)).unwrap_or_default();
            let mut extra = from_held_file(&m.held, &items, m.id, m.id, &name, cwd);
            let open = m.ledger.as_ref().map(unsettled).unwrap_or_default();
            extra.iter_mut().for_each(|i| i.open = open.clone());
            items.extend(extra);
        }
        // It says what it needs from them but asked no question: that is the
        // question, and it is answered like one.
        let needs = m.ledger.as_ref().filter(|_| matches!(m.status, "parked" | "needs you")).map(in_the_way).unwrap_or_default();
        if !needs.is_empty() {
            let since = m.ledger.as_ref().map(|l| l.updated_at.clone()).unwrap_or_default();
            items.push(Item {
                id: format!("q:{}:{IN_THE_WAY}:{since}", m.id),
                kind: Kind::Question,
                mission: m.id.to_string(),
                agent_id: m.id.to_string(),
                agent: name.clone(),
                title: clip(&needs, 200),
                detail: needs.clone(),
                local_id: IN_THE_WAY.into(),
                since,
                critical: true,
                cwd: cwd.to_string(),
                ..Default::default()
            });
        }
        // What it needs them for is said once: by what is listed for it.
        let listed = m.attention.is_some_and(|a| (!needs.is_empty() && a.contains(&needs)) || items.iter().any(|i| i.mission == m.id && !i.local_id.is_empty() && a.split_whitespace().any(|w| w == i.local_id)));
        if m.status == "needs you" && !listed {
            let why = m.attention.unwrap_or("it stopped and waits for you");
            let budget = why.contains("budget");
            items.push(Item {
                id: format!("esc:{}:{}", m.id, m.updated_at),
                kind: if budget { Kind::Budget } else { Kind::Escalation },
                mission: m.id.to_string(),
                agent_id: m.id.to_string(),
                agent: name.clone(),
                title: clip(why, 200),
                header: String::new(),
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
                ..Default::default()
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
                header: String::new(),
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
                ..Default::default()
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
static REMOTE_FACES: Mutex<Vec<crate::trail::Face>> = Mutex::new(Vec::new());
static PERMISSIONS: Mutex<Vec<Item>> = Mutex::new(Vec::new());
static FEEDS: Mutex<Vec<Box<dyn Feed>>> = Mutex::new(Vec::new());
static PERMISSION_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
/// Items the human resolved here whose source has not caught up yet (an
/// answer queued for the running turn, a reply on its way to the daemon).
static RESOLVED: Mutex<Vec<String>> = Mutex::new(Vec::new());

static SESSION_DIR: Mutex<Option<std::path::PathBuf>> = Mutex::new(None);

/// Where this session is saved (it changes when another one is resumed).
pub fn set_session_dir(dir: &std::path::Path) {
    *SESSION_DIR.lock().unwrap_or_else(|p| p.into_inner()) = Some(dir.to_path_buf());
}

pub fn session_dir() -> Option<std::path::PathBuf> {
    SESSION_DIR.lock().unwrap_or_else(|p| p.into_inner()).clone()
}

/// This REPL's session: its mission ledger is the local source.
pub fn set_session(state: &Arc<AppState>, cwd: &std::path::Path) {
    *SESSION.lock().unwrap_or_else(|p| p.into_inner()) = Some(Session { state: Arc::downgrade(state), cwd: cwd.display().to_string() });
}

/// The daemon's items, as an attached session last received them.
pub fn set_remote(items: Vec<Item>) {
    *REMOTE.lock().unwrap_or_else(|p| p.into_inner()) = items;
}

/// The daemon's missions as the trail shows them.
pub fn set_remote_faces(faces: Vec<crate::trail::Face>) {
    *REMOTE_FACES.lock().unwrap_or_else(|p| p.into_inner()) = faces;
}

/// The session's own mission as the trail shows it.
pub fn session_face() -> Option<crate::trail::Face> {
    let state = SESSION.lock().unwrap_or_else(|p| p.into_inner()).as_ref().and_then(|s| s.state.upgrade())?;
    let guard = state.mission.lock().unwrap_or_else(|p| p.into_inner());
    guard.as_ref().map(|m| crate::trail::Face::of(m, "", "").at_rest(!crate::input::turn_running()))
}

/// Every mission this session knows: its own, then the background ones.
pub fn faces() -> Vec<crate::trail::Face> {
    let cwd = SESSION.lock().unwrap_or_else(|p| p.into_inner()).as_ref().map(|s| s.cwd.clone()).unwrap_or_default();
    let mut out: Vec<crate::trail::Face> = session_face().map(|f| crate::trail::Face { cwd, ..f }).into_iter().collect();
    out.extend(REMOTE_FACES.lock().unwrap_or_else(|p| p.into_inner()).iter().cloned());
    out
}

pub fn register_feed(feed: Box<dyn Feed>) {
    FEEDS.lock().unwrap_or_else(|p| p.into_inner()).push(feed);
}

/// A permission dialog is open: it is an item until the guard drops.
pub struct PermissionWait {
    id: String,
    _published: Option<prompts::Published>,
}

impl Drop for PermissionWait {
    fn drop(&mut self) {
        PERMISSIONS.lock().unwrap_or_else(|p| p.into_inner()).retain(|i| i.id != self.id);
    }
}

/// Register the open permission dialog for `target` (`Bash(cargo bench)`)
/// asked by `agent` ("" for the main agent).
pub fn permission_waiting(target: &str, agent: &str) -> PermissionWait {
    dialog_waiting("", target, agent)
}

/// The same for an open question dialog.
pub fn question_waiting(question: &str) -> PermissionWait {
    dialog_waiting("Question", question, "")
}

fn dialog_waiting(header: &str, target: &str, agent: &str) -> PermissionWait {
    let id = format!("perm:{}", PERMISSION_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
    let item = Item {
        id: id.clone(),
        kind: Kind::Permission,
        mission: String::new(),
        agent_id: if agent.is_empty() { MAIN.to_string() } else { agent.to_string() },
        agent: if agent.is_empty() { MAIN.to_string() } else { agent.to_string() },
        header: header.to_string(),
        title: clip(target, 200),
        detail: target.to_string(),
        reason: String::new(),
        options: Vec::new(),
        default: String::new(),
        local_id: String::new(),
        since: crate::daemon::now_iso(),
        deadline: None,
        critical: true,
        cwd: SESSION.lock().unwrap_or_else(|p| p.into_inner()).as_ref().map(|s| s.cwd.clone()).unwrap_or_default(),
        mirrors: None,
        ..Default::default()
    };
    let published = (!item.cwd.is_empty()).then(|| prompts::publish(&item)).flatten();
    PERMISSIONS.lock().unwrap_or_else(|p| p.into_inner()).push(item);
    PermissionWait { id, _published: published }
}

/// What this REPL's session works with.
pub fn session_state() -> Option<Arc<AppState>> {
    SESSION.lock().unwrap_or_else(|p| p.into_inner()).as_ref().and_then(|s| s.state.upgrade())
}

/// This REPL's mission ledger (a copy), when it has one.
pub fn session_mission() -> Option<Mission> {
    let state = session_state()?;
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
        header: String::new(),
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
        ..Default::default()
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
        let store = crate::talk::store_for(std::path::Path::new(&cwd));
        let others = not_listed(talk, &all);
        all.extend(as_asked(&store, others, &cwd).into_iter().map(|i| Item { elsewhere: i.kind != Kind::Talk, ..i }));
    }
    drop_decided(&mut all);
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

/// Drop questions and held actions the human already answered on another
/// surface (`meccha talk`, another terminal): the mission picks that up at
/// its next step, and nothing about them needs the human any more.
pub fn drop_decided(items: &mut Vec<Item>) {
    items.retain(|i| i.cwd.is_empty() || decided_elsewhere(i).is_none());
}

fn decided_elsewhere(item: &Item) -> Option<String> {
    if !matches!(item.kind, Kind::Question | Kind::Held) {
        return None;
    }
    let store = crate::talk::store_for(std::path::Path::new(&item.cwd));
    if !store.exists() {
        return None;
    }
    match item.kind {
        Kind::Question => crate::talk::human_answer(&store, &item.local_id, &item.since),
        _ => crate::talk::held_pressed(&store, &item.local_id),
    }
}

/// What the human decided elsewhere for this session's mission that its
/// agent has not read yet: `Q1 answered: Postgres`, `h3f2a approved`.
pub fn waiting_decisions() -> Vec<String> {
    local_items()
        .iter()
        .filter_map(|i| {
            let decided = decided_elsewhere(i)?;
            Some(match (i.kind, decided.as_str()) {
                (Kind::Question, answer) => format!("{} answered: {}", i.local_id, clip(answer, 60)),
                (_, "approve" | crate::mission::ALWAYS) => format!("{} approved", i.local_id),
                _ => format!("{} denied", i.local_id),
            })
        })
        .collect()
}

// ── Talk ────────────────────────────────────────────────────────────────

/// Open Talk threads waiting on you (`/inbox`'s "Needs you"). A mission question or held action keeps the id it has in the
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
                let title = match top.and_then(|m| m.data.as_ref()) {
                    // Worded as every other surface words it.
                    Some(Data::Held { action }) => format!("Held: {}", action.summary.trim_matches('`')),
                    _ => t.title.clone().or_else(|| top.map(|m| m.text.clone())).unwrap_or_default(),
                };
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
        // What a session that may be long gone asked comes after this one's.
        let class = |i: &Item| if !i.needs_you() { 2 } else { i.elsewhere as u8 };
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

/// [`attention_line`] painted to `room` columns: what needs you in
/// amber, hints MUTED.
pub fn styled_line(items: &[Item], now: DateTime<Utc>, room: usize, color: bool) -> Option<String> {
    let (head, tail) = line_parts(items, now, inbox_available(), room)?;
    let needs = items.iter().any(Item::needs_you);
    let hex = if needs { crate::theme::WARNING } else { crate::theme::SUCCESS };
    let line = format!("{}{}", crate::theme::paint_hex(hex, &head, color), crate::theme::paint_hex(crate::theme::MUTED, &tail, color));
    Some(crate::theme::truncate_visible(&line, room))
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

/// The one attention line (live region, panel): the oldest item that needs
/// you, counted when more wait. `inbox` adds `/inbox` when that command
/// exists.
pub fn attention_line(items: &[Item], now: DateTime<Utc>, inbox: bool) -> Option<String> {
    line_parts(items, now, inbox, usize::MAX).map(|(head, tail)| head + &tail)
}

/// The line as (what it is, how to act on it), fitted to `room`: the hint
/// for `/inbox` goes first, then the subject is cut; the time left and the
/// key stay.
fn line_parts(items: &[Item], now: DateTime<Utc>, inbox: bool, room: usize) -> Option<(String, String)> {
    let needing: Vec<&Item> = items.iter().filter(|i| i.needs_you()).collect();
    let review: Vec<&Item> = items.iter().filter(|i| i.kind == Kind::Review).collect();
    let more = if inbox { " · /inbox" } else { "" };
    let Some(first) = needing.first() else {
        return match review.as_slice() {
            [] => None,
            [one] => Some((format!("{} {}", one.glyph(), one.headline(now)), format!(" · {}", one.slash_command()))),
            many => Some((format!("{} {} ready for review", crate::theme::glyph::CHECK, many.len()), format!(" · /subagents{more}"))),
        };
    };
    let mut lead = if needing.len() > 1 { format!("? {} need you · ", needing.len()) } else { "? ".to_string() };
    if !first.agent.is_empty() && first.agent != MAIN && first.kind != Kind::Talk {
        lead.push_str(&format!("{} · ", first.agent));
    }
    let key = format!(" · ctrl+g to {}", first.verb());
    let width = crate::theme::str_width;
    let full = first.headline(now);
    if width(&lead) + width(&full) + width(&key) + width(more) <= room {
        return Some((lead + &full, format!("{key}{more}")));
    }
    let left = room.saturating_sub(width(&lead) + width(&key));
    let cut = first.headline_in(now, left);
    if width(&cut) <= left {
        return Some((lead + &cut, key));
    }
    // Very narrow: the item by its id, then without the count.
    let id = match first.when(now) {
        Some(when) => format!("{} · {when}", first.local_id),
        None => first.local_id.clone(),
    };
    let lead = if width(&lead) + width(&id) + width(&key) <= room { lead } else { "? ".to_string() };
    Some((lead + &id, key))
}

// ── Acting on an item from any surface ──────────────────────────────────

/// What the human decided.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Resolution {
    /// An option label or free text.
    Answer(String),
    Approve,
    /// Approve it, and calls like it for the rest of the mission.
    ApproveAlways,
    Deny,
}

impl Resolution {
    /// A held action's decision as Talk, the daemon and the shell name it.
    pub fn decision(&self) -> &'static str {
        match self {
            Resolution::Approve => "approve",
            Resolution::ApproveAlways => crate::mission::ALWAYS,
            _ => "deny",
        }
    }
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
            (Kind::Held, Resolution::Approve | Resolution::ApproveAlways | Resolution::Deny) => {
                serde_json::json!({"op": "held", "id": item.mission, "h": item.local_id, "decision": resolution.decision()})
            }
            (Kind::Escalation | Kind::Budget, _) => serde_json::json!({"op": "resume", "id": item.mission}),
            _ => anyhow::bail!("that does not apply to {}", item.headline(Utc::now())),
        };
        crate::daemon::client::request(&dir, &body)?;
        return Ok(Routed::Sent);
    }
    if item.elsewhere {
        let cwd = std::path::Path::new(&item.cwd);
        match (item.kind, resolution) {
            (Kind::Question, Resolution::Answer(text)) => crate::cli_inbox::send_answer(item, text, cwd)?,
            (Kind::Held, Resolution::Approve | Resolution::ApproveAlways | Resolution::Deny) => crate::cli_inbox::decide(item, resolution.decision(), cwd)?,
            _ => anyhow::bail!("that does not apply to {}", item.headline(Utc::now())),
        }
        return Ok(Routed::Sent);
    }
    match (item.kind, resolution) {
        // A reply in the question's Talk thread: the agent reads it at its
        // next step.
        (Kind::Question, Resolution::Answer(text)) => {
            if turn_running {
                if let Ok(id) = crate::mission::answer(crate::mission::MAIN, &item.local_id, text) {
                    if let Some(me) = crate::talk::binding(crate::mission::MAIN) {
                        crate::mission::acknowledge(&me.store, id);
                    }
                    return Ok(Routed::Queued);
                }
            }
            Ok(Routed::Command(format!("/answer {} {text}", item.local_id)))
        }
        // Mid-turn a press is recorded on Talk like one from any other
        // surface: the mission applies it at its next step, not after the turn.
        (Kind::Held, Resolution::Approve | Resolution::ApproveAlways | Resolution::Deny) => {
            let action = resolution.decision();
            if turn_running {
                if let Some(me) = crate::talk::binding(crate::mission::MAIN) {
                    if let Some(m) = crate::talk::held_message(&me.store, &item.local_id) {
                        me.store.press(m.id, action, crate::talk::YOU)?;
                        crate::mission::acknowledge(&me.store, m.id);
                        return Ok(Routed::Queued);
                    }
                }
            }
            Ok(Routed::Command(format!("/mission {action} {}", item.local_id)))
        }
        _ => anyhow::bail!("that does not apply to {}", item.headline(Utc::now())),
    }
}

// ── The inbox adapter ───────────────────────────────────────────────────

/// The query behind `/inbox`'s "Needs you" tab.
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
            header: "Store".into(),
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
            ..Default::default()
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
        assert_eq!(q.headline(now), "Q3 Store: SQLite or Postgres · likely SQLite in 3m");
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
        assert!(line.starts_with("? Q3 Store: SQLite or Postgres · likely SQLite in") && line.ends_with("ctrl+g to answer"), "{line}");
        let two = vec![question("Q3", "a"), question("Q4", "b")];
        assert!(attention_line(&two, now, true).unwrap().starts_with("? 2 need you · Q3 Store: SQLite or Postgres · "), "the count, and what is first");
    }

    #[test]
    fn a_narrow_attention_line_keeps_the_time_left_and_the_key() {
        let now = parse_time("2026-12-23T10:00:00Z").unwrap();
        let mut q = question("Q3", "2026-12-23T09:00:00Z");
        q.title = "Q3 Store: which of the two databases should the cache layer use from now on?".into();
        q.deadline = Some("2026-12-23T10:03:00Z".into());
        let items = vec![q.clone(), question("Q4", "z")];
        for room in [46, 60, 78, 100] {
            let line = styled_line(&items, now, room, false).unwrap();
            assert!(crate::theme::str_width(&line) <= room, "{room}: {line}");
            assert!(line.contains("Q3") && (room < 60 || line.starts_with("? 2 need you · Q3")) && line.contains("likely SQLite in 3m") && line.ends_with("ctrl+g to answer"), "{room}: {line}");
        }
        assert!(styled_line(&[q], now, 200, false).unwrap().ends_with("ctrl+g to answer · /inbox"));
    }

    #[test]
    fn a_stopped_mission_waits_for_nothing() {
        let mut ledger = Mission::new("Speed up the parser");
        ledger.ext.held.push(crate::mission::HeldAction { id: "h1".into(), tool: "Bash".into(), status: "pending".into(), ..Default::default() });
        let mission = |status| DaemonMission { id: "a1", goal: "Port", status, attention: None, updated_at: "2026-12-23T10:00:00Z", cwd: "/w", ledger: Some(ledger.clone()), held: vec![], reviewed: true };
        assert_eq!(daemon_items(&[mission("running")]).len(), 1);
        assert!(daemon_items(&[mission("stopped")]).is_empty());
    }

    #[test]
    fn what_a_mission_says_it_needs_is_a_question_and_what_would_leave_says_what_is_open() {
        let mut ledger = Mission::new("Make the flyer and publish it");
        ledger.ext.held.push(crate::mission::HeldAction { id: "h1".into(), tool: "Bash".into(), input: serde_json::json!({"command": "git push"}), reason: "pushes to a remote".into(), status: "pending".into(), ..Default::default() });
        let of = |ledger: &Mission, status: &str, attention: Option<&str>| daemon_items(&[DaemonMission { id: "a1", goal: "Flyer", status, attention, updated_at: "2026-12-23T10:00:00Z", cwd: "/w", ledger: Some(ledger.clone()), held: vec![], reviewed: true }]);
        assert!(of(&ledger, "parked", None)[0].open.is_empty(), "nothing is open");
        ledger.status = "blocked".into();
        ledger.blockers = vec!["The opening date".into()];
        let items = of(&ledger, "needs you", Some("it cannot go on without this: The opening date"));
        assert_eq!(items.iter().map(|i| i.kind).collect::<Vec<_>>(), [Kind::Held, Kind::Question], "said once: {items:?}");
        assert_eq!((items[1].local_id.as_str(), items[1].detail.as_str(), items[0].open.as_str()), (IN_THE_WAY, "The opening date", "The opening date"));
        let row = rows::Row::new(&items[0], Utc::now());
        assert!(row.look && row.consequence.contains("pushes to a remote · not settled yet: The opening date"), "{}", row.consequence);
        // Another reason to need them is still said, and work under way is
        // not held up by an old word.
        assert_eq!(of(&ledger, "needs you", Some("it crashed 3 times")).len(), 3);
        assert_eq!(of(&ledger, "needs you", Some("only you can settle what is left: h1 `git push`")).len(), 2);
        assert_eq!(of(&ledger, "running", None).len(), 1);
        // A default nobody confirmed is open too.
        ledger.status = "active".into();
        ledger.ext.questions.push(crate::mission::PendingQuestion { id: "Q1".into(), question: "When does it open?".into(), status: "decided".into(), answer: "Placeholder".into(), ..Default::default() });
        assert!(of(&ledger, "parked", None)[0].open.contains("When does it open? decided without you: Placeholder"));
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
            reach: Default::default(),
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
