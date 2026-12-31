//! What a piece of work put into memory itself: a session and its helpers.
//!
//! An agent that hands out a part of the work has perhaps just written down
//! what it takes for true. If its helper then found that under "Memory", it
//! would hear the same voice twice and take it for two. So what this very
//! work put down is never handed over as memory ([`super::pointers`]); a
//! helper that searches still finds it, for nobody should find out again
//! what is known, and is told that it comes from this work, from whom, and
//! what was run or looked at for it.
//!
//! Read from the log of the session that leads the work, so it holds after a
//! restart too.

use super::episodes::{self, Event};
use super::search::Doc;
use super::{project_root, EvidenceRef, Trust};
use crate::tools::ToolContext;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

/// An entry of the registers, and where it comes from.
struct Put {
    by: String,
    evidence: Vec<String>,
}

#[derive(Default)]
pub struct Work {
    /// The session that leads it.
    lead: String,
    /// Who asks.
    reader: String,
    /// Events of its log: what was seen, by their id, and what was said.
    seen: HashMap<String, String>,
    said: HashSet<String>,
    put: HashMap<String, Put>,
    /// Files it wrote.
    written: HashSet<String>,
}

/// Log an entry that `ctx`'s agent put into a register, so that this work
/// knows it as its own. `what` names it as a merge does: `kind` with `id`,
/// `number`, or `key` and `ts`.
pub fn put(ctx: &ToolContext, kind: &str, text: String, evidence: &[String], trust: Trust, what: Value) {
    let mut event = Event::new(kind, text);
    event.derived_from = evidence.to_vec();
    event.trust = trust;
    if !what.is_null() {
        event.data = json!({ "put": [from(what, &who(ctx), evidence)] });
    }
    episodes::append(ctx, event);
}

/// `what` with whose it is and what it rests on.
pub fn from(mut what: Value, by: &str, evidence: &[String]) -> Value {
    if let Some(fields) = what.as_object_mut() {
        fields.insert("by".into(), json!(by));
        fields.insert("evidence".into(), json!(evidence));
    }
    what
}

/// Proofs as an entry names its sources.
pub fn refs(evidence: &[crate::evidence::Evidence]) -> Vec<String> {
    use crate::evidence::Evidence;
    evidence
        .iter()
        .map(|e| match e {
            Evidence::ToolResult { call_id, tool, .. } => format!("cmd:{tool} call {call_id}"),
            Evidence::File { path, sha256 } => format!("file:{path}@{sha256}"),
            Evidence::Command { command, exit_code, .. } => format!("cmd:{command}{}", exit_code.map(|code| format!("#{code}")).unwrap_or_default()),
            Evidence::Url { url, .. } => url.clone(),
        })
        .collect()
}

pub fn who(ctx: &ToolContext) -> String {
    if ctx.depth == 0 { "main".to_string() } else { format!("subagent {}", ctx.session_id) }
}

/// The id under which `MemorySearch` shows what a merge or a call wrote. A
/// claim's earlier values share its id, so the time belongs to it.
fn name_of(what: &Value) -> Option<String> {
    let text = |key: &str| what.get(key).and_then(Value::as_str);
    // Kept before, and only seen once more: that is not this work's alone.
    if what.get("again").and_then(Value::as_bool).unwrap_or(false) {
        return None;
    }
    match text("kind")? {
        "claim" => Some(format!("claim:{} {}", text("key")?, text("ts")?)),
        "decision" => Some(format!("adr:{:04}", what.get("number")?.as_u64()?)),
        "question" | "dead_end" | "conflict" => text("id").map(str::to_string),
        _ => None,
    }
}

