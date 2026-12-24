//! Prompt polish end to end against the mock model server: the agent gets
//! the polished prompt and the original verbatim, steers are polished, and a
//! failing translator never blocks the message.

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
async fn a_steer_is_polished_and_keeps_the_original() {
    let dir = tempfile::tempdir().unwrap();
    let server = MockServer::start(vec![Reply::Text("Ok, switching to the tests.".into())]).await;
    *server.router.lock().unwrap() = Some(Box::new(|body: &Value| {
        is_translation(body).then(|| Reply::Text("Stop editing the parser and run the test suite first.".into()))
    }));
    let mut agent = agent_on(dir.path(), &server.url, json!("on"));
    crate::agent_control::steer(&agent.session_id, "wait stop doing the parser thing run the tests first");
    agent.run_turn("Refactor the parser.", &None).await;
    let sent = agent_user_texts(&server).join("\n");
    assert!(sent.contains("<steer>\\nStop editing the parser and run the test suite first.\\n</steer>"), "{sent}");
    assert!(sent.contains("<original_message>\\nwait stop doing the parser thing run the tests first\\n</original_message>"), "{sent}");
    let translations: Vec<Value> = server.bodies.lock().unwrap().iter().filter(|b| is_translation(b)).cloned().collect();
    assert_eq!(translations.len(), 1);
    // The translator saw the conversation the steer refers to.
    assert!(translations[0].to_string().contains("Refactor the parser."));
}

#[tokio::test]
async fn a_failing_translator_sends_the_steer_as_typed() {
    let dir = tempfile::tempdir().unwrap();
    let server = MockServer::start(vec![Reply::Text("Ok.".into())]).await;
    *server.router.lock().unwrap() = Some(Box::new(|body: &Value| {
        is_translation(body).then(|| Reply::Status { code: 400, headers: vec![], body: "{\"error\":{\"message\":\"bad\"}}".into() })
    }));
    let mut agent = agent_on(dir.path(), &server.url, json!("on"));
    crate::agent_control::steer(&agent.session_id, "also do the docs thing pls");
    agent.run_turn("Refactor the parser.", &None).await;
    let sent = agent_user_texts(&server).join("\n");
    assert!(sent.contains("<steer>\\nalso do the docs thing pls\\n</steer>"), "{sent}");
    assert!(!sent.contains("<original_message>"), "{sent}");
}

#[tokio::test]
async fn polish_off_sends_steers_untouched_without_a_model_call() {
    let dir = tempfile::tempdir().unwrap();
    let server = MockServer::start(vec![Reply::Text("Ok.".into())]).await;
    let mut agent = agent_on(dir.path(), &server.url, json!("off"));
    crate::agent_control::steer(&agent.session_id, "also do the docs thing pls");
    agent.run_turn("Refactor the parser.", &None).await;
    assert!(server.bodies.lock().unwrap().iter().all(|b| !is_translation(b)));
    assert!(agent_user_texts(&server).join("\n").contains("<steer>\\nalso do the docs thing pls\\n</steer>"));
}
