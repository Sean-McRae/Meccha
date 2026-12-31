//! The human's inbox, rendered: one overview (what is for you, what agents
//! are doing, who is around) and one thread view with cards for typed
//! messages (a question with its options and countdown, a decision with its
//! votes, rejected options, door and blast radius, a held action with
//! approve and deny). Pure: the REPL and `meccha talk` paint the lines.

use super::model::*;
use super::store::{clip, Folded, Store};

/// How a line is painted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Heading,
    Text,
    Muted,
    Accent,
    Warning,
    Success,
    /// Exactly what would run.
    Code,
}

pub type Line = (Tone, String);

/// One thread in the overview.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub thread: ThreadId,
    /// `?` question, `!` held, `✓` decision, `→` ask, `·` other.
    pub glyph: &'static str,
    pub title: String,
    pub detail: String,
    /// Unacked items for the reader in it.
    pub unread: usize,
    /// It waits on the reader: a question to answer, an action to decide,
    /// an ask. Otherwise it is there to look at (a decision made without
    /// them, a report).
    pub needs_you: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Overview {
    /// Threads with something addressed to the reader, newest first.
    pub for_you: Vec<Row>,
    /// Other open threads, newest first (agents' asks, task threads).
    pub activity: Vec<Row>,
    /// Agents with a session: (name, presence, what they wait on).
    pub agents: Vec<(String, Presence, String)>,
    /// Records that do not prove local authorship: shown, never acted on.
    pub unverified: Vec<super::store::Unverified>,
}

impl Overview {
    pub fn is_empty(&self) -> bool {
        self.for_you.is_empty() && self.activity.is_empty() && self.agents.is_empty() && self.unverified.is_empty()
    }
    /// `2 need you · 1 to review`, `nothing for you`: the counts, named as
    /// the footer names them.
    pub fn summary(&self) -> String {
        let needs = self.needs_you();
        let review = self.for_you.len() - needs;
        let mut parts = Vec::new();
        if needs > 0 {
            parts.push(format!("{needs} need{} you", if needs == 1 { "s" } else { "" }));
        }
        if review > 0 {
            parts.push(format!("{review} to review"));
        }
        if parts.is_empty() { "nothing for you".to_string() } else { parts.join(" · ") }
    }
    pub fn needs_you(&self) -> usize {
        self.for_you.iter().filter(|r| r.needs_you).count()
    }
    /// Rows in picker order (for you first).
    pub fn rows(&self) -> Vec<&Row> {
        self.for_you.iter().chain(self.activity.iter()).collect()
    }
}

fn glyph_of(data: &Option<Data>) -> &'static str {
    match data {
        Some(Data::Ask { .. }) => "?",
        Some(Data::Held { .. }) => "!",
        Some(Data::Decision { .. }) => "✓",
        Some(Data::Handoff { .. }) => "⎿",
        Some(Data::Proposal { .. }) => "+",
        Some(Data::Failure { .. }) => "✗",
        Some(Data::Finding { .. }) => "◆",
        _ => "→",
    }
}

fn title_of(f: &Folded, t: &ThreadState) -> String {
    if let Some(title) = &t.title {
        return title.clone();
    }
    f.messages.get(&t.id).map(|m| clip(&m.text, 60)).unwrap_or_default()
}

/// What a question still waits for: `likely Postgres in 4m`.
pub fn countdown(q: &crate::mission::PendingQuestion) -> String {
    match q.status.as_str() {
        "answered" => format!("answered: {}", q.answer),
        "decided" => format!("decided: {}", q.decision),
        "assumed" if q.default.is_empty() => "the agent chose".to_string(),
        "assumed" => format!("assumed: {}", q.default),
        "moot" => "no longer needed".to_string(),
        _ => q.outlook(),
    }
}

