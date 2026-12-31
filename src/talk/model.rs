//! The talk store's data model: identities, messages, typed payloads,
//! pressable actions, thread state and inbox items.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;

/// Monotonic per store, never reused (from 1).
pub type MsgId = u64;
/// A thread is its top-level message.
pub type ThreadId = MsgId;

/// The human at the keyboard.
pub const YOU: &str = "you";
/// The harness itself: failures, nudges and resolutions are written as it,
/// never with model text.
pub const HARNESS: &str = "meccha";
/// The root agent of a mission (the steward of its organization).
pub const STEWARD: &str = "steward";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Human,
    #[default]
    Agent,
}

/// A long-lasting named participant. It keeps its history and read
/// position across sessions, missions and restarts.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Identity {
    pub name: String,
    pub kind: Kind,
    /// What it handles, for people and for routing.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// Which identity put it on the store (often the steward).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub brought_in_by: String,
    /// The agent definition it runs as (`reviewer`); empty for the human
    /// and ad-hoc workers.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub specialist: String,
    /// Group names it answers to (`@reviewers` reaches role `reviewer`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub roles: Vec<String>,
    /// File globs it works on: findings about these paths reach it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scope: Vec<String>,
    /// A per-task worker (`w-T12`): the brief to give a woken run.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub task: String,
    #[serde(default)]
    pub created_at: String,
}

impl Identity {
    pub fn human(name: &str) -> Self {
        Identity { name: name.to_string(), kind: Kind::Human, created_at: crate::daemon::now_iso(), ..Default::default() }
    }
    pub fn agent(name: &str, description: &str, brought_in_by: &str) -> Self {
        Identity {
            name: name.to_string(),
            kind: Kind::Agent,
            description: description.to_string(),
            brought_in_by: brought_in_by.to_string(),
            created_at: crate::daemon::now_iso(),
            ..Default::default()
        }
    }
}

/// A pressable choice bound to a message's structured data. Only the named
/// identities may press it, and a message's actions are pressed once.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Action {
    /// `approve`, `deny`, `promote`, `dismiss`, an option label.
    pub id: String,
    pub label: String,
    /// Who may press it.
    #[serde(rename = "for", default)]
    pub for_: Vec<String>,
}

/// One option an adviser or the judge did not choose, and why.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Rejected {
    pub option: String,
    pub why: String,
}

/// Structured payloads, validated in Rust and never parsed from text.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Data {
    /// A mission question to the human, with its deadline machinery.
    Ask { question: crate::mission::PendingQuestion },
    /// The human's answer to a question (a reply in its thread).
    Answer { question: String, answer: String },
    /// A decision made without the human (by the agent, with its advice).
    Decision { record: crate::mission::DecisionRecord },
    /// An irreversible or external action held for the human.
    Held { action: crate::mission::HeldAction },
    /// A worker's final report on its task (the file is the long form).
    Handoff {
        task: String,
        did: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        concerns: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        deviations: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        findings: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        evidence: Vec<String>,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        file: String,
        /// Committed work it points to (commit ids or the branch).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        commits: Vec<String>,
    },
    /// A ledger proposal for the steward (promote or dismiss).
    Proposal {
        kind: String,
        text: String,
        #[serde(default, skip_serializing_if = "Value::is_null")]
        proof: Value,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        task: String,
    },
    /// A human steer, recorded verbatim.
    Steer,
    /// Harness-written: an agent's run ended badly, or a mention could
    /// not be delivered. Never model text.
    Failure { agent: String, code: String },
    /// Harness-written: the thread went quiet.
    Nudge,
    /// A one-way fact about files, for the agents working on them. Not
    /// chat: no reply is expected.
    Finding {
        /// discovery, interface, hazard, dead_end.
        kind: String,
        paths: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        evidence: Vec<String>,
        #[serde(default)]
        untrusted: bool,
    },
    /// Harness-written: the outcome of a pressed action.
    Resolved { action: String, result: String },
}

impl Data {
    pub fn label(&self) -> &'static str {
        match self {
            Data::Ask { .. } => "question",
            Data::Answer { .. } => "answer",
            Data::Decision { .. } => "decision",
            Data::Held { .. } => "held action",
            Data::Handoff { .. } => "handoff",
            Data::Proposal { .. } => "proposal",
            Data::Steer => "steer",
            Data::Failure { .. } => "failure",
            Data::Nudge => "reminder",
            Data::Finding { .. } => "finding",
            Data::Resolved { .. } => "resolved",
        }
    }
    /// Items the harness acks for an agent once they are durably in its
    /// conversation: instructions and facts that need no reply.
    pub fn needs_no_reply(&self) -> bool {
        matches!(self, Data::Steer | Data::Answer { .. } | Data::Decision { .. } | Data::Failure { .. } | Data::Finding { .. } | Data::Resolved { .. })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Message {
    pub id: MsgId,
    /// `== id` for a top-level message.
    pub thread: ThreadId,
    /// `mission`, `org:<id>`, `task:T12`, `general`.
    pub channel: String,
    pub author: String,
    pub at: String,
    /// Short markdown; detail goes in files and links.
    pub text: String,
    /// Resolved at post time; groups expanded.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mentions: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Data>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<Action>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<MsgId>,
}

impl Message {
    pub fn is_top(&self) -> bool {
        self.id == self.thread
    }
    pub fn by_harness(&self) -> bool {
        self.author == HARNESS
    }
}

/// Folded from the log, never stored on its own.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ThreadState {
    pub id: ThreadId,
    pub channel: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub started_by: String,
    /// (by, at); a reply clears it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closed: Option<(String, String)>,
    /// (who, what): "waiting on @you for Q3", set by a poster.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting_on: Option<(String, String)>,
    pub followers: BTreeSet<String>,
    /// The last message not written by the harness.
    pub last_activity: String,
    /// The last quiet reminder (one per quiet spell).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub nudged_at: String,
    pub messages: Vec<MsgId>,
}

impl ThreadState {
    pub fn is_open(&self) -> bool {
        self.closed.is_none()
    }
}

/// Why an item is in someone's inbox.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    Mention,
    Action,
    Started,
    Followed,
    Channel,
    Finding,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct InboxItem {
    pub msg: Message,
    pub reasons: Vec<Reason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_title: Option<String>,
    /// Runs this item was delivered in without being acked.
    #[serde(default)]
    pub attempts: u32,
}

impl InboxItem {
    /// Addressed to the reader (not just activity in a followed thread).
    pub fn for_you(&self) -> bool {
        self.reasons.iter().any(|r| matches!(r, Reason::Mention | Reason::Action | Reason::Finding))
            || matches!(self.msg.data, Some(Data::Failure { .. } | Data::Nudge | Data::Decision { .. }))
    }
}

/// Presence of an identity's session.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Presence {
    /// A run is generating or using tools.
    Working,
    /// Asleep on a condition; a mention wakes it.
    Parked,
    /// Between runs; a mention starts one.
    #[default]
    Idle,
    /// Its runs failed twice in a row: waiting items are undelivered.
    Unreachable,
}

impl Presence {
    pub fn glyph(self) -> &'static str {
        match self {
            Presence::Working => "●",
            Presence::Parked => "◐",
            Presence::Idle => "○",
            Presence::Unreachable => "✗",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Presence::Working => "working",
            Presence::Parked => "parked · wakes on mention",
            Presence::Idle => "idle",
            Presence::Unreachable => "unreachable",
        }
    }
}

/// One identity's live session.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SessionRec {
    pub session: String,
    pub pid: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_time: Option<u64>,
    pub presence: Presence,
    pub at: String,
}
