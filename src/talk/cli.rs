//! `meccha talk`: the store from outside, for people at a shell and for
//! agents Meccha did not start. Every write is one [`Op`]: sent to the
//! daemon when it runs (it is then the single writer for clients), applied
//! here under the store's file lock otherwise. Human-readable output on a
//! terminal, JSON when piped or with `--json`.

use super::model::*;
use super::store::{Moved, Post, Store};
use anyhow::{anyhow, bail, Result};
use clap::{Args, Subcommand};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::io::{IsTerminal as _, Write};
use std::path::Path;

/// One store operation, as sent to the daemon.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Op {
    Post { post: Box<Post> },
    Ack { who: String, msg: MsgId },
    AckThread { who: String, thread: ThreadId },
    Close { who: String, thread: ThreadId },
    Reopen { who: String, thread: ThreadId },
    Join { identity: Identity },
    Redeliver { who: String },
    Press { who: String, msg: MsgId, action: String },
    Subscribe { who: String, channel: String, on: bool },
    /// The user vouches for the unverified records now in the log.
    Adopt { who: String },
}

/// The text of a refused reply, with the replies the poster missed.
pub fn moved_text(err: &anyhow::Error) -> Option<String> {
    let moved = err.downcast_ref::<Moved>()?;
    let lines: Vec<String> = moved.replies.iter().map(|m| format!("m{} @{}: {}", m.id, m.author, super::store::clip(&m.text, 400))).collect();
    let newest = moved.replies.last().map(|m| m.id).unwrap_or(0);
    // The same refusal an agent's Talk tool gives, in this command's own words.
    let text = moved.to_string().replace(&format!("with seen={newest}"), &format!("with --seen {newest}"));
    Some(format!("Not posted. {text}\n{}", lines.join("\n")))
}

/// Apply `op` to `store` here (the daemon calls this for its clients).
pub fn apply(store: &Store, op: Op) -> Result<Value> {
    Ok(match op {
        Op::Post { post } => match store.post(*post) {
            Ok(posted) => serde_json::to_value(posted)?,
            Err(e) => match moved_text(&e) {
                Some(text) => bail!("{text}"),
                None => return Err(e),
            },
        },
        Op::Ack { who, msg } => json!({"thread": store.ack(&who, msg)?}),
        Op::AckThread { who, thread } => {
            store.ack_thread(&who, thread)?;
            json!({"thread": thread})
        }
        Op::Close { who, thread } => {
            store.close(thread, &who)?;
            json!({"thread": thread, "closed": true})
        }
        Op::Reopen { who, thread } => {
            store.reopen(thread, &who)?;
            json!({"thread": thread, "closed": false})
        }
        Op::Join { identity } => {
            let name = identity.name.clone();
            store.join(identity)?;
            json!({"joined": name})
        }
        Op::Redeliver { who } => json!({"redelivered": store.redeliver(&who)?}),
        Op::Adopt { who } => {
            if who != YOU {
                bail!("only @{YOU} vouches for records (got @{who})");
            }
            json!({"adopted": store.adopt(&who)?})
        }
        Op::Press { who, msg, action } => {
            let m = store.press(msg, &action, &who)?;
            json!({"pressed": action, "msg": m.id, "thread": m.thread})
        }
        Op::Subscribe { who, channel, on } => {
            store.subscribe(&who, &channel, on)?;
            json!({"channel": channel, "on": on})
        }
    })
}

/// Who `op` acts as.
pub fn acts_as(op: &Op) -> &str {
    match op {
        Op::Post { post } => &post.author,
        Op::Join { identity } => &identity.name,
        Op::Ack { who, .. }
        | Op::AckThread { who, .. }
        | Op::Close { who, .. }
        | Op::Reopen { who, .. }
        | Op::Redeliver { who }
        | Op::Adopt { who }
        | Op::Press { who, .. }
        | Op::Subscribe { who, .. } => who,
    }
}