/// What the work that `ctx`'s agent belongs to put down so far.
pub fn of(ctx: &ToolContext) -> Work {
    let leader = if ctx.depth == 0 { None } else { ctx.state.memory.lead() };
    let lead = leader.unwrap_or_else(|| ctx.session_id.clone());
    let mut work = Work { lead, reader: who(ctx), ..Default::default() };
    for event in episodes::of_session(&project_root(&ctx.cwd), &work.lead) {
        for what in ["put", "outputs"].iter().filter_map(|key| event.data.get(*key)).filter_map(Value::as_array).flatten() {
            if let Some(name) = name_of(what) {
                let by = what.get("by").and_then(Value::as_str).unwrap_or("main").to_string();
                work.put.insert(name, Put { by, evidence: super::registers::list_of(what, "evidence") });
            }
        }
        if let Some(path) = event.data.get("path").and_then(Value::as_str).filter(|_| event.kind == "edit") {
            work.written.insert(path.replace('\\', "/"));
        }
        let id = format!("ep:{}", event.id);
        if event.is_observation() {
            let exit = event.data.get("exit").and_then(Value::as_i64).map(|code| format!(" (exit {code})")).unwrap_or_default();
            let what = event.text.lines().next().unwrap_or("").trim_start_matches("$ ");
            work.seen.insert(id, format!("`{}`{exit}", crate::tools::truncate_text(what, 160)));
        } else {
            work.said.insert(id);
        }
    }
    work
}

impl Work {
    /// To be read by another than who asked: nothing of it is by "you".
    pub fn for_another(mut self) -> Self {
        self.reader.clear();
        self
    }

    /// Whether this very work put `doc` down.
    pub fn own(&self, doc: &Doc) -> bool {
        self.mark(doc).is_some()
    }

    /// Whose entry of this work it is and what stands behind it, for the
    /// reader; `None` for what was there before.
    pub fn mark(&self, doc: &Doc) -> Option<String> {
        if doc.kind == "episode" {
            let how = if self.seen.contains_key(&doc.id) { "seen" } else { "said" };
            return (self.seen.contains_key(&doc.id) || self.said.contains(&doc.id)).then(|| format!("({how} in this work)"));
        }
        // A helper's name begins with that of the session it works for.
        let helpers = || !self.lead.is_empty() && doc.text.contains(&self.lead);
        if doc.kind == "inbox" {
            return helpers().then(|| "(proposed in this work; nobody has taken it yet)".to_string());
        }
        if let Some(note) = doc.id.split_once("note:").map(|(_, rel)| rel.rsplit_once('#').map_or(rel, |(rel, _)| rel)) {
            let ends = format!("memory/{note}");
            let own = if note == "notes/proposals.md" { helpers() } else { self.written.iter().any(|path| path.ends_with(&ends)) };
            return own.then(|| "(written in this work)".to_string());
        }
        let name = if doc.kind == "claim" { format!("{} {}", doc.id, doc.ts) } else { doc.id.clone() };
        let put = self.put.get(&name)?;
        let by = match put.by.trim_end_matches(" (proposal)") {
            by if by == self.reader => "you".to_string(),
            by => by.strip_prefix("subagent ").map_or("the main agent".to_string(), |id| format!("helper {id}")),
        };
        Some(format!("(put down in this work by {by}; {})", self.behind(&put.evidence)))
    }

    /// What of `evidence` was run or looked at.
    fn behind(&self, evidence: &[String]) -> String {
        let looked: Vec<String> = evidence
            .iter()
            .filter_map(|raw| match EvidenceRef::parse(raw) {
                EvidenceRef::Episode(id) => {
                    let id = format!("ep:{id}");
                    // Of an earlier work the search tells what it was.
                    self.seen.get(&id).map(|what| format!("{what} [{id}]")).or_else(|| (!self.said.contains(&id)).then_some(id))
                }
                EvidenceRef::Command { text, exit } => Some(format!("`{text}`{}", exit.map(|code| format!(" (exit {code})")).unwrap_or_default())),
                EvidenceRef::File { path, .. } => Some(path),
                EvidenceRef::Url(url) => Some(url),
                EvidenceRef::Note(_) | EvidenceRef::Other(_) => None,
            })
            .collect();
        if looked.is_empty() { "it names nothing that was run or looked at".into() } else { format!("behind it: {}", looked.join(", ")) }
    }
}
