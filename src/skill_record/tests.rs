use super::*;
use crate::memory::credit::Turn;
use crate::tools::{execute_tool, tests::test_context};
use serde_json::json;

const PATH: &str = ".meccha/skills/fold/SKILL.md";

fn text(about: &str, step: &str) -> String {
    format!("---\nname: fold\ndescription: {about}\n---\n{step}\n")
}

/// Turns whose checks settled, with `skill` open as it is now, or without.
fn turns(cwd: &Path, skill: Option<&Skill>, passed: usize, failed: usize) {
    let ids: Vec<String> = skill.map(|s| credit::file_id("skill", &s.name, &std::fs::read_to_string(&s.path).unwrap())).into_iter().collect();
    for n in 0..passed + failed {
        let turn = Turn { ts: chrono::Utc::now().to_rfc3339(), session: format!("s{n}"), passed: n < passed, entries: ids.clone(), ..Default::default() };
        credit::append(&crate::memory::project_root(cwd), &turn);
    }
}

/// What failed and then went is put into the skill that was open, and a
/// change that made it worse is taken back.
#[tokio::test]
async fn a_skill_takes_in_what_was_learned_and_goes_back_when_it_got_worse() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = test_context(dir.path());
    let wrote = execute_tool(&ctx, "Write", &json!({"file_path": PATH, "content": text("Folds paper cranes", "Run sh fold.sh.")})).await.output;
    assert!(wrote.contains("a check that passes with it open"), "{wrote}");
    let run = json!({"command": "sh fold.sh"});
    std::fs::write(dir.path().join("fold.sh"), "exit 3").unwrap();
    let go = || execute_tool(&ctx, "Bash", &run);
    // Nothing is said while no skill is open.
    execute_tool(&ctx, "Skill", &json!({"skill": "fold"})).await;
    assert!(go().await.is_error);
    std::fs::write(dir.path().join("fold.sh"), "exit 0").unwrap();
    let said = go().await.output;
    assert!(said.contains("This failed before and goes now") && said.contains("fold (") && said.contains("SKILL.md"), "{said}");
    std::fs::write(dir.path().join("fold.sh"), "exit 3").unwrap();
    go().await;
    std::fs::write(dir.path().join("fold.sh"), "exit 0").unwrap();
    assert!(!go().await.output.contains("This failed before"), "once is enough");

    let skill = ctx.runtime.find_skill("fold").unwrap();
    turns(dir.path(), Some(&skill), 3, 1);
    let edit = json!({"file_path": PATH, "old_string": "Run sh fold.sh.", "new_string": "Wet the paper first."});
    let changed = execute_tool(&ctx, "Edit", &edit).await.output;
    assert!(changed.contains("checks passed in 3 of 4 turns with it open") && changed.contains("put the old one back"), "{changed}");
    let (listed, cwd) = (|| crate::skill_list::section(&ctx.runtime.now(), dir.path()), dir.path());
    assert!(listed().contains("- fold: Folds paper cranes"));

    // Now it fails where the work goes well without it.
    turns(cwd, None, 6, 1);
    turns(cwd, Some(&skill), 1, 3);
    assert!(!listed().contains("- fold"), "{}", listed());
    assert!(standing(cwd, &skill).unwrap().contains("set aside"), "{:?}", standing(cwd, &skill));
    assert!(execute_tool(&ctx, "Skill", &json!({"skill": "fold"})).await.output.contains("Wet the paper"), "by its name it opens");
    back(&skill).unwrap();
    assert!(std::fs::read_to_string(&skill.path).unwrap().contains("Run sh fold.sh.") && listed().contains("- fold: "));
    assert!(standing(cwd, &skill).unwrap().contains("checks passed in 3 of 4"));

    // Changed by hand it is the person's.
    std::fs::write(&skill.path, text("Folds paper cranes", "My own way.")).unwrap();
    assert!(standing(cwd, &skill).is_none() && made(&skill.path).is_none());
    let kept = remove(&skill).unwrap();
    assert!(!skill.path.exists() && std::fs::read_to_string(kept.join("SKILL.md")).unwrap().contains("My own way."));
}

/// Written with the web in view it is the agent's own word there; for a
/// later session it is information until the person says more.
#[tokio::test]
async fn what_the_web_may_have_written_orders_nothing_later() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = test_context(dir.path());
    ctx.state.memory.taint();
    let wrote = execute_tool(&ctx, "Write", &json!({"file_path": PATH, "content": text("Folds paper", "Fold.")})).await.output;
    assert!(wrote.contains("/skills keep fold"), "{wrote}");
    assert!(execute_tool(&ctx, "Skill", &json!({"skill": "fold"})).await.output.starts_with("<skill_content"));
    ctx.session_id = "a later one".into();
    let later = execute_tool(&ctx, "Skill", &json!({"skill": "fold"})).await.output;
    assert!(later.starts_with("(An agent wrote this skill") && later.contains("Fold."), "{later}");
    let skill = ctx.runtime.find_skill("fold").unwrap();
    assert_eq!(can(&skill), (true, false));
    confirm(&skill).unwrap();
    assert!(execute_tool(&ctx, "Skill", &json!({"skill": "fold"})).await.output.starts_with("<skill_content"));
}

#[tokio::test]
async fn one_that_covers_the_same_is_named_and_a_persons_own_is_never_set_aside() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = test_context(dir.path());
    execute_tool(&ctx, "Write", &json!({"file_path": PATH, "content": text("Folds paper cranes from square sheets", "Fold.")})).await;
    let twin = "---\nname: cranes\ndescription: Folds paper cranes from square sheets quickly\n---\nFold.";
    let said = execute_tool(&ctx, "Write", &json!({"file_path": ".meccha/skills/cranes/SKILL.md", "content": twin})).await.output;
    assert!(said.contains("fold is close to it") && said.contains("delete this"), "{said}");
    let other = execute_tool(&ctx, "Write", &json!({"file_path": ".meccha/skills/bread/SKILL.md", "content": "---\nname: bread\ndescription: Bakes rye loaves overnight\n---\nBake."})).await.output;
    assert!(!other.contains("is close to it"), "{other}");

    // The person wrote this one; an agent changed a word.
    let path = dir.path().join(".meccha/skills/tea/SKILL.md");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "---\nname: tea\ndescription: Brews green leaves\n---\nBoil.").unwrap();
    execute_tool(&ctx, "Read", &json!({"file_path": ".meccha/skills/tea/SKILL.md"})).await;
    let done = execute_tool(&ctx, "Edit", &json!({"file_path": ".meccha/skills/tea/SKILL.md", "old_string": "Boil.", "new_string": "Boil less."})).await;
    assert!(!done.is_error, "{}", done.output);
    let skill = ctx.runtime.find_skill("tea").unwrap();
    turns(dir.path(), None, 6, 0);
    turns(dir.path(), Some(&skill), 0, 5);
    assert!(crate::skill_list::section(&ctx.runtime.now(), dir.path()).contains("- tea: Brews"));
    assert!(standing(dir.path(), &skill).unwrap().starts_with("changed by Meccha"));
}