/// A shell inside a Meccha session (an agent's Bash, `MECCHA_SESSION_ID`
/// set) never acts as the human: answers, approvals, overrules and acks
/// are the user's own, the same rule as the daemon's steer tagging and
/// bypass refusal. Other names are fine (an outside agent posts as itself).
pub fn refuse_as_human_from(op: &Op, agent_session: Option<&str>) -> Result<()> {
    match agent_session {
        Some(session) if acts_as(op) == YOU => bail!(
            "Refused: a shell inside Meccha session {session} cannot act as @{YOU} on Talk (answers, approvals and acks are the user's own). Use /inbox in the terminal, or post as another name with --as."
        ),
        _ => Ok(()),
    }
}

/// Apply `op` through the daemon when it runs (`state_dir`), here
/// otherwise.
pub fn call(store: &Store, op: Op, state_dir: Option<&Path>) -> Result<Value> {
    let session = crate::security::daemon_guard::own_agent_session();
    refuse_as_human_from(&op, session.as_deref())?;
    if let Some(state) = state_dir {
        if crate::daemon::client::running(state) {
            let answer = crate::daemon::client::request(state, &json!({"op": "talk", "dir": store.dir.display().to_string(), "call": op}))?;
            return Ok(answer.get("result").cloned().unwrap_or(Value::Null));
        }
    }
    apply(store, op)
}

// ───────────────────────────── arguments ─────────────────────────────

#[derive(Args, Debug, Clone)]
pub struct TalkArgs {
    #[command(subcommand)]
    pub action: TalkAction,
    /// Who you speak as [default: you, the human]
    #[arg(long = "as", global = true, value_name = "NAME")]
    pub who: Option<String>,
    /// Print machine-readable JSON (the default when piped)
    #[arg(long, global = true)]
    pub json: bool,
}

#[derive(Subcommand, Debug, Clone)]
pub enum TalkAction {
    /// What is waiting for you, and what agents are doing
    Inbox {
        /// Include items given up as undelivered
        #[arg(long)]
        all: bool,
    },
    /// Read a thread (and ack it)
    Read {
        /// Thread or message id (t12, m12 or 12)
        thread: String,
        /// Read without acking
        #[arg(long = "no-ack")]
        no_ack: bool,
    },
    /// Start a thread or reply in one
    Post {
        /// The message (`@name` words address people too)
        #[arg(required = true, num_args = 1..)]
        text: Vec<String>,
        /// Who it is addressed to (comma-separated names or groups)
        #[arg(long, value_delimiter = ',')]
        to: Vec<String>,
        /// Reply in this thread or to this message
        #[arg(long = "reply-to", value_name = "ID")]
        reply_to: Option<String>,
        /// The last message you saw in the thread (agents only)
        #[arg(long, value_name = "ID")]
        seen: Option<String>,
        /// A title for a new thread
        #[arg(long)]
        title: Option<String>,
        /// The channel of a new thread [default: general]
        #[arg(long)]
        channel: Option<String>,
        /// Close the thread with this message
        #[arg(long)]
        close: bool,
    },
    /// Ack messages you handled
    Ack {
        #[arg(required = true, num_args = 1..)]
        ids: Vec<String>,
    },
    /// Close a thread
    Close { thread: String },
    /// Reopen a closed thread
    Reopen { thread: String },
    /// Wait for new messages and print them as they arrive
    Watch {
        /// Exit after the first message addressed to you
        #[arg(long = "until-mention")]
        until_mention: bool,
        /// Give up after this many seconds (exit code 2)
        #[arg(long, value_name = "SECS")]
        timeout: Option<u64>,
    },
    /// Join the store as an identity (use with --as)
    Join {
        /// What it handles
        #[arg(long, default_value = "")]
        description: String,
        /// Group names it answers to (comma-separated)
        #[arg(long, value_delimiter = ',')]
        roles: Vec<String>,
        /// File globs it works on (findings about them reach it)
        #[arg(long, value_delimiter = ',')]
        scope: Vec<String>,
        /// A person, not an agent (never refused a stale reply)
        #[arg(long)]
        human: bool,
    },
    /// Give an identity's undelivered messages a new run
    Redeliver { name: String },
    /// Search every message
    Search {
        #[arg(required = true, num_args = 1..)]
        query: Vec<String>,
    },
    /// Press an action on a message (approve, deny, keep, an option…)
    Press { msg: String, action: String },
    /// Vouch for records that are not signed on this machine (written
    /// before Talk signed its records, or before the repository moved);
    /// until then they are shown and never acted on
    Adopt {
        /// Without asking (otherwise lists them and asks)
        #[arg(long)]
        yes: bool,
    },
    /// Who is on the store, and their presence
    Who,
}

