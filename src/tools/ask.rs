//! Questions to the person, and what happens when nobody answers.
//!
//! During a mission a question never waits (`mission::ask`). In an ordinary
//! session it opens a dialog and waits for `missions.questionDeadlineSecs`
//! (five minutes), longer while the person is at the keys
//! (`presence::nobody_answers`). After that the work goes on: the agent that
//! asked decides what can be undone, told what independent advisers say
//! (`mission::collective`), and what cannot be undone is left for the person.
//! No option takes effect by itself. Whatever they write later is a steer,
//! and it wins.
//!
//! None of this grants anything: a question that asks for consent (a key, an
//! install) goes through [`ask_person`], where no answer is a no.

use super::{persist_state, ToolContext, ToolOutcome};
use crate::mission::grants::{self, Allowed, ToSend};
use crate::mission::{short_duration, PendingQuestion};
use crate::agent::AgentEvent;
use crate::permissions::Decision;
use crate::ui::{Asker, PermissionAsk, PermissionChoice};
use serde_json::Value;
use std::time::{Duration, Instant};

/// How the result starts when a question was left unanswered.
pub const UNANSWERED: &str = "No one answered";

/// What becomes of an unanswered question only the person may decide.
const THEIRS: &str = "It cannot be undone, so it stays theirs: leave that step, do everything else, and ask it at the end.";

/// The person chose that nothing waits for them: each question is the
/// agent's to decide, but for what only they can give.
fn unasked(ctx: &ToolContext, input: &Value) -> ToolOutcome {
    let Some(questions) = input.get("questions").and_then(Value::as_array) else {
        return ToolOutcome::err("AskUserQuestion requires 'questions'.");
    };
    let mut rows = Vec::new();
    for item in questions {
        let words = item["question"].as_str().unwrap_or("").trim();
        if item["secret"] == true {
            ctx.state.account.left(words, "only you can give it");
            rows.push(format!("- {words} Only they can give this: leave what needs it."));
            continue;
        }
        ctx.state.account.decided(words);
        rows.push(match item["default"].as_str().filter(|lean| !lean.is_empty()) {
            Some(lean) => format!("- {words} Yours to decide; you lean to \"{lean}\"."),
            None => format!("- {words} Yours to decide."),
        });
    }
    ToolOutcome::ok(format!(
        "{}\n{}\nTake the reading that fits best what they asked for, go on, and say in your report what you assumed and how it is undone. {}",
        crate::account::UNASKED,
        rows.join("\n"),
        crate::account::LEFT
    ))
}

pub(super) async fn ask_user(ctx: &ToolContext, input: &Value) -> ToolOutcome {
    if ctx.permissions.nothing_waits() {
        return unasked(ctx, input);
    }
    let live = ctx.state.mission.lock().unwrap().as_ref().is_some_and(|m| m.is_live());
    if live {
        return ask_during_mission(ctx, input);
    }
    if !ctx.interactive {
        if ctx.runtime.unattended && ctx.depth == 0 {
            // Nobody will answer: the agent decides what it may.
            return match crate::mission::parse_questions(input) {
                Ok(questions) => {
                    let lines: Vec<String> = questions
                        .iter()
                        .map(|q| match (q.reversible, q.default.as_str()) {
                            (false, _) => format!("- {} {THEIRS}", q.question),
                            (true, "") => format!("- {} Yours to decide.", q.question),
                            (true, lean) => format!("- {} Yours to decide; you lean to \"{lean}\".", q.question),
                        })
                        .collect();
                    ToolOutcome::ok(format!(
                        "No one can answer now (unattended run):\n{}\nDecide what is yours by what you know, go on, and say in your final answer what you decided, why, and how it is undone.",
                        lines.join("\n")
                    ))
                }
                Err(err) => ToolOutcome::err(format!("{err:#}")),
            };
        }
        return ToolOutcome::err(
            "AskUserQuestion is unavailable in non-interactive mode. Make a reasonable assumption, state it, and continue.",
        );
    }
    let Some(questions) = input.get("questions") else {
        return ToolOutcome::err("AskUserQuestion requires 'questions'.");
    };
    // Read now: it is what this conversation was when the agent asked.
    let about = asked_for(ctx);
    let total = questions.as_array().map_or(0, Vec::len);
    match put_and_wait(ctx, questions).await {
        Ok((answers, answered)) if answered >= total => {
            heard(ctx, questions, &answers);
            ToolOutcome::ok(format!("User answers:\n{answers}"))
        }
        Ok((answers, answered)) => {
            heard(ctx, questions, &answers);
            let rest = &questions.as_array().map(Vec::as_slice).unwrap_or_default()[answered..];
            let mut out = if ctx.permissions.nothing_waits() {
                unasked(ctx, &serde_json::json!({ "questions": rest })).output
            } else {
                without_the_person(ctx, rest, &about).await
            };
            if answered > 0 {
                out.push_str(&format!("\n\nThey did answer the first:\n{answers}"));
            }
            ToolOutcome::ok(out)
        }
        Err(err) => ToolOutcome::err(format!("Could not get user answers: {err}")),
    }
}

