//! Skills and tools the first look chose for parts of the work. A model that
//! has begun does not stop to fetch one, and often does several parts in one
//! step: so all are open before the work begins, in the order the work gets
//! to them, each with the part it is for.

use crate::agent::AgentEvent;
use crate::tools::ToolContext;
use serde_json::json;
use tokio::sync::mpsc::UnboundedSender;

type Events = Option<UnboundedSender<AgentEvent>>;

#[derive(Clone, Debug, PartialEq)]
pub struct Due {
    skill: String,
    part: String,
}

pub fn add(ctx: &ToolContext, skill: String, part: String) {
    let mut due = ctx.state.skills_due.lock().unwrap();
    if !due.iter().any(|d| d.skill == skill) {
        due.push(Due { skill, part });
    }
}

/// The texts of those chosen since the last time and not `opened`, as the
/// Skill tool gives them, and counted as such. What would fill more than a
/// quarter of a `window` of so many tokens is named instead.
pub async fn hand_over(ctx: &ToolContext, tx: &Events, window: usize, opened: &[String]) -> Option<String> {
    let due = std::mem::take(&mut *ctx.state.skills_due.lock().unwrap());
    let mut out: Vec<String> = Vec::new();
    for Due { skill, part } in due.into_iter().filter(|d| !opened.contains(&d.skill)) {
        let part = if part.is_empty() { String::new() } else { format!(" for this part of the work: {part}") };
        let Some(size) = ctx.runtime.find_skill(&skill).map(|s| s.body.len()) else {
            if let Some(tool) = tool(ctx, &skill, &part).await {
                if let Some(tx) = tx {
                    let _ = tx.send(AgentEvent::Notice(format!("Got {skill} ready{part}")));
                }
                out.push(tool);
            }
            continue;
        };
        // Four characters a token.
        if !out.is_empty() && out.iter().map(String::len).sum::<usize>() + size > window {
            out.push(format!("The skill {skill} is there too{part}. It is long (about {} tokens): open it with the Skill tool when the work gets there.", crate::tools::thousands((size / 400).max(1) * 100)));
            continue;
        }
        let input = json!({"skill": skill});
        let got = crate::tools::registry::guarded_call(ctx, "Skill", &input).await;
        crate::memory::observe_tool(ctx, "Skill", &input, &got);
        if got.is_error {
            continue;
        }
        if let Some(tx) = tx {
            let _ = tx.send(AgentEvent::Notice(format!("Opened the skill {skill}{part}")));
        }
        out.push(format!("Meccha opened the skill {skill}{part}. It is open now, as if you had called the Skill tool.\n{}", got.output));
    }
    (!out.is_empty()).then(|| out.join("\n\n"))
}

/// A tool server, with what its tools take, a tool that waited, loaded, or
/// what earlier work here found out.
async fn tool(ctx: &ToolContext, name: &str, part: &str) -> Option<String> {
    if let Some(tools) = crate::abilities::tools_of(&ctx.runtime, name) {
        return Some(format!("The tool server {name} is there{part}. {tools}"));
    }
    if let Some(brain) = crate::skill_list::brain_named(ctx, name) {
        // Another folder's is read, not taken over.
        if !brain.about.folders.contains(&crate::brain::facts::here(ctx).display().to_string()) {
            return Some(crate::brain::tool::learned_there(ctx, &brain));
        }
        crate::brain::tool::open(ctx, &brain.about.name, "", "Meccha").ok()?;
        return Some(format!("This goes on from earlier work here: its brain “{}” is open now and stands in the state of this session, what holds and what was refuted. Begin from there, and put down what you find.", brain.about.name));
    }
    let got = crate::tools::registry::guarded_call(ctx, "ToolSearch", &json!({"query": format!("select:{name}")})).await;
    (!got.is_error).then(|| format!("The tool {name} is there{part}. It is loaded: call it, or pass its name and input to ToolSearch where it is not in your list.\n{}", got.output))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compaction::{rehydration, skills_used, Rehydrate};
    use crate::provider::Message;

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
        let back = |text: String| rehydration(&[Message::from_meccha(text)], &[], &Rehydrate { cwd: dir.path(), budget_chars: 80_000, files_chars: 80_000, skill_body: &kept, instructions: vec![], code_map: None }).unwrap();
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
