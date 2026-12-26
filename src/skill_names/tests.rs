use super::*;
use crate::tools::{execute_tool, tests::test_context, ToolContext};
use serde_json::json;
use std::sync::Arc;

fn put(root: &Path, files: &[(&str, &str)]) {
    for (path, text) in files {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
}

fn skill(name: &str, body: &str) -> String {
    format!("---\nname: {name}\ndescription: What {name} is for\n---\n{body}")
}

/// A session that began with these plugins.
fn session(dir: &Path, plugins: Vec<PathBuf>) -> ToolContext {
    let mut ctx = test_context(dir);
    let loaded = crate::context::load_context(&crate::context::LoadOptions { cwd: dir.to_path_buf(), add_dirs: vec![], sources: Default::default(), settings_override: None, agents_json: None, plugin_dirs: plugins, mcp_configs: vec![], bare: true, trust: Some(true) });
    let rt = Arc::get_mut(&mut ctx.runtime).expect("nobody else has it yet");
    rt.loaded = loaded;
    ctx
}

async fn open(ctx: &ToolContext, name: &str) -> (bool, String) {
    let done = execute_tool(ctx, "Skill", &json!({"skill": name})).await;
    (!done.is_error, done.output)
}

async fn install(ctx: &ToolContext, from: &Path) -> String {
    let done = execute_tool(ctx, "Plugins", &json!({"action": "install", "name": from.to_string_lossy()})).await;
    assert!(!done.is_error, "{}", done.output);
    done.output
}

/// A pack with one skill in another's folder, and one its list leaves out.
fn games(root: &Path) -> PathBuf {
    let at = root.join("games");
    put(&at, &[
        (".claude-plugin/plugin.json", r#"{"name": "games"}"#),
        ("skills/game-development/SKILL.md", &skill("game-development", "For the browser go to game-development/web-games.")),
        ("skills/game-development/web-games/SKILL.md", &skill("web-games", "In the browser.")),
        ("skills/look/SKILL.md", &skill("look", "Colours come from palette-maker, then use light.")),
        ("skills/light/SKILL.md", &skill("light", "Light it.")),
        ("extra/palette-maker/SKILL.md", &skill("palette-maker", "Pick colours.")),
        ("extra/nobody-speaks-of-it/SKILL.md", &skill("nobody-speaks-of-it", "Alone.")),
    ]);
    at
}

#[tokio::test]
async fn a_skill_inside_another_opens_and_the_outer_one_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = session(dir.path(), vec![games(dir.path())]);
    let (well, outer) = open(&ctx, "game-development").await;
    assert!(well && outer.contains("Inside it are more skills, each opened with the Skill tool by its name: web-games\n"), "{outer}");
    for name in ["web-games", "game-development/web-games", "games:web-games", "games:game-development/web-games"] {
        let (well, text) = open(&ctx, name).await;
        assert!(well && text.contains("In the browser."), "{name}: {text}");
    }
}

#[tokio::test]
async fn a_sister_the_list_left_out_opens_and_is_named_where_it_is_spoken_of() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = session(dir.path(), vec![games(dir.path())]);
    let (_, look) = open(&ctx, "look").await;
    assert!(look.contains("Skills it speaks of, by the names that open them here: palette-maker\n") && !look.contains("nobody-speaks"), "{look}");
    assert!(open(&ctx, "palette-maker").await.1.contains("Pick colours."));
    // It is in no list, so it takes no room there.
    assert!(!ctx.runtime.loaded.skills.contains_key("palette-maker"));
}