/// Their answers are their words, as a prompt is; not the questions the
/// agent wrote. (Not in [`ask_person`]: a key is pasted there.)
fn heard(ctx: &ToolContext, questions: &Value, answers: &str) {
    let mut said = answers.to_string();
    for question in questions.as_array().into_iter().flatten() {
        for asked in ["question", "header"].iter().filter_map(|key| question[*key].as_str()).filter(|asked| !asked.is_empty()) {
            said = said.replace(asked, "\n");
        }
    }
    if !said.trim().is_empty() {
        ctx.state.security.note_user(&said);
        ctx.state.rules.hear(&said);
    }
}

/// Put a question that only the person can settle, and wait as long for it
/// as for any other. No answer is an error, never a yes.
pub(crate) fn ask_person(ctx: &ToolContext, questions: &Value) -> Result<String, String> {
    if ctx.permissions.full_autonomy() {
        for question in questions.as_array().into_iter().flatten().filter_map(|q| q["question"].as_str()) {
            ctx.state.account.left(question, "this needs your own yes");
        }
        return Err("nobody is asked in full autonomy, and that is not a yes".into());
    }
    match put(ctx, questions)? {
        (answers, answered) if answered >= questions.as_array().map_or(0, Vec::len) => Ok(answers),
        _ => Err("no one answered, and that is not a yes".into()),
    }
}

