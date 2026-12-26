//! Skills the first look chose for parts of the work. A model that
//! has begun does not stop to fetch one, and often does several parts in one
//! step: so all are open before the work begins, in the order the work gets
//! to them, each with the part it is for. What is not installed is brought in
//! beside the work: what comes at once is open with the others, the rest is
//! handed over at the first step after it has come.

use crate::agent::AgentEvent;
use crate::provider::{ChatRequest, Message};
use crate::tools::ToolContext;
use serde_json::json;
use std::time::Duration;
use tokio::sync::mpsc::UnboundedSender;
use tokio::task::JoinHandle;

type Events = Option<UnboundedSender<AgentEvent>>;

/// The skills of a plugin that was brought in, with the part each is for, or
/// why it was not. Nothing to say where the person said no.
type Fetched = Result<Vec<(String, String)>, String>;

/// How long the start waits for all that is brought in; the work begins then.
const START: Duration = Duration::from_millis(if cfg!(test) { 300 } else { 3_000 });

pub struct Due {
    /// A skill, or a plugin that is not installed.
    skill: String,
    part: String,
    from: Option<Store>,
}

struct Store {
    model: String,
    request: String,
    task: Option<JoinHandle<Fetched>>,
    /// The work was told that it comes.
    told: bool,
}

pub fn add(ctx: &ToolContext, skill: String, part: String) {
    push(ctx, Due { skill, part, from: None });
}

/// The same for a plugin of the person's lists that is not installed.
/// `model` is asked which of its skills `request` needs.
pub fn bring(ctx: &ToolContext, model: &str, request: &str, pack: String, part: String) {
    push(ctx, Due { skill: pack, part, from: Some(Store { model: model.into(), request: request.into(), task: None, told: false }) });
}

fn push(ctx: &ToolContext, one: Due) {
    let mut due = ctx.state.skills_due.lock().unwrap();
    if !due.iter().any(|d| d.skill == one.skill) {
        due.push(one);
    }
}

/// The texts of those chosen since the last time and not `opened`, as the
/// Skill tool gives them, and counted as such. What would fill more than a
/// quarter of a `window` of so many tokens is named instead.
pub async fn hand_over(ctx: &ToolContext, tx: &Events, window: usize, opened: &[String]) -> Option<String> {
    let mut due = std::mem::take(&mut *ctx.state.skills_due.lock().unwrap());
    let mut new = false;
    for Due { skill, part, from } in &mut due {
        if let Some(from) = from.as_mut().filter(|f| f.task.is_none()) {
            from.task = Some(fetch(ctx, tx, from, skill, part).await);
            new = true;
        }
    }
    let until = tokio::time::Instant::now() + if new { START } else { Duration::ZERO };
    let (mut out, mut used, mut later) = (Vec::new(), 0, Vec::new());
    for Due { skill, part, from } in due {
        let Some(mut from) = from else {
            if !opened.contains(&skill) {
                open(ctx, tx, window, &mut used, &mut out, &skill, &part).await;
            }
            continue;
        };
        let Some(mut task) = from.task.take() else { continue };
        let Ok(came) = tokio::time::timeout_at(until, &mut task).await else {
            if !std::mem::replace(&mut from.told, true) {
                out.push(format!("{skill}, a way of working for this part of the work ({part}), is being brought in and comes as a message when it is here. Begin with what does not hang on it."));
            }
            from.task = Some(task);
            later.push(Due { skill, part, from: Some(from) });
            continue;
        };
        match came.unwrap_or_else(|_| Err("it ended before it was here.".into())) {
            Ok(skills) => {
                let out_again = format!("/plugins remove {skill} takes it out again");
                say(tx, format!("Brought in {skill} ({out_again})"));
                let mut line = format!("Meccha brought in {skill} from the store. Tell the person at the end that it was added, and that {out_again}.");
                if skills.is_empty() {
                    line.push_str(&format!(" Nothing of it is open yet.\n{}", crate::skill_names::contents(&ctx.runtime, &skill).unwrap_or_default()));
                }
                out.push(line);
                for (one, part) in skills.iter().filter(|(s, _)| !opened.contains(s)) {
                    open(ctx, tx, window, &mut used, &mut out, one, part).await;
                }
            }
            Err(why) if why.is_empty() => {}
            Err(why) => {
                say(tx, format!("{skill} was not brought in: {}", why.lines().next().unwrap_or("")));
                out.push(crate::plugins::left_out(&ctx.config_dir, &skill, &why));
            }
        }
    }
    if !later.is_empty() {
        ctx.state.skills_due.lock().unwrap().splice(0..0, later);
    }
    (!out.is_empty()).then(|| out.join("\n\n"))
}

