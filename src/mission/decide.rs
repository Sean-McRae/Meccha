//! A question nobody answered in time, decided by the agent that asked it.
//!
//! When the deadline passes the agent is woken with the question, the option
//! it leaned to itself, what Meccha's checks and independent advisers say
//! ([`super::collective`]) and that nobody answered ([`wake`]). Nothing takes
//! effect until it decides, through `GoalUpdate`'s `decide` field: which
//! answer, why, and how it is undone. The workspace is saved right before, so
//! the human can overrule it later (`Agent::overrule`).
//!
//! What only the human may decide keeps waiting: a question or an option that
//! cannot be undone is refused here, and the agent hands back whatever else is
//! theirs (money, sending, deleting for good, permissions) with `leave`.

use super::{clip, record_decision, DecisionRecord, PendingQuestion, Vote};
use crate::harness::Mission;
use crate::tools::ToolContext;
use anyhow::{anyhow, bail, Result};
use serde_json::Value;

/// What the agent did with one question.
#[derive(Clone, Debug, PartialEq)]
pub enum Verdict {
    Decided { id: String, answer: String, why: String, undo: String },
    /// Left for the human, with no deadline.
    Left { id: String },
}

/// What the advice comes to, in a line.
pub fn advice_line(r: &DecisionRecord) -> String {
    match r.pick.as_str() {
        "" => format!("advice: {}", r.advice),
        pick => format!("advice: \"{pick}\", because {}", r.advice),
    }
}

/// Everything said for `r`'s options, a row each.
pub fn advice_rows(r: &DecisionRecord) -> Vec<String> {
    let mut rows: Vec<String> = r.readout.iter().map(|row| format!("Check: {row}")).collect();
    rows.extend(by_answer(&r.votes));
    rows
}

/// What the advisers said, a row for each answer: its reasons, each once, and
/// what its claims came to when they were looked up. How many gave an answer
/// is left out, for copies of one model go wrong together; which models gave
/// it is said when they were different ones.
pub fn by_answer(votes: &[Vote]) -> Vec<String> {
    let several = votes.iter().any(|v| v.model != votes[0].model);
    let mut choices: Vec<&str> = Vec::new();
    for v in votes {
        if !choices.contains(&v.choice.as_str()) {
            choices.push(&v.choice);
        }
    }
    // Who gave no answer comes last.
    choices.sort_by_key(|c| c.is_empty());
    let rows = choices.into_iter().map(|choice| {
        let mut said: Vec<String> = Vec::new();
        let mut models: Vec<&str> = Vec::new();
        for v in votes.iter().filter(|v| v.choice == choice) {
            let why = clip(v.why.trim().trim_end_matches('.'), 400);
            if !why.is_empty() && !said.contains(&why) {
                said.push(why);
            }
            if !models.contains(&v.model.as_str()) {
                models.push(&v.model);
            }
        }
        for c in votes.iter().filter(|v| v.choice == choice).flat_map(|v| &v.claims) {
            let found = match (c.verified, c.verdict.as_str()) {
                (_, "upheld") => format!("looked up again and so: {}", c.text),
                (_, "rejected") => format!("looked up again and not so: {}", c.text),
                (true, _) => format!("its evidence is there: {} ({})", c.text, clip(&c.check, 160)),
                (false, _) => format!("no evidence was found for: {}", c.text),
            };
            if !said.contains(&found) {
                said.push(found);
            }
        }
        let by = if several { format!(" (from {})", models.join(" and ")) } else { String::new() };
        match choice {
            "" => format!("No answer{by}: {}", said.join(". ")),
            _ => format!("For \"{choice}\"{by}: {}", said.join(". ")),
        }
    });
    rows.collect()
}

/// The message that wakes the agent for `q`, whose time is up.
pub fn wake(q: &PendingQuestion, r: &DecisionRecord) -> String {
    let mut out = format!("<question-unanswered id=\"{}\">\nNobody answered in time. {} ({}): {}\nOptions:\n", q.id, q.id, q.header, q.question);
    for (i, o) in q.options.iter().enumerate() {
        let undo = match o.reversible {
            Some(true) => " (easy to undo)",
            Some(false) => " (cannot be undone: only the user may choose it)",
            None => "",
        };
        let what = if o.description.is_empty() { String::new() } else { format!(" — {}", o.description) };
        out.push_str(&format!("{}. {}{what}{undo}\n", i + 1, o.label));
    }
    match q.default.as_str() {
        "" => out.push_str("You named no option you lean to.\n"),
        lean => out.push_str(&format!("When you asked, you leaned to \"{lean}\".\n")),
    }
    for row in advice_rows(r) {
        out.push_str(&format!("{row}\n"));
    }
    out.push_str(&format!("Taken together: {}.\n\n", advice_line(r).trim_end_matches('.')));
    out.push_str(&format!(
        "It is yours to decide now: weigh this against what you know of the work; the advice binds nobody. Call GoalUpdate with {{\"decide\": [{{\"question\": \"{id}\", \"answer\": \"<an option, or your own>\", \"why\": \"…\", \"undo\": \"<how it is undone>\"}}]}}, then go on with it.\nWhen it spends money, sends or publishes something, deletes for good or grants a permission, only the user may decide it: {{\"decide\": [{{\"question\": \"{id}\", \"leave\": true}}]}}, and work on everything it does not block.\n</question-unanswered>",
        id = q.id
    ));
    out
}

