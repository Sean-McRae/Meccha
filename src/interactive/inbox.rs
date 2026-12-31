//! `/inbox` (alias `/talk`): everything waiting for you on Talk — mission
//! questions, decisions made without you, held actions, agents' asks —
//! with the thread view and its cards, and the actions you can take.
//! `/answer` and `/mission held|approve|deny|decisions` are thin aliases.

use super::*;
use crate::talk::{self, inbox as view, Data, MsgId};

pub(crate) const SUBCOMMANDS: &[(&str, &str)] = &[
    ("history", "Every message between you and the agents, settled ones too"),
    ("reply <t12> <text>", "Reply in a thread (to a question: the answer)"),
    ("approve <H1|m14>", "Approve a held action and run it"),
    ("deny <H1|m14>", "Deny a held action"),
    ("press <m14> <action>", "Press an action: keep, an option to overrule…"),
    ("post @name <text>", "Ask an agent something (a new thread)"),
    ("close <t12>", "Close a thread"),
    ("reopen <t12>", "Reopen a thread"),
    ("redeliver <name>", "Give an agent's undelivered messages a new run"),
    ("adopt", "Vouch for records not signed on this machine (lists them, asks)"),
    ("who", "Who is on Talk, and their presence"),
];

fn store(agent: &Agent) -> talk::Store {
    talk::store_for(&agent.runtime.cwd)
}

fn live_questions(agent: &Agent) -> Vec<crate::mission::PendingQuestion> {
    agent.state.mission.lock().unwrap().as_ref().map(|m| m.ext.questions.clone()).unwrap_or_default()
}

fn mission_live(agent: &Agent) -> bool {
    agent.state.mission.lock().unwrap().as_ref().is_some_and(|m| m.is_live())
}

/// A thread's lines in a live session: who wrote in bold, what a card says
/// below, what would run in a fence.
fn say_lines(lines: &[view::Line]) {
    let mut block: Vec<String> = Vec::new();
    let mut code: Vec<&str> = Vec::new();
    let flush = |block: &mut Vec<String>| page::say(&std::mem::take(block).join("\n"));
    for (tone, text) in lines {
        let indent = text.len() - text.trim_start().len();
        if *tone == view::Tone::Code {
            code.push(text.get(10..).unwrap_or_default());
            continue;
        }
        if !code.is_empty() {
            flush(&mut block);
            page::say(&page::code("", &std::mem::take(&mut code).join("\n")));
        }
        let said = page::line(text);
        match tone {
            _ if said.is_empty() => flush(&mut block),
            view::Tone::Heading => {
                flush(&mut block);
                page::say(&format!("## {said}"));
            }
            // A message's head, or a section's.
            _ if (1..4).contains(&indent) => {
                flush(&mut block);
                page::say(&format!("**{said}**"));
            }
            _ if indent >= 6 => block.push(format!("- {said}")),
            _ => {
                if let Some(last) = block.last_mut() {
                    last.push_str(if last.starts_with("- ") { "\n" } else { "\\" });
                }
                block.push(said);
            }
        }
    }
    if !code.is_empty() {
        flush(&mut block);
        page::say(&page::code("", &code.join("\n")));
    }
    flush(&mut block);
}

