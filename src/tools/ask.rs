//! Questions to the person, and what happens when nobody answers.
//!
//! During a mission a question never waits (`mission::ask`). In an ordinary
//! session it opens a dialog and waits for `missions.questionDeadlineSecs`
//! (five minutes), longer while the person is at the keys
//! (`presence::nobody_answers`). After that the work goes on: what can be
//! undone is decided the way a mission decides it (`mission::collective`:
//! independent advisers whose claims are checked), with what was chosen and
//! why in the result, and what cannot be undone is left for the person.
//! Whatever they write later is a steer, and it wins.
//!
//! None of this grants anything: a question that asks for consent (a key, an
//! install) goes through [`ask_person`], where no answer is a no.

use super::{persist_state, ToolContext, ToolOutcome};
use crate::mission::{short_duration, PendingQuestion};
use crate::agent::AgentEvent;
use crate::ui::Asker;
use serde_json::Value;
use std::time::{Duration, Instant};

/// How the result starts when a question was left unanswered.
pub const UNANSWERED: &str = "No one answered";

pub(super) async fn ask_user(ctx: &ToolContext, input: &Value) -> ToolOutcome {
    let live = ctx.state.mission.lock().unwrap().as_ref().is_some_and(|m| m.is_live());
    if live {
        return ask_during_mission(ctx, input);
    }
    if !ctx.interactive {
        if ctx.runtime.unattended && ctx.depth == 0 {
            // Nobody will answer: each question's default applies now.
            return match crate::mission::parse_questions(input) {
                Ok(questions) => {
                    let lines: Vec<String> = questions.iter().map(|q| format!("- {}: \"{}\"", q.header, q.default)).collect();
                    ToolOutcome::ok(format!(
                        "No one can answer now (unattended run), so each question's default applies:\n{}\nContinue with these and list them as assumptions in your final answer.",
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
            let mut out = without_the_person(ctx, rest, &about).await;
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
    match put(ctx, questions)? {
        (answers, answered) if answered >= questions.as_array().map_or(0, Vec::len) => Ok(answers),
        _ => Err("no one answered, and that is not a yes".into()),
    }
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
    let nobody = nobody_there(ctx);
    let answer = ctx.prompter.questions(asker, questions, &nobody).await;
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

/// Settle the questions nobody answered, and tell the agent how.
async fn without_the_person(ctx: &ToolContext, questions: &[Value], about: &str) -> String {
    if let Some(tx) = &ctx.event_tx {
        let _ = tx.send(AgentEvent::Notice(format!("No answer in {} · the work goes on without it · write any time to decide it yourself", short_duration(patience(ctx).as_secs() as i64))));
    }
    let (mut decided, mut open) = (Vec::new(), Vec::new());
    for (i, item) in questions.iter().enumerate() {
        let words = item.get("question").and_then(Value::as_str).unwrap_or("").trim();
        let parsed = crate::mission::parse_questions(&serde_json::json!({ "questions": [item] })).ok().and_then(|mut q| q.pop());
        match parsed {
            Some(q) if !q.reversible => open.push(format!("- {words} It cannot be undone, so it stays theirs: leave that step, do everything else, and ask it at the end.")),
            Some(q) if q.impact == "benign" => decided.push(format!("- {words} \"{}\": the default you gave.", q.default)),
            Some(q) => {
                let q = PendingQuestion { id: format!("Q{}", i + 1), about: about.to_string(), asked_at: chrono::Utc::now().to_rfc3339(), ..q };
                match settle(ctx, &q).await {
                    Some(row) => decided.push(format!("- {words} {row}")),
                    None => return format!("{UNANSWERED} at first, but the person has just written: their message follows. Take it as their answer where it is one, and decide the rest yourself."),
                }
            }
            // Open words, no options to weigh: the agent knows most.
            None => decided.push(format!("- {words} Nothing to choose between was given: take the reading that what you know supports best.")),
        }
    }
    let mut out = format!("{UNANSWERED} within {}, so the work goes on without them.", short_duration(patience(ctx).as_secs() as i64));
    for row in decided.into_iter().chain(open) {
        out.push_str(&format!("\n{row}"));
    }
    out.push_str("\nTell them at the end what was chosen for them and why. If they write about it later, their word wins: change what followed from it.");
    out
}

/// Independent advisers weigh one question. `None` when the person wrote
/// meanwhile: their word is worth more than any adviser's.
async fn settle(ctx: &ToolContext, q: &PendingQuestion) -> Option<String> {
    let auditor = crate::mission::collective::FreshAuditor;
    let decided = crate::mission::collective::decide(ctx, q, &auditor);
    let written = async {
        match crate::input::active_session().filter(|_| ctx.depth == 0) {
            Some(session) => session.wait_steer().await,
            None => crate::agent_control::wait_steer(&ctx.session_id).await,
        }
    };
    let record = tokio::select! {
        biased;
        _ = written => return None,
        record = decided => record,
    };
    let why = record.votes.iter().find(|v| v.choice == record.decision && !v.why.is_empty()).map(|v| format!("; {}", v.why.trim_end_matches('.'))).unwrap_or_default();
    Some(format!("\"{}\": {}{why}.", record.decision, record.judge))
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
                let when = if q.status == "awaiting_human" {
                    "needs you".to_string()
                } else {
                    let left = q.remaining_secs();
                    if left > 0 { format!("default {} in {}", q.default, crate::mission::short_duration(left)) } else { format!("deciding now · default {}", q.default) }
                };
                format!("{} {}: {} · {when}", q.id, q.header, q.question)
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