/// Read and check `GoalUpdate`'s `decide`. Nothing is applied yet.
pub fn read(mission: Option<&Mission>, input: &Value, depth: usize) -> Result<Vec<Verdict>> {
    let Some(items) = input.get("decide").filter(|v| !v.is_null()) else { return Ok(Vec::new()) };
    let form = "[{\"question\": \"Q1\", \"answer\": \"…\", \"why\": \"…\", \"undo\": \"…\"}] or [{\"question\": \"Q1\", \"leave\": true}]";
    let one = [items.clone()];
    let items = match items {
        Value::Array(items) => items.as_slice(),
        Value::Object(_) => &one[..],
        _ => bail!("'decide' must be {form}"),
    };
    if depth > 0 {
        bail!("only the main agent decides a question the user did not answer: report what you found, and it decides");
    }
    let mission = mission.ok_or_else(|| anyhow!("there is no mission, so there is no question to decide"))?;
    let mut out: Vec<Verdict> = Vec::new();
    for (index, item) in items.iter().enumerate() {
        let field = |k: &str| item.get(k).and_then(Value::as_str).map(str::trim).unwrap_or("").to_string();
        let id = field("question");
        let q = mission.ext.questions.iter().find(|q| q.id.eq_ignore_ascii_case(&id)).ok_or_else(|| anyhow!("decide[{index}]: there is no question \"{id}\"; write {form}"))?;
        let id = q.id.clone();
        if out.iter().any(|v| matches!(v, Verdict::Decided { id: other, .. } | Verdict::Left { id: other } if *other == id)) {
            bail!("decide[{index}]: {id} is there twice");
        }
        let theirs = "it cannot be undone, so it stays with the user: work on everything it does not block";
        match q.status.as_str() {
            "with_agent" | "decided" | "pending" => {}
            "answered" => bail!("the user answered {id}: \"{}\". Their word stands", q.answer),
            "awaiting_human" if item["leave"] == true => continue,
            "awaiting_human" => bail!("{id}: {theirs}"),
            _ => bail!("{id} is not open any more"),
        }
        if item["leave"] == true {
            if q.status == "decided" {
                bail!("{id} is decided already (\"{}\"); decide it anew, or leave it as it is", q.answer);
            }
            out.push(Verdict::Left { id });
            continue;
        }
        if q.status == "pending" {
            let left = q.remaining_secs();
            let when = if left > 0 { format!("for {} more", super::short_duration(left)) } else { "until you are told that nobody answered".to_string() };
            bail!("{id} is with the user {when}: go on with what it does not block");
        }
        let (answer, why, undo) = (field("answer"), field("why"), field("undo"));
        if answer.is_empty() || why.is_empty() || undo.is_empty() {
            bail!("decide[{index}] needs 'answer', 'why' and 'undo' (how it is undone if the user wants it otherwise)");
        }
        let answer = q.option_named(&answer).unwrap_or(answer);
        if !q.reversible || q.options.iter().any(|o| o.label == answer && o.reversible == Some(false)) {
            bail!("{id}, \"{answer}\": {theirs}. Choose an option that can be undone, or {{\"question\": \"{id}\", \"leave\": true}}");
        }
        out.push(Verdict::Decided { id, answer, why, undo });
    }
    Ok(out)
}

/// Apply what [`read`] accepted: the workspace is saved, the decision goes to
/// the ledger, the decision register and the question's thread, and the
/// person is told. Returns a line for the agent per question.
pub fn apply(ctx: &ToolContext, verdicts: Vec<Verdict>) -> Vec<String> {
    verdicts
        .into_iter()
        .filter_map(|verdict| match verdict {
            Verdict::Left { id } => leave(ctx, &id),
            Verdict::Decided { id, answer, why, undo } => decided(ctx, &id, answer, why, undo),
        })
        .collect()
}

fn say(ctx: &ToolContext, line: String) {
    if let Some(tx) = &ctx.event_tx {
        let _ = tx.send(crate::agent::AgentEvent::Notice(line));
    }
}

