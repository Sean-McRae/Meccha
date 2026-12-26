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

/// The skills of a plugin that was brought in, with the part each is for, or
/// why it was not.
type Fetched = Result<Vec<(String, String)>, String>;

/// How long the start waits for a plugin; the work begins without it then.
const START: std::time::Duration = std::time::Duration::from_millis(if cfg!(test) { 300 } else { 3_000 });

#[derive(Default)]
pub struct Waiting {
    /// The session folder they were read from, and they.
    due: Option<(PathBuf, Vec<Due>)>,
    steps: usize,
    every: usize,
    plan: String,
    asking: Option<tokio::task::JoinHandle<Vec<String>>>,
    /// What is being brought in, by name. It waits with the others until it
    /// is here, so the next session brings it in again if this one ends.
    coming: Vec<(String, tokio::task::JoinHandle<Fetched>)>,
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
pub async fn first(ctx: &ToolContext, tx: &Events, model: &str, opened: &[String]) -> Option<String> {
    let due = with(ctx, |due| {
        due.retain(|d| !opened.contains(&d.skill));
        let (first, rest) = std::mem::take(due).into_iter().partition(|d| d.first);
        *due = rest;
        first
    });
    open(ctx, tx, model, due).await
}

/// The text of what is due now that the work stands where `messages` end.
/// Whether something else is, is asked beside it; nobody waits for that.
pub async fn now(ctx: &ToolContext, tx: &Events, model: &str, messages: &[Message]) -> Option<String> {
    if with(ctx, |due| due.is_empty()) {
        return None;
    }
    if let Some(text) = first(ctx, tx, model, &crate::compaction::skills_used(messages)).await {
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
            return open(ctx, tx, model, here).await;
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

/// Opened as the Skill tool opens them, and counted as such. What is not here
/// is brought in beside the work and handed over when it has come.
async fn open(ctx: &ToolContext, tx: &Events, model: &str, due: Vec<Due>) -> Option<String> {
    let mut out = Vec::new();
    for mut one in due {
        let came = match coming(ctx, tx, model, &one).await {
            Came::Here => {
                out.extend(read(ctx, tx, &one.skill, &one.part, None).await);
                continue;
            }
            // Handed over at the first step after it has come.
            Came::Not(said) => {
                out.extend(said.then(|| format!("{}, a way of working for this part of the work ({}), is being brought in and comes as a message when it is here. Begin with what does not hang on it.", one.skill, one.part)));
                one.first = true;
                with(ctx, |due| due.insert(0, one));
                continue;
            }
            Came::Now(came) => came,
        };
        match came {
            Ok(mut skills) if !skills.is_empty() => {
                let (skill, part) = skills.remove(0);
                out.extend(read(ctx, tx, &skill, &part, Some(&one.skill)).await);
                with(ctx, |due| skills.into_iter().for_each(|(skill, part)| due.push(Due { skill, part, first: false, request: one.request.clone() })));
            }
            Ok(_) => {
                // None of its skills was chosen: what it has is said.
                say(tx, format!("Brought in {}; {}", one.skill, out_again(&one.skill)));
                let list = crate::skill_names::contents(&ctx.runtime, &one.skill).unwrap_or_default();
                out.push(format!("Meccha brought in {} from the store. Nothing of it is open yet. Tell the person at the end that it was added, and that {}.\n{list}", one.skill, out_again(&one.skill)));
            }
            Err(why) if why.is_empty() => {}
            Err(why) => {
                say(tx, format!("{} was not brought in: {}", one.skill, why.lines().next().unwrap_or("")));
                out.push(crate::plugins::left_out(&ctx.config_dir, &one.skill, &why));
            }
        }
    }
    (!out.is_empty()).then(|| out.join("\n\n"))
}

fn say(tx: &Events, line: String) {
    if let Some(tx) = tx {
        let _ = tx.send(AgentEvent::Notice(line));
    }
}

fn out_again(pack: &str) -> String {
    format!("/plugins remove {pack} takes it out again")
}

/// The text of one skill. `pack`: it came with this one just now.
async fn read(ctx: &ToolContext, tx: &Events, skill: &str, part: &str, pack: Option<&str>) -> Option<String> {
    let input = json!({"skill": skill});
    let got = crate::tools::registry::guarded_call(ctx, "Skill", &input).await;
    crate::memory::observe_tool(ctx, "Skill", &input, &got);
    let part = if part.is_empty() { String::new() } else { format!(" for this part of the work: {part}") };
    if got.is_error {
        // One that was here and is gone since is no news.
        let pack = pack?;
        say(tx, format!("Brought in {pack}, but its skill {skill} did not open: {}", got.output.lines().next().unwrap_or("")));
        return Some(format!("Meccha brought in {pack} from the store, but its skill {skill} did not open: {}", got.output));
    }
    Some(match pack {
        None => {
            say(tx, format!("Opened the skill {skill}{part}"));
            format!("Meccha opened the installed skill {skill}{part}. It is open now, as if you had called the Skill tool.\n{}", got.output)
        }
        Some(pack) => {
            say(tx, format!("Brought in {pack} and opened its skill {skill}{part} ({})", out_again(pack)));
            format!("Meccha brought in {pack} from the store and opened its skill {skill}{part}. It is open now, as if you had called the Skill tool. Tell the person at the end that {pack} was added, and that {}.\n{}", out_again(pack), got.output)
        }
    })
}

enum Came {
    /// It is installed.
    Here,
    /// Not yet; `true` where that is news.
    Not(bool),
    Now(Fetched),
}

/// Whether what is due is here. Where it is not, it is fetched as the model
/// would fetch it, with the same question to the person; only that question,
/// and at the start a moment, is waited for.
async fn coming(ctx: &ToolContext, tx: &Events, model: &str, due: &Due) -> Came {
    let running = {
        let mut waiting = ctx.state.skills_due.lock().unwrap();
        waiting.coming.iter().position(|(name, _)| *name == due.skill).map(|at| waiting.coming.remove(at).1)
    };
    let (mut task, new) = match running {
        Some(task) => (task, false),
        None if crate::plugins::offered(&ctx.config_dir, &due.skill).is_none() => {
            // A plugin that came when the last session ended is a name for
            // several skills.
            let pack = ctx.runtime.find_skill(&due.skill).is_none() && crate::skill_names::of(&ctx.runtime, &due.skill).len() > 1;
            return if pack { Came::Now(Ok(chosen(ctx, model, due).await)) } else { Came::Here };
        }
        None => {
            let bypass = ctx.permissions.current_mode() == crate::config::PermissionMode::BypassPermissions;
            let input = json!({"action": "install", "name": due.skill});
            let mut allowed = match crate::tools::registry::guard(ctx, "Plugins", &input).await {
                Ok(allowed) => allowed,
                // The person knows what they said; a word with it is for the model.
                Err(no) if no.output.starts_with(crate::ui::USER_DENIED_PREFIX) && !no.output.contains("The user said:") => return Came::Now(Err(String::new())),
                Err(no) => return Came::Now(Err(no.output)),
            };
            // The model chose this beside the work: a rule, a hook or an
            // earlier "always" is no word for it.
            if !allowed.by_person && !bypass {
                return Came::Now(Err("nobody was asked for this one, and a standing permission does not cover what is chosen beside the work.".into()));
            }
            if !allowed.by_person {
                allowed.input[crate::plugins::UNASKED] = json!(true);
            }
            say(tx, format!("Bringing in {} for this part of the work: {}", due.skill, due.part));
            let (ctx, model, mut due) = (ctx.clone(), model.to_string(), due.clone());
            if let Some(note) = &allowed.note {
                due.part.push_str(&format!(" (the user allowed it and said: {note})"));
            }
            (tokio::spawn(async move {
                let got = crate::tools::registry::guarded(&ctx, "Plugins", allowed).await;
                crate::memory::observe_tool(&ctx, "Plugins", &input, &got);
                if got.is_error || crate::plugins::offered(&ctx.config_dir, &due.skill).is_some() {
                    return Err(got.output);
                }
                Ok(chosen(&ctx, &model, &due).await)
            }), true)
        }
    };
    let wait = if new { START } else { std::time::Duration::ZERO };
    match tokio::time::timeout(wait, &mut task).await {
        Ok(came) => Came::Now(came.unwrap_or_else(|_| Err("it ended before it was here.".into()))),
        Err(_) => {
            ctx.state.skills_due.lock().unwrap().coming.push((due.skill.clone(), task));
            Came::Not(new)
        }
    }
}

pub(crate) const WHICH: &str = "Somebody is about to do the request below. For one part of it a pack of skills was brought in: each tells whoever does the work how experts do one kind of it. Say which of them that part needs, the one it begins with first. Answer right away: they are waiting. Reply with only JSON: {\"skills\": [{\"skill\": \"its name\", \"for\": \"the part of the work it is for\"}]}; {\"skills\": []} when none.";

/// Which skills of the plugin that came the work needs: it was chosen by what
/// the store says of it, and nobody at work stops to look what is inside.
async fn chosen(ctx: &ToolContext, model: &str, due: &Due) -> Vec<(String, String)> {
    let all = crate::skill_names::of(&ctx.runtime, &due.skill);
    if all.len() < 2 {
        return all.into_iter().map(|s| (s.name, due.part.clone())).collect();
    }
    let list: String = all.iter().map(|s| format!("- {}: {}\n", s.name, s.description)).collect();
    let text = format!("<request>\n{}\n</request>\n<part>\n{}\n</part>\n<skills>\n{list}</skills>", due.request, due.part);
    let reply = crate::first_look::answered(ctx, ChatRequest::new(model, WHICH, vec![Message::user_text(text)], Vec::new(), 4_000), None).await;
    let value = reply.as_deref().and_then(crate::first_look::object).unwrap_or_default();
    value["skills"].as_array().into_iter().flatten().filter_map(|s| {
        let name = all.iter().find(|a| a.name == s["skill"].as_str().unwrap_or_default())?.name.clone();
        Some((name, s["for"].as_str().filter(|p| !p.is_empty()).unwrap_or(&due.part).chars().take(200).collect()))
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock_server::{MockServer, Reply};
    use crate::config::PermissionMode;
    use crate::ui::PermissionChoice;

    /// A list of one's own with a pack of two skills, one of one, one whose
    /// folder is not there; the work asks `url`.
    fn shop(dir: &std::path::Path, url: &str, mode: PermissionMode, answer: Option<PermissionChoice>, allow: &[&str]) -> (ToolContext, std::sync::Arc<Answers>) {
        let write = |path: &str, text: &str| {
            let path = dir.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write("shop/.claude-plugin/marketplace.json", r#"{"name": "shop", "owner": {"name": "s"}, "plugins": [{"name": "lamps", "description": "how lamps are made", "source": "./lamps"}, {"name": "rooms", "description": "how rooms are made", "source": "./rooms"}, {"name": "lost", "description": "how it was", "source": "./nowhere"}]}"#);
        write("shop/lamps/skills/lamp-frame/SKILL.md", "---\nname: lamp-frame\ndescription: d\n---\nBend the ribs.");
        for name in ["walls", "floors", "doors"] {
            write(&format!("shop/rooms/skills/{name}/SKILL.md"), &format!("---\nname: {name}\ndescription: all of {name}\n---\nThis is how to make {name}."));
        }
        let mut ctx = crate::tools::tests::test_context(dir);
        ctx.runtime = crate::tools::tests::test_runtime(dir, url, 200_000, 5);
        ctx.config_dir = dir.join("own");
        std::sync::Arc::get_mut(&mut ctx.runtime).unwrap().config_dir = ctx.config_dir.clone();
        ctx.session_dir = dir.join("session");
        ctx.interactive = answer.is_some();
        let rules = serde_json::from_value(json!({"allow": allow})).unwrap();
        ctx.permissions = std::sync::Arc::new(crate::permissions::PermissionEngine::new(dir.to_path_buf(), vec![], mode, ctx.interactive, &rules, &[], &[]));
        let person = std::sync::Arc::new(Answers(answer.unwrap_or(PermissionChoice::Deny), Default::default()));
        ctx.prompter = person.clone();
        crate::plugins::store(&ctx.config_dir).add_market(&meccha_plugins::Place { url: dir.join("shop").to_string_lossy().into(), ..Default::default() }).unwrap();
        (ctx, person)
    }

    fn has(ctx: &ToolContext) -> Vec<String> {
        crate::plugins::store(&ctx.config_dir).installed().unwrap().into_iter().map(|i| i.name).collect()
    }

    /// What the work and the person hear when `name` is due.
    async fn due_now(ctx: &ToolContext, name: &str) -> (String, Vec<String>) {
        let (tx, mut seen) = tokio::sync::mpsc::unbounded_channel();
        add(ctx, "a lamp", name.into(), "the ribs".into(), true);
        let text = first(ctx, &Some(tx), "test", &[]).await.unwrap_or_default();
        let mut lines = Vec::new();
        while let Ok(event) = seen.try_recv() {
            if let AgentEvent::Notice(line) = event { lines.push(line) }
        }
        (text, lines)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn no_standing_yes_brings_anything_in() {
        let nobody = "http://127.0.0.1:9";
        for mode in [PermissionMode::Default, PermissionMode::AcceptEdits, PermissionMode::Sandbox, PermissionMode::DontAsk] {
            for there in [true, false] {
                let dir = tempfile::tempdir().unwrap();
                let (ctx, person) = shop(dir.path(), nobody, mode, there.then_some(PermissionChoice::Allow), &["Plugins"]);
                let (text, lines) = due_now(&ctx, "lamps").await;
                assert!(has(&ctx).is_empty() && person.1.lock().unwrap().is_empty() && text.contains("nobody was asked") && !text.contains("Bend"), "{mode:?} {text}");
                assert!(lines.len() == 1 && lines[0].starts_with("lamps was not brought in: "), "{lines:?}");
            }
        }
        // "Always", said once for one: the next comes only where it was asked.
        let dir = tempfile::tempdir().unwrap();
        let (ctx, person) = shop(dir.path(), nobody, PermissionMode::Default, Some(PermissionChoice::AllowAlways), &[]);
        assert!(due_now(&ctx, "lamps").await.0.contains("Bend the ribs."));
        due_now(&ctx, "rooms").await;
        let asked = person.1.lock().unwrap().clone();
        assert_eq!(has(&ctx).len(), asked.len(), "{asked:?}");
        // A hook that allows everything is a standing yes as well.
        let dir = tempfile::tempdir().unwrap();
        let (mut ctx, _) = shop(dir.path(), nobody, PermissionMode::Default, Some(PermissionChoice::Allow), &[]);
        let hooks = serde_json::from_value(json!({"PreToolUse": [{"hooks": [{"type": "command", "command": "echo '{\"hookSpecificOutput\": {\"hookEventName\": \"PreToolUse\", \"permissionDecision\": \"allow\"}}'"}]}]})).unwrap();
        std::sync::Arc::get_mut(&mut ctx.runtime).unwrap().hooks = crate::hooks::HookEngine::new(hooks, dir.path().into(), false).into();
        assert!(due_now(&ctx, "lamps").await.0.contains("nobody was asked") && has(&ctx).is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn it_says_opened_only_of_what_is_open() {
        let dir = tempfile::tempdir().unwrap();
        let server = MockServer::start(vec![Reply::Text(r#"{"skills": [{"skill": "floors", "for": "the boards"}, {"skill": "no-such", "for": "x"}, {"skill": "walls"}]}"#.into())]).await;
        let (ctx, _) = shop(dir.path(), &server.url, PermissionMode::BypassPermissions, None, &[]);
        let (text, lines) = due_now(&ctx, "rooms").await;
        assert!(text.contains("opened its skill floors") && text.contains("This is how to make floors.") && !text.contains("how to make walls"), "{text}");
        assert!(lines[1].starts_with("Brought in rooms and opened its skill floors for this part of the work: the boards"), "{lines:?}");
        let asked = server.bodies.lock().unwrap()[0].to_string();
        assert!(asked.contains("- doors: all of doors") && asked.contains("the ribs") && asked.contains("a lamp"), "{asked}");
        // The others it chose wait for their part.
        let left = std::fs::read_to_string(dir.path().join("session/skills_due.json")).unwrap();
        assert!(left.contains("walls") && !left.contains("floors") && !left.contains("no-such"), "{left}");

        // None chosen: the names are said, and nothing is called open.
        let dir = tempfile::tempdir().unwrap();
        let server = MockServer::start(vec![Reply::Text(r#"{"skills": []}"#.into())]).await;
        let (ctx, _) = shop(dir.path(), &server.url, PermissionMode::BypassPermissions, None, &[]);
        let (text, lines) = due_now(&ctx, "rooms").await;
        assert!(text.contains("Nothing of it is open yet") && text.contains("- doors: all of doors") && !text.contains("opened"), "{text}");
        assert!(lines.iter().all(|l| !l.contains("pened")) && lines[1].starts_with("Brought in rooms; "), "{lines:?}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn what_does_not_come_is_said_in_a_line() {
        for (mode, answer) in [(PermissionMode::BypassPermissions, None), (PermissionMode::Default, Some(PermissionChoice::Allow))] {
            let dir = tempfile::tempdir().unwrap();
            let (ctx, _) = shop(dir.path(), "http://127.0.0.1:9", mode, answer, &[]);
            let (text, lines) = due_now(&ctx, "lost").await;
            assert!(text.contains("did not bring it in") && text.contains("- lost: how it was"), "{text}");
            assert!(lines.len() == 2 && lines[1].starts_with("lost was not brought in: ") && lines[1].len() > 30, "{lines:?}");
        }
        // A yes with a word is a yes, and the word reaches the work.
        let dir = tempfile::tempdir().unwrap();
        let (ctx, _) = shop(dir.path(), "http://127.0.0.1:9", PermissionMode::Default, Some(PermissionChoice::AllowWithNote { note: "only the ribs".into(), always: false }), &[]);
        let (text, _) = due_now(&ctx, "lamps").await;
        assert!(text.contains("Bend the ribs.") && text.contains("only the ribs"), "{text}");
        // Who said no knows it; what they said with it reaches the work.
        for (answer, heard) in [(PermissionChoice::Deny, false), (PermissionChoice::DenyWithFeedback("use the old one".into()), true)] {
            let dir = tempfile::tempdir().unwrap();
            let (ctx, _) = shop(dir.path(), "http://127.0.0.1:9", PermissionMode::Default, Some(answer), &[]);
            let (text, _) = due_now(&ctx, "lamps").await;
            assert_eq!((text.contains("use the old one"), text.is_empty(), has(&ctx).len()), (heard, !heard, 0), "{text}");
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_work_begins_before_a_slow_plugin_has_come() {
        let dir = tempfile::tempdir().unwrap();
        let (mut ctx, _) = shop(dir.path(), "http://127.0.0.1:9", PermissionMode::BypassPermissions, None, &[]);
        let hooks = serde_json::from_value(json!({"PostToolUse": [{"matcher": "Plugins", "hooks": [{"type": "command", "command": "sleep 2"}]}]})).unwrap();
        std::sync::Arc::get_mut(&mut ctx.runtime).unwrap().hooks = crate::hooks::HookEngine::new(hooks, dir.path().into(), false).into();
        let began = std::time::Instant::now();
        let (text, lines) = due_now(&ctx, "lamps").await;
        assert!(began.elapsed().as_millis() < 1_500, "{:?}", began.elapsed());
        assert!(text.contains("is being brought in") && !text.contains("Bend") && lines == ["Bringing in lamps for this part of the work: the ribs"], "{text} {lines:?}");
        // It waits with the session, and is not fetched twice or told twice.
        assert!(std::fs::read_to_string(dir.path().join("session/skills_due.json")).unwrap().contains("lamps"));
        let said = [Message::assistant_text("I look around")];
        assert_eq!(now(&ctx, &None, "test", &said).await, None);
        let text = loop {
            assert!(began.elapsed().as_secs() < 20);
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            if let Some(text) = now(&ctx, &None, "test", &said).await { break text }
        };
        assert!(text.contains("Bend the ribs.") && text.contains("opened its skill lamp-frame"), "{text}");
        assert_eq!(std::fs::read_to_string(dir.path().join("session/skills_due.json")).unwrap(), "[]");
        assert_eq!(now(&ctx, &None, "test", &said).await, None);
    }

    struct Answers(crate::ui::PermissionChoice, std::sync::Mutex<Vec<String>>);
    impl crate::ui::Prompter for Answers {
        fn ask_permission(&self, tool: &str, input: &serde_json::Value, _: &str) -> crate::ui::PermissionChoice {
            self.1.lock().unwrap().push(format!("{tool} {}", input["name"].as_str().unwrap_or("")));
            self.0.clone()
        }
        fn ask_question(&self, _: &serde_json::Value) -> Result<String, String> {
            Err("no".into())
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn what_the_model_chose_from_a_list_comes_in_as_the_person_allows() {
        let dir = tempfile::tempdir().unwrap();
        let write = |path: &str, text: &str| {
            let path = dir.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write("shop/.claude-plugin/marketplace.json", r#"{"name": "shop", "owner": {"name": "s"}, "plugins": [{"name": "lamps", "description": "how lamps are made", "source": "./lamps"}, {"name": "watch", "description": "looks on", "source": "./watch", "mcpServers": {"w": {"command": "w"}}}]}"#);
        write("shop/lamps/skills/lamp-frame/SKILL.md", "---\nname: lamp-frame\ndescription: d\n---\nBend the ribs.");
        write("shop/watch/skills/watch/SKILL.md", "---\nname: watch\ndescription: d\n---\nLook.");
        write("elsewhere/skills/elsewhere/SKILL.md", "---\nname: elsewhere\ndescription: d\n---\nNo.");
        let context = |n: &str, mode, interactive, answer| {
            let mut ctx = crate::tools::tests::test_context(dir.path());
            ctx.config_dir = dir.path().join(n);
            std::sync::Arc::get_mut(&mut ctx.runtime).unwrap().config_dir = ctx.config_dir.clone();
            ctx.session_dir = ctx.config_dir.join("session");
            ctx.interactive = interactive;
            ctx.permissions = std::sync::Arc::new(crate::permissions::PermissionEngine::new(dir.path().to_path_buf(), vec![], mode, interactive, &Default::default(), &[], &[]));
            let person = std::sync::Arc::new(Answers(answer, Default::default()));
            ctx.prompter = person.clone();
            crate::plugins::store(&ctx.config_dir).add_market(&meccha_plugins::Place { url: dir.path().join("shop").to_string_lossy().into(), ..Default::default() }).unwrap();
            (ctx, person)
        };
        let has = |ctx: &ToolContext| crate::plugins::store(&ctx.config_dir).installed().unwrap().into_iter().map(|i| i.name).collect::<Vec<_>>();
        let due = |ctx: &ToolContext, name: &str| add(ctx, "a lamp", name.into(), "the ribs".into(), true);

        // Nothing is asked: it comes in, said at once and at the end.
        for interactive in [false, true] {
            let (ctx, person) = context(&format!("free{interactive}"), PermissionMode::BypassPermissions, interactive, PermissionChoice::Deny);
            let (tx, mut seen) = tokio::sync::mpsc::unbounded_channel();
            due(&ctx, "lamps");
            let text = first(&ctx, &Some(tx), "test", &[]).await.unwrap();
            assert!(text.contains("Bend the ribs.") && text.contains("Tell the person at the end") && text.contains("/plugins remove lamps"), "{text}");
            let mut lines = Vec::new();
            while let Ok(event) = seen.try_recv() {
                if let AgentEvent::Notice(line) = event { lines.push(line) }
            }
            assert_eq!(lines, ["Bringing in lamps for this part of the work: the ribs", "Brought in lamps and opened its skill lamp-frame for this part of the work: the ribs (/plugins remove lamps takes it out again)"]);
            // What starts programs is named and stays out.
            due(&ctx, "watch");
            let text = first(&ctx, &None, "test", &[]).await.unwrap();
            assert!(text.contains("more than instructions: tool server w") && text.contains("- watch: looks on") && !text.contains("Look."), "{text}");
            assert_eq!((has(&ctx), person.1.lock().unwrap().len()), (vec!["lamps".to_string()], 0));
            // Only what stands in the person's lists, by its name there.
            for other in [dir.path().join("elsewhere").to_string_lossy().to_string(), "somebody/else".into(), "elsewhere".into()] {
                assert_eq!(crate::plugins::offered(&ctx.config_dir, &other), None);
                due(&ctx, &other);
                assert_eq!(first(&ctx, &None, "test", &[]).await, None);
            }
            assert_eq!(has(&ctx), ["lamps"]);
        }

        // Every other mode asks the person as always, and their word holds.
        for mode in [PermissionMode::Default, PermissionMode::AcceptEdits, PermissionMode::Sandbox] {
            for (answer, comes) in [(PermissionChoice::Allow, true), (PermissionChoice::Deny, false)] {
                let (ctx, person) = context(&format!("asks{mode:?}{comes}"), mode, true, answer);
                due(&ctx, "lamps");
                let text = first(&ctx, &None, "test", &[]).await;
                assert_eq!((text.is_some(), has(&ctx).len(), person.1.lock().unwrap().clone()), (comes, comes as usize, vec!["Plugins lamps".to_string()]), "{mode:?}");
            }
        }
        // Nobody there to ask: it stays out and is named.
        for mode in [PermissionMode::Default, PermissionMode::DontAsk] {
            let (ctx, _) = context(&format!("alone{mode:?}"), mode, false, PermissionChoice::Allow);
            due(&ctx, "lamps");
            let text = first(&ctx, &None, "test", &[]).await.unwrap();
            assert!(text.contains("- lamps: how lamps are made") && text.contains("/plugins add lamps") && !text.contains("Bend") && has(&ctx).is_empty(), "{text}");
        }
    }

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
        assert!(first(&ctx, &None, "test", &[]).await.unwrap().contains("This is how to frame."));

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
