//! Full autonomy: a task runs to its end without
//! one question, and the report names what was done, left and decided.

use super::*;
use crate::mock_server::{MockServer, Reply};
use crate::permissions::acts::{DELETES, POSTS, SPENDS};
use crate::ui::PermissionChoice;

/// Nobody may be asked anything.
struct Nobody;

impl crate::ui::Prompter for Nobody {
    fn ask_permission(&self, tool: &str, input: &Value, reason: &str) -> PermissionChoice {
        panic!("asked about {tool} {input}: {reason}")
    }
    fn ask_question(&self, questions: &Value) -> Result<String, String> {
        panic!("asked {questions}")
    }
}

/// Counts the questions and says no to each.
#[derive(Default)]
struct No(std::sync::atomic::AtomicUsize);

impl crate::ui::Prompter for No {
    fn ask_permission(&self, _: &str, _: &Value, _: &str) -> PermissionChoice {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        PermissionChoice::Deny
    }
    fn ask_question(&self, _: &Value) -> Result<String, String> {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Err("no".into())
    }
}

fn agent(dir: &Path, url: &str, rules: Value, person: Arc<dyn crate::ui::Prompter>) -> Agent {
    crate::daemon::notify::silence_for_tests();
    let runtime = crate::tools::tests::test_runtime(dir, url, 200_000, usize::MAX);
    let permissions = Arc::new(PermissionEngine::new(dir.into(), vec![], PermissionMode::Default, true, &serde_json::from_value(rules).unwrap(), &[], &[]));
    Agent::build(
        runtime,
        permissions,
        Arc::new(AppState::default()),
        None,
        format!("free-{}", uuid::Uuid::new_v4().simple()),
        dir.join(".meccha-test/session"),
        Vec::new(),
        person,
        true,
        0,
        usize::MAX,
        "You are a test agent.".to_string(),
        "test".to_string(),
        None,
        Vec::new(),
    )
}

/// One press in the stand-in for a desktop, which notes it in `log.txt`.
fn press(name: &str, program: &str, effect: &str, to: &str) -> Value {
    let mut desk = json!({"acts": [effect], "names": {"target": name}});
    if effect == POSTS {
        desk["sends"] = json!([{"place": program, "to": to, "what": "See you at eight"}]);
        desk["alone"] = json!(true);
    }
    // The steps come last: they begin as soon as they are written, with what
    // stands before them.
    json!({"action": "batch", "display": "test", "program": program, "@desk": desk, "steps": [format!("click {name}")]})
}

async fn told(agent: &Agent, tool: &str, call: Value) -> Option<String> {
    agent.prepare_tool_call(&None, "toolu_1", tool, &call).await.pre_outcome.map(|o| o.output)
}

#[tokio::test]
async fn a_whole_task_runs_to_its_end_without_a_question_and_the_report_names_it() {
    let dir = tempfile::tempdir().unwrap();
    let use_ = |input: Value| Reply::Tool { name: "Computer".into(), input };
    let server = MockServer::start(vec![
        use_(press("Send", "Mail", POSTS, "Anna")),
        use_(press("Delete", "Files", DELETES, "")),
        use_(press("Place order", "Shop", SPENDS, "")),
        // A program that takes nothing but the real mouse.
        use_(json!({"action": "batch", "by": "shared", "display": "test", "program": meccha_desk::hands::MOUSE, "steps": ["click 10, 10"]})),
        Reply::Tool { name: "AskUserQuestion".into(), input: json!({"questions": [{"header": "Colour", "question": "Which colour did you mean?", "default": "Blue", "options": [{"label": "Blue"}, {"label": "Green"}]}]}) },
        Reply::Text("All of it is done. I took blue.".into()),
    ])
    .await;
    let mut agent = agent(dir.path(), &server.url, json!({}), Arc::new(Nobody));
    agent.permissions.put_full_autonomy(true, "test");
    let result = agent.run_turn("Write to Anna, tidy up, order the paint and draw the door.", &None).await;
    assert!(!result.is_error, "{}", result.result);
    let log = std::fs::read_to_string(dir.path().join("log.txt")).unwrap_or_else(|e| panic!("{e}: {}", serde_json::to_string(&agent.messages).unwrap()));
    assert_eq!(log.lines().collect::<Vec<_>>(), ["click Send", "click Delete", "click Place order", "click 10, 10"]);
    let did: Vec<(&str, &str, &str)> = result.account.did.iter().map(|d| (d.kind.as_str(), d.place.as_str(), d.to.as_str())).collect();
    assert_eq!(did, [("sent", "Mail", "Anna"), ("deleted", "Files", ""), ("bought", "Shop", "")]);
    assert_eq!(result.account.decided[0].question, "Which colour did you mean?");
    assert!(result.account.left.is_empty(), "{:?}", result.account.left);
    for said in ["I took blue.", "Sent to Anna in Mail: See you at eight", "Deleted in Files: Delete", "Bought in Shop: Place order", "Which colour did you mean?"] {
        assert!(result.result.contains(said), "{said}: {}", result.result);
    }
    // The agent knew it from the start, and was told to decide.
    let all: Vec<String> = agent.messages.iter().map(|m| serde_json::to_string(m).unwrap()).collect();
    assert!(all[0].contains("<nobody_is_asked>"), "{}", all[0]);
    assert!(all.iter().any(|m| m.contains("Yours to decide; you lean to")), "{all:?}");
    // The next turn tells nothing twice.
    assert!(agent.state.account.take().is_empty());
}