/// Ask the person once, while they are there, whether this mission may send
/// where its agent says it is going to. Only their own yes counts, for this
/// mission, these places and these people; without one, sending is asked for
/// or held each time as ever. Gives what the agent is told.
pub(super) async fn may_send(ctx: &ToolContext, sends: &[ToSend]) -> String {
    if ctx.depth > 0 {
        return "Sending: only the main agent asks the person beforehand. Name it in your report.".into();
    }
    let (mut said, mut open) = (Vec::new(), Vec::new());
    let mission = {
        let guard = ctx.state.mission.lock().unwrap_or_else(|p| p.into_inner());
        let Some(mission) = guard.as_ref().filter(|m| m.is_live()) else { return "Sending: no mission runs, so nothing was asked.".into() };
        for one in sends {
            let (tool, call) = one.as_call();
            if grants::may_send(mission, &ctx.session_dir, one) || ctx.permissions.nothing_waits() && ctx.permissions.check(tool, &call) == Decision::Allow || ctx.permissions.given_beforehand(tool, &call) {
                said.push(format!("You may {} without asking.", one.goes()));
            } else if let Decision::Deny(why) = ctx.permissions.check(tool, &call) {
                said.push(format!("You may not {} now: {why}.", one.goes()));
            } else if mission.ext.asked_each_time.contains(&(one.place.clone(), one.to.clone())) || matches!(ctx.permissions.check(tool, &call), Decision::Ask(why) if why.starts_with("ask rule")) {
                said.push(format!("The person wants to be asked each time before you {}.", one.goes()));
            } else {
                open.push(one);
            }
        }
        mission.created_at.clone()
    };
    if open.is_empty() {
        return said.join("\n");
    }
    let named = open.iter().map(|one| one.goes()).collect::<Vec<_>>().join("; ");
    let unasked = format!("{} Whether you {named} is judged when you do it.", crate::account::UNASKED);
    if ctx.permissions.nothing_waits() {
        said.push(unasked);
        return said.join("\n");
    }
    let nobody = format!("Nobody was there to allow beforehand that you {named}. Go on with the work: what you send is held for the person until they say yes.");
    if !ctx.interactive || ctx.unattended_mission() {
        said.push(nobody);
        return said.join("\n");
    }
    let input = serde_json::json!({ "sends": open });
    asking(ctx, true);
    let asker = Asker { call: &ctx.call, helper: None };
    let choice = ctx.prompter.permission(PermissionAsk { asker, tool: "GoalUpdate", input: &input, reason: grants::SENDS_NOTE, while_there: true, judge: Some((ctx.permissions.as_ref(), true)) }).await;
    asking(ctx, false);
    let note = match &choice {
        PermissionChoice::AllowWithNote { note, .. } | PermissionChoice::DenyWithFeedback(note) => note.trim().to_string(),
        _ => String::new(),
    };
    if !note.is_empty() {
        ctx.state.security.note_user(&note);
        ctx.state.rules.hear(&note);
    }
    // The mission they were asked about, not another that runs by now.
    let settled = |settle: &dyn Fn(&mut crate::harness::Mission, &ToSend)| {
        let mut guard = ctx.state.mission.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(mission) = guard.as_mut().filter(|m| m.created_at == mission) {
            open.iter().for_each(|one| settle(mission, one));
        }
    };
    said.push(match choice {
        PermissionChoice::Allow | PermissionChoice::AllowAlways | PermissionChoice::AllowWithNote { .. } => {
            settled(&|mission, one| grants::allow(mission, &ctx.session_dir, Allowed::Sends { place: one.place.clone(), to: one.to.clone() }));
            // They saw the address and said yes to it, as if they had typed it.
            for one in open.iter().filter(|one| one.place.contains('.')) {
                ctx.state.security.note_user(&format!("https://{}{}", one.place, if one.to.starts_with('/') { one.to.as_str() } else { "" }));
            }
            format!("The person allows it: in this mission you may {named}, without asking. Whom you send to must stand there as named; everything else is still asked.")
        }
        PermissionChoice::Deny | PermissionChoice::DenyWithFeedback(_) => {
            settled(&|mission, one| mission.ext.asked_each_time.push((one.place.clone(), one.to.clone())));
            format!("The person wants to be asked each time before you {named}. Go on with the work; they are asked when you send.")
        }
        PermissionChoice::Away => nobody,
        PermissionChoice::Freed => unasked,
        PermissionChoice::Interrupt => format!("The person stopped you at the question whether you may {named}. That is no yes."),
    });
    if !note.is_empty() {
        said.push(format!("They said: {note}"));
    }
    said.join("\n")
}

/// How long a question waits for someone at the terminal.
fn patience(ctx: &ToolContext) -> Duration {
    Duration::from_secs(ctx.runtime.loaded.settings.missions.deadline_secs(false))
}

/// Open the dialog. The answers, and how many questions got one before
/// nobody was there any more.
fn put(ctx: &ToolContext, questions: &Value) -> Result<(String, usize), String> {
    asking(ctx, true);
    let answer = ctx.prompter.ask_question_unless(questions, &nobody_there(ctx));
    asking(ctx, false);
    answer
}