/// Everything that waits, of every mission, and with `all` the threads too.
fn say_inbox(agent: &Agent, store: &talk::Store, all: bool) {
    use crate::attention::{self, rows, Kind};
    let now = chrono::Utc::now();
    let items = attention::items();
    let (groups, finished) = rows::groups(&items, &attention::faces(), now);
    let o = view::overview(store, talk::YOU, &live_questions(agent));
    let waiting: usize = groups.iter().map(|g| g.rows.len()).sum();
    page::heading("Inbox", &match waiting {
        0 => "Nothing waits for you.".to_string(),
        1 => "One thing waits for you.".to_string(),
        n => format!("{n} things wait for you."),
    });
    let when = |item: &attention::Item| item.since_time().map(|t| clock_time(&t)).unwrap_or_default();
    let how = |item: &attention::Item| match item.kind {
        Kind::Permission => "answer it in the running turn".to_string(),
        Kind::Review => "/diff mission".to_string(),
        Kind::Talk => item.slash_command(),
        Kind::Question => format!("/inbox settle {} <answer>", item.id),
        Kind::Held => format!("/inbox settle {} approve", item.id),
        Kind::Escalation | Kind::Budget => format!("/inbox settle {} resume", item.id),
    };
    for (title, rows) in groups.iter().map(|g| (g.title.as_str(), &g.rows)).chain((!finished.is_empty()).then_some(("Finished", &finished))) {
        page::say(&format!("### {}", page::line(title)));
        page::table(&["What", "About it", "Since", "Settle it with"], &rows.iter().map(|r| vec![r.action.clone(), r.consequence.clone(), when(&r.item), how(&r.item)]).collect::<Vec<_>>());
    }
    let rows: Vec<&rows::Row> = groups.iter().flat_map(|g| &g.rows).chain(&finished).collect();
    for row in rows.iter().filter(|r| !r.item.options.is_empty()) {
        page::say(&format!("**{}**", page::line(&row.action)));
        page::items(&row.item.options.iter().map(|o| (String::new(), o.label.clone(), String::new())).collect::<Vec<_>>());
    }
    let threads = |rows: &[&view::Row]| page::table(&["Thread", "About", "State"], &rows.iter().map(|r| vec![format!("t{}", r.thread), r.title.clone(), r.detail.clone()]).collect::<Vec<_>>());
    if all && !o.rows().is_empty() {
        page::say("### Threads");
        threads(&o.rows());
        page::note("/inbox <t12> opens a thread, /inbox reply <t12> <text> replies in it.");
    }
    if all && !o.agents.is_empty() {
        page::say("### Agents");
        page::table(&["Agent", "State", "Waits on"], &o.agents.iter().map(|(name, p, on)| vec![format!("@{name}"), p.label().to_string(), on.clone()]).collect::<Vec<_>>());
    }
    if all {
        say_lines(&view::unverified_lines(&o));
        note_unverified_shown(agent, &o);
    } else {
        page::note("/inbox history shows every thread between you and the agents.");
    }
    let facts = rows.iter().map(|row| {
        let item = &row.item;
        let settle = |label: &str, how: &str| page::action(label, format!("/inbox settle {} {how}", item.id));
        let actions = match item.kind {
            Kind::Question => item.options.iter().map(|o| settle(&o.label, &o.label)).collect(),
            Kind::Held if item.reach.is_once() => vec![settle("Allow", "approve"), settle("Deny", "deny")],
            Kind::Held => vec![settle("Allow", "approve"), settle("Always allow", crate::mission::ALWAYS), settle("Deny", "deny")],
            Kind::Escalation | Kind::Budget => vec![settle("Go on", "resume")],
            Kind::Talk => vec![page::action("Open", item.slash_command())],
            Kind::Review => vec![page::action("Show the changes", "/diff mission")],
            Kind::Permission => Vec::new(),
        };
        let mut facts = json!(item);
        facts["action"] = json!(row.action);
        facts["about"] = json!(row.consequence);
        facts["actions"] = json!(actions);
        // What a typed answer goes behind.
        facts["answer"] = json!((item.kind == Kind::Question).then(|| format!("/inbox settle {} ", item.id)));
        facts
    });
    let mut data = json!({"items": facts.collect::<Vec<_>>(), "missions": attention::faces()});
    if all {
        let thread = |r: &&view::Row| json!({"thread": format!("t{}", r.thread), "title": r.title, "about": r.detail, "unread": r.unread, "needs_you": r.needs_you, "actions": [page::action("Open", format!("/inbox t{}", r.thread))]});
        data["threads"] = json!(o.rows().iter().map(thread).collect::<Vec<_>>());
        data["agents"] = json!(o.agents.iter().map(|(name, p, on)| json!({"name": name, "state": p, "waits_on": on})).collect::<Vec<_>>());
        data["unverified"] = json!(o.unverified.iter().map(view::unverified_line).collect::<Vec<_>>());
        if !o.unverified.is_empty() {
            data["actions"] = json!([page::action("Adopt the unsigned records", "/inbox adopt")]);
        }
    }
    page::data("inbox", crate::security::secrets::redact_value(&data));
}