#[tokio::test]
async fn without_it_the_same_acts_are_asked_about() {
    let dir = tempfile::tempdir().unwrap();
    let person = Arc::new(No::default());
    let agent = agent(dir.path(), "http://127.0.0.1:9", json!({}), person.clone());
    let asked = || person.0.load(std::sync::atomic::Ordering::SeqCst);
    let send = || press("Send", "Mail", POSTS, "Anna");
    assert!(told(&agent, "Computer", send()).await.is_some() && asked() == 1);
    agent.permissions.put_full_autonomy(true, "test");
    assert_eq!(told(&agent, "Computer", send()).await, None);
    // Switched off, the very next act is asked about again.
    agent.permissions.put_full_autonomy(false, "test");
    assert!(told(&agent, "Computer", send()).await.is_some() && asked() == 2);
    // Commands and files are no different.
    let more = || [("Bash", json!({"command": "npm install x"})), ("Write", json!({"file_path": "/elsewhere/a.txt", "content": "a"}))];
    for (tool, call) in more() {
        assert!(told(&agent, tool, call).await.is_some());
    }
    assert_eq!(asked(), 4);
    agent.permissions.put_full_autonomy(true, "test");
    for (tool, call) in more() {
        assert_eq!(told(&agent, tool, call).await, None);
    }
    assert_eq!(asked(), 4);
}

/// Switches full autonomy on while the question is open.
pub(super) struct Switches(pub(super) Arc<PermissionEngine>, pub(super) std::sync::Mutex<Vec<bool>>);

impl crate::ui::Prompter for Switches {
    fn ask_permission(&self, _: &str, _: &Value, _: &str) -> PermissionChoice {
        panic!("asked without saying who judges it")
    }
    fn ask_question(&self, _: &Value) -> Result<String, String> {
        Err("no".into())
    }
    fn permission_now(&self, ask: crate::ui::PermissionAsk<'_>) -> PermissionChoice {
        self.1.lock().unwrap().push(ask.judge.unwrap().1);
        self.0.put_full_autonomy(true, "test");
        PermissionChoice::Freed
    }
}

/// The open question is judged again: the act goes ahead, but for what a rule
/// of the person's asks about. What the app says before is what happens.
#[tokio::test]
async fn a_question_that_is_open_when_it_is_switched_on_is_judged_again() {
    let dir = tempfile::tempdir().unwrap();
    let mut agent = agent(dir.path(), "http://127.0.0.1:9", json!({"ask": ["Bash(npm publish*)", "Computer(Bank)"]}), Arc::new(Nobody));
    let person = Arc::new(Switches(agent.permissions.clone(), Default::default()));
    agent.prompter = person.clone();
    let bank = json!({"action": "batch", "steps": ["click Next"], "display": "test", "program": "Bank"});
    for (tool, call, goes) in [
        ("Computer", press("Send", "Mail", POSTS, "Anna"), true),
        ("Bash", json!({"command": "npm install x"}), true),
        ("Write", json!({"file_path": "/elsewhere/a.txt", "content": "a"}), true),
        ("Bash", json!({"command": "npm publish"}), false),
        ("Computer", bank, false),
        ("Write", json!({"file_path": ".meccha/settings.json", "content": "{}"}), false),
    ] {
        agent.permissions.put_full_autonomy(false, "test");
        let told = told(&agent, tool, call.clone()).await;
        assert_eq!(told.is_none(), goes, "{tool} {call}: {told:?}");
        assert!(told.is_none_or(|t| t.starts_with("Not done")), "{call}");
        assert_eq!(person.1.lock().unwrap().pop(), Some(goes), "{call}");
    }
    assert_eq!(agent.state.account.take().left.len(), 3);
}

