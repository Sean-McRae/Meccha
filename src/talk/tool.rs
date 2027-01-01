//! The `Talk` tool: offered only to an agent that has someone to talk to
//! (the root agent of a live mission, an organization's workers, and
//! identities started because a message addressed them).

use super::model::*;
use super::store::{Moved, Post};
use super::Binding;
use crate::provider::ToolDef;
use crate::tools::{ToolContext, ToolOutcome};
use futures_util::future::BoxFuture;
use anyhow::{anyhow, bail, Result};
use serde_json::{json, Value};

pub fn tool_def() -> ToolDef {
    ToolDef::new(
        "Talk",
        "Threads between agents and the user (only during a mission or organization); to an agent at work beside you on the same request, Tell is the way. inbox: what is addressed to you. read: a thread (thread, before). post: a new thread (to: names or groups, text, title) or a reply (reply_to, seen = the newest id you read); close: true closes it with this reply; waiting_on: \"@name for what\" names the pending item; handoff: {did, concerns, deviations, findings, proof, commits} is a worker's final report in its task thread; proposal: {kind fact|hypothesis|rejected|decision|question, text, proof} asks the steward to add a ledger entry. ack: ids you handled. close/reopen: thread. search: query (search before you ask). wait: sleep until someone addresses you (releases your slot). press: id + choice (promote, dismiss) on a message's actions. finding: text, paths (files or globs), kind discovery|interface|hazard|dead_end, proof: a one-way fact for the agents working on those files.",
        json!({
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["inbox", "read", "post", "ack", "close", "reopen", "search", "wait", "press", "finding"]},
                "thread": {"type": "integer"},
                "reply_to": {"type": "integer"},
                "seen": {"type": "integer"},
                "text": {"type": "string"},
                "to": {"type": "array", "items": {"type": "string"}},
                "title": {"type": "string"},
                "close": {"type": "boolean"},
                "waiting_on": {"type": "string"},
                "ids": {"type": "array", "items": {"type": "integer"}},
                "id": {"type": "integer"},
                "choice": {"type": "string"},
                "query": {"type": "string"},
                "before": {"type": "integer"},
                "paths": {"type": "array", "items": {"type": "string"}},
                "kind": {"type": "string"},
                "proof": {"type": "array", "items": {"type": "object"}},
                "handoff": {"type": "object"},
                "proposal": {"type": "object"},
                "reason": {"type": "string"}
            },
            "required": ["action"]
        }),
    )
}

/// The root agent this one works under: the chain of who brought it in, up
/// to the mission's steward (there is one per mission in a project).
fn steward_over(me: &super::Binding) -> String {
    let mut name = me.name.clone();
    for _ in 0..16 {
        let Some(ident) = me.store.identity(&name) else { break };
        if name == STEWARD || ident.roles.iter().any(|r| r == STEWARD) {
            return name;
        }
        if ident.brought_in_by.is_empty() {
            break;
        }
        name = ident.brought_in_by;
    }
    STEWARD.to_string()
}

fn s(input: &Value, key: &str) -> String {
    input.get(key).and_then(Value::as_str).map(str::trim).unwrap_or("").to_string()
}

fn num(input: &Value, key: &str) -> Option<MsgId> {
    let v = input.get(key)?;
    v.as_u64().or_else(|| v.as_str().and_then(|s| s.trim().trim_start_matches(['m', 't', '#']).parse().ok()))
}

fn list(input: &Value, key: &str) -> Vec<String> {
    match input.get(key) {
        Some(Value::Array(items)) => items.iter().filter_map(|v| v.as_str().map(|s| s.trim().to_string())).filter(|s| !s.is_empty()).collect(),
        Some(Value::String(one)) => one.split([',', ' ']).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect(),
        _ => Vec::new(),
    }
}

fn ids(input: &Value) -> Vec<MsgId> {
    let mut out: Vec<MsgId> = match input.get("ids") {
        Some(Value::Array(items)) => items.iter().filter_map(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.trim().trim_start_matches('m').parse().ok()))).collect(),
        _ => Vec::new(),
    };
    if let Some(id) = num(input, "id") {
        out.push(id);
    }
    out
}

