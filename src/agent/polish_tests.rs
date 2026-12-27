//! Prompt polish end to end against the mock model server: the agent gets
//! what was typed with its rewording beside it, and a steer goes in at once
//! with its rewording joining when it is there.

use super::*;
use crate::mock_server::{MockServer, Reply};

fn agent_on(dir: &Path, url: &str, polish: Value) -> Agent {
    let mut runtime = crate::tools::tests::test_runtime(dir, url, 200_000, usize::MAX);
    Arc::get_mut(&mut runtime).expect("fresh runtime").app_config.polish = Some(polish);
    Agent::build(
        runtime.clone(),
        runtime.permissions.clone(),
        Arc::new(AppState::default()),
        None,
        format!("polish-test-{}", uuid::Uuid::new_v4().simple()),
        dir.join(".meccha-test/session"),
        Vec::new(),
        Arc::new(crate::ui::DenyPrompter),
        false,
        0,
        usize::MAX,
        "You are a test agent.".to_string(),
        "test".to_string(),
        None,
        Vec::new(),
    )
}

fn is_translation(body: &Value) -> bool {
    body.get("system").map(|s| s.to_string().contains("You translate a message")).unwrap_or(false)
}

/// Every user text the agent (not the translator) was sent, in order.
fn agent_user_texts(server: &MockServer) -> Vec<String> {
    server
        .bodies
        .lock()
        .unwrap()
        .iter()
        .filter(|b| !is_translation(b))
        .flat_map(|b| b["messages"].as_array().cloned().unwrap_or_default())
        .filter(|m| m["role"] == "user")
        .map(|m| m["content"].to_string())
        .collect()
}

#[tokio::test]
async fn a_prompt_reaches_the_agent_as_typed_with_its_rewording_beside_it() {
    let dir = tempfile::tempdir().unwrap();
    let server = MockServer::start(vec![Reply::Text("Done.".into())]).await;
    let mut agent = agent_on(dir.path(), &server.url, json!("on"));
    agent.polish_original = Some("fix teh parser its broke on empty str".into());
    agent.run_turn("Fix the parser: it fails on an empty string.", &None).await;
    let first = &agent.messages[0];
    // Titles, rewind and a resumed session have the words as typed.
    assert_eq!(first.prompt_shown().as_deref(), Some("fix teh parser its broke on empty str"));
    assert_eq!(first.prompt_text(), "fix teh parser its broke on empty str");
    let sent = agent_user_texts(&server).join("\n");
    assert!(sent.contains("fix teh parser its broke on empty str"), "{sent}");
    assert!(sent.contains("<reworded_message>\\nFix the parser: it fails on an empty string.\\n</reworded_message>"), "{sent}");
    assert!(agent.polish_original.is_none());
}

/// Every request to reword is answered with `words`.
fn rewords(server: &MockServer, words: &'static str) {
    *server.router.lock().unwrap() = Some(Box::new(move |body: &Value| is_translation(body).then(|| Reply::Text(words.into()))));
}

const TYPED: &str = "wait stop doing the parser thing run the tests first";
const PRECISE: &str = "Stop refactoring the parser. Run the tests first.";

/// A model of its own for rewordings, so they run beside the work.
fn beside() -> Value {
    json!({"mode": "on", "model": "quick"})
}

#[tokio::test]
async fn a_steer_goes_in_as_typed_and_its_rewording_joins_when_it_is_ready() {
    let dir = tempfile::tempdir().unwrap();
    let slow = Reply::Tool { name: "Bash".into(), input: json!({"command": "sleep 1"}) };
    let server = MockServer::start(vec![slow, Reply::Text("The tests pass.".into())]).await;
    rewords(&server, PRECISE);
    let mut agent = agent_on(dir.path(), &server.url, beside());
    crate::agent_control::steer(&agent.session_id, TYPED);
    agent.run_turn("Refactor the parser.", &None).await;
    let bodies: Vec<Value> = server.bodies.lock().unwrap().iter().filter(|b| !is_translation(b)).cloned().collect();
    // The first call had the words themselves and waited for nothing.
    let first = bodies[0]["messages"].to_string();
    assert!(first.contains(&format!("<steer>\\n{TYPED}\\n</steer>")) && !first.contains(PRECISE), "{first}");
    let second = bodies[1]["messages"].to_string();
    assert!(second.contains(TYPED) && second.contains(&format!("<reworded_message>\\n{PRECISE}\\n</reworded_message>")), "{second}");
    assert_eq!(second.matches(PRECISE).count(), 1);
}

#[tokio::test]
async fn a_rewording_that_is_there_already_goes_along_with_the_words() {
    let dir = tempfile::tempdir().unwrap();
    let server = MockServer::start(vec![Reply::Text("Ok.".into())]).await;
    rewords(&server, PRECISE);
    let mut agent = agent_on(dir.path(), &server.url, beside());
    agent.reading_begins(TYPED);
    for _ in 0..200 {
        if agent.reading_is_ready() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    agent.apply_steer(&Some(tx), TYPED);
    let message = agent.messages.last().unwrap();
    assert!(message.text().contains(TYPED) && message.text().contains(PRECISE), "{}", message.text());
    let mut notices = Vec::new();
    while let Ok(event) = rx.try_recv() {
        if let AgentEvent::Notice(line) = event {
            notices.push(line);
        }
    }
    assert_eq!(notices, [format!("Steer ▸ {TYPED}"), format!("Polished ▸ {PRECISE}")]);
}

#[tokio::test]
async fn a_rewording_nobody_needs_any_more_is_dropped() {
    let dir = tempfile::tempdir().unwrap();
    let server = MockServer::start(vec![Reply::Text("Done.".into()), Reply::Text("Again.".into())]).await;
    *server.router.lock().unwrap() = Some(Box::new(|body: &Value| {
        is_translation(body).then(|| Reply::Trickle {
            content_type: "text/event-stream".into(),
            head: Vec::new(),
            piece: b": wait\n\n".to_vec(),
            every: std::time::Duration::from_millis(50),
        })
    }));
    let mut agent = agent_on(dir.path(), &server.url, beside());
    crate::agent_control::steer(&agent.session_id, TYPED);
    let turn = agent.run_turn("Refactor the parser.", &None);
    let result = tokio::time::timeout(std::time::Duration::from_secs(20), turn).await.expect("nothing waits for it");
    assert_eq!(result.result, "Done.");
    agent.run_turn("And the docs.", &None).await;
    assert!(!agent_user_texts(&server).join("\n").contains("<reworded_message>"));
}

#[tokio::test]
async fn a_steer_is_only_what_was_typed_when_polish_is_off_or_it_is_clear_already() {
    let dir = tempfile::tempdir().unwrap();
    for (polish, typed) in [(json!("off"), TYPED), (beside(), "yes")] {
        let server = MockServer::start(vec![Reply::Text("Ok.".into())]).await;
        rewords(&server, PRECISE);
        let mut agent = agent_on(dir.path(), &server.url, polish);
        crate::agent_control::steer(&agent.session_id, typed);
        agent.run_turn("Refactor the parser.", &None).await;
        assert!(server.bodies.lock().unwrap().iter().all(|b| !is_translation(b)));
        let sent = agent_user_texts(&server).join("\n");
        assert!(sent.contains(&format!("<steer>\\n{typed}\\n</steer>")) && !sent.contains("<reading>"), "{sent}");
    }
}