/// The inbox's `/inbox …` hints, as the commands of this CLI.
fn for_cli(lines: Vec<super::inbox::Line>) -> Vec<super::inbox::Line> {
    let hints = [("/inbox reply ", "talk post --reply-to "), ("/inbox press ", "talk press "), ("/inbox redeliver", "talk redeliver"), ("/inbox adopt", "talk adopt")];
    let program = crate::cli_out::program_name();
    lines.into_iter().map(|(tone, text)| (tone, hints.iter().fold(text, |t, (from, to)| t.replace(from, &format!("{program} {to}"))))).collect()
}

/// `t12`, `m12`, `12`.
pub fn parse_id(raw: &str) -> Result<MsgId> {
    raw.trim().trim_start_matches(['t', 'm', 'T', 'M', '#']).parse().map_err(|_| anyhow!("not a thread or message id: {raw}"))
}

// ───────────────────────────── running ─────────────────────────────

/// `meccha talk …` in project `cwd`. Returns the exit code.
pub async fn run(args: TalkArgs, cwd: &Path, color: bool) -> Result<i32> {
    let store = super::store_for(cwd);
    let json = args.json || !std::io::stdout().is_terminal();
    let state = crate::daemon::state_dir();
    if !json {
        crate::cli_out::begin();
    }
    let mut out = std::io::stdout();
    run_with(&store, args, json, color, Some(&state), &mut out).await
}