/// Whether a Talk call waits on other agents (its slot is lent meanwhile).
/// A call in a few words, for the agent panel and permission rules:
/// `post → @steward`, `read t12`, `wait`.
pub fn target(input: &Value) -> String {
    let action = s(input, "action");
    let action = if action.is_empty() { "inbox".to_string() } else { action };
    let to = list(input, "to");
    let mut out = action.clone();
    if !to.is_empty() {
        out.push_str(&format!(" → {}", to.iter().map(|n| format!("@{}", n.trim_start_matches('@'))).collect::<Vec<_>>().join(" ")));
    } else if let Some(t) = num(input, "thread").or_else(|| num(input, "reply_to")) {
        out.push_str(&format!(" t{t}"));
    } else if let Some(id) = num(input, "id") {
        out.push_str(&format!(" m{id}"));
    }
    if action == "press" {
        let choice = s(input, "choice");
        if !choice.is_empty() {
            out.push_str(&format!(" {choice}"));
        }
    }
    out
}

pub fn waits(input: &Value) -> bool {
    input.get("action").and_then(Value::as_str) == Some("wait")
}

/// The identity this agent speaks as: its binding, or, for the root agent
/// of a live mission, the steward.
pub fn me(ctx: &ToolContext) -> Option<Binding> {
    if let Some(b) = super::binding(&ctx.session_id).filter(|b| b.store == super::store_for(&ctx.cwd)) {
        return Some(b);
    }
    if ctx.depth == 0 && ctx.state.mission.lock().unwrap().as_ref().is_some_and(|m| m.is_live()) {
        let store = super::store_for(&ctx.cwd);
        super::ensure_steward(&store, &ctx.session_id);
        return super::binding(&ctx.session_id);
    }
    None
}

pub fn talk_tool<'a>(ctx: &'a ToolContext, input: &'a Value) -> BoxFuture<'a, ToolOutcome> {
    Box::pin(talk_tool_unboxed(ctx, input))
}

async fn talk_tool_unboxed(ctx: &ToolContext, input: &Value) -> ToolOutcome {
    let Some(me) = me(ctx) else {
        return ToolOutcome::err("Talk is only for missions and organizations: there is no one to talk to in this session.");
    };
    let action = s(input, "action");
    let result = match action.as_str() {
        "" | "inbox" => Ok(inbox_text(&me)),
        "read" => read(&me, input),
        "post" => post(ctx, &me, input),
        "ack" => ack(&me, input),
        "close" | "reopen" => close(&me, input, &action),
        "search" => search(&me, input),
        "wait" => return wait(ctx, &me, input).await,
        "press" => press(ctx, &me, input).await,
        "finding" => finding(ctx, &me, input),
        other => Err(anyhow!("unknown Talk action '{other}' (inbox, read, post, ack, close, reopen, search, wait, press, finding)")),
    };
    match result {
        Ok(text) => ToolOutcome::ok(text),
        Err(err) => match err.downcast_ref::<Moved>() {
            Some(moved) => {
                let lines: Vec<String> = moved.replies.iter().map(|m| format!("m{} @{}: {}", m.id, m.author, super::escape(&super::store::clip(&m.text, 400)))).collect();
                ToolOutcome::err(format!("Not posted. {moved}\n{}", lines.join("\n")))
            }
            None => ToolOutcome::err(format!("Talk {action}: {err:#}")),
        },
    }
}

/// The Talk tool's `inbox` answer.
pub(crate) fn inbox_text(me: &Binding) -> String {
    let items = me.store.inbox(&me.name);
    // Records that do not prove local authorship never reach an agent,
    // not even as text: only that they exist.
    let unverified = me.store.read(|f| f.unverified.len());
    let note = if unverified == 0 {
        String::new()
    } else {
        format!("\n({unverified} record{} in the repository's Talk file {} not signed on this machine: not from anyone on Talk, never delivered or acted on; the user reviews them in /inbox.)", if unverified == 1 { "" } else { "s" }, if unverified == 1 { "is" } else { "are" })
    };
    if items.is_empty() {
        return format!("Your inbox is empty: nothing is addressed to you.{note}");
    }
    let lines: Vec<String> = me.store.read(|f| items.iter().map(|i| super::deliver::item_line(f, i)).collect());
    format!("{} unacked, oldest first:\n{}\nAck what you handled (Talk ack ids=[…]).{note}", items.len(), lines.join("\n"))
}