fn leave(ctx: &ToolContext, id: &str) -> Option<String> {
    let question = {
        let mut guard = ctx.state.mission.lock().unwrap();
        let mission = guard.as_mut()?;
        let q = mission.ext.questions.iter_mut().find(|q| q.id == id)?;
        q.status = "awaiting_human".into();
        let question = q.question.clone();
        mission.ext.record("question", "agent", &format!("{id} {question} (left for the human)"));
        mission.touch();
        question
    };
    say(ctx, format!("{id} waits for you · {question} · /answer"));
    Some(format!("{id} waits for the user, with no deadline. Work on everything it does not block."))
}

fn decided(ctx: &ToolContext, id: &str, answer: String, why: String, undo: String) -> Option<String> {
    let (q, earlier) = {
        let guard = ctx.state.mission.lock().unwrap();
        let ext = &guard.as_ref()?.ext;
        let q = ext.questions.iter().find(|q| q.id == id)?.clone();
        let earlier = ext.decisions.iter().rev().find(|d| q.status == "decided" && d.question_id == id && d.overruled.is_empty()).cloned();
        (q, earlier)
    };
    // What was said before still stands behind a decision taken anew.
    let mut record = q.weighed.as_deref().cloned().or_else(|| earlier.clone()).unwrap_or_default();
    record.question_id = q.id.clone();
    record.question = format!("{} ({}): {}", q.id, q.header, q.question);
    record.options = q.labels();
    record.method = "agent".into();
    record.decision = answer;
    record.judge = why;
    record.undo = undo;
    record.supersedes = earlier.map(|d| d.id).unwrap_or_default();
    record.seen = false;
    record.checkpoint.clear();
    record.checkpoint_note.clear();
    match crate::snapshot::take(&ctx.session_dir, &ctx.cwd, &format!("{}-{}", q.id, ctx.session_id)) {
        Ok(commit) => record.checkpoint = commit,
        Err(err) => record.checkpoint_note = format!("{err:#}"),
    }
    record.complete_from(&q);
    record.register = register(ctx, &q, &record);
    if !q.worktrees.is_empty() {
        super::remove_unchosen_worktrees(&ctx.cwd, &q.worktrees, &record.decision);
    }
    let (text, record) = {
        let mut guard = ctx.state.mission.lock().unwrap();
        let mission = guard.as_mut()?;
        let text = record_decision(mission, record);
        (text, mission.ext.decisions.last()?.clone())
    };
    if let Some(me) = crate::talk::tool::me(ctx).or_else(|| crate::talk::speaker(&ctx.session_id)) {
        let _ = crate::talk::post_decision(&me.store, &record, &q.asked_at);
    }
    say(ctx, format!("Decided {id} without you: {} · {} · undo: {} · /mission decisions to overrule", record.decision, clip(&record.judge, 200), clip(&record.undo, 200)));
    Some(text)
}