/// A question as it stands: the mission's own record when the caller has
/// it, and answered as soon as the human replied in its thread.
fn current(f: &Folded, thread: ThreadId, question: &crate::mission::PendingQuestion, live_questions: &[crate::mission::PendingQuestion]) -> crate::mission::PendingQuestion {
    let mut q = live_questions.iter().find(|q| q.id == question.id && q.asked_at == question.asked_at).unwrap_or(question).clone();
    if q.is_pending() {
        if let Some(answer) = f.threads.get(&thread).and_then(|t| f.answer_in(t)) {
            q.status = "answered".into();
            q.answer = answer;
        } else if f.threads.get(&thread).is_some_and(|t| t.closed.is_some()) {
            q.status = "moot".into();
        }
    }
    q
}

/// The freshest state of a thread's typed top message: a question's
/// status comes from the mission when the caller has it.
fn row_detail(f: &Folded, t: &ThreadState, reader: &str, live_questions: &[crate::mission::PendingQuestion]) -> String {
    let top = f.messages.get(&t.id);
    let last = t.messages.iter().rev().filter_map(|m| f.messages.get(m)).find(|m| !matches!(m.data, Some(Data::Nudge)));
    let mut parts: Vec<String> = Vec::new();
    match top.and_then(|m| m.data.as_ref()) {
        Some(Data::Ask { question }) => {
            parts.push(countdown(&current(f, t.id, question, live_questions)));
        }
        Some(Data::Held { action }) => {
            parts.push(match f.pressed.get(&t.id) {
                Some((a, by, _)) => format!("{} by {}", past(a), person(by)),
                None if action.status != "pending" && !action.status.is_empty() => action.status.clone(),
                None => "[Approve] [Deny]".to_string(),
            });
        }
        _ => {}
    }
    // A decision in the thread.
    if let Some(d) = t.messages.iter().rev().filter_map(|m| f.messages.get(m)).find(|m| matches!(m.data, Some(Data::Decision { .. }))) {
        if let Some(Data::Decision { record }) = &d.data {
            let state = match f.pressed.get(&d.id) {
                Some((a, _, _)) if a == "keep" => "kept".to_string(),
                Some((a, _, _)) => format!("overruled → {a}"),
                None if !record.overruled.is_empty() => format!("overruled → {}", record.overruled),
                None => "[Keep] [Overrule]".to_string(),
            };
            parts.retain(|p| !p.starts_with("deciding") && !p.starts_with("decided"));
            parts.push(format!("{} {} ({}) · {state}", record.id, record.decision, record.method));
        }
    }
    if let Some((who, what)) = &t.waiting_on {
        if who != reader || parts.is_empty() {
            parts.push(format!("waiting on @{who} for {}", clip(what, 40)));
        }
    }
    if let Some(m) = last {
        let who = if m.author == reader { "you".to_string() } else { format!("@{}", m.author) };
        if parts.is_empty() {
            parts.push(format!("{who}: {}", clip(&crate::mission::said(&m.text), 70)));
        } else {
            parts.push(who);
        }
        parts.push(crate::mission::clock(&m.at));
    }
    if t.closed.is_some() {
        parts.push("closed".into());
    }
    let channel = if t.channel.is_empty() || t.channel == "general" { String::new() } else { format!("#{} · ", t.channel) };
    format!("{channel}{}", parts.join(" · "))
}

/// The overview for `reader` (the human: [`YOU`]). `live_questions` are the
/// running mission's questions, for fresh countdowns.
pub fn overview(store: &Store, reader: &str, live_questions: &[crate::mission::PendingQuestion]) -> Overview {
    let mut o = overview_raw(store, reader, live_questions);
    for row in o.for_you.iter_mut().chain(o.activity.iter_mut()) {
        row.title = shown(&row.title);
        row.detail = shown(&row.detail);
    }
    for (_, _, waiting) in o.agents.iter_mut() {
        *waiting = shown(waiting);
    }
    for r in o.unverified.iter_mut() {
        r.text = shown(&r.text);
    }
    o
}