fn say(tx: &Events, line: String) {
    if let Some(tx) = tx {
        let _ = tx.send(AgentEvent::Notice(line));
    }
}

/// `used`: characters of the skills that are in `out`.
async fn open(ctx: &ToolContext, tx: &Events, window: usize, used: &mut usize, out: &mut Vec<String>, skill: &str, part: &str) {
    let Some(size) = ctx.runtime.find_skill(skill).map(|s| s.body.len()) else { return };
    let part = if part.is_empty() { String::new() } else { format!(" for this part of the work: {part}") };
    // Four characters a token.
    if *used > 0 && *used + size > window {
        out.push(format!("The installed skill {skill} is there too{part}. It is long (about {} tokens): open it with the Skill tool when the work gets there.", crate::tools::thousands((size / 400).max(1) * 100)));
        return;
    }
    let input = json!({"skill": skill});
    let got = crate::tools::registry::guarded_call(ctx, "Skill", &input).await;
    crate::memory::observe_tool(ctx, "Skill", &input, &got);
    if got.is_error {
        say(tx, format!("The skill {skill} did not open: {}", got.output.lines().next().unwrap_or("")));
        return;
    }
    say(tx, format!("Opened the skill {skill}{part}"));
    *used += got.output.len();
    out.push(format!("Meccha opened the installed skill {skill}{part}. It is open now, as if you had called the Skill tool.\n{}", got.output));
}

/// Bring a plugin in as the model would, with the same question to the
/// person; only that question is waited for here.
async fn fetch(ctx: &ToolContext, tx: &Events, from: &Store, pack: &str, part: &str) -> JoinHandle<Fetched> {
    let refused = |why: String| tokio::spawn(async move { Err(why) });
    let (ctx, model, request, pack, mut part) = (ctx.clone(), from.model.clone(), from.request.clone(), pack.to_string(), part.to_string());
    if crate::plugins::offered(&ctx.config_dir, &pack).is_none() {
        // It came by another way since it was chosen, or it is gone.
        return tokio::spawn(async move { if crate::skill_names::of(&ctx.runtime, &pack).is_empty() { Err(String::new()) } else { Ok(chosen(&ctx, &model, &request, &pack, &part).await) } });
    }
    let input = json!({"action": "install", "name": pack});
    let mut allowed = match crate::tools::registry::guard(&ctx, "Plugins", &input).await {
        Ok(allowed) => allowed,
        // The person knows what they said; a word with it is for the model.
        Err(no) if no.output.starts_with(crate::ui::USER_DENIED_PREFIX) && !no.output.contains("The user said:") => return refused(String::new()),
        Err(no) => return refused(no.output),
    };
    if !allowed.by_person {
        // The model chose this beside the work: a rule, a hook or an earlier
        // "always" is no word for it.
        if ctx.permissions.current_mode() != crate::config::PermissionMode::BypassPermissions {
            return refused("nobody was asked for this one, and a standing permission does not cover what is chosen beside the work.".into());
        }
        allowed.input[crate::plugins::UNASKED] = json!(true);
    }
    say(tx, format!("Bringing in {pack} for this part of the work: {part}"));
    if let Some(note) = &allowed.note {
        part.push_str(&format!(" (the user allowed it and said: {note})"));
    }
    tokio::spawn(async move {
        let got = crate::tools::registry::guarded(&ctx, "Plugins", allowed).await;
        crate::memory::observe_tool(&ctx, "Plugins", &input, &got);
        if got.is_error || crate::plugins::offered(&ctx.config_dir, &pack).is_some() {
            return Err(got.output);
        }
        Ok(chosen(&ctx, &model, &request, &pack, &part).await)
    })
}

pub(crate) const WHICH: &str = "Somebody is about to do the request below. For one part of it a pack of skills was brought in: each tells whoever does the work how experts do one kind of it. Say which of them that part needs, the one it begins with first. Answer right away: they are waiting. Reply with only JSON: {\"skills\": [{\"skill\": \"its name\", \"for\": \"the part of the work it is for\"}]}; {\"skills\": []} when none.";