/// `/inbox settle <id> <answer>`: anything that waits, wherever it was asked.
async fn settle(agent: &mut Agent, id: &str, how: &str, verbose: bool, color: bool) -> Result<()> {
    use crate::attention::{self, Kind, Resolution, Routed};
    let Some(item) = attention::find(id) else {
        out_note(&format!("{id} is not waiting any more · /inbox lists what does"), color);
        return Ok(());
    };
    let resolution = match (item.kind, how) {
        (Kind::Question, "") => return Box::pin(super::supervise::attend_item(agent, item, verbose, color)).await.map(|_| ()),
        (Kind::Question, answer) => Resolution::Answer(item.chosen(answer)),
        (Kind::Held, "approve") | (Kind::Escalation | Kind::Budget, _) => Resolution::Approve,
        (Kind::Held, crate::mission::ALWAYS) => Resolution::ApproveAlways,
        (Kind::Held, "deny") => Resolution::Deny,
        (Kind::Talk | Kind::Review, _) => return Box::pin(super::supervise::attend_item(agent, item, verbose, color)).await.map(|_| ()),
        _ => {
            out_usage(&format!("/inbox settle {id} approve|always|deny"), color);
            return Ok(());
        }
    };
    match attention::resolve(&item, &resolution, false) {
        Ok(Routed::Command(command)) => Box::pin(handle_slash(agent, &command, color, verbose)).await.map(|_| ()),
        Ok(routed) => {
            out_ok(&super::supervise::outcome_text(&item, &resolution, &routed), color);
            Ok(())
        }
        Err(err) => {
            out_failure(&err, color);
            Ok(())
        }
    }
}

fn print_lines(lines: &[view::Line], color: bool) {
    if live::on() {
        return say_lines(lines);
    }
    for line in view::paint(lines, out_width().saturating_sub(2), color).lines() {
        write_out(&if line.is_empty() { "\n".to_string() } else { format!("  {line}\n") });
    }
}

/// Writes by the human go through the daemon when it runs.
fn call(store: &talk::Store, op: talk::cli::Op) -> Result<serde_json::Value> {
    talk::cli::call(store, op, Some(&crate::daemon::state_dir()))
}

/// Threads there to look at when you like: decisions made without you,
/// agents' reports (the strip's `N to review`; the footer counts what needs
/// you).
pub(crate) fn to_review(agent: &Agent) -> usize {
    let store = store(agent);
    if !store.exists() {
        return 0;
    }
    let o = view::overview(&store, talk::YOU, &live_questions(agent));
    o.for_you.len() - o.needs_you()
}