/// Text as `/inbox` and `meccha talk` show it: secrets as their stand-ins
/// (security, U5), also for what comes from memory rather than the store
/// (live mission questions).
fn shown(text: &str) -> String {
    crate::security::secrets::redact(text).into_owned()
}

fn shown_lines(lines: Vec<Line>) -> Vec<Line> {
    lines.into_iter().map(|(tone, text)| (tone, shown(&text))).collect()
}

fn overview_raw(store: &Store, reader: &str, live_questions: &[crate::mission::PendingQuestion]) -> Overview {
    if !store.exists() {
        return Overview::default();
    }
    store.read(|f| {
        let items = f.inbox(reader, true);
        let mut unread: std::collections::BTreeMap<ThreadId, (usize, bool)> = Default::default();
        for i in &items {
            let e = unread.entry(i.msg.thread).or_default();
            e.0 += 1;
            e.1 |= i.for_you();
        }
        let mut for_you = Vec::new();
        let mut activity = Vec::new();
        for t in f.threads.values().rev() {
            let top = f.messages.get(&t.id);
            let (n, addressed) = unread.get(&t.id).copied().unwrap_or((0, false));
            let waits_on_reader = t.is_open() && t.waiting_on.as_ref().is_some_and(|(w, _)| w == reader);
            let pending_action = t.messages.iter().filter_map(|m| f.messages.get(m)).any(|m| !f.pressed.contains_key(&m.id) && m.actions.iter().any(|a| a.for_.iter().any(|w| w == reader)) && action_live(f, m));
            let row = Row { thread: t.id, glyph: glyph_of(&top.and_then(|m| m.data.clone())), title: title_of(f, t), detail: row_detail(f, t, reader, live_questions), unread: n, needs_you: waits_on_reader };
            if addressed || waits_on_reader || pending_action {
                // What waits on the reader first.
                let at = if waits_on_reader { for_you.iter().take_while(|r: &&Row| r.needs_you).count() } else { for_you.len() };
                for_you.insert(at, row);
            } else if ((t.is_open() && t.channel != "findings") || n > 0) && activity.len() < 12 {
                activity.push(row);
            }
        }
        let mut agents: Vec<(String, Presence, String)> = f
            .identities
            .values()
            .filter(|i| i.kind == Kind::Agent && f.sessions.contains_key(&i.name))
            .map(|i| {
                let waiting = f
                    .threads
                    .values()
                    .rev()
                    .find(|t| t.is_open() && t.started_by == i.name && t.waiting_on.is_some())
                    .and_then(|t| t.waiting_on.as_ref().map(|(w, what)| format!("waiting on @{w} (t{}): {}", t.id, clip(what, 40))))
                    .unwrap_or_default();
                (i.name.clone(), f.presence(&i.name), waiting)
            })
            .collect();
        agents.sort_by_key(|(n, p, _)| (*p != Presence::Working, n.clone()));
        Overview { for_you, activity, agents, unverified: f.unverified.clone() }
    })
}

/// A decision's or held action's buttons are live until someone pressed
/// them or the harness resolved them in the thread.
fn action_live(f: &Folded, m: &Message) -> bool {
    let resolved_after = f.threads.get(&m.thread).is_some_and(|t| t.messages.iter().filter(|id| **id > m.id).filter_map(|id| f.messages.get(id)).any(|r| matches!(r.data, Some(Data::Resolved { .. }))));
    if resolved_after {
        return false;
    }
    match &m.data {
        Some(Data::Held { action }) => action.status.is_empty() || action.status == "pending",
        Some(Data::Decision { record }) => record.overruled.is_empty(),
        _ => true,
    }
}