/// The decision in the project's decision register; its path there.
fn register(ctx: &ToolContext, q: &PendingQuestion, record: &DecisionRecord) -> String {
    let mut context = format!("{}\n\nOptions: {}\n", record.question, record.options.join(" · "));
    for row in advice_rows(record) {
        context.push_str(&format!("\n{row}"));
    }
    if !record.advice.is_empty() {
        context.push_str(&format!("\nTaken together, {}", advice_line(record)));
    }
    let saved = if record.checkpoint.is_empty() { "No checkpoint.".to_string() } else { format!("Rollback checkpoint {}.", &record.checkpoint[..record.checkpoint.len().min(10)]) };
    let consequences = format!("Made by the agent after nobody answered in time. To undo it: {}. {saved} Overrule with /mission decisions.", record.undo.trim_end_matches('.'));
    crate::memory::registers::decide(
        &crate::memory::project_root(&ctx.cwd),
        crate::memory::registers::NewDecision {
            title: &format!("{} {}", q.id, q.header),
            context: &context,
            decision: &format!("{} ({})", record.decision, record.judge),
            consequences: &consequences,
            supersedes: None,
            status: "accepted",
            by: "agent",
            trust: crate::evidence::Trust::Trusted,
            door: &record.door,
            blast_radius: &record.blast_radius,
            rejected: &record.rejected,
        },
    )
    .map(|reg| {
        let ran: Vec<String> = record.readout.iter().map(|row| format!("cmd:{row}")).collect();
        crate::memory::works::put(ctx, "decision", format!("decision {:04}: {}", reg.number, record.decision), &ran, crate::evidence::Trust::Trusted, serde_json::json!({"kind": "decision", "number": reg.number}));
        crate::brain::tool::decided(ctx, reg.number, &format!("{} {}", record.question, record.decision), None, crate::evidence::Trust::Trusted);
        reg.rel
    })
    .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn mission(status: &str) -> Mission {
        let mut m = Mission::new("Cache");
        let input = json!({"questions": [{"question": "Which store?", "header": "Store", "default": "Memory",
            "options": [{"label": "Postgres", "reversible": false}, {"label": "SQLite", "reversible": true}, {"label": "Memory"}]}]});
        super::super::ask(&mut m, super::super::parse_questions(&input).unwrap(), 300, false);
        m.ext.questions[0].status = status.into();
        m
    }

    fn say(answer: &str) -> Value {
        json!({"decide": [{"question": "q1", "answer": answer, "why": "it is only a cache", "undo": "switch the setting back"}]})
    }

    #[test]
    fn the_agent_decides_only_what_is_its_to_decide() {
        let m = mission("with_agent");
        let took = read(Some(&m), &say("2"), 0).unwrap();
        assert_eq!(took, [Verdict::Decided { id: "Q1".into(), answer: "SQLite".into(), why: "it is only a cache".into(), undo: "switch the setting back".into() }]);
        // Its own answer counts too, and one object is as good as a list.
        assert!(matches!(&read(Some(&m), &json!({"decide": say("both, by size")["decide"][0]}), 0).unwrap()[0], Verdict::Decided { answer, .. } if answer == "both, by size"));
        let no = |m: &Mission, input: &Value, depth: usize| read(Some(m), input, depth).unwrap_err().to_string();
        assert!(no(&m, &say("Postgres"), 0).contains("stays with the user"));
        assert!(no(&m, &say("SQLite"), 1).contains("only the main agent"));
        assert!(no(&m, &json!({"decide": [{"question": "Q1", "answer": "SQLite"}]}), 0).contains("'undo'"));
        assert!(no(&mission("pending"), &say("SQLite"), 0).contains("is with the user for"));
        assert!(no(&mission("awaiting_human"), &say("SQLite"), 0).contains("stays with the user"));
        assert!(no(&mission("answered"), &say("SQLite"), 0).contains("Their word stands"));
        assert_eq!(read(Some(&m), &json!({"decide": [{"question": "Q1", "leave": true}]}), 0).unwrap(), [Verdict::Left { id: "Q1".into() }]);
        assert!(read(None, &json!({"goal": "x"}), 0).unwrap().is_empty());
    }

    #[test]
    fn it_is_woken_with_everything_it_needs_and_nothing_decided() {
        let m = mission("pending");
        let q = &m.ext.questions[0];
        let vote = |choice: &str| super::super::Vote { model: "m".into(), choice: choice.into(), why: "one file".into(), ..Default::default() };
        let record = DecisionRecord { votes: vec![vote("SQLite"), vote("Memory")], advice: "the advisers differ (\"SQLite\", \"Memory\")".into(), ..Default::default() };
        let text = wake(q, &record);
        for part in ["Nobody answered in time", "you leaned to \"Memory\"", "For \"SQLite\": one file", "advisers differ", "only the user may choose it", "\"leave\": true", "undo"] {
            assert!(text.contains(part), "{part}: {text}");
        }
        let mut bare = q.clone();
        bare.default.clear();
        assert!(wake(&bare, &record).contains("You named no option"));
    }

    #[test]
    fn answers_are_told_with_their_grounds_and_different_models_but_no_count() {
        let vote = |model: &str, choice: &str, why: &str, claims: &[(&str, bool, &str)]| super::super::Vote {
            model: model.into(),
            choice: choice.into(),
            why: why.into(),
            claims: claims.iter().map(|(text, verified, verdict)| super::super::VoteClaim { text: text.to_string(), verified: *verified, verdict: verdict.to_string(), check: "notes.txt:1".into(), ..Default::default() }).collect(),
            ..Default::default()
        };
        let one = by_answer(&[
            vote("m", "SQLite", "one file.", &[("it is a cache", true, "upheld")]),
            vote("m", "", "could not run: gone", &[]),
            vote("m", "SQLite", "one file", &[("it is a cache", true, "upheld"), ("nobody else writes", false, "")]),
            vote("m", "Postgres", "it is there", &[("a server runs", true, "rejected")]),
        ]);
        assert_eq!(
            one,
            [
                "For \"SQLite\": one file. looked up again and so: it is a cache. no evidence was found for: nobody else writes",
                "For \"Postgres\": it is there. looked up again and not so: a server runs",
                "No answer: could not run: gone",
            ]
        );
        // Two different models are two ways to look; that is said, and still
        // decides nothing.
        let two = by_answer(&[vote("a", "SQLite", "one file", &[]), vote("b", "SQLite", "easy to undo", &[]), vote("b", "Postgres", "scales", &[])]);
        assert_eq!(two, ["For \"SQLite\" (from a and b): one file. easy to undo", "For \"Postgres\" (from b): scales"]);
        assert!(by_answer(&[]).is_empty());
    }
}