fn read(me: &Binding, input: &Value) -> Result<String> {
    let id = num(input, "thread").or_else(|| num(input, "id")).ok_or_else(|| anyhow!("read needs 'thread'"))?;
    let thread = me.store.message(id).map(|m| m.thread).unwrap_or(id);
    let (t, msgs) = me.store.thread(thread).ok_or_else(|| anyhow!("no thread t{thread}"))?;
    let before = num(input, "before").unwrap_or(MsgId::MAX);
    let older: Vec<&Message> = msgs.iter().filter(|m| m.id < before).collect();
    let shown = &older[older.len().saturating_sub(20)..];
    let mut out = format!(
        "t{} «{}» #{} · started by @{} · {}{}\n",
        t.id,
        t.title.clone().unwrap_or_default(),
        t.channel,
        t.started_by,
        if t.is_open() { "open" } else { "closed" },
        t.waiting_on.as_ref().map(|(w, what)| format!(" · waiting on @{w} for {what}")).unwrap_or_default()
    );
    if shown.len() < msgs.len() {
        out.push_str(&format!("showing {} of {}; older: Talk read thread={} before={}\n", shown.len(), msgs.len(), t.id, shown.first().map(|m| m.id).unwrap_or(0)));
    }
    for m in shown {
        let data = m.data.as_ref().map(|d| format!(" ({})", d.label())).unwrap_or_default();
        out.push_str(&format!("m{} {} @{}{data}: {}\n", m.id, crate::mission::clock(&m.at), m.author, super::escape(&m.text)));
        if let Some(Data::Handoff { did, concerns, deviations, findings, file, commits, .. }) = &m.data {
            out.push_str(&format!("  did: {}\n", super::escape(did)));
            for (k, v) in [("concerns", concerns), ("deviations", deviations), ("findings", findings)] {
                if !v.is_empty() {
                    out.push_str(&format!("  {k}: {}\n", super::escape(v)));
                }
            }
            if !commits.is_empty() {
                out.push_str(&format!("  commits: {}\n", commits.join(", ")));
            }
            if !file.is_empty() {
                out.push_str(&format!("  file: {file}\n"));
            }
        }
    }
    let newest = msgs.last().map(|m| m.id).unwrap_or(t.id);
    let _ = me.store.ack_thread(&me.name, t.id);
    out.push_str(&format!("To reply: Talk post reply_to={newest} seen={newest}. Read acks the thread for you."));
    Ok(out)
}

/// `"@steward for the schema"` → (steward, the schema).
pub fn parse_waiting(raw: &str, fallback: &str) -> Option<(String, String)> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let rest = raw.trim_start_matches("waiting on").trim();
    if let Some(stripped) = rest.strip_prefix('@') {
        let (who, what) = stripped.split_once(char::is_whitespace).unwrap_or((stripped, ""));
        let what = what.trim().trim_start_matches("for ").trim();
        return Some((who.trim_end_matches([':', ',']).to_string(), if what.is_empty() { "a reply".to_string() } else { what.to_string() }));
    }
    Some((fallback.to_string(), rest.to_string()))
}

/// Specialists named in `to` get an identity the first time (brought in by
/// the poster), so a mention reaches them and can start them.
fn ensure_specialists(ctx: &ToolContext, me: &Binding, to: &[String]) {
    for name in to {
        let name = name.trim_start_matches('@');
        let singular = name.strip_suffix('s').unwrap_or(name);
        for candidate in [name, singular] {
            if me.store.identity(candidate).is_some() {
                break;
            }
            if let Some(def) = ctx.runtime.kinds().get(candidate) {
                let mut ident = Identity::agent(candidate, &def.description, &me.name);
                ident.specialist = def.name.clone();
                ident.roles = if def.role.is_empty() { Vec::new() } else { vec![def.role.clone()] };
                ident.scope = def.scope.clone();
                let _ = me.store.join(ident);
                break;
            }
        }
    }
}

fn default_channel(ctx: &ToolContext) -> String {
    match ctx.state.org.assignment(&ctx.session_id) {
        Some(a) if !a.task.is_empty() => format!("task:{}", a.task),
        _ => match crate::org::active(&ctx.state) {
            Some(org) => format!("org:{}", org.id),
            None => "mission".to_string(),
        },
    }
}