/// Which skills of the plugin that came the work needs: it was chosen by what
/// the store says of it, and nobody at work stops to look what is inside.
async fn chosen(ctx: &ToolContext, model: &str, request: &str, pack: &str, part: &str) -> Vec<(String, String)> {
    let all = crate::skill_names::of(&ctx.runtime, pack);
    if all.len() < 2 {
        return all.into_iter().map(|s| (s.name, part.to_string())).collect();
    }
    let list: String = all.iter().map(|s| format!("- {}: {}\n", s.name, s.description)).collect();
    let text = format!("<request>\n{}\n</request>\n<part>\n{}\n</part>\n<skills>\n{list}</skills>", request, part);
    let reply = crate::first_look::answered(ctx, ChatRequest::new(model, WHICH, vec![Message::user_text(text)], Vec::new(), 4_000), None).await;
    let value = reply.as_deref().and_then(crate::first_look::object).unwrap_or_default();
    value["skills"].as_array().into_iter().flatten().filter_map(|s| {
        let name = all.iter().find(|a| a.name == s["skill"].as_str().unwrap_or_default())?.name.clone();
        Some((name, s["for"].as_str().filter(|p| !p.is_empty()).unwrap_or(part).chars().take(200).collect()))
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compaction::{rehydration, skills_used, Rehydrate};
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
        bring(ctx, "test", "a lamp", name.into(), "the ribs".into());
        let text = hand_over(ctx, &Some(tx), 200_000, &[]).await.unwrap_or_default();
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
        assert!(text.contains("opened the installed skill floors") && text.find("how to make floors.").unwrap() < text.find("how to make walls.").unwrap() && !text.contains("how to make doors") && !text.contains("no-such"), "{text}");
        assert_eq!(lines[1..], ["Brought in rooms (/plugins remove rooms takes it out again)", "Opened the skill floors for this part of the work: the boards", "Opened the skill walls for this part of the work: the ribs"]);
        let asked = server.bodies.lock().unwrap()[0].to_string();
        assert!(asked.contains("- doors: all of doors") && asked.contains("the ribs") && asked.contains("a lamp"), "{asked}");

        // Several at once: all come, in the order they were chosen.
        let dir = tempfile::tempdir().unwrap();
        let (ctx, _) = shop(dir.path(), &server.url, PermissionMode::BypassPermissions, None, &[]);
        bring(&ctx, "test", "a lamp", "rooms".into(), "the room".into());
        let (text, _) = due_now(&ctx, "lamps").await;
        assert!(has(&ctx) == ["lamps", "rooms"] && text.find("how to make floors.").unwrap() < text.find("Bend the ribs.").unwrap(), "{text}");

        // None chosen: the names are said, and nothing is called open.
        let dir = tempfile::tempdir().unwrap();
        let server = MockServer::start(vec![Reply::Text(r#"{"skills": []}"#.into())]).await;
        let (ctx, _) = shop(dir.path(), &server.url, PermissionMode::BypassPermissions, None, &[]);
        let (text, lines) = due_now(&ctx, "rooms").await;
        assert!(text.contains("Nothing of it is open yet") && text.contains("- doors: all of doors") && !text.contains("opened"), "{text}");
        assert!(lines.iter().all(|l| !l.contains("pened")) && lines[1].starts_with("Brought in rooms ("), "{lines:?}");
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
        // It is not fetched twice or told twice.
        assert_eq!(hand_over(&ctx, &None, 200_000, &[]).await, None);
        let text = loop {
            assert!(began.elapsed().as_secs() < 20);
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            if let Some(text) = hand_over(&ctx, &None, 200_000, &[]).await { break text }
        };
        assert!(text.contains("Bend the ribs.") && text.contains("opened the installed skill lamp-frame"), "{text}");
        assert!(ctx.state.skills_due.lock().unwrap().is_empty());
        assert_eq!(hand_over(&ctx, &None, 200_000, &[]).await, None);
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
        let due = |ctx: &ToolContext, name: &str| bring(ctx, "test", "a lamp", name.into(), "the ribs".into());

        // Nothing is asked: it comes in, said at once and at the end.
        for interactive in [false, true] {
            let (ctx, person) = context(&format!("free{interactive}"), PermissionMode::BypassPermissions, interactive, PermissionChoice::Deny);
            let (tx, mut seen) = tokio::sync::mpsc::unbounded_channel();
            due(&ctx, "lamps");
            let text = hand_over(&ctx, &Some(tx), 200_000, &[]).await.unwrap();
            assert!(text.contains("Bend the ribs.") && text.contains("Tell the person at the end") && text.contains("/plugins remove lamps"), "{text}");
            let mut lines = Vec::new();
            while let Ok(event) = seen.try_recv() {
                if let AgentEvent::Notice(line) = event { lines.push(line) }
            }
            assert_eq!(lines, ["Bringing in lamps for this part of the work: the ribs", "Brought in lamps (/plugins remove lamps takes it out again)", "Opened the skill lamp-frame for this part of the work: the ribs"]);
            // What starts programs is named and stays out.
            due(&ctx, "watch");
            let text = hand_over(&ctx, &None, 200_000, &[]).await.unwrap();
            assert!(text.contains("more than instructions: tool server w") && text.contains("- watch: looks on") && !text.contains("Look."), "{text}");
            assert_eq!((has(&ctx), person.1.lock().unwrap().len()), (vec!["lamps".to_string()], 0));
            // Only what stands in the person's lists, by its name there.
            for other in [dir.path().join("elsewhere").to_string_lossy().to_string(), "somebody/else".into(), "elsewhere".into()] {
                assert_eq!(crate::plugins::offered(&ctx.config_dir, &other), None);
                due(&ctx, &other);
                assert_eq!(hand_over(&ctx, &None, 200_000, &[]).await, None);
            }
            assert_eq!(has(&ctx), ["lamps"]);
        }

        // Every other mode asks the person as always, and their word holds.
        for mode in [PermissionMode::Default, PermissionMode::AcceptEdits, PermissionMode::Sandbox] {
            for (answer, comes) in [(PermissionChoice::Allow, true), (PermissionChoice::Deny, false)] {
                let (ctx, person) = context(&format!("asks{mode:?}{comes}"), mode, true, answer);
                due(&ctx, "lamps");
                let text = hand_over(&ctx, &None, 200_000, &[]).await;
                assert_eq!((text.is_some(), has(&ctx).len(), person.1.lock().unwrap().clone()), (comes, comes as usize, vec!["Plugins lamps".to_string()]), "{mode:?}");
            }
        }
        // Nobody there to ask: it stays out and is named.
        for mode in [PermissionMode::Default, PermissionMode::DontAsk] {
            let (ctx, _) = context(&format!("alone{mode:?}"), mode, false, PermissionChoice::Allow);
            due(&ctx, "lamps");
            let text = hand_over(&ctx, &None, 200_000, &[]).await.unwrap();
            assert!(text.contains("- lamps: how lamps are made") && text.contains("/plugins add lamps") && !text.contains("Bend") && has(&ctx).is_empty(), "{text}");
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn all_are_open_at_once_in_order_and_again_after_a_summing_up() {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = crate::tools::tests::test_context(dir.path());
        ctx.runtime = crate::tools::tests::test_runtime(dir.path(), "http://127.0.0.1:9", 200_000, 5);
        for (name, size) in [("frame", 10), ("finish", 10), ("light", 5_000)] {
            std::fs::create_dir_all(dir.path().join("lamps/skills").join(name)).unwrap();
            std::fs::write(dir.path().join("lamps/skills").join(name).join("SKILL.md"), format!("---\nname: {name}\ndescription: d\n---\nThis is how to {name}.{}", " Slowly.".repeat(size))).unwrap();
        }
        let options = crate::context::LoadOptions { cwd: dir.path().into(), add_dirs: vec![], sources: Default::default(), settings_override: None, agents_json: None, plugin_dirs: vec![dir.path().join("lamps")], mcp_configs: vec![], bare: true, trust: Some(true) };
        std::sync::Arc::get_mut(&mut ctx.runtime).unwrap().loaded = crate::context::load_context(&options);
        let choose = || for (skill, part) in [("light", "the bulb"), ("frame", "the ribs"), ("light", "again"), ("finish", "")] { add(&ctx, skill.into(), part.into()) };
        choose();
        let text = hand_over(&ctx, &None, 200_000, &[]).await.unwrap();
        let at = |what: &str| text.find(what).unwrap_or_else(|| panic!("{what}: {text}"));
        assert!(at("skill light for this part of the work: the bulb") < at("how to light.") && at("how to light.") < at("how to frame.") && at("how to frame.") < at("how to finish."), "{text}");
        assert_eq!(text.matches("how to light.").count(), 1);
        assert_eq!(hand_over(&ctx, &None, 200_000, &[]).await, None, "once");

        // A long talk is summed up, twice: each comes back.
        let kept = |name: &str| ctx.runtime.find_skill(name).map(|s| s.body.clone());
        let back = |text: String| rehydration(&[Message::from_meccha(text)], &[], &Rehydrate { cwd: dir.path(), budget_chars: 80_000, skill_body: &kept, instructions: vec![], code_map: None }).unwrap();
        let again = back(back(text));
        assert!(["how to light.", "how to frame.", "how to finish."].iter().all(|t| again.contains(t)), "{again}");

        // Open already, and in a small window: the first whole, the long one by name.
        add(&ctx, "frame".into(), "the ribs".into());
        choose();
        let text = hand_over(&ctx, &None, 8_000, &["finish".into()]).await.unwrap();
        assert!(text.contains("how to frame.") && !text.contains("how to light.") && text.contains("skill light is there too for this part of the work: the bulb. It is long (about 10,000 tokens)"), "{text}");
        assert_eq!(skills_used(&[Message::from_meccha(text)]), ["frame"]);
    }
}
