//! Prompt polish end to end against the mock model server: the agent gets
//! the polished prompt and the original verbatim, and steers go out as typed.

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
async fn a_polished_prompt_reaches_the_agent_with_the_original_verbatim() {
    let dir = tempfile::tempdir().unwrap();
    let server = MockServer::start(vec![Reply::Text("Done.".into())]).await;
    let mut agent = agent_on(dir.path(), &server.url, json!("on"));
    agent.polish_original = Some("fix teh parser its broke on empty str".into());
    agent.run_turn("Fix the parser: it fails on an empty string.", &None).await;
    let first = &agent.messages[0];
    // Titles and rewind read the polished text; the original rides along.
    assert_eq!(first.prompt_text(), "Fix the parser: it fails on an empty string.");
    let sent = agent_user_texts(&server).join("\n");
    assert!(sent.contains("Fix the parser: it fails on an empty string."), "{sent}");
    assert!(sent.contains("<original_message>\\nfix teh parser its broke on empty str\\n</original_message>"), "{sent}");
    assert!(agent.polish_original.is_none());
}

#[tokio::test]
async fn a_steer_reaches_the_agent_as_typed_without_a_model_call() {
    let dir = tempfile::tempdir().unwrap();
    let server = MockServer::start(vec![Reply::Text("Ok, switching to the tests.".into())]).await;
    let mut agent = agent_on(dir.path(), &server.url, json!("on"));
    crate::agent_control::steer(&agent.session_id, "wait stop doing the parser thing run the tests first");
    agent.run_turn("Refactor the parser.", &None).await;
    assert!(server.bodies.lock().unwrap().iter().all(|b| !is_translation(b)));
    let sent = agent_user_texts(&server).join("\n");
    assert!(sent.contains("<steer>\\nwait stop doing the parser thing run the tests first\\n</steer>"), "{sent}");
    assert!(!sent.contains("<original_message>"), "{sent}");
}