/// `/inbox <t12>` opens a thread (not a subcommand row: any id works).
pub(crate) async fn inbox_command(agent: &mut Agent, args: &str, verbose: bool, color: bool) -> Result<()> {
    let store = store(agent);
    let args = args.trim();
    let (sub, rest) = args.split_once(char::is_whitespace).map(|(a, b)| (a, b.trim())).unwrap_or((args, ""));
    match sub {
        "" if !live::on() => waiting(agent, &store, verbose, color).await,
        "" | "history" | "all" if live::on() => {
            say_inbox(agent, &store, !sub.is_empty());
            Ok(())
        }
        "settle" => {
            let (id, how) = rest.split_once(char::is_whitespace).map(|(a, b)| (a, b.trim())).unwrap_or((rest, ""));
            if id.is_empty() {
                out_usage("/inbox settle <id> <answer>|approve|always|deny|resume", color);
                return Ok(());
            }
            settle(agent, id, how, verbose, color).await
        }
        "history" | "all" => overview(agent, &store, verbose, color).await,
        "reply" => {
            let (id, text) = rest.split_once(char::is_whitespace).map(|(a, b)| (a, b.trim())).unwrap_or((rest, ""));
            if text.is_empty() {
                out_usage("/inbox reply <t12> <text>", color);
                return Ok(());
            }
            let thread = talk::cli::parse_id(id)?;
            reply(agent, &store, thread, text, verbose, color).await
        }
        "approve" | "deny" | crate::mission::ALWAYS => {
            if rest.is_empty() {
                out_usage(&format!("/inbox {sub} <H1|m14>"), color);
                return Ok(());
            }
            let msg = match talk::held_named(&store, rest) {
                Some(m) => m.id,
                None => talk::cli::parse_id(rest)?,
            };
            press(agent, msg, sub, verbose, color).await
        }
        "press" => {
            let (id, action) = rest.split_once(char::is_whitespace).map(|(a, b)| (a, b.trim())).unwrap_or((rest, ""));
            if action.is_empty() {
                out_usage("/inbox press <m14> <action>", color);
                return Ok(());
            }
            press(agent, talk::cli::parse_id(id)?, action, verbose, color).await
        }
        "post" | "ask" => {
            let (name, text) = rest.split_once(char::is_whitespace).map(|(a, b)| (a.trim_start_matches('@'), b.trim())).unwrap_or(("", ""));
            if name.is_empty() || text.is_empty() {
                out_usage("/inbox post @name <text>", color);
                return Ok(());
            }
            post(agent, &store, name, text, color)
        }
        "close" | "reopen" => {
            let id = talk::cli::parse_id(rest)?;
            let thread = store.message(id).map(|m| m.thread).unwrap_or(id);
            let op = if sub == "close" { talk::cli::Op::Close { who: talk::YOU.into(), thread } } else { talk::cli::Op::Reopen { who: talk::YOU.into(), thread } };
            match call(&store, op) {
                Ok(_) => out_ok(&format!("{} t{thread}", if sub == "close" { "Closed" } else { "Reopened" }), color),
                Err(err) => out_failure(&err, color),
            }
            Ok(())
        }
        "adopt" => {
            let records = store.unverified();
            if records.is_empty() {
                out_note("Every record on Talk is signed on this machine · nothing to adopt", color);
                return Ok(());
            }
            let shown = view::overview(&store, talk::YOU, &[]);
            print_lines(&view::unverified_lines(&shown), color);
            note_unverified_shown(agent, &shown);
            let choices = vec![
                ("Adopt them".to_string(), "they count as written here, by whoever they name".to_string()),
                ("Leave them".to_string(), "they stay unverified and are never acted on".to_string()),
            ];
            let question = format!("{} record{} not signed on this machine · adopt only if you or your agents wrote them here", records.len(), if records.len() == 1 { "" } else { "s" });
            match pick_with("Adopt unverified records", Some(&question), &choices, None, color) {
                Picked::Chosen(0) => match call(&store, talk::cli::Op::Adopt { who: talk::YOU.to_string() }) {
                    Ok(v) => {
                        let n = v.get("adopted").and_then(serde_json::Value::as_u64).unwrap_or(0);
                        out_ok(&format!("Adopted {n} record{}", if n == 1 { "" } else { "s" }), color);
                    }
                    Err(err) => out_failure(&err, color),
                },
                Picked::Unavailable => out_note(&crate::cli_out::as_typed("Run meccha talk adopt in your terminal: it lists them and asks"), color),
                _ => out_note("Left as they are", color),
            }
            Ok(())
        }
        "redeliver" => {
            let name = rest.trim_start_matches('@');
            if name.is_empty() {
                out_usage("/inbox redeliver <name>", color);
                return Ok(());
            }
            match call(&store, talk::cli::Op::Redeliver { who: name.to_string() }) {
                Ok(v) => {
                    let n = v.get("redelivered").and_then(serde_json::Value::as_u64).unwrap_or(0);
                    if n == 0 {
                        out_note(&format!("Nothing is undelivered for @{name} · a new message reaches it as usual"), color);
                    } else {
                        out_ok_hint(&format!("Redelivering to @{name}"), &format!("its next run gets {n} message{} again", if n == 1 { "" } else { "s" }), color);
                    }
                    if mission_live(agent) {
                        talk::deliver::spawn_wanted(&agent.tool_context(), &store);
                    }
                }
                Err(err) => out_failure(&err, color),
            }
            Ok(())
        }
        "who" => {
            let rows: Vec<(talk::Identity, talk::Presence)> = store.read(|f| f.identities.values().map(|i| (i.clone(), f.presence(&i.name))).collect());
            if rows.is_empty() {
                out_note("No one is on Talk here yet · a mission puts its agents on it", color);
                return Ok(());
            }
            out_heading("On Talk", color);
            if live::on() {
                page::table(&["Name", "State", "What it does"], &rows.iter().map(|(i, p)| vec![format!("@{}", i.name), p.label().to_string(), i.description.clone()]).collect::<Vec<_>>());
                let people = rows.iter().map(|(i, p)| json!({"name": i.name, "state": p, "description": i.description, "scope": i.scope, "ask": format!("/inbox post @{} ", i.name)}));
                page::data("talk", json!({"people": people.collect::<Vec<_>>()}));
                return Ok(());
            }
            for (i, p) in rows {
                let what = if i.description.is_empty() { String::new() } else { format!(" · {}", i.description) };
                write_out(&format!("    {} {}{}\n", theme::paint_hex(theme::MUTED, p.glyph(), color), theme::paint_hex(theme::TEXT, &format!("@{}", i.name), color), theme::paint_hex(theme::MUTED, &format!(" {}{what}", p.label()), color)));
            }
            Ok(())
        }
        id if talk::cli::parse_id(id).is_ok() => {
            let id = talk::cli::parse_id(id)?;
            let thread = store.message(id).map(|m| m.thread).unwrap_or(id);
            open_thread(agent, &store, thread, verbose, color).await
        }
        other => {
            out_usage(&format!("/inbox · /inbox <t12> · {} (not \"{other}\")", SUBCOMMANDS.iter().map(|(n, _)| n.split_whitespace().next().unwrap_or("")).collect::<Vec<_>>().join(" · ")), color);
            Ok(())
        }
    }
}