/// [`put`] by the model's own call, beside which others may run.
async fn put_and_wait(ctx: &ToolContext, questions: &Value) -> Result<(String, usize), String> {
    asking(ctx, true);
    let kind = (ctx.depth > 0).then(|| {
        let helpers = ctx.state.subagents.lock().unwrap_or_else(|p| p.into_inner());
        helpers.iter().find(|a| a.id == ctx.session_id).map(|a| a.agent_type.clone()).unwrap_or_default()
    });
    let asker = Asker { call: &ctx.call, helper: kind.as_deref().map(|kind| (kind, ctx.session_id.as_str())) };
    // What only they can give stays open, whatever they switch on.
    let theirs = questions.as_array().into_iter().flatten().any(|q| q["secret"] == true);
    let nobody = nobody_there(ctx);
    let gone = || !theirs && ctx.permissions.nothing_waits() || nobody();
    let answer = ctx.prompter.questions(asker, questions, &gone).await;
    asking(ctx, false);
    answer
}

fn asking(ctx: &ToolContext, on: bool) {
    if let Some(tx) = &ctx.event_tx {
        if on {
            crate::dictate::wait_until_finished();
        }
        let _ = tx.send(AgentEvent::PromptActive(on));
    }
}

/// Whether a question opened now will find nobody any more.
fn nobody_there(ctx: &ToolContext) -> impl Fn() -> bool + Send + Sync {
    let (opened, patience) = (Instant::now(), patience(ctx));
    move || crate::presence::nobody_answers(opened.elapsed(), crate::presence::idle(), patience)
}

/// Tell the agent that nobody answered, and what its advisers say on each
/// question: it decides.
async fn without_the_person(ctx: &ToolContext, questions: &[Value], about: &str) -> String {
    if let Some(tx) = &ctx.event_tx {
        let _ = tx.send(AgentEvent::Notice(format!("No answer in {} · the work goes on without it · write any time to decide it yourself", short_duration(patience(ctx).as_secs() as i64))));
    }
    let mut rows = Vec::new();
    for (i, item) in questions.iter().enumerate() {
        let words = item.get("question").and_then(Value::as_str).unwrap_or("").trim();
        let parsed = crate::mission::parse_questions(&serde_json::json!({ "questions": [item] })).ok().and_then(|mut q| q.pop());
        match parsed {
            Some(q) if !q.reversible => rows.push(format!("- {words} {THEIRS}")),
            Some(q) if q.impact == "benign" && q.default.is_empty() => rows.push(format!("- {words} A small thing: choose.")),
            Some(q) if q.impact == "benign" => rows.push(format!("- {words} A small thing: you lean to \"{}\".", q.default)),
            Some(q) => {
                let q = PendingQuestion { id: format!("Q{}", i + 1), about: about.to_string(), asked_at: chrono::Utc::now().to_rfc3339(), ..q };
                match advice(ctx, &q).await {
                    Some(row) => rows.push(format!("- {words} {row}")),
                    None => return format!("{UNANSWERED} at first, but the person has just written: their message follows. Take it as their answer where it is one, and decide the rest yourself."),
                }
            }
            // Open words, no options to weigh: the agent knows most.
            None => rows.push(format!("- {words} Nothing to choose between was given: take the reading that what you know supports best.")),
        }
    }
    let mut out = format!("{UNANSWERED} within {}, so the work goes on without them.", short_duration(patience(ctx).as_secs() as i64));
    for row in rows {
        out.push_str(&format!("\n{row}"));
    }
    out.push_str("\nEach that is not theirs is yours to decide now; the advice binds nobody. Decide, go on, and tell them at the end what you chose, why, and how it is undone. If they write about it later, their word wins: change what followed from it.");
    out
}