fn post(ctx: &ToolContext, me: &Binding, input: &Value) -> Result<String> {
    if input.get("handoff").is_some_and(Value::is_object) {
        return handoff(ctx, me, input);
    }
    if input.get("proposal").is_some_and(Value::is_object) {
        return proposal(ctx, me, input);
    }
    let text = s(input, "text");
    if text.is_empty() {
        bail!("post needs 'text': one concrete ask, answer or report");
    }
    let to = list(input, "to");
    ensure_specialists(ctx, me, &to);
    let reply_to = num(input, "reply_to").or_else(|| num(input, "thread"));
    if reply_to.is_none() && to.is_empty() && super::mention_words(&text).is_empty() {
        bail!("a new thread needs 'to': whom you ask (a name such as steward, a worker w-T3, a specialist, or a group such as @reviewers)");
    }
    let fallback = to.first().cloned().unwrap_or_else(|| STEWARD.to_string());
    let posted = me.store.post(Post {
        author: me.name.clone(),
        channel: default_channel(ctx),
        text,
        to,
        reply_to,
        seen: num(input, "seen"),
        title: Some(s(input, "title")).filter(|t| !t.is_empty()),
        close: input.get("close").and_then(Value::as_bool).unwrap_or(false),
        waiting_on: parse_waiting(&s(input, "waiting_on"), &fallback),
        ..Default::default()
    })?;
    let m = &posted.msg;
    let mut out = format!("Posted m{} in t{}", m.id, m.thread);
    if !m.mentions.is_empty() {
        out.push_str(&format!(" to {}", m.mentions.iter().map(|n| format!("@{n}")).collect::<Vec<_>>().join(", ")));
    }
    out.push('.');
    let (pending, refused): (Vec<&String>, Vec<&String>) = posted.unknown_mentions.iter().partition(|n| m.mentions.contains(n));
    if !pending.is_empty() {
        out.push_str(&format!(" Not on Talk yet: {} (each gets it when it joins; check the name if it should be on Talk already).", pending.iter().map(|n| format!("@{n}")).collect::<Vec<_>>().join(", ")));
    }
    if !refused.is_empty() {
        out.push_str(&format!(" Not names (left as text, nobody was told): {}.", refused.iter().map(|n| n.as_str()).collect::<Vec<_>>().join(", ")));
    }
    let closed = input.get("close").and_then(Value::as_bool).unwrap_or(false);
    if closed {
        out.push_str(" The thread is closed; any reply reopens it.");
    } else if reply_to.is_none() {
        out.push_str(" Keep working on what the answer does not block; the reply arrives in your inbox.");
    }
    let unacked: Vec<MsgId> = me.store.inbox(&me.name).iter().map(|i| i.msg.id).collect();
    if !unacked.is_empty() {
        out.push_str(&format!(" Ack what you handled (Talk ack ids={unacked:?})."));
    }
    Ok(out)
}

fn ack(me: &Binding, input: &Value) -> Result<String> {
    let mut list = ids(input);
    if list.is_empty() {
        if let Some(thread) = num(input, "thread") {
            me.store.ack_thread(&me.name, thread)?;
            return Ok(format!("Acked t{thread}."));
        }
        bail!("ack needs 'ids' (the m… numbers you handled) or 'thread'");
    }
    list.sort();
    list.dedup();
    let mut done = Vec::new();
    for id in &list {
        me.store.ack(&me.name, *id)?;
        done.push(format!("m{id}"));
    }
    let left = me.store.inbox(&me.name).len();
    Ok(format!("Acked {}.{}", done.join(", "), if left > 0 { format!(" {left} still unacked.") } else { " Your inbox is empty.".to_string() }))
}

fn close(me: &Binding, input: &Value, action: &str) -> Result<String> {
    let id = num(input, "thread").or_else(|| num(input, "id")).ok_or_else(|| anyhow!("{action} needs 'thread'"))?;
    let thread = me.store.message(id).map(|m| m.thread).unwrap_or(id);
    if action == "close" {
        me.store.close(thread, &me.name)?;
        Ok(format!("Closed t{thread}. Any reply reopens it."))
    } else {
        me.store.reopen(thread, &me.name)?;
        Ok(format!("Reopened t{thread}."))
    }
}

fn search(me: &Binding, input: &Value) -> Result<String> {
    let query = s(input, "query");
    let query = if query.is_empty() { s(input, "text") } else { query };
    if query.is_empty() {
        bail!("search needs 'query'");
    }
    let hits = me.store.search(&query, 8);
    if hits.is_empty() {
        return Ok(format!("Nothing on Talk matches \"{query}\": ask."));
    }
    let lines: Vec<String> = hits.iter().map(|(m, snippet)| format!("m{} t{} @{}: {}", m.id, m.thread, m.author, super::escape(&super::store::clip(if snippet.is_empty() { &m.text } else { snippet }, 200)))).collect();
    Ok(format!("{}\nRead a thread with Talk read thread=<t>.", lines.join("\n")))
}