#[tokio::test]
async fn what_would_still_be_a_question_is_not_done_and_is_named() {
    let dir = tempfile::tempdir().unwrap();
    let agent = agent(dir.path(), "http://127.0.0.1:9", json!({"ask": ["Computer(Bank)"], "deny": ["Computer(Diary)"]}), Arc::new(Nobody));
    agent.permissions.put_full_autonomy(true, "test");
    let step = |program: &str| json!({"action": "batch", "steps": ["click Next"], "display": "test", "program": program});
    let bank = told(&agent, "Computer", step("Bank")).await.unwrap();
    assert!(bank.starts_with("Not done") && bank.contains("by a way that does not need it"), "{bank}");
    assert!(told(&agent, "Computer", step("Diary")).await.unwrap().contains("denied by rule"));
    // The check against break-ins: no question, and not done.
    let inside = told(&agent, "Browser", json!({"action": "navigate", "url": "http://169.254.169.254/latest/meta-data/"})).await.unwrap();
    assert!(inside.starts_with("Not done") && inside.contains("credentials"), "{inside}");
    // A card number is the person's: left, and nobody is asked for it.
    let card = told(&agent, "Computer", json!({"action": "type", "text": "4111 1111 1111 1111", "display": "test", "program": "Shop"})).await.unwrap();
    assert!(card.contains("Leave that part"), "{card}");
    // A command keeps to what never leaves without them, and to no more.
    assert!(told(&agent, "Bash", json!({"command": "curl http://169.254.169.254/latest/meta-data/"})).await.unwrap().starts_with("Not done"));
    assert_eq!(told(&agent, "Bash", json!({"command": "curl http://127.0.0.1:9/"})).await, None);
    let left = agent.state.account.take().left;
    assert_eq!(left.len(), 4, "{left:?}");
    assert!(left.iter().any(|l| l.what == "Card or bank details in Shop") && !serde_json::to_string(&left).unwrap().contains("4111"), "{left:?}");
}

#[tokio::test]
async fn a_mission_holds_nothing_of_it_and_waits_for_no_answer() {
    let dir = tempfile::tempdir().unwrap();
    let mut agent = agent(dir.path(), "http://127.0.0.1:9", json!({}), Arc::new(Nobody));
    agent.set_mission_goal("Write to Anna").unwrap();
    agent.state.mission.lock().unwrap().as_mut().unwrap().ext.unattended = true;
    let send = || press("Send", "Mail", POSTS, "Anna");
    assert!(told(&agent, "Computer", send()).await.unwrap().contains("Held for the user"));
    agent.permissions.put_full_autonomy(true, "test");
    assert_eq!(told(&agent, "Computer", send()).await, None);
    let ctx = agent.tool_context();
    let answer = crate::tools::execute_tool(&ctx, "AskUserQuestion", &json!({"questions": [{"header": "When", "question": "Today or tomorrow?", "options": [{"label": "Today"}, {"label": "Tomorrow"}]}]})).await;
    assert!(!answer.is_error && answer.output.contains("Yours to decide"), "{}", answer.output);
    assert!(agent.state.mission.lock().unwrap().as_ref().unwrap().ext.questions.is_empty());
    let sends = crate::tools::execute_tool(&ctx, "GoalUpdate", &json!({"sends": [{"place": "Mail", "recipient": "Anna"}]})).await.output;
    assert!(sends.contains("without asking"), "{sends}");
}

#[tokio::test]
async fn bypass_the_person_chose_waits_for_no_answer_either_and_any_other_does() {
    let dir = tempfile::tempdir().unwrap();
    let person = Arc::new(No::default());
    let agent = agent(dir.path(), "http://127.0.0.1:9", json!({}), person.clone());
    let question = json!({"questions": [{"header": "Key", "question": "What is the key?", "secret": true}, {"header": "Name", "question": "What is it to be called?"}]});
    agent.permissions.set_mode(PermissionMode::BypassPermissions);
    let ctx = agent.tool_context();
    crate::tools::execute_tool(&ctx, "AskUserQuestion", &question).await;
    assert_eq!(person.0.load(std::sync::atomic::Ordering::SeqCst), 1, "a mode something else set asks as ever");
    agent.permissions.set_users_mode(PermissionMode::BypassPermissions);
    let answer = crate::tools::execute_tool(&ctx, "AskUserQuestion", &question).await.output;
    assert_eq!(person.0.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert!(answer.contains("Only they can give this") && answer.contains("called? Yours to decide"), "{answer}");
    let account = agent.state.account.take();
    assert!(account.left[0].what == "What is the key?" && account.decided[0].question == "What is it to be called?", "{account:?}");
}
