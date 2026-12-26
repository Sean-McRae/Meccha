//! Installed skills that wait for their part of the work. The first look
//! asks the model which of them are for which part; a model that has begun
//! to work does not stop to fetch one, so each is opened when the work gets
//! there. Where the work is, the model itself says, in a short question
//! beside it: words alike are no sign. What waits is kept with the session,
//! so that neither "go on", a restart nor a summing-up loses it.

use crate::agent::AgentEvent;
use crate::provider::{Block, ChatRequest, Message};
use crate::tools::ToolContext;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::path::PathBuf;
use tokio::sync::mpsc::UnboundedSender;

type Events = Option<UnboundedSender<AgentEvent>>;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Due {
    skill: String,
    part: String,
    /// The work begins with that part.
    first: bool,
    /// The request it was chosen for.
    request: String,
}

/// Steps until it is asked again where the work is, twice as many each time
/// it is at none of the parts; a new step of the plan asks at once.
const STEPS: usize = 4;

#[derive(Default)]
pub struct Waiting {
    /// The session folder they were read from, and they.
    due: Option<(PathBuf, Vec<Due>)>,
    steps: usize,
    every: usize,
    plan: String,
    asking: Option<tokio::task::JoinHandle<Vec<String>>>,
}

fn with<T>(ctx: &ToolContext, change: impl FnOnce(&mut Vec<Due>) -> T) -> T {
    let path = ctx.session_dir.join("skills_due.json");
    let mut waiting = ctx.state.skills_due.lock().unwrap();
    if waiting.due.as_ref().is_none_or(|(of, _)| *of != ctx.session_dir) {
        let kept = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        *waiting = Waiting { due: Some((ctx.session_dir.clone(), kept)), ..Waiting::default() };
    }
    let due = &mut waiting.due.as_mut().unwrap().1;
    let before = due.clone();
    let out = change(due);
    if *due != before {
        let _ = std::fs::create_dir_all(&ctx.session_dir).and_then(|_| std::fs::write(&path, serde_json::to_vec(due).unwrap_or_default()));
    }
    out
}

/// `skill` is for `part` of what `request` asks. What waited for an earlier
/// request goes on waiting: the next one may be no more than "go on".
pub fn add(ctx: &ToolContext, request: &str, skill: String, part: String, first: bool) {
    with(ctx, |due| {
        let mut request: String = request.chars().take(1_000).collect();
        // Chosen again: "go on" alone would not say what the work is.
        if let Some(before) = due.iter().position(|d| d.skill == skill).map(|at| due.remove(at)).filter(|d| d.request != request) {
            let all = format!("{}\n\n{request}", before.request);
            request = all.chars().skip(all.chars().count().saturating_sub(3_000)).collect();
        }
        due.push(Due { skill, part, first, request });
    });
}

/// The text of the skill the work begins with, unless it is `opened`.
pub async fn first(ctx: &ToolContext, tx: &Events, opened: &[String]) -> Option<String> {
    let due = with(ctx, |due| {
        due.retain(|d| !opened.contains(&d.skill));
        let (first, rest) = std::mem::take(due).into_iter().partition(|d| d.first);
        *due = rest;
        first
    });
    open(ctx, tx, due).await
}