/// The overview as lines.
pub fn overview_lines(o: &Overview) -> Vec<Line> {
    let mut out: Vec<Line> = Vec::new();
    if o.is_empty() {
        out.push((Tone::Heading, "Inbox".into()));
        out.push((Tone::Muted, "  Nothing yet. Mission questions, decisions made without you and held actions land here, with agents' asks to each other below them.".into()));
        return out;
    }
    out.push((Tone::Heading, format!("Inbox · {}", o.summary())));
    for (title, needs) in [("  Needs you", true), ("  To review", false)] {
        let rows: Vec<&Row> = o.for_you.iter().filter(|r| r.needs_you == needs).collect();
        if rows.is_empty() {
            continue;
        }
        out.push((Tone::Muted, String::new()));
        out.push((Tone::Accent, title.into()));
        for r in rows {
            out.push((Tone::Text, row_line(r)));
        }
    }
    if !o.activity.is_empty() {
        out.push((Tone::Muted, String::new()));
        out.push((Tone::Accent, "  Activity".into()));
        for r in &o.activity {
            out.push((Tone::Muted, row_line(r)));
        }
    }
    if !o.agents.is_empty() {
        out.push((Tone::Muted, String::new()));
        out.push((Tone::Accent, "  Agents".into()));
        for (name, p, waiting) in &o.agents {
            let tone = match p {
                Presence::Unreachable => Tone::Warning,
                Presence::Working => Tone::Text,
                _ => Tone::Muted,
            };
            let mut extra = if waiting.is_empty() { String::new() } else { format!(" · {waiting}") };
            if *p == Presence::Unreachable {
                extra.push_str(&format!(" · /inbox redeliver {name}"));
            }
            out.push((tone, format!("    {} @{name} {}{extra}", p.glyph(), p.label())));
        }
    }
    out.extend(unverified_lines(o));
    out
}

/// The unverified records' section (empty when there are none).
pub fn unverified_lines(o: &Overview) -> Vec<Line> {
    let mut out: Vec<Line> = Vec::new();
    if !o.unverified.is_empty() {
        out.push((Tone::Muted, String::new()));
        out.push((Tone::Warning, format!("  Unverified · {} record{} not signed on this machine", o.unverified.len(), if o.unverified.len() == 1 { "" } else { "s" })));
        out.push((Tone::Muted, "    Text from the repository's files, not from anyone on Talk: never delivered, never acted on.".into()));
        for r in o.unverified.iter().rev().take(8) {
            out.push((Tone::Muted, format!("    {}", unverified_line(r))));
        }
        if o.unverified.len() > 8 {
            out.push((Tone::Muted, format!("    … and {} more", o.unverified.len() - 8)));
        }
        let legacy = o.unverified.iter().any(|r| r.why == super::store::Unsigned::Legacy);
        if legacy {
            out.push((Tone::Muted, "    Written before Talk signed its records? /inbox adopt vouches for them (from your terminal, never an agent's shell).".into()));
        }
    }
    out
}

/// One unverified record, labelled as such (never as its claimed author).
pub fn unverified_line(r: &super::store::Unverified) -> String {
    use super::store::Unsigned;
    let why = match r.why {
        Unsigned::Legacy => "unsigned",
        Unsigned::BadSignature => "signature does not match this store",
        Unsigned::Replayed => "a copy of an earlier record",
    };
    let claimed = if r.claimed.is_empty() { String::new() } else { format!(" claiming @{}", r.claimed) };
    let text = if r.text.is_empty() { String::new() } else { format!(": {}", super::store::clip(&r.text, 160)) };
    format!("· {} ({why}){claimed}{text}", r.kind)
}

/// What a pressed action did, in the past tense.
fn past(action: &str) -> &str {
    match action {
        "approve" | crate::mission::ALWAYS => "approved",
        "deny" => "denied",
        "keep" => "kept",
        other => other,
    }
}

fn person(name: &str) -> String {
    if name == super::YOU { name.to_string() } else { format!("@{name}") }
}

pub fn row_line(r: &Row) -> String {
    let unread = if r.unread > 0 { format!(" ({} new)", r.unread) } else { String::new() };
    format!("    {} t{} {}{unread} · {}", r.glyph, r.thread, r.title, r.detail)
}

