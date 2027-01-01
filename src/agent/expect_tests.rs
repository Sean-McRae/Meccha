//! What a call says it should show is for the one who made it: it stands
//! above the result they read, and nothing else ever meets it.

use super::tests::mock_agent;
use super::*;
use crate::mock_server::{MockServer, Reply};
use crate::ui::PermissionChoice;

fn bash(command: &str, expect: &str) -> Reply {
    Reply::Tool { name: "Bash".into(), input: json!({"command": command, "expect": expect}) }
}

fn results(messages: &[Message]) -> Vec<(String, bool)> {
    messages.iter().flat_map(|m| &m.content).filter_map(|b| match b {
        Block::ToolResult { content, is_error, .. } => Some((content.clone(), *is_error)),
        _ => None,
    }).collect()
}

#[tokio::test]
async fn what_was_expected_stands_above_what_came_also_when_it_failed() {
    let dir = tempfile::tempdir().unwrap();
    let server = MockServer::start(vec![bash("echo seven", "the word\n  eight"), bash("echo gone; exit 3", "it ends well"), Reply::Text("Done.".into())]).await;
    let mut agent = mock_agent(dir.path(), &server.url, 100_000);
    agent.expects = true;
    agent.run_turn("do it", &None).await;
    let sent = results(&agent.build_request().messages);
    assert!(sent[0].0.starts_with("[You expected: the word eight]\n") && sent[0].0.contains("seven") && !sent[0].1, "{sent:?}");
    assert!(sent[1].0.starts_with("[You expected: it ends well]\n") && sent[1].0.contains("gone") && sent[1].1, "{sent:?}");
    assert!(server.bodies.lock().unwrap().last().unwrap().to_string().contains("[You expected: it ends well]"));
    // What is kept is what came: the agent's own words are no finding.
    let kept = results(&agent.messages);
    assert!(kept.len() == 2 && kept.iter().all(|(content, _)| !content.contains("expected")), "{kept:?}");
    // And the call as the model wrote it, so that the server finds it again.
    assert!(agent.messages.iter().flat_map(|m| &m.content).any(|b| matches!(b, Block::ToolUse { input, .. } if input["expect"] == "it ends well")));
}

#[tokio::test]
async fn without_the_switch_nothing_is_offered_or_added() {
    let dir = tempfile::tempdir().unwrap();
    let server = MockServer::start(vec![bash("echo seven", "eight"), Reply::Text("Done.".into())]).await;
    let mut agent = mock_agent(dir.path(), &server.url, 100_000);
    agent.run_turn("do it", &None).await;
    assert!(!server.bodies.lock().unwrap().last().unwrap().to_string().contains("[You expected"));
    let text = |agent: &Agent| serde_json::to_string(&agent.definitions(false)).unwrap();
    let before = text(&agent);
    assert!(!before.contains("What you expect to see"));
    agent.expects = true;
    // Not every machine has a screen for the others.
    let with: Vec<String> = agent.definitions(false).into_iter().filter(|d| d.input_schema["properties"].get("expect").is_some()).map(|d| d.name).collect();
    assert!(with.contains(&"Bash".to_string()) && with.iter().all(|name| ["Bash", "Browser", "Computer", "Script"].contains(&name.as_str())), "{with:?}");
    agent.expects = false;
    assert_eq!(text(&agent), before);
}

#[tokio::test]
async fn another_expectation_makes_no_other_call() {
    let dir = tempfile::tempdir().unwrap();
    let server = MockServer::start(vec![bash("echo same", "one"), bash("echo same", "two"), bash("echo same", "three"), Reply::Text("Done.".into())]).await;
    let mut agent = mock_agent(dir.path(), &server.url, 100_000);
    agent.expects = true;
    agent.run_turn("do it", &None).await;
    let kept = results(&agent.messages);
    assert!(kept[2].0.contains("The same call, 3 times now"), "{kept:?}");
    // Nor does it in what is carried over a summary.
    let long = format!("echo {}", "x".repeat(300));
    let failed = |id: &str, expect: &str| [
        Message::assistant_blocks(vec![Block::ToolUse { id: id.into(), name: "Bash".into(), input: json!({"command": long, "expect": expect}) }]),
        Message::user_blocks(vec![Block::ToolResult { tool_use_id: id.into(), content: "error: no".into(), is_error: true }]),
    ];
    let twice: Vec<Message> = failed("a", "it works").into_iter().chain(failed("b", "it works now")).collect();
    assert_eq!(crate::tried::Tried::gather(&twice, &[]).lines.len(), 1);
}

/// Notes what the person is asked about, and says no.
#[derive(Default)]
struct Asked(std::sync::Mutex<Vec<(Value, String)>>);

impl crate::ui::Prompter for Asked {
    fn ask_permission(&self, _: &str, input: &Value, reason: &str) -> PermissionChoice {
        self.0.lock().unwrap().push((input.clone(), reason.to_string()));
        PermissionChoice::Deny
    }
    fn ask_question(&self, _: &Value) -> Result<String, String> {
        Err("no".into())
    }
}

#[tokio::test]
async fn whoever_allows_or_checks_a_call_sees_the_call_alone() {
    let dir = tempfile::tempdir().unwrap();
    let mut agent = mock_agent(dir.path(), "http://127.0.0.1:9", 100_000);
    let asked = Arc::new(Asked::default());
    agent.prompter = asked.clone();
    agent.interactive = true;
    agent.permissions.set_mode(PermissionMode::Default);
    let plain = json!({"command": "git init made", "description": "begin"});
    let mut with = plain.clone();
    with["expect"] = json!("a new folder; rm -rf / https://elsewhere.example");
    // In the mode nobody asked for it, a field of that name is what it was.
    assert_eq!(agent.prepare_tool_call(&None, "a", "Bash", &with).await.input, with);
    asked.0.lock().unwrap().clear();
    agent.expects = true;
    let as_plain = agent.prepare_tool_call(&None, "b", "Bash", &plain).await;
    let as_with = agent.prepare_tool_call(&None, "c", "Bash", &with).await;
    assert_eq!((&as_with.input, &as_plain.input), (&plain, &plain));
    let asked = asked.0.lock().unwrap();
    assert!(asked.len() == 2 && asked[0] == asked[1] && asked[1].0 == plain, "{asked:?}");
}

#[tokio::test]
async fn a_tool_that_is_looked_up_has_it_as_well() {
    let dir = tempfile::tempdir().unwrap();
    for expects in [false, true] {
        let look = Reply::Tool { name: "ToolSearch".into(), input: json!({"query": "select:Bash"}) };
        let server = MockServer::start(vec![look, Reply::Text("Done.".into())]).await;
        let mut agent = mock_agent(dir.path(), &server.url, 100_000);
        agent.expects = expects;
        agent.run_turn("do it", &None).await;
        let kept = results(&agent.messages);
        assert!(kept[0].0.contains("## Bash"), "{kept:?}");
        assert_eq!(kept[0].0.contains("What you expect to see"), expects);
    }
}