/// [`run`] against an explicit store and daemon (tests pass none).
pub async fn run_with(store: &Store, args: TalkArgs, json: bool, color: bool, state: Option<&Path>, out: &mut dyn Write) -> Result<i32> {
    let who = args.who.clone().unwrap_or_else(|| YOU.to_string());
    let width = if json { 0 } else { crate::theme::terminal_width().saturating_sub(2) };
    let emit = |out: &mut dyn Write, value: Value, text: String| -> Result<()> {
        if json {
            writeln!(out, "{}", serde_json::to_string_pretty(&value)?)?;
        } else {
            // Two columns in, as every `meccha` command prints.
            for line in text.lines() {
                writeln!(out, "{}{line}", if line.is_empty() { "" } else { "  " })?;
            }
        }
        Ok(())
    };
    match args.action {
        TalkAction::Inbox { all } => {
            if who == YOU {
                let o = super::inbox::overview(store, YOU, &[]);
                let items = store.read(|f| f.inbox(YOU, all));
                emit(out, json!({"for_you": items.iter().filter(|i| i.for_you()).count(), "unverified": o.unverified.len(), "items": items, "agents": o.agents.iter().map(|(n, p, w)| json!({"name": n, "presence": p, "waiting": w})).collect::<Vec<_>>()}), super::inbox::paint(&for_cli(super::inbox::overview_lines(&o)), width, color))?;
            } else {
                let items = store.read(|f| f.inbox(&who, all));
                let lines: Vec<String> = store.read(|f| items.iter().map(|i| super::deliver::item_line(f, i)).collect());
                let text = if lines.is_empty() { format!("Nothing for @{who}.") } else { lines.join("\n") };
                emit(out, json!({"items": items}), text)?;
            }
        }
        TalkAction::Read { thread, no_ack } => {
            let id = parse_id(&thread)?;
            let thread = store.message(id).map(|m| m.thread).unwrap_or(id);
            let (t, msgs) = store.thread(thread).ok_or_else(|| anyhow!("no thread t{thread}"))?;
            let lines = for_cli(super::inbox::thread_lines(store, thread, &who, &[]).unwrap_or_default());
            if !no_ack {
                call(store, Op::AckThread { who: who.clone(), thread }, state)?;
            }
            emit(out, json!({"thread": t, "messages": msgs}), super::inbox::paint(&lines, width, color))?;
        }
        TalkAction::Post { text, to, reply_to, seen, title, channel, close } => {
            let post = Post {
                author: who.clone(),
                channel: channel.unwrap_or_default(),
                text: text.join(" "),
                to,
                reply_to: reply_to.as_deref().map(parse_id).transpose()?,
                seen: seen.as_deref().map(parse_id).transpose()?,
                title,
                close,
                ..Default::default()
            };
            let value = call(store, Op::Post { post: Box::new(post) }, state)?;
            let posted: super::store::Posted = serde_json::from_value(value.clone())?;
            let mut text = format!("Posted m{} in t{}", posted.msg.id, posted.msg.thread);
            if !posted.msg.mentions.is_empty() {
                text.push_str(&format!(" → {}", posted.msg.mentions.iter().map(|n| format!("@{n}")).collect::<Vec<_>>().join(" ")));
            }
            let (pending, refused): (Vec<&String>, Vec<&String>) = posted.unknown_mentions.iter().partition(|n| posted.msg.mentions.contains(n));
            if !pending.is_empty() {
                text.push_str(&format!("\nNot on this store yet: {} (each gets it when it joins).", pending.iter().map(|n| format!("@{n}")).collect::<Vec<_>>().join(", ")));
            }
            if !refused.is_empty() {
                text.push_str(&format!("\nNot names, nobody was notified: {}.", refused.iter().map(|n| n.as_str()).collect::<Vec<_>>().join(", ")));
            }
            emit(out, value, text)?;
        }
        TalkAction::Ack { ids } => {
            let mut acked = Vec::new();
            for raw in ids {
                let id = parse_id(&raw)?;
                call(store, Op::Ack { who: who.clone(), msg: id }, state)?;
                acked.push(id);
            }
            emit(out, json!({"acked": acked}), format!("Acked {}", acked.iter().map(|i| format!("m{i}")).collect::<Vec<_>>().join(", ")))?;
        }
        TalkAction::Close { thread } => {
            let id = parse_id(&thread)?;
            let value = call(store, Op::Close { who: who.clone(), thread: id }, state)?;
            emit(out, value, format!("Closed t{id}"))?;
        }
        TalkAction::Reopen { thread } => {
            let id = parse_id(&thread)?;
            let value = call(store, Op::Reopen { who: who.clone(), thread: id }, state)?;
            emit(out, value, format!("Reopened t{id}"))?;
        }
        TalkAction::Watch { until_mention, timeout } => return watch(store, &who, until_mention, timeout, json, out).await,
        TalkAction::Join { description, roles, scope, human } => {
            let mut identity = if human { Identity::human(&who) } else { Identity::agent(&who, &description, YOU) };
            identity.description = description;
            identity.roles = roles;
            identity.scope = scope;
            let value = call(store, Op::Join { identity }, state)?;
            emit(out, value, format!("@{who} is on the store · {} talk inbox --as {who} shows what is for it", crate::cli_out::program_name()))?;
        }
        TalkAction::Adopt { yes } => {
            let records = store.unverified();
            if records.is_empty() {
                emit(out, json!({"adopted": 0}), "Every record on this store is signed on this machine · nothing to adopt".to_string())?;
                return Ok(0);
            }
            if !yes {
                let mut text = format!("{} record{} on this store {} not signed on this machine. Adopt them only if you or your agents wrote them here:\n", records.len(), if records.len() == 1 { "" } else { "s" }, if records.len() == 1 { "is" } else { "are" });
                for r in records.iter().take(40) {
                    text.push_str(&format!("  {}\n", super::inbox::unverified_line(r)));
                }
                if records.len() > 40 {
                    text.push_str(&format!("  … and {} more\n", records.len() - 40));
                }
                let text = crate::security::secrets::redact(&text).to_string();
                if json {
                    write!(out, "{text}")?;
                } else {
                    emit(out, Value::Null, text)?;
                }
                if !std::io::stdin().is_terminal() {
                    bail!("`meccha talk adopt` asks first; run it in your terminal, or pass --yes");
                }
                write!(out, "{}Adopt them? [y/N] ", if json { "" } else { "  " })?;
                out.flush()?;
                let mut answer = String::new();
                std::io::stdin().read_line(&mut answer)?;
                if !matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
                    writeln!(out, "{}Left as they are · they stay unverified and are never acted on", if json { "" } else { "  " })?;
                    return Ok(1);
                }
            }
            let value = call(store, Op::Adopt { who: YOU.to_string() }, state)?;
            let n = value.get("adopted").and_then(Value::as_u64).unwrap_or(0);
            emit(out, value, format!("Adopted {n} record{} · they count as written here", if n == 1 { "" } else { "s" }))?;
        }
        TalkAction::Redeliver { name } => {
            let name = name.trim_start_matches('@').to_string();
            let value = call(store, Op::Redeliver { who: name.clone() }, state)?;
            let n = value.get("redelivered").and_then(Value::as_u64).unwrap_or(0);
            let text = if n == 0 { format!("Nothing is undelivered for @{name} · a new message reaches it as usual") } else { format!("@{name}'s next run gets {n} message{} again", if n == 1 { "" } else { "s" }) };
            emit(out, value, text)?;
        }
        TalkAction::Search { query } => {
            let hits = store.search(&query.join(" "), 20);
            let text = if hits.is_empty() {
                "No messages match.".to_string()
            } else {
                hits.iter().map(|(m, snippet)| format!("m{} t{} @{} {}: {}", m.id, m.thread, m.author, crate::mission::clock(&m.at), snippet)).collect::<Vec<_>>().join("\n")
            };
            emit(out, json!({"hits": hits.iter().map(|(m, s)| json!({"msg": m, "snippet": s})).collect::<Vec<_>>()}), text)?;
        }
        TalkAction::Press { msg, action } => {
            let id = parse_id(&msg)?;
            let value = call(store, Op::Press { who: who.clone(), msg: id, action: action.clone() }, state)?;
            emit(out, value, format!("Pressed {action} on m{id} · the mission applies it at its next step"))?;
        }
        TalkAction::Who => {
            let rows: Vec<(Identity, Presence)> = store.read(|f| f.identities.values().map(|i| (i.clone(), f.presence(&i.name))).collect());
            let text = if rows.is_empty() {
                "No one has joined this store yet.".to_string()
            } else {
                rows.iter()
                    .map(|(i, p)| {
                        let what = if i.description.is_empty() { String::new() } else { format!(" · {}", i.description) };
                        let kind = if i.kind == Kind::Human { " (human)" } else { "" };
                        format!("{} @{}{kind} {}{what}", p.glyph(), i.name, p.label())
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            emit(out, json!({"identities": rows.iter().map(|(i, p)| json!({"identity": i, "presence": p})).collect::<Vec<_>>()}), text)?;
        }
    }
    Ok(0)
}

/// Print new items for `who` as they arrive. Exit 0 after the first item
/// addressed to it (`until_mention`), 2 on timeout.
async fn watch(store: &Store, who: &str, until_mention: bool, timeout: Option<u64>, json: bool, out: &mut dyn Write) -> Result<i32> {
    let started = std::time::Instant::now();
    let mut shown: std::collections::BTreeSet<MsgId> = Default::default();
    loop {
        let changes = super::Changes::since_now(store);
        let items = store.read(|f| f.inbox(who, false));
        let mut hit = false;
        for item in items.iter() {
            if !shown.insert(item.msg.id) {
                continue;
            }
            if json {
                writeln!(out, "{}", serde_json::to_string(item)?)?;
            } else {
                let line = store.read(|f| super::deliver::item_line(f, item));
                writeln!(out, "{line}")?;
            }
            hit |= item.for_you() || item.reasons.contains(&Reason::Started);
        }
        out.flush()?;
        if until_mention && hit {
            return Ok(0);
        }
        if timeout.is_some_and(|t| started.elapsed().as_secs() >= t) {
            return Ok(2);
        }
        changes.wait(std::time::Duration::from_millis(1000)).await;
    }
}
