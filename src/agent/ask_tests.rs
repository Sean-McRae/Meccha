//! A question nobody answers: the work goes on, and nothing is ever taken
//! for a yes.

use super::*;
use crate::mock_server::{MockServer, Reply};
use crate::ui::PermissionChoice;

/// Someone who answers `answered` questions and then is not there.
struct Left {
    answered: usize,
    permissions: std::sync::atomic::AtomicUsize,
}

impl crate::ui::Prompter for Left {
    fn ask_permission(&self, _: &str, _: &Value, _: &str) -> PermissionChoice {
        self.permissions.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        PermissionChoice::Deny
    }
    fn ask_question(&self, _: &Value) -> Result<String, String> {
        panic!("a question must be one that can be given up")
    }
    fn ask_question_unless(&self, questions: &Value, _gone: &dyn Fn() -> bool) -> Result<(String, usize), String> {
        let items = questions.as_array().unwrap();
        let said: Vec<String> = items.iter().take(self.answered).map(|q| format!("Q: {}\nAnswer: theirs", q["question"].as_str().unwrap())).collect();
        Ok((said.join("\n"), said.len()))
    }
}

fn agent_on(dir: &Path, url: &str, answered: usize) -> (Agent, Arc<Left>) {
    crate::daemon::notify::silence_for_tests();
    let runtime = crate::tools::tests::test_runtime(dir, url, 200_000, usize::MAX);
    let person = Arc::new(Left { answered, permissions: Default::default() });
    let agent = Agent::build(
        runtime.clone(),
        runtime.permissions.clone(),
        Arc::new(AppState::default()),
        None,
        format!("ask-test-{}", uuid::Uuid::new_v4().simple()),
        dir.join(".meccha-test/session"),
        Vec::new(),
        person.clone(),
        true,
        0,
        usize::MAX,
        "You are a test agent.".to_string(),
        "test".to_string(),
        None,
        Vec::new(),
    );
    (agent, person)
}

/// Advisers answer from the side, whatever the order; the rest is scripted.
fn advisers_say(server: &MockServer, reply: &'static str) -> Arc<std::sync::Mutex<Vec<String>>> {
    let asked: Arc<std::sync::Mutex<Vec<String>>> = Default::default();
    let seen = asked.clone();
    *server.router.lock().unwrap() = Some(Box::new(move |body: &Value| {
        let first = body["messages"][0].to_string();
        first.contains("You are adviser").then(|| {
            seen.lock().unwrap().push(first);
            Reply::Text(reply.into())
        })
    }));
    asked
}

fn store() -> Value {
    json!({"header": "Store", "question": "Where should notes be kept?", "default": "File",
        "options": [{"label": "File", "description": "one file"}, {"label": "Database", "description": "SQLite"}]})
}

fn results(agent: &Agent) -> Vec<(String, bool)> {
    agent.messages.iter().flat_map(|m| &m.content).filter_map(|b| match b {
        Block::ToolResult { content, is_error, .. } => Some((content.clone(), *is_error)),
        _ => None,
    }).collect()
}

#[tokio::test]
async fn an_unanswered_question_is_the_agents_to_decide_and_the_work_goes_on() {
    let dir = tempfile::tempdir().unwrap();
    let server = MockServer::start(vec![
        Reply::Tool { name: "AskUserQuestion".into(), input: json!({"questions": [store()]}) },
        Reply::Text("Kept them in a database.".into()),
    ])
    .await;
    let asked = advisers_say(&server, "CHOICE: Database\nWHY: Notes are searched, and one file is slow to search.");
    let (mut agent, _) = agent_on(dir.path(), &server.url, 0);
    let result = agent.run_turn("Build me a notes app I can search.", &None).await;
    assert!(!result.is_error, "{}", result.result);
    assert_eq!(result.result, "Kept them in a database.");
    let (said, failed) = results(&agent).remove(0);
    assert!(!failed && said.starts_with(crate::tools::UNANSWERED), "{said}");
    // The advice and why, whose decision it is, and that the person can
    // still change it.
    assert!(said.contains("yours to decide now") && said.contains("You lean to \"File\""), "{said}");
    assert!(said.contains("\"Database\"") && said.contains("one file is slow to search"), "{said}");
    assert!(said.contains("their word wins"), "{said}");
    let asked = asked.lock().unwrap();
    assert_eq!(asked.len(), 3);
    assert!(asked.iter().all(|a| a.contains("Build me a notes app I can search.")), "they know what was asked for");
}