/// What waits for you, full screen; as lines where there is no screen.
async fn waiting(agent: &mut Agent, store: &talk::Store, verbose: bool, color: bool) -> Result<()> {
    let mut page = super::inbox_page::InboxPage::new(false, color);
    if !crate::page::show(&mut page, color) {
        return overview(agent, store, verbose, color).await;
    }
    let left = page.left;
    for line in &left.lines {
        write_out(&format!("  {line}\n"));
    }
    for command in &left.commands {
        Box::pin(handle_slash(agent, command, color, verbose)).await?;
    }
    if left.history {
        return overview(agent, store, verbose, color).await;
    }
    if let Some(item) = left.open {
        Box::pin(super::supervise::attend_item(agent, item, verbose, color)).await?;
    }
    Ok(())
}

async fn overview(agent: &mut Agent, store: &talk::Store, verbose: bool, color: bool) -> Result<()> {
    let o = view::overview(store, talk::YOU, &live_questions(agent));
    let rows: Vec<(String, String)> = o.rows().iter().map(|r| view::picker_row(r)).collect();
    if rows.is_empty() || !picker_available() {
        print_lines(&view::overview_lines(&o), color);
        note_unverified_shown(agent, &o);
        if !rows.is_empty() {
            write_out("\n");
            out_note("/inbox <t12> opens a thread · /inbox reply <t12> <text> · /inbox approve <H1>", color);
        }
        return Ok(());
    }
    // Records that do not prove local authorship are shown, never picked.
    print_lines(&view::unverified_lines(&o), color);
    note_unverified_shown(agent, &o);
    let title = format!("Inbox · {}", o.summary());
    let agents: Vec<String> = o.agents.iter().map(|(n, p, _)| format!("{} @{n}", p.glyph())).collect();
    let question = if agents.is_empty() { None } else { Some(agents.join("  ")) };
    match pick_with(&title, question.as_deref(), &rows, None, color) {
        Picked::Chosen(index) => {
            let thread = o.rows()[index].thread;
            open_thread(agent, store, thread, verbose, color).await
        }
        Picked::Cancelled => Ok(()),
        Picked::Unavailable => {
            print_lines(&view::overview_lines(&o), color);
            Ok(())
        }
    }
}