/// The picker row for a thread: (label, detail).
pub fn picker_row(r: &Row) -> (String, String) {
    let unread = if r.unread > 0 { format!(" ({} new)", r.unread) } else { String::new() };
    (format!("{} t{} {}{unread}", r.glyph, r.thread, r.title), r.detail.clone())
}

// ───────────────────────────── the thread view ─────────────────────────────

/// A thread with its cards, for `reader`.
pub fn thread_lines(store: &Store, thread: ThreadId, reader: &str, live_questions: &[crate::mission::PendingQuestion]) -> Option<Vec<Line>> {
    thread_lines_raw(store, thread, reader, live_questions).map(shown_lines)
}

fn thread_lines_raw(store: &Store, thread: ThreadId, reader: &str, live_questions: &[crate::mission::PendingQuestion]) -> Option<Vec<Line>> {
    store.read(|f| {
        let t = f.threads.get(&thread)?;
        let mut out: Vec<Line> = Vec::new();
        let mut head = format!("t{} {}", t.id, title_of(f, t));
        if !t.channel.is_empty() {
            head.push_str(&format!(" · #{}", t.channel));
        }
        out.push((Tone::Heading, head));
        let mut status = Vec::new();
        status.push(match &t.closed {
            Some((by, at)) => format!("closed by {} {}", person(by), crate::mission::clock(at)),
            None => "open".into(),
        });
        if let Some((who, what)) = &t.waiting_on {
            status.push(format!("waiting on @{who} for {what}"));
        }
        let followers: Vec<String> = t.followers.iter().map(|n| format!("@{n}")).collect();
        if !followers.is_empty() {
            status.push(followers.join(" "));
        }
        out.push((Tone::Muted, format!("  {}", status.join(" · "))));
        let read = f.read_pos(reader, thread);
        for id in &t.messages {
            let Some(m) = f.messages.get(id) else { continue };
            out.push((Tone::Muted, String::new()));
            let new = if m.id > read && m.author != reader { " · new" } else { "" };
            let kind = m.data.as_ref().map(|d| format!(" · {}", d.label())).unwrap_or_default();
            let to = if m.mentions.is_empty() { String::new() } else { format!(" → {}", m.mentions.iter().map(|n| format!("@{n}")).collect::<Vec<_>>().join(" ")) };
            out.push((if m.by_harness() { Tone::Muted } else { Tone::Accent }, format!("  m{} @{}{to} · {}{kind}{new}", m.id, m.author, crate::mission::clock(&m.at))));
            card(f, m, reader, live_questions, &mut out);
        }
        Some(out)
    })
}

fn push_wrapped(out: &mut Vec<Line>, tone: Tone, indent: &str, text: &str) {
    for line in text.lines() {
        out.push((tone, format!("{indent}{line}")));
    }
}