#[tokio::test]
async fn what_cannot_be_undone_waits_for_the_person_and_small_things_take_no_advice() {
    let dir = tempfile::tempdir().unwrap();
    let server = MockServer::start(vec![
        Reply::Tool {
            name: "AskUserQuestion".into(),
            input: json!({"questions": [
                {"header": "Old data", "question": "Delete the old records?", "default": "Keep", "reversible": false, "options": [{"label": "Keep"}, {"label": "Delete"}]},
                {"header": "Colour", "question": "Which accent?", "default": "Blue", "impact": "benign", "options": [{"label": "Blue"}, {"label": "Green"}]},
            ]}),
        },
        Reply::Text("Done but for the old records.".into()),
    ])
    .await;
    let asked = advisers_say(&server, "CHOICE: Delete\nWHY: tidy.");
    let (mut agent, _) = agent_on(dir.path(), &server.url, 0);
    agent.run_turn("Tidy the app.", &None).await;
    let (said, _) = results(&agent).remove(0);
    assert!(said.contains("Delete the old records? It cannot be undone, so it stays theirs"), "{said}");
    assert!(said.contains("Which accent? A small thing: you lean to \"Blue\"."), "{said}");
    assert!(asked.lock().unwrap().is_empty());
}

#[tokio::test]
async fn answers_given_before_they_left_are_kept() {
    let dir = tempfile::tempdir().unwrap();
    let mut second = store();
    second["question"] = json!("Which format?");
    second["impact"] = json!("benign");
    let server = MockServer::start(vec![
        Reply::Tool { name: "AskUserQuestion".into(), input: json!({"questions": [store(), second]}) },
        Reply::Text("Done.".into()),
    ])
    .await;
    let (mut agent, _) = agent_on(dir.path(), &server.url, 1);
    agent.run_turn("Build a notes app.", &None).await;
    let (said, _) = results(&agent).remove(0);
    assert!(said.contains("Where should notes be kept?\nAnswer: theirs"), "{said}");
    assert!(said.contains("- Which format? A small thing: you lean to \"File\"") && !said.contains("- Where should"), "{said}");
}

#[tokio::test]
async fn what_the_person_writes_meanwhile_is_their_answer() {
    let dir = tempfile::tempdir().unwrap();
    let server = MockServer::start(vec![
        Reply::Tool { name: "AskUserQuestion".into(), input: json!({"questions": [store()]}) },
        Reply::Text("In a file, then.".into()),
    ])
    .await;
    let (mut agent, _) = agent_on(dir.path(), &server.url, 0);
    let id = agent.session_id.clone();
    let first = std::sync::atomic::AtomicBool::new(true);
    *server.router.lock().unwrap() = Some(Box::new(move |body: &Value| {
        body["messages"][0].to_string().contains("You are adviser").then(|| {
            if first.swap(false, std::sync::atomic::Ordering::SeqCst) {
                crate::agent_control::steer(&id, "in a file please");
            }
            Reply::Trickle { content_type: "text/event-stream".into(), head: Vec::new(), piece: b": wait\n\n".to_vec(), every: std::time::Duration::from_millis(50) }
        })
    }));
    let result = tokio::time::timeout(std::time::Duration::from_secs(30), agent.run_turn("Build a notes app.", &None)).await.expect("no adviser is waited for");
    assert_eq!(result.result, "In a file, then.");
    let (said, _) = results(&agent).remove(0);
    assert!(said.contains("the person has just written"), "{said}");
    assert!(agent.messages.iter().any(|m| m.text().contains("<steer>\nin a file please\n</steer>")));
}

#[tokio::test]
async fn no_answer_is_never_a_yes() {
    let dir = tempfile::tempdir().unwrap();
    let server = MockServer::start(vec![
        Reply::Tool { name: "Bash".into(), input: json!({"command": "touch made-without-them"}) },
        Reply::Text("I was not allowed to.".into()),
    ])
    .await;
    let (mut agent, person) = agent_on(dir.path(), &server.url, 0);
    // Consent asked as a question.
    let asked = json!([{"header": "Install", "question": "Install it?", "options": [{"label": "Install"}, {"label": "Not now"}]}]);
    assert!(crate::tools::ask_person(&agent.tool_context(), &asked).is_err());
    // And as a permission prompt.
    agent.permissions = Arc::new(PermissionEngine::new(dir.path().into(), vec![], PermissionMode::Default, false, &Default::default(), &[], &[]));
    agent.run_turn("Make the file.", &None).await;
    assert_eq!(person.permissions.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert!(!dir.path().join("made-without-them").exists());
}