#[tokio::test]
async fn names_open_as_people_write_them_and_a_wrong_one_is_answered() {
    let dir = tempfile::tempdir().unwrap();
    let studio = dir.path().join("studio");
    put(&studio, &[
        (".claude-plugin/plugin.json", r#"{"name": "studio"}"#),
        ("skills/a/SKILL.md", &skill("blender-hardsurface-modeling", "Hard.")),
        ("skills/b/SKILL.md", &skill("blender-lighting-lookdev", "Lit.")),
        ("skills/c/SKILL.md", &skill("blender-animation", "Moves.")),
    ]);
    let ctx = session(dir.path(), vec![studio, games(dir.path())]);
    for name in ["blender-hardsurface-modeling", "studio:blender-hardsurface-modeling", "Studio:hardsurface-modeling", "hardsurface-modeling", "Blender Hardsurface Modeling", "/blender_hardsurface_modeling", "hardsurface"] {
        let (well, text) = open(&ctx, name).await;
        assert!(well && text.contains("Hard."), "{name}: {text}");
    }
    let (well, text) = open(&ctx, "blender").await;
    assert!(!well && text.contains("fits several skills") && text.contains("blender-animation") && !text.contains("web-games"), "{text}");
    let (well, text) = open(&ctx, "blender-lightning").await;
    assert!(!well && text.contains("The nearest: blender-lighting-lookdev") && text.contains("Plugins, each opened by its name to see its skills: studio, games.") && !text.contains("web-games"), "{text}");
    assert!(ctx.runtime.find_skill("studio:blender-animation").is_some() && ctx.runtime.find_skill("blender").is_none());
}

#[tokio::test]
async fn one_name_in_two_plugins_opens_both_also_when_installed_later() {
    let dir = tempfile::tempdir().unwrap();
    let (one, two, three) = (dir.path().join("one"), dir.path().join("two"), dir.path().join("three"));
    for (at, name) in [(&one, "one"), (&two, "two"), (&three, "three")] {
        let body = format!("The way of {name}. Next: `film`, then light the film.");
        put(at, &[("skills/anim/SKILL.md", &skill("anim", &body)), ("skills/film/SKILL.md", &skill("film", &format!("Film of {name}.")))]);
    }
    let ctx = session(dir.path(), vec![one, two]);
    assert!(open(&ctx, "anim").await.1.contains("The way of one") && open(&ctx, "one:anim").await.1.contains("The way of one"));
    let (_, second) = open(&ctx, "two:anim").await;
    assert!(second.contains("The way of two") && second.contains("Skills it speaks of, by the names that open them here: two:film\n"), "{second}");
    // Announced by the name that opens it, not by the one of another.
    let said = install(&ctx, &three).await;
    assert!(said.contains("- three:anim: ") && !said.contains("- anim: "), "{said}");
    assert!(open(&ctx, "three:anim").await.1.contains("The way of three") && open(&ctx, "anim").await.1.contains("The way of one"));
}

#[tokio::test]
async fn what_is_installed_meanwhile_opens_by_its_plugin_and_the_model_hears_of_it() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = session(dir.path(), vec![]);
    let from = games(dir.path());
    assert!(!open(&ctx, "games").await.0);
    install(&ctx, &from).await;
    let (well, text) = open(&ctx, "games").await;
    assert!(well && text.contains("- look: What look is for") && text.contains("- light: "), "{text}");
    let told = crate::plugins::came(&ctx.runtime, &["games".to_string()]);
    assert!(told.contains("- games: ") && told.contains("game-development, light, look") && told.contains("Skill tool"), "{told}");
    // The list and the search say that it is here and how it is used.
    for (action, query) in [("list", ""), ("find", "game development look"), ("find", "")] {
        let done = execute_tool(&ctx, "Plugins", &json!({"action": action, "query": query})).await;
        let line = done.output.lines().find(|l| l.starts_with("- games")).unwrap_or_else(|| panic!("{action} {query}: {}", done.output)).to_string();
        assert!(line.contains("Installed: open one of its skills with the Skill tool, by its name: game-development, light, look"), "{line}");
    }
}

#[tokio::test]
async fn a_torn_header_still_makes_a_skill_and_is_said() {
    let dir = tempfile::tempdir().unwrap();
    let at = dir.path().join("torn");
    put(&at, &[
        ("skills/open/SKILL.md", "---\nname: open-one\ndescription: >\n  Paints\n  walls\n\n# How\nTake a brush.\n\n---\nNote: more.\n"),
        ("skills/mark/SKILL.md", "\u{feff}---\r\nname: marked\r\ndescription: Has a mark\r\n---\r\nGo."),
        ("skills/bare/SKILL.md", "---\n# A plain text\nwith a line across above it"),
    ]);
    let ctx = session(dir.path(), vec![at]);
    let of = |name: &str| ctx.runtime.loaded.skills.get(name).unwrap_or_else(|| panic!("{name} in {:?}", ctx.runtime.loaded.skills.keys())).clone();
    assert_eq!(of("open-one").description, "Paints walls");
    assert!(of("open-one").body.starts_with("# How") && of("open-one").body.contains("Note: more."), "{}", of("open-one").body);
    assert_eq!((of("marked").description.as_str(), of("marked").body.as_str()), ("Has a mark", "Go."));
    assert_eq!(of("bare").description, "A plain text");
    let said: Vec<&String> = ctx.runtime.loaded.warnings.iter().filter(|w| w.contains("header")).collect();
    assert!(said.len() == 1 && said[0].contains("open-one") && said[0].contains("SKILL.md"), "{said:?}");
}

#[tokio::test]
async fn what_a_plugin_was_made_for_and_is_not_here_is_said_when_it_opens() {
    let dir = tempfile::tempdir().unwrap();
    let at = dir.path().join("studio");
    put(&at, &[
        (".claude-plugin/plugin.json", r#"{"name": "studio", "engines": {"no-such-program-here": ">=5.2", "git": ">=99.1", "sh": "*"}}"#),
        ("skills/a/SKILL.md", "---\nname: a\ndescription: b\ncompatibility: Needs a model with eyes\n---\nGo."),
        ("skills/b/SKILL.md", &skill("b", "Go.")),
    ]);
    let ctx = session(dir.path(), vec![at]);
    for name in ["a", "studio"] {
        let (_, text) = open(&ctx, name).await;
        assert!(text.contains("made for no-such-program-here 5.2 or newer, which was not found on this computer. What it teaches holds"), "{text}");
        assert!(text.contains("made for git 99.1 or newer; here is 2.") && !text.contains("made for sh"), "{text}");
        assert_eq!(text.contains("Its maker says it needs: Needs a model with eyes"), name == "a");
    }
}