/// Unverified records are text from the repository: the egress gate
/// counts what they said as shown by an untrusted source, never as typed
/// by the user.
fn note_unverified_shown(agent: &Agent, o: &view::Overview) {
    for r in &o.unverified {
        if !r.text.is_empty() {
            agent.state.security.note_untrusted("talk:unverified", &r.text);
        }
    }
}

/// Show a thread (acking it) and offer what can be done in it.
async fn open_thread(agent: &mut Agent, store: &talk::Store, thread: MsgId, verbose: bool, color: bool) -> Result<()> {
    let Some(lines) = view::thread_lines(store, thread, talk::YOU, &live_questions(agent)) else {
        out_note(&format!("No thread t{thread} · /inbox lists them"), color);
        return Ok(());
    };
    write_out("\n");
    print_lines(&lines, color);
    let _ = call(store, talk::cli::Op::AckThread { who: talk::YOU.into(), thread });
    // A decision seen here is seen.
    let decisions: Vec<String> = store.read(|f| {
        f.threads.get(&thread).map(|t| t.messages.iter().filter_map(|m| f.messages.get(m)).filter_map(|m| match &m.data {
            Some(Data::Decision { record }) => Some(record.id.clone()),
            _ => None,
        }).collect()).unwrap_or_default()
    });
    if !decisions.is_empty() {
        if let Some(mi) = agent.state.mission.lock().unwrap().as_mut() {
            for d in mi.ext.decisions.iter_mut().filter(|d| decisions.contains(&d.id)) {
                d.seen = true;
            }
        }
        let _ = agent.persist_harness_state();
    }
    let choices = thread_choices(agent, store, thread);
    if live::on() {
        let mut actions = Vec::new();
        for choice in &choices {
            match &choice.act {
                Act::Press(msg, action) => actions.push(page::action(&choice.label, format!("/inbox press m{msg} {action}"))),
                Act::Answer(q) => actions.extend(q.options.iter().map(|o| page::action(&o.label, format!("/inbox reply t{thread} {}", o.label)))),
                Act::Close => actions.push(page::action(&choice.label, format!("/inbox close t{thread}"))),
                Act::Reopen => actions.push(page::action(&choice.label, format!("/inbox reopen t{thread}"))),
                Act::Back => {}
            }
        }
        page::note(&format!("/inbox reply t{thread} <text> replies."));
        if let Some((t, messages)) = store.thread(thread) {
            let facts = json!({"thread": format!("t{thread}"), "title": t.title, "open": t.is_open(), "messages": messages, "reply": format!("/inbox reply t{thread} "), "actions": actions});
            page::data("thread", crate::security::secrets::redact_value(&facts));
        }
        return Ok(());
    }
    if choices.is_empty() || !picker_available() {
        write_out("\n");
        out_note(&format!("/inbox reply t{thread} <text> replies · /inbox {} t{thread}", if store.thread(thread).is_some_and(|(t, _)| t.is_open()) { "close" } else { "reopen" }), color);
        return Ok(());
    }
    let rows: Vec<(String, String)> = choices.iter().map(|c| (c.label.clone(), c.detail.clone())).collect();
    write_out("\n");
    let Picked::Chosen(index) = pick_with(&format!("t{thread}"), Some("What now?"), &rows, None, color) else { return Ok(()) };
    let choice = &choices[index];
    match &choice.act {
        Act::Press(msg, action) => press(agent, *msg, action, verbose, color).await?,
        Act::Answer(q) => {
            let q = (**q).clone();
            if let Ok(text) = agent.prompter.ask_question(&crate::mission::dialog_input(&[&q])) {
                if let Some(answer) = crate::mission::dialog_answers(&text).into_iter().next() {
                    reply(agent, store, thread, &answer, verbose, color).await?;
                }
            }
        }
        Act::Close => {
            if call(store, talk::cli::Op::Close { who: talk::YOU.into(), thread }).is_ok() {
                out_ok(&format!("Closed t{thread}"), color);
            }
        }
        Act::Reopen => {
            if call(store, talk::cli::Op::Reopen { who: talk::YOU.into(), thread }).is_ok() {
                out_ok(&format!("Reopened t{thread}"), color);
            }
        }
        Act::Back => {}
    }
    Ok(())
}