/// The text of what is due now that the work stands where `messages` end.
/// Whether something else is, is asked beside it; nobody waits for that.
pub async fn now(ctx: &ToolContext, tx: &Events, model: &str, messages: &[Message]) -> Option<String> {
    if with(ctx, |due| due.is_empty()) {
        return None;
    }
    if let Some(text) = first(ctx, tx, &crate::compaction::skills_used(messages)).await {
        return Some(text);
    }
    let answered = ctx.state.skills_due.lock().unwrap().asking.take_if(|a| a.is_finished());
    if let Some(answer) = answered {
        let at = answer.await.unwrap_or_default();
        let here = with(ctx, |due| {
            let (here, rest): (Vec<Due>, _) = std::mem::take(due).into_iter().partition(|d| at.contains(&d.skill));
            *due = rest;
            here
        });
        {
            let mut waiting = ctx.state.skills_due.lock().unwrap();
            waiting.every = if here.is_empty() { waiting.every.max(STEPS) * 2 } else { STEPS };
        }
        if !here.is_empty() {
            return open(ctx, tx, here).await;
        }
    }
    let due = with(ctx, |due| due.clone());
    let plan = plan(ctx);
    let mut waiting = ctx.state.skills_due.lock().unwrap();
    waiting.steps += 1;
    let moved = !plan.is_empty() && plan != waiting.plan;
    if !due.is_empty() && waiting.asking.is_none() && (moved || waiting.steps >= waiting.every.max(STEPS)) {
        if moved {
            waiting.every = STEPS;
        }
        (waiting.steps, waiting.plan) = (0, plan.clone());
        let (ctx, request) = (ctx.clone(), question(model, &due, &plan, messages));
        waiting.asking = Some(tokio::spawn(async move {
            let reply = crate::first_look::answered(&ctx, request, None).await;
            let value = reply.as_deref().and_then(crate::first_look::object).unwrap_or_default();
            value["parts"].as_array().into_iter().flatten().filter_map(|n| Some(due.get((n.as_u64()? as usize).checked_sub(1)?)?.skill.clone())).collect()
        }));
    }
    None
}

/// The step of its plan the work is at.
fn plan(ctx: &ToolContext) -> String {
    let todos = ctx.state.todos.lock().unwrap();
    todos.iter().filter(|t| t["status"] == "in_progress").filter_map(|t| t["content"].as_str()).collect::<Vec<_>>().join("; ")
}

pub(crate) const WHERE: &str = "Somebody is at work on the request below (of several, on the last). For some parts of it there is a written way of working, handed over when the work gets to that part. Say which of these parts the work is at now or begins next. Answer right away. Reply with only JSON: {\"parts\": [2]}, by number; {\"parts\": []} while it is at none of them.";

fn question(model: &str, due: &[Due], plan: &str, messages: &[Message]) -> ChatRequest {
    let mut requests: Vec<&str> = due.iter().map(|d| d.request.as_str()).collect();
    requests.dedup();
    let parts: String = due.iter().enumerate().map(|(i, d)| format!("{}. {} ({})\n", i + 1, d.part, d.skill)).collect();
    let cut = |text: &str| { let short: String = text.chars().take(400).collect(); if short.len() < text.len() { format!("{short}…") } else { short } };
    let mut steps: Vec<String> = messages.iter().rev().filter(|m| m.role == "assistant").take(3).flat_map(|m| m.content.iter().rev().filter_map(|b| match b {
        Block::Text { text } => Some(cut(text)),
        Block::ToolUse { name, input, .. } => Some(format!("{name} {}", cut(&input.to_string()))),
        _ => None,
    }).collect::<Vec<_>>()).collect();
    steps.reverse();
    let plan = if plan.is_empty() { String::new() } else { format!("<step_of_the_plan>\n{plan}\n</step_of_the_plan>\n") };
    let text = format!("<request>\n{}\n</request>\n<parts>\n{parts}</parts>\n{plan}<last_steps>\n{}\n</last_steps>", requests.join("\n\n"), steps.join("\n"));
    ChatRequest::new(model, WHERE, vec![Message::user_text(text)], Vec::new(), 4_000)
}