async fn wait(ctx: &ToolContext, me: &Binding, input: &Value) -> ToolOutcome {
    // Wake on anything this run has not been given yet: a message posted
    // while this call was being decided must not be slept through.
    let run = super::deliver::run_id(&ctx.session_id);
    let after = me.store.read(|f| f.deliveries.iter().filter(|((w, _), d)| *w == me.name && d.runs.contains(&run)).map(|((_, m), _)| *m).max().unwrap_or(0));
    let reason = s(input, "reason");
    let reason = if reason.is_empty() { "a reply on Talk".to_string() } else { reason };
    let call = json!({
        "condition": {"type": "mention", "who": me.name, "store": me.store.dir.display().to_string(), "after": after},
        "reason": reason,
        "then": "park",
    });
    crate::daemon::wake::wait_tool(ctx, &call).await
}

/// Resolve proof the way the Board does.
fn proof(ctx: &ToolContext, input: &Value) -> (Vec<String>, bool) {
    let (evidence, untrusted, problems) = crate::org::resolve_proof(ctx, input.get("proof").unwrap_or(&Value::Null));
    let mut labels: Vec<String> = evidence.iter().map(|e| e.label()).collect();
    labels.extend(problems.iter().map(|p| format!("unconfirmed: {p}")));
    (labels, untrusted)
}

fn finding(ctx: &ToolContext, me: &Binding, input: &Value) -> Result<String> {
    let (labels, untrusted) = proof(ctx, input);
    let paths = list(input, "paths");
    let m = super::post_finding(&me.store, &me.name, &s(input, "text"), &s(input, "kind"), &paths, &labels, untrusted || ctx.state.memory.tainted())?;
    let reach = me.store.read(|f| {
        f.identities.values().filter(|i| i.name != me.name && !i.scope.is_empty() && super::overlaps(&paths, &i.scope)).map(|i| format!("@{}", i.name)).collect::<Vec<_>>()
    });
    Ok(format!(
        "Finding m{} posted for {}. It is a one-way fact, not a question: no reply comes back.",
        m.id,
        if reach.is_empty() { "whoever works on those files next".to_string() } else { reach.join(", ") }
    ))
}

fn handoff(ctx: &ToolContext, me: &Binding, input: &Value) -> Result<String> {
    let h = &input["handoff"];
    let org = crate::org::active(&ctx.state).ok_or_else(|| anyhow!("a handoff belongs to an organization's task; no organization is running"))?;
    let assignment = ctx.state.org.assignment(&ctx.session_id);
    let task_id = match (s(h, "task"), &assignment) {
        (t, _) if !t.is_empty() => t,
        (_, Some(a)) if !a.task.is_empty() => a.task.clone(),
        _ => bail!("handoff needs 'task' (the board task you worked on)"),
    };
    let task = crate::org::board::get(&org.path(), &task_id).ok_or_else(|| anyhow!("no task '{task_id}' on the board"))?;
    let did = s(h, "did");
    if did.is_empty() {
        bail!("handoff needs 'did': what you did, with paths, commands and commits");
    }
    let (labels, _) = proof(ctx, h);
    let mut commits = list(h, "commits");
    if let Some(head) = crate::org::worktree::head_commit(&ctx.cwd) {
        if ctx.cwd.starts_with(org.path()) && !commits.contains(&head) {
            commits.push(head);
        }
    }
    let path = match &assignment {
        Some(a) if a.task == task.id && !a.handoff.as_os_str().is_empty() => a.handoff.clone(),
        _ => crate::org::handoff_dir(&org.path()).join(format!("{}.md", task.id)),
    };
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let (concerns, deviations, findings) = (s(h, "concerns"), s(h, "deviations"), s(h, "findings"));
    let mut text = crate::org::dispatch::handoff_text(&task, &me.name, &did, &concerns, &deviations, &findings, &labels, "written by the worker");
    if !commits.is_empty() {
        text.push_str(&format!("## Commits\n{}\n", commits.join("\n")));
    }
    std::fs::write(&path, crate::security::secrets::redact_persisted(&text).as_ref())?;
    let reply_to = num(input, "reply_to").or_else(|| super::task_thread(&me.store, &task.id));
    let parent = me.store.identity(&me.name).map(|i| i.brought_in_by).filter(|b| !b.is_empty()).unwrap_or_else(|| STEWARD.to_string());
    let waiting = parse_waiting(&s(input, "waiting_on"), &parent);
    let close = waiting.is_none();
    let summary = super::store::clip(&did, 240);
    let posted = me.store.post(Post {
        author: me.name.clone(),
        channel: format!("task:{}", task.id),
        text: format!("{} handoff: {summary}", task.id),
        to: vec![parent.clone()],
        reply_to,
        seen: me.store.read(|f| reply_to.and_then(|r| f.messages.get(&r).map(|m| m.thread)).and_then(|t| f.threads.get(&t)).and_then(|t| t.messages.last().copied())),
        data: Some(Data::Handoff { task: task.id.clone(), did, concerns, deviations, findings, evidence: labels, file: path.display().to_string(), commits }),
        title: reply_to.is_none().then(|| format!("{} {}", task.id, task.title)),
        close,
        waiting_on: waiting,
        ..Default::default()
    })?;
    Ok(format!(
        "Handoff for {} posted as m{} in t{} for @{parent} (the long form is {}){}. End with a one-line summary.",
        task.id,
        posted.msg.id,
        posted.msg.thread,
        path.display(),
        if close { "; the thread is closed" } else { "; the thread stays open for the pending item" }
    ))
}