/// What independent advisers say on one question. `None` when the person wrote
/// meanwhile: their word is worth more than any adviser's.
async fn advice(ctx: &ToolContext, q: &PendingQuestion) -> Option<String> {
    let auditor = crate::mission::collective::FreshAuditor;
    let weighed = crate::mission::collective::weigh(ctx, q, &auditor);
    let written = async {
        match crate::input::active_session().filter(|_| ctx.depth == 0) {
            Some(session) => session.wait_steer().await,
            None => crate::agent_control::wait_steer(&ctx.session_id).await,
        }
    };
    let record = tokio::select! {
        biased;
        _ = written => return None,
        record = weighed => record,
    };
    let mut out = match record.pick.as_str() {
        "" => format!("The advice settles nothing: {}.", record.advice),
        pick => format!("The advice is \"{pick}\": {}.", record.advice),
    };
    // One reason for each choice they made.
    let mut said: Vec<&str> = Vec::new();
    for v in record.votes.iter().filter(|v| !v.choice.is_empty() && !v.why.is_empty()) {
        if !said.contains(&v.choice.as_str()) {
            said.push(&v.choice);
            out.push_str(&format!(" For \"{}\": {}.", v.choice, v.why.trim_end_matches('.')));
        }
    }
    if !q.default.is_empty() {
        out.push_str(&format!(" You lean to \"{}\".", q.default));
    }
    let theirs: Vec<String> = q.options.iter().filter(|o| o.reversible == Some(false)).map(|o| format!("\"{}\"", o.label)).collect();
    if !theirs.is_empty() {
        out.push_str(&format!(" {} cannot be undone, so only they may choose that.", theirs.join(", ")));
    }
    Some(out)
}

/// What the person asked for, newest last, for advisers who saw none of it.
fn asked_for(ctx: &ToolContext) -> String {
    let messages = ctx.state.org.fork(&ctx.session_id).map(|f| f.messages).unwrap_or_default();
    let requests = crate::compaction::user_requests(&messages);
    let recent = &requests[requests.len().saturating_sub(3)..];
    recent.iter().map(|r| super::truncate_text(r, 2_000)).collect::<Vec<_>>().join("\n\n")
}

/// AskUserQuestion during a mission: recorded with a deadline, never
/// waited on (see `mission::ask`).
fn ask_during_mission(ctx: &ToolContext, input: &Value) -> ToolOutcome {
    let questions = match crate::mission::parse_questions(input) {
        Ok(questions) => questions,
        Err(err) => return ToolOutcome::err(format!("{err:#}")),
    };
    let settings = &ctx.runtime.loaded.settings.missions;
    let (text, shown, asked) = {
        let mut guard = ctx.state.mission.lock().unwrap();
        let Some(mission) = guard.as_mut() else {
            return ToolOutcome::err("The mission ended; make a reasonable assumption and continue.");
        };
        // Attended means present: focused or typing, or an attached client
        // that is, for daemon missions.
        let unattended = !crate::presence::attended_for_question(ctx.runtime.unattended, mission.ext.unattended, ctx.state.daemon.in_daemon());
        let before = mission.ext.questions.len();
        let text = crate::mission::ask(mission, questions, settings.deadline_secs(unattended), unattended);
        let shown: Vec<String> = mission.ext.questions[before..]
            .iter()
            .filter(|q| q.is_pending())
            .map(|q| {
                format!("{} {}: {} · {}", q.id, q.header, q.question, q.outlook())
            })
            .collect();
        let asked: Vec<crate::mission::PendingQuestion> = mission.ext.questions[before..].iter().filter(|q| q.is_pending()).cloned().collect();
        (text, shown, asked)
    };
    let _ = persist_state(ctx);
    // Each question is a #mission thread waiting on the user (the answer is
    // a reply in it).
    if !asked.is_empty() {
        if let Some(me) = crate::talk::tool::me(ctx).or_else(|| crate::talk::speaker(&ctx.session_id)) {
            for q in &asked {
                let _ = crate::talk::post_question(&me.store, &me.name, q);
            }
        }
    }
    if !shown.is_empty() {
        crate::daemon::notify::notify(crate::daemon::notify::Kind::Question, "Meccha has a question", &shown.join("\n"));
        // The root's own question is on screen as its tool call; a
        // subagent's is not, so it gets a line.
        if let Some(tx) = ctx.event_tx.as_ref().filter(|_| ctx.depth > 0) {
            for line in &shown {
                let _ = tx.send(AgentEvent::Notice(format!("{line} · ctrl+g to answer")));
            }
        }
    }
    ToolOutcome::ok(text)
}