/// Opened as the Skill tool opens them, and counted as such.
async fn open(ctx: &ToolContext, tx: &Events, due: Vec<Due>) -> Option<String> {
    let mut out = Vec::new();
    for Due { skill, part, .. } in due {
        let input = json!({"skill": skill});
        let got = crate::tools::registry::guarded_call(ctx, "Skill", &input).await;
        crate::memory::observe_tool(ctx, "Skill", &input, &got);
        if got.is_error {
            continue;
        }
        let part = if part.is_empty() { String::new() } else { format!(" for this part of the work: {part}") };
        if let Some(tx) = tx {
            let _ = tx.send(AgentEvent::Notice(format!("Opened the skill {skill}{part}")));
        }
        out.push(format!("Meccha opened the installed skill {skill}{part}. It is open now, as if you had called the Skill tool.\n{}", got.output));
    }
    (!out.is_empty()).then(|| out.join("\n\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock_server::{MockServer, Reply};

    #[tokio::test(flavor = "multi_thread")]
    async fn the_model_says_which_part_the_work_is_at_and_the_session_keeps_what_waits() {
        let dir = tempfile::tempdir().unwrap();
        let server = MockServer::start(vec![Reply::Text(r#"{"parts": []}"#.into()), Reply::Text(r#"{"parts": [2, 9]}"#.into()), Reply::Text(r#"{"parts": [1]}"#.into())]).await;
        let context = || {
            let mut ctx = crate::tools::tests::test_context(dir.path());
            ctx.runtime = crate::tools::tests::test_runtime(dir.path(), &server.url, 200_000, 5);
            let options = crate::context::LoadOptions { cwd: dir.path().into(), add_dirs: vec![], sources: Default::default(), settings_override: None, agents_json: None, plugin_dirs: vec![dir.path().join("lamps")], mcp_configs: vec![], bare: true, trust: Some(true) };
            std::sync::Arc::get_mut(&mut ctx.runtime).unwrap().loaded = crate::context::load_context(&options);
            ctx.session_dir = dir.path().join("session");
            ctx
        };
        for name in ["frame", "finish", "light"] {
            std::fs::create_dir_all(dir.path().join("lamps/skills").join(name)).unwrap();
            std::fs::write(dir.path().join("lamps/skills").join(name).join("SKILL.md"), format!("---\nname: {name}\ndescription: d\n---\nThis is how to {name}.")).unwrap();
        }
        let ctx = context();
        add(&ctx, "a lamp", "light".into(), "the candle".into(), false);
        add(&ctx, "a lamp", "frame".into(), "the ribs".into(), true);
        add(&ctx, "a lamp", "finish".into(), "the surface".into(), false);
        add(&ctx, "go on", "light".into(), "the bulb".into(), false);
        assert!(first(&ctx, &None, &[]).await.unwrap().contains("This is how to frame."));

        // Another session of the program goes on where the first one was.
        let ctx = context();
        let said = [Message::assistant_text("I look around")];
        let settle = |ctx: ToolContext| async move { while ctx.state.skills_due.lock().unwrap().asking.as_ref().is_some_and(|a| !a.is_finished()) { tokio::time::sleep(std::time::Duration::from_millis(5)).await } };
        for _ in 0..STEPS {
            assert_eq!(now(&ctx, &None, "test", &said).await, None);
        }
        settle(ctx.clone()).await;
        assert_eq!(server.bodies.lock().unwrap().len(), 1);
        let asked = server.bodies.lock().unwrap()[0].to_string();
        assert!(asked.contains("1. the surface (finish)") && asked.contains("2. the bulb (light)") && asked.contains("a lamp") && !asked.contains("candle") && asked.contains("go on") && asked.contains("I look around"), "{asked}");
        // At none: asked again later, or when the plan moves on.
        assert_eq!(now(&ctx, &None, "test", &said).await, None);
        assert!(ctx.state.skills_due.lock().unwrap().asking.is_none());
        *ctx.state.todos.lock().unwrap() = vec![json!({"content": "Wire it up", "status": "in_progress"})];
        assert_eq!(now(&ctx, &None, "test", &said).await, None);
        settle(ctx.clone()).await;
        let text = now(&ctx, &None, "test", &said).await.unwrap();
        assert!(text.contains("This is how to light.") && !text.contains("finish"), "{text}");
        assert_eq!(crate::compaction::skills_used(&[Message::from_meccha(text)]), ["light"]);
        // One the model opened itself is not handed over again.
        let own = [Message::assistant_blocks(vec![Block::ToolUse { id: "t".into(), name: "Skill".into(), input: json!({"skill": "finish"}) }])];
        assert_eq!(now(&ctx, &None, "test", &own).await, None);
        assert_eq!(std::fs::read_to_string(dir.path().join("session/skills_due.json")).unwrap(), "[]");
        for _ in 0..20 {
            assert_eq!(now(&ctx, &None, "test", &said).await, None);
        }
        assert_eq!(server.bodies.lock().unwrap().len(), 2, "nothing waits, nothing is asked");
    }
}
