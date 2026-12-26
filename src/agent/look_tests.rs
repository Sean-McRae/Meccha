//! The first look beside the work, end to end against the mock model server.

use super::*;
use crate::first_look::tests::{asks, set_web, sheet_of};
use crate::mock_server::{MockServer, Reply};
use std::time::Duration;

fn agent_on(dir: &Path, url: &str) -> Agent {
    agent_with(dir, crate::tools::tests::test_runtime(dir, url, 200_000, usize::MAX))
}

fn agent_with(dir: &Path, mut runtime: Arc<Runtime>) -> Agent {
    Arc::get_mut(&mut runtime).expect("fresh runtime").app_config.look_first = Some(true);
    Agent::build(
        runtime.clone(),
        runtime.permissions.clone(),
        Arc::new(AppState::default()),
        None,
        format!("look-test-{}", uuid::Uuid::new_v4().simple()),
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

/// A web where every search brings the same four pictures after `wait`.
fn lamps(dir: &Path, wait: Duration) {
    let at = dir.to_path_buf();
    set_web(dir, Arc::new(move |name, _| {
        let at = at.join("found");
        match name {
            "WebSearch" => Some(Box::pin(async move { tokio::time::sleep(wait).await; sheet_of(&at, &[1, 2, 3, 4]) })),
            "WebFetch" => Some(Box::pin(async { crate::tools::ToolOutcome::err("refused") })),
            _ => None,
        }
    }));
}

const LAMP: &str = r#"{"hard": false, "look": [{"for": "the lamp", "search": "lamps", "pictures": true}], "made": ""}"#;

/// The requests of the work itself, as sent.
fn work(server: &MockServer) -> Vec<String> {
    server.bodies.lock().unwrap().iter().filter(|b| asks(b) == "work").map(|b| b["messages"].to_string()).collect()
}

fn route(server: &MockServer, what: &'static str, mut steps: Vec<Reply>) {
    steps.reverse();
    *server.router.lock().unwrap() = Some(Box::new(move |body| Some(match asks(body) {
        "what" => Reply::Text(what.into()),
        "choose" => Reply::Text(r#"{"real": ["A1", "A2", "A3", "A4"]}"#.into()),
        "method" => Reply::Text(r#"{"ready": ["paper-lamps", "animation-skills"], "supplies": [], "methods": [{"gives": "it glows", "method": "washi lamination", "search": ""}]}"#.into()),
        _ => if steps.len() > 1 { steps.pop().unwrap() } else { steps[0].clone() },
    })));
}

fn glob() -> Reply {
    Reply::Tool { name: "Glob".into(), input: json!({"pattern": "*.none"}) }
}

/// An answer that begins early has the person's message, and stands though
/// the mission notes that message afterwards. Anything else the state says
/// by then is told at once, in an answer asked for anew.
#[tokio::test(flavor = "multi_thread")]
async fn only_the_note_of_its_own_message_waits_for_the_next_step() {
    for other in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let server = MockServer::start(vec![Reply::Text("Done.".into())]).await;
        route(&server, r#"{"hard": false, "look": [], "made": ""}"#, vec![glob(), glob(), Reply::Text("Done.".into())]);
        let mut agent = agent_on(dir.path(), &server.url);
        *agent.state.mission.lock().unwrap() = Some(crate::harness::Mission::new("Lamps of paper"));
        if other {
            let (state, mut inner) = (agent.state.clone(), server.router.lock().unwrap().take().unwrap());
            *server.router.lock().unwrap() = Some(Box::new(move |body| {
                // The answer was put together by now and has not gone out.
                if asks(body) == "what" {
                    std::thread::sleep(Duration::from_millis(150));
                    state.mission.lock().unwrap().as_mut().unwrap().ext.record("message", "user", "never use glue");
                }
                inner(body)
            }));
        }
        let _ = tokio::time::timeout(Duration::from_secs(20), agent.run_turn("draw a paper lamp", &None)).await;
        let sent = work(&server);
        assert!(sent[0].contains("draw a paper lamp") && !sent[0].contains("tool_result"), "{}", sent[0]);
        assert_eq!((sent[0].contains("never use glue"), sent[0].contains("Steering from the user")), (other, other), "{}", sent[0]);
        assert!(sent[1].contains("tool_result") && sent[1].contains("Steering from the user"), "{}", sent[1]);
        assert!(sent[1].starts_with(sent[0].trim_end_matches("]}]")), "{}", sent[1]);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn work_starts_before_a_slow_look_and_sees_it_before_its_second_step() {
    let dir = tempfile::tempdir().unwrap();
    let server = MockServer::start(vec![Reply::Text("Done.".into())]).await;
    // Longer than the start waits, which is under a second in tests.
    lamps(dir.path(), Duration::from_millis(1_500));
    route(&server, LAMP, vec![glob(), Reply::Text("Done.".into())]);
    let result = agent_on(dir.path(), &server.url).run_turn("draw a paper lamp", &None).await;
    assert_eq!(result.result, "Done.");
    let sent = work(&server);
    assert!(sent[0].contains("comes as a message with your next step") && !sent[0].contains("Looked for"), "{}", sent[0]);
    assert!(sent[1].contains("Looked for: the lamp") && sent[1].contains("\"image\""), "{}", sent[1]);
    // What the server has read stays as it was.
    assert!(sent[1].starts_with(sent[0].trim_end_matches("]}]")), "{}", sent[1]);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_answer_ends_the_work_though_the_look_is_not_back() {
    let dir = tempfile::tempdir().unwrap();
    let server = MockServer::start(vec![Reply::Text("Done.".into())]).await;
    lamps(dir.path(), Duration::from_millis(1_500));
    route(&server, LAMP, vec![Reply::Text("It is round.".into()), Reply::Text("not reached".into())]);
    let result = agent_on(dir.path(), &server.url).run_turn("what shape is that lamp", &None).await;
    assert_eq!((result.result.as_str(), work(&server).len()), ("It is round.", 1));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_quick_look_is_there_at_the_start_and_a_small_request_costs_one_question() {
    let dir = tempfile::tempdir().unwrap();
    let server = MockServer::start(vec![Reply::Text("Done.".into())]).await;
    lamps(dir.path(), Duration::ZERO);
    route(&server, LAMP, vec![Reply::Text("Done.".into())]);
    agent_on(dir.path(), &server.url).run_turn("draw a paper lamp", &None).await;
    assert!(work(&server)[0].contains("Looked for: the lamp"));

    let dir = tempfile::tempdir().unwrap();
    let server = MockServer::start(vec![Reply::Text("Done.".into())]).await;
    route(&server, r#"{"hard": false, "look": [], "made": ""}"#, vec![Reply::Text("Renamed.".into())]);
    agent_on(dir.path(), &server.url).run_turn("rename the function foo to bar", &None).await;
    let sent = work(&server);
    assert!(sent.len() == 1 && !sent[0].contains("first_look"), "{sent:?}");
    assert_eq!(server.hits.load(std::sync::atomic::Ordering::SeqCst), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hard_problem_without_anything_to_see_still_gets_the_names_of_the_field() {
    let dir = tempfile::tempdir().unwrap();
    let server = MockServer::start(vec![Reply::Text("Done.".into())]).await;
    lamps(dir.path(), Duration::ZERO);
    route(&server, r#"{"hard": true, "look": [], "made": ""}"#, vec![Reply::Text("42".into())]);
    agent_on(dir.path(), &server.url).run_turn("count the tilings of the floor", &None).await;
    let sent = &work(&server)[0];
    assert!(sent.contains("- washi lamination: it glows"));
    // What the store has for it, known only once its name was picked from the list.
    let asked = server.bodies.lock().unwrap().iter().find(|b| asks(b) == "method").map(|b| b["messages"].to_string()).unwrap();
    assert!(asked.contains("animation-skills: Sixteen kinds") && !asked.contains("paper-lamps"), "{asked}");
    let ready = sent.split("not installed yet").nth(1).unwrap_or_else(|| panic!("{sent}"));
    assert!(ready.contains("- animation-skills: Sixteen kinds") && !ready.contains("paper-lamps") && !ready.contains("</untrusted-data>"), "{ready}");
}

#[tokio::test(flavor = "multi_thread")]
async fn where_searches_would_ask_the_names_still_come_and_talk_costs_nothing() {
    let ask = |dir: &Path, url: &str| {
        let mut agent = agent_on(dir, url);
        let settings = serde_json::from_value(json!({"ask": ["WebSearch"]})).unwrap();
        let permissions = Arc::new(crate::permissions::PermissionEngine::new(dir.to_path_buf(), vec![], crate::config::PermissionMode::Default, false, &settings, &[], &[]));
        agent.permissions = permissions;
        agent
    };
    let dir = tempfile::tempdir().unwrap();
    let server = MockServer::start(vec![Reply::Text("Done.".into())]).await;
    set_web(dir.path(), Arc::new(|name, _| panic!("{name} was called")));
    let wait = Reply::Tool { name: "Glob".into(), input: json!({"pattern": "*.none"}) };
    route(&server, LAMP, vec![wait.clone(), wait.clone(), wait.clone(), wait, Reply::Text("Done.".into())]);
    ask(dir.path(), &server.url).run_turn("draw a paper lamp", &None).await;
    let sent = work(&server);
    assert!(!sent[0].contains("first_look"), "{}", sent[0]);
    assert!(sent.last().unwrap().contains("- washi lamination: it glows"), "{}", sent.last().unwrap());
    assert_eq!(server.bodies.lock().unwrap().iter().filter(|b| asks(b) == "what").count(), 0);

    let dir = tempfile::tempdir().unwrap();
    let server = MockServer::start(vec![Reply::Text("Done.".into())]).await;
    route(&server, LAMP, vec![Reply::Text("Good evening.".into())]);
    ask(dir.path(), &server.url).run_turn("good evening to you", &None).await;
    assert_eq!(server.hits.load(std::sync::atomic::Ordering::SeqCst), 1);
}

/// A message in the middle of work goes to the model at once, however slow the
/// look is, and the question what to look up knows what was.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_in_the_middle_of_work_does_not_wait_and_what_was_looked_up_is_known() {
    let dir = tempfile::tempdir().unwrap();
    let server = MockServer::start(vec![Reply::Text("Done.".into())]).await;
    lamps(dir.path(), Duration::ZERO);
    route(&server, LAMP, vec![Reply::Text("Done.".into())]);
    let mut agent = agent_on(dir.path(), &server.url);
    agent.run_turn("draw a paper lamp", &None).await;
    let asked = |server: &MockServer| server.bodies.lock().unwrap().iter().filter(|b| asks(b) == "what").map(|b| b["messages"].to_string()).collect::<Vec<_>>();
    assert!(!asked(&server)[0].contains("looked_up"));

    // Something new, from a slow web: it comes in when it is there. The work
    // goes first, for its place on the server.
    let step = || Reply::Tool { name: "Bash".into(), input: json!({"command": "sleep 1"}) };
    let so_far = server.bodies.lock().unwrap().len();
    lamps(dir.path(), Duration::from_millis(1_500));
    route(&server, r#"{"hard": false, "look": [{"for": "the table", "search": "tables", "pictures": true}], "made": ""}"#, vec![step(), Reply::Text("Done.".into())]);
    agent.run_turn("the lamp hangs too low, and put a table under it", &None).await;
    let sent = work(&server);
    assert!(asked(&server)[1].contains("- the lamp"), "{}", asked(&server)[1]);
    let after: Vec<Value> = server.bodies.lock().unwrap()[so_far..].to_vec();
    let first = |of: &dyn Fn(&Value) -> bool| after.iter().position(of).unwrap();
    assert!(first(&|b| b["messages"].to_string().contains("hangs too low") && b["tools"].is_array()) < first(&|b| asks(b) == "what"));
    assert!(!sent[1].contains("finding out") && !sent[1].contains("Looked for: the table"), "{}", sent[1]);
    assert!(sent[2].contains("Looked for: the table"), "{}", sent[2]);

    // Nothing new: nothing is said about it, and nobody waits.
    route(&server, r#"{"hard": false, "look": [], "made": ""}"#, vec![step(), Reply::Text("Done.".into())]);
    let before = work(&server).len();
    agent.run_turn("a little higher still", &None).await;
    let sent = work(&server);
    assert_eq!(sent.len() - before, 2);
    assert!(asked(&server)[2].contains("- the table") && sent.last().unwrap().matches("<first_look>").count() == sent[before - 1].matches("<first_look>").count());
}

/// What was searched in vain was not handed over: the next message has it
/// looked up again, and nobody is told that it is there.
#[tokio::test(flavor = "multi_thread")]
async fn what_was_searched_in_vain_does_not_count_as_looked_up() {
    let dir = tempfile::tempdir().unwrap();
    let server = MockServer::start(vec![Reply::Text("Done.".into())]).await;
    set_web(dir.path(), Arc::new(|name, _| matches!(name, "WebSearch" | "WebFetch").then(|| Box::pin(async { crate::tools::ToolOutcome::err("no network") }) as _)));
    let steps = || vec![glob(), glob(), Reply::Text("Done.".into())];
    route(&server, LAMP, steps());
    let mut agent = agent_on(dir.path(), &server.url);
    agent.run_turn("draw a paper lamp", &None).await;
    assert!(!work(&server).last().unwrap().contains("Looked for: the lamp"));
    route(&server, LAMP, steps());
    agent.run_turn("draw the lamp again", &None).await;
    let asked: Vec<String> = server.bodies.lock().unwrap().iter().filter(|b| asks(b) == "what").map(|b| b["messages"].to_string()).collect();
    assert!(asked.len() == 2 && !asked[1].contains("- the lamp"), "{}", asked[1]);
}

/// A command that made one picture shows it at once; of several, or where
/// nothing names it, nothing is opened.
#[tokio::test(flavor = "multi_thread")]
async fn the_one_picture_a_command_made_comes_with_its_result() {
    for (command, shown) in [("cp a.png b.png", true), ("cp a.png b.png; cp a.png c.png", false), ("cp a.png $(echo b).png", false), ("ls a.png", false)] {
        let dir = tempfile::tempdir().unwrap();
        image::RgbaImage::from_fn(60, 40, |x, y| image::Rgba([x as u8 * 4, y as u8 * 6, 90, 255])).save(dir.path().join("a.png")).unwrap();
        tokio::time::sleep(Duration::from_millis(60)).await;
        let server = MockServer::start(vec![Reply::Text("Done.".into())]).await;
        route(&server, r#"{"hard": false, "look": [], "made": ""}"#, vec![Reply::Tool { name: "Bash".into(), input: json!({"command": command}) }, Reply::Text("Done.".into())]);
        let mut agent = agent_on(dir.path(), &server.url);
        agent.run_turn("copy the picture", &None).await;
        let sent = work(&server).pop().unwrap();
        assert_eq!((sent.contains("opened for you") && sent.contains("b.png: PNG, 60x40"), sent.contains("\"image\"")), (shown, shown), "{command}: {sent}");
    }
}

/// A change and the command that shows it are one step; the command is a
/// call like any other, so who may not run commands cannot run one this way.
#[tokio::test(flavor = "multi_thread")]
async fn a_change_brings_what_it_did_and_only_to_those_who_may_run_commands() {
    let write = |then: &str| Reply::Tool { name: "Write".into(), input: json!({"file_path": "a.sh", "content": "echo six times $((6*7))", "then": then}) };
    let edit = Reply::Tool { name: "Edit".into(), input: json!({"file_path": "a.sh", "old_string": "not there", "new_string": "x", "then": "touch ran"}) };
    for (call, only, has, has_not, offered) in [
        (write("sh a.sh"), None, "six times 42", "is not a tool you can use here", true),
        (write("touch ran"), Some(vec!["Write".to_string()]), "Bash is not a tool you can use here", "six times 42", false),
        (edit, None, "Not run: the change before it did not go through", "six times 42", true),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let server = MockServer::start(vec![Reply::Text("Done.".into())]).await;
        route(&server, r#"{"hard": false, "look": [], "made": ""}"#, vec![call, Reply::Text("Done.".into())]);
        let mut agent = agent_on(dir.path(), &server.url);
        agent.allowed_tools = only;
        agent.run_turn("put the script there", &None).await;
        let bodies: Vec<Value> = server.bodies.lock().unwrap().iter().filter(|b| asks(b) == "work").cloned().collect();
        let results: Vec<&Value> = bodies.last().unwrap()["messages"].as_array().unwrap().iter().filter_map(|m| m["content"].as_array()).flatten().filter(|b| b["type"] == "tool_result").collect();
        let text = results[0]["content"].to_string();
        assert!(bodies.len() == 2 && results.len() == 1 && text.contains(has) && !text.contains(has_not), "{results:?}");
        assert!(!dir.path().join("ran").exists());
        assert_eq!(bodies[0]["tools"].to_string().contains("run right after the change"), offered);
    }
}

/// Nor is it opened where a Read of it would be refused, by a rule or by a
/// hook: the picture and what is in it stay unseen.
#[tokio::test(flavor = "multi_thread")]
async fn a_picture_a_command_made_is_opened_only_where_a_read_of_it_is_allowed() {
    for (rule, hook) in [(true, false), (false, true), (false, false)] {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("private")).unwrap();
        image::RgbaImage::from_fn(60, 40, |x, y| image::Rgba([x as u8 * 4, y as u8 * 6, 90, 255])).save(dir.path().join("a.png")).unwrap();
        tokio::time::sleep(Duration::from_millis(60)).await;
        let server = MockServer::start(vec![Reply::Text("Done.".into())]).await;
        route(&server, r#"{"hard": false, "look": [], "made": ""}"#, vec![Reply::Tool { name: "Bash".into(), input: json!({"command": "cp a.png private/b.png"}) }, Reply::Text("Done.".into())]);
        let mut runtime = crate::tools::tests::test_runtime(dir.path(), &server.url, 200_000, usize::MAX);
        if hook {
            let hooks = serde_json::from_value(json!({"PreToolUse": [{"matcher": "Read", "hooks": [{"type": "command", "command": "echo no >&2; exit 2"}]}]})).unwrap();
            Arc::get_mut(&mut runtime).unwrap().hooks = Arc::new(crate::hooks::HookEngine::new(hooks, dir.path().to_path_buf(), false));
        }
        let mut agent = agent_with(dir.path(), runtime);
        if rule {
            assert!(agent.permissions.add_rule(crate::permissions::RuleKind::Deny, "Read(./private/**)"));
        }
        agent.run_turn("copy the picture", &None).await;
        let sent = work(&server).pop().unwrap();
        let open = !rule && !hook;
        assert_eq!((sent.contains("opened for you"), sent.contains("\"image\"")), (open, open), "rule {rule}, hook {hook}: {sent}");
    }
}