fn proposal(ctx: &ToolContext, me: &Binding, input: &Value) -> Result<String> {
    let p = &input["proposal"];
    crate::org::active(&ctx.state).ok_or_else(|| anyhow!("ledger proposals belong to an organization; none is running"))?;
    let kind = crate::org::ledger::parse_kind(&s(p, "kind"))?;
    let text = s(p, "text");
    if text.is_empty() {
        bail!("a proposal needs 'text'");
    }
    let task = ctx.state.org.assignment(&ctx.session_id).map(|a| a.task).unwrap_or_default();
    let reply_to = num(input, "reply_to").or_else(|| if task.is_empty() { None } else { super::task_thread(&me.store, &task) });
    let seen = me.store.read(|f| reply_to.and_then(|r| f.messages.get(&r)).and_then(|m| f.threads.get(&m.thread)).and_then(|t| t.messages.last().copied()));
    let steward = steward_over(me);
    let posted = me.store.post(Post {
        author: me.name.clone(),
        channel: default_channel(ctx),
        text: format!("Proposal ({kind}): {}", super::store::clip(&text, 300)),
        to: vec![steward.clone()],
        reply_to,
        seen,
        data: Some(Data::Proposal { kind, text, proof: p.get("proof").cloned().or_else(|| input.get("proof").cloned()).unwrap_or(Value::Null), task }),
        actions: vec![
            Action { id: "promote".into(), label: "Promote to the ledger".into(), for_: vec![steward.clone()] },
            Action { id: "dismiss".into(), label: "Dismiss".into(), for_: vec![steward.clone()] },
        ],
        ..Default::default()
    })?;
    Ok(format!("Proposed as m{} for the steward to promote or dismiss; it is not in the ledger yet, so others do not rely on it until then.", posted.msg.id))
}

async fn press(ctx: &ToolContext, me: &Binding, input: &Value) -> Result<String> {
    let id = num(input, "id").or_else(|| ids(input).first().copied()).ok_or_else(|| anyhow!("press needs 'id' (the message) and 'choice'"))?;
    let choice = s(input, "choice");
    if choice.is_empty() {
        bail!("press needs 'choice' (one of the message's actions)");
    }
    let m = me.store.message(id).ok_or_else(|| anyhow!("no message m{id}"))?;
    // Promotion checks run before the press is recorded: a refused promote
    // leaves the proposal pending.
    if let Some(Data::Proposal { kind, text, proof, task }) = &m.data {
        let org = crate::org::active(&ctx.state).ok_or_else(|| anyhow!("no organization is running"))?;
        let proposal = crate::org::ledger::Proposal { id: format!("m{id}"), kind: kind.clone(), text: text.clone(), proof: proof.clone(), by: m.author.clone(), task: task.clone(), at: m.at.clone() };
        let pressed = me.store.read(|f| f.pressed.get(&id).cloned());
        if let Some((done, who, _)) = pressed {
            bail!("m{id} was already resolved: {who} pressed '{done}'");
        }
        let result = match choice.to_ascii_lowercase().as_str() {
            "promote" => crate::org::promote_proposal(ctx, &org, &proposal, input)?,
            "dismiss" => format!("Dismissed m{id} ({kind}): {}", super::store::clip(text, 120)),
            other => bail!("a proposal is promoted or dismissed, not '{other}'"),
        };
        me.store.press(id, &choice, &me.name)?;
        super::post_resolved(&me.store, &m, &choice, &result, false)?;
        let _ = crate::tools::persist_state(ctx);
        return Ok(result);
    }
    me.store.press(id, &choice, &me.name)?;
    Ok(format!("Pressed '{choice}' on m{id}."))
}