enum Act {
    Press(MsgId, String),
    Answer(Box<crate::mission::PendingQuestion>),
    Close,
    Reopen,
    Back,
}

struct Choice {
    label: String,
    detail: String,
    act: Act,
}

fn thread_choices(agent: &Agent, store: &talk::Store, thread: MsgId) -> Vec<Choice> {
    let questions = live_questions(agent);
    let mut out = Vec::new();
    let Some((t, msgs)) = store.thread(thread) else { return out };
    if let Some(Some(Data::Ask { question })) = msgs.first().map(|m| m.data.clone()) {
        let q = questions.iter().find(|q| q.id == question.id && q.asked_at == question.asked_at).unwrap_or(&question);
        if q.is_pending() {
            out.push(Choice { label: format!("Answer {}", q.id), detail: view::countdown(q), act: Act::Answer(Box::new(q.clone())) });
        }
    }
    let pressed: std::collections::HashSet<MsgId> = store.read(|f| f.pressed.keys().copied().collect());
    let resolved = |m: &talk::Message| msgs.iter().any(|r| r.id > m.id && matches!(r.data, Some(Data::Resolved { .. })));
    for m in msgs.iter().rev() {
        if m.actions.is_empty() || pressed.contains(&m.id) || resolved(m) || !m.actions.iter().any(|a| a.for_.iter().any(|w| w == talk::YOU)) {
            continue;
        }
        let still = match &m.data {
            Some(Data::Held { action }) => action.status.is_empty() || action.status == "pending",
            Some(Data::Decision { record }) => record.overruled.is_empty(),
            _ => true,
        };
        if !still {
            continue;
        }
        for a in &m.actions {
            let detail = match (&m.data, a.id.as_str()) {
                (Some(Data::Held { .. }), "approve") => "runs it now, as you".to_string(),
                (Some(Data::Held { .. }), crate::mission::ALWAYS) => "runs it now, and calls like it without asking".to_string(),
                (Some(Data::Decision { .. }), "keep") => "it stays".to_string(),
                (Some(Data::Decision { .. }), _) => "rolls back to its checkpoint and redoes the work".to_string(),
                _ => String::new(),
            };
            out.push(Choice { label: a.label.clone(), detail, act: Act::Press(m.id, a.id.clone()) });
        }
        break;
    }
    if t.is_open() {
        out.push(Choice { label: "Close the thread".into(), detail: String::new(), act: Act::Close });
    } else {
        out.push(Choice { label: "Reopen the thread".into(), detail: String::new(), act: Act::Reopen });
    }
    out.push(Choice { label: "Back".into(), detail: String::new(), act: Act::Back });
    out
}

/// Press an action as you, and tell the agent (running a turn when the
/// mission should act on it now).
async fn press(agent: &mut Agent, msg: MsgId, action: &str, verbose: bool, color: bool) -> Result<()> {
    match agent.press_from_user(msg, action).await {
        Ok(done) => {
            if done.ok {
                out_ok(&done.line, color);
            } else {
                out_err(&done.line, color);
            }
            if live::on() && !done.output.trim().is_empty() {
                page::say(&page::code("", &done.output));
            }
            for line in crate::tools::truncate_text(if live::on() { "" } else { &done.output }, 800).lines().take(12) {
                write_out(&format!("    {}\n", theme::paint_hex(theme::MUTED, line, color)));
            }
            if let Some(note) = done.note {
                if done.redo {
                    run_one_interactive_turn(agent, &note, verbose, color).await;
                } else {
                    agent.add_context_message(note);
                }
            }
        }
        Err(err) => out_failure(&err, color),
    }
    Ok(())
}