fn card(f: &Folded, m: &Message, reader: &str, live_questions: &[crate::mission::PendingQuestion], out: &mut Vec<Line>) {
    let ind = "    ";
    match &m.data {
        Some(Data::Ask { question }) => {
            let q = &current(f, m.thread, question, live_questions);
            out.push((Tone::Text, format!("{ind}{} {}", q.id, q.question)));
            for (i, o) in q.options.iter().enumerate() {
                let default = if o.label == q.default { "  (Meccha leans to this)" } else { "" };
                let desc = if o.description.is_empty() { String::new() } else { format!(" — {}", o.description) };
                let undo = match o.reversible {
                    Some(false) => " · hard to undo",
                    _ => "",
                };
                out.push((Tone::Text, format!("{ind}  {}. {}{desc}{undo}{default}", i + 1, o.label)));
            }
            let mut meta = vec![countdown(q)];
            if !q.impact.is_empty() {
                meta.push(format!("impact {}", q.impact));
            }
            meta.push(if q.reversible { "two-way door".into() } else { "one-way door".into() });
            if !q.blast_radius.is_empty() {
                meta.push(format!("blast radius {}", q.blast_radius));
            }
            if !q.blocks.is_empty() {
                meta.push(format!("blocks {}", q.blocks.join(", ")));
            }
            out.push((if q.status == "awaiting_human" { Tone::Warning } else { Tone::Muted }, format!("{ind}{}", meta.join(" · "))));
            if q.is_pending() {
                out.push((Tone::Muted, format!("{ind}Reply with a number, a label or your own answer: /inbox reply t{} <answer>", m.thread)));
            }
        }
        Some(Data::Decision { record }) => {
            out.push((Tone::Text, format!("{ind}{} {} → {} ({})", record.id, record.question, record.decision, record.method)));
            if !record.judge.is_empty() {
                out.push((Tone::Muted, format!("{ind}{}", record.judge)));
            }
            if !record.undo.is_empty() {
                out.push((Tone::Muted, format!("{ind}Undo: {}", record.undo)));
            }
            if !record.advice.is_empty() {
                out.push((Tone::Muted, format!("{ind}{}", crate::mission::decide::advice_line(record))));
            }
            for (i, v) in record.votes.iter().enumerate() {
                let choice = if v.choice.is_empty() { "(no valid choice)" } else { v.choice.as_str() };
                out.push((Tone::Muted, format!("{ind}  adviser {} ({}): {choice} — {}", i + 1, v.model, clip(&v.why, 140))));
            }
            if !record.rejected.is_empty() {
                out.push((Tone::Text, format!("{ind}Rejected:")));
                for r in &record.rejected {
                    out.push((Tone::Muted, format!("{ind}  {} — {}", r.option, clip(&r.why, 160))));
                }
            }
            let mut meta = Vec::new();
            if !record.door.is_empty() {
                meta.push(format!("{} door", record.door));
            }
            if !record.blast_radius.is_empty() {
                meta.push(format!("blast radius {}", record.blast_radius));
            }
            if !record.checkpoint.is_empty() {
                meta.push(format!("checkpoint {}", &record.checkpoint[..record.checkpoint.len().min(10)]));
            }
            if !record.register.is_empty() {
                meta.push(record.register.clone());
            }
            if !meta.is_empty() {
                out.push((Tone::Muted, format!("{ind}{}", meta.join(" · "))));
            }
        }
        Some(Data::Held { action }) => {
            out.push((Tone::Text, format!("{ind}{} {} · {}", action.id, action.tool, action.summary)));
            // The whole call, never only its shortened summary (security,
            // V10): what Approve runs is what the human reads.
            let whole = crate::permissions::permission_target_full(&action.tool, &action.input);
            if !whole.is_empty() && whole != action.summary {
                for (i, line) in whole.lines().enumerate() {
                    out.push((Tone::Code, format!("{ind}{} {line}", if i == 0 { "runs:" } else { "     " })));
                }
            }
            out.push((Tone::Muted, format!("{ind}held because {}", action.reason)));
            if !action.result.is_empty() {
                out.push((Tone::Muted, format!("{ind}{}: {}", action.status, clip(&action.result, 200))));
            }
        }
        Some(Data::Handoff { task, did, concerns, deviations, findings, evidence, file, commits }) => {
            out.push((Tone::Text, format!("{ind}{task} did: {}", clip(did, 300))));
            for (label, v) in [("concerns", concerns), ("deviations", deviations), ("findings", findings)] {
                if !v.is_empty() {
                    out.push((Tone::Muted, format!("{ind}{label}: {}", clip(v, 300))));
                }
            }
            if !commits.is_empty() {
                out.push((Tone::Muted, format!("{ind}commits: {}", commits.join(", "))));
            }
            if !evidence.is_empty() {
                out.push((Tone::Muted, format!("{ind}evidence: {}", evidence.join(", "))));
            }
            if !file.is_empty() {
                out.push((Tone::Muted, format!("{ind}{file}")));
            }
        }
        Some(Data::Proposal { kind, text, task, .. }) => {
            let task = if task.is_empty() { String::new() } else { format!(" ({task})") };
            out.push((Tone::Text, format!("{ind}{kind}{task}: {}", clip(text, 300))));
        }
        Some(Data::Finding { kind, paths, evidence, untrusted }) => {
            let trust = if *untrusted { " · untrusted" } else { "" };
            out.push((Tone::Text, format!("{ind}{kind} · {}{trust}", paths.join(", "))));
            push_wrapped(out, Tone::Text, ind, &crate::mission::said(&m.text));
            if !evidence.is_empty() {
                out.push((Tone::Muted, format!("{ind}evidence: {}", evidence.join(", "))));
            }
            return;
        }
        _ => {}
    }
    if !matches!(m.data, Some(Data::Ask { .. } | Data::Decision { .. } | Data::Held { .. })) || m.data.is_none() {
        push_wrapped(out, if m.by_harness() { Tone::Muted } else { Tone::Text }, ind, &crate::mission::said(&m.text));
    }
    if !m.actions.is_empty() {
        match f.pressed.get(&m.id) {
            Some((a, by, at)) => out.push((Tone::Success, format!("{ind}{a} · pressed by @{by} {}", crate::mission::clock(at)))),
            None if !action_live(f, m) => out.push((Tone::Muted, format!("{ind}resolved"))),
            None => {
                let mine = m.actions.iter().any(|a| a.for_.iter().any(|w| w == reader));
                let buttons: Vec<String> = m.actions.iter().map(|a| format!("[{}]", a.label)).collect();
                let hint = if mine { format!(" · /inbox press m{} <{}>", m.id, m.actions.iter().map(|a| a.id.as_str()).collect::<Vec<_>>().join("|")) } else { format!(" · for {}", m.actions[0].for_.iter().map(|n| format!("@{n}")).collect::<Vec<_>>().join(" ")) };
                out.push((if mine { Tone::Warning } else { Tone::Muted }, format!("{ind}{}{hint}", buttons.join(" "))));
            }
        }
    }
}

/// Paint lines for a terminal (plain when `color` is off), wrapped at
/// `width` columns (0: no wrapping) under their own indent.
pub fn paint(lines: &[Line], width: usize, color: bool) -> String {
    use crate::theme;
    let mut out = String::new();
    for (tone, text) in lines {
        let indent = text.chars().take_while(|c| *c == ' ').count();
        let body = &text[indent..];
        let parts = if width > indent + 20 && unicode_width::UnicodeWidthStr::width(text.as_str()) > width {
            theme::wrap_plain(body, width.saturating_sub(indent + 2))
        } else {
            vec![body.to_string()]
        };
        // A row that starts with a glyph hangs its continuation past it.
        let hang = body.split_whitespace().next().is_some_and(|w| w.chars().count() == 1);
        for (i, part) in parts.iter().enumerate() {
            let pad = " ".repeat(if i == 0 { indent } else if hang { indent + 2 } else { indent });
            let painted = match tone {
                Tone::Heading => theme::paint_bold(theme::BRAND, part, color),
                Tone::Text | Tone::Code => theme::paint_hex(theme::TEXT, part, color),
                Tone::Muted => theme::paint_hex(theme::MUTED, part, color),
                Tone::Accent => theme::paint_hex(theme::LAVENDER, part, color),
                Tone::Warning => theme::paint_hex(theme::WARNING, part, color),
                Tone::Success => theme::paint_hex(theme::SUCCESS, part, color),
            };
            out.push_str(&pad);
            out.push_str(&painted);
            out.push('\n');
        }
    }
    out
}

/// Lines as plain text (tests, JSON-less pipes).
pub fn plain(lines: &[Line]) -> String {
    lines.iter().map(|(_, t)| t.as_str()).collect::<Vec<_>>().join("\n")
}