async fn answer_and_continue(agent: &mut Agent, qid: &str, answer: &str, verbose: bool, color: bool) {
    match agent.answer_from_user(qid, answer) {
        Ok(text) => {
            out_ok(&format!("Answered {qid} · {}", agent.answer_given(qid, answer)), color);
            if mission_live(agent) {
                run_one_interactive_turn(agent, &text, verbose, color).await;
            } else {
                agent.add_context_message(text);
            }
        }
        Err(err) => out_failure(&err, color),
    }
}

/// A reply in a thread: to a pending question it is the answer; otherwise
/// it is posted as you (never refused) and reaches whoever follows it.
async fn reply(agent: &mut Agent, store: &talk::Store, id: MsgId, text: &str, verbose: bool, color: bool) -> Result<()> {
    let thread = store.message(id).map(|m| m.thread).unwrap_or(id);
    let mut data = None;
    if let Some(Data::Ask { question }) = store.message(thread).and_then(|m| m.data) {
        let ours = live_questions(agent).iter().any(|q| q.id == question.id && q.asked_at == question.asked_at && (q.is_pending() || q.status == "decided"));
        if ours {
            answer_and_continue(agent, &question.id, text, verbose, color).await;
            return Ok(());
        }
        // Another mission's question (the daemon's, another terminal's):
        // the answer waits in its thread for that mission's next step.
        data = Some(Data::Answer { question: question.id.clone(), answer: text.to_string() });
    }
    let answering = data.is_some();
    let post = talk::Post { author: talk::YOU.into(), text: text.to_string(), reply_to: Some(thread), data, ..Default::default() };
    match call(store, talk::cli::Op::Post { post: Box::new(post) }) {
        Ok(v) => {
            let posted: talk::Posted = serde_json::from_value(v)?;
            let to = store.thread(thread).map(|(t, _)| t.followers.into_iter().filter(|n| n != talk::YOU).map(|n| format!("@{n}")).collect::<Vec<_>>().join(" ")).unwrap_or_default();
            if answering {
                out_ok_hint(&format!("Answered in t{thread} · m{}", posted.msg.id), "the mission that asked gets it at its next step", color);
            } else {
                out_ok_hint(&format!("Replied in t{thread} · m{}", posted.msg.id), if to.is_empty() { "no one else follows it" } else { &to }, color);
            }
            wake(agent, store);
        }
        Err(err) => out_failure(&err, color),
    }
    Ok(())
}

fn post(agent: &mut Agent, store: &talk::Store, name: &str, text: &str, color: bool) -> Result<()> {
    if store.identity(name).is_none() {
        match agent.runtime.agents.get(name) {
            Some(def) => {
                let mut ident = talk::Identity::agent(name, &def.description, talk::YOU);
                ident.specialist = def.name.clone();
                ident.scope = def.scope.clone();
                call(store, talk::cli::Op::Join { identity: ident })?;
            }
            None if name == talk::STEWARD => talk::ensure_agent(store, name, "The mission's root agent", talk::YOU),
            None => {
                out_err(&format!("No one is called @{name} here · /inbox who lists who is"), color);
                return Ok(());
            }
        }
    }
    let post = talk::Post { author: talk::YOU.into(), channel: "mission".into(), text: text.to_string(), to: vec![name.to_string()], ..Default::default() };
    match call(store, talk::cli::Op::Post { post: Box::new(post) }) {
        Ok(v) => {
            let posted: talk::Posted = serde_json::from_value(v)?;
            out_ok_hint(&format!("Sent to @{name} · t{}", posted.msg.thread), "the reply lands in /inbox", color);
            wake(agent, store);
        }
        Err(err) => out_failure(&err, color),
    }
    Ok(())
}

/// Start the agents a message now waits on (a live mission's workers and
/// specialists; the steward hears at its next step).
fn wake(agent: &Agent, store: &talk::Store) {
    if mission_live(agent) {
        talk::deliver::spawn_wanted(&agent.tool_context(), store);
    }
}
