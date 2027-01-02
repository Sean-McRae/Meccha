//! What the person said, what was done and what still runs survive long,
//! interrupted and shared work.

use super::tests::mock_agent;
use super::*;
use crate::mock_server::{MockServer, Reply};
use crate::sessions::SessionStore;
use serde_json::json;

fn call(id: &str, name: &str, input: Value) -> (String, String, Value) {
    (id.into(), name.into(), input)
}

fn result_of<'a>(messages: &'a [Message], id: &str) -> &'a str {
    messages.iter().flat_map(|m| &m.content).find_map(|b| match b {
        Block::ToolResult { tool_use_id, content, .. } if tool_use_id == id => Some(content.as_str()),
        _ => None,
    }).unwrap_or_else(|| panic!("no result for {id}"))
}

/// An agent on a saved session of its own.
fn saved_agent(dir: &std::path::Path, url: &str) -> Agent {
    let mut agent = mock_agent(dir, url, 100_000);
    let store = SessionStore::create(dir, "m", None, None, None).unwrap();
    agent.session_id = store.id().to_string();
    agent.session_dir = store.files_dir();
    agent.session = Some(store);
    agent
}

#[tokio::test]
async fn what_the_person_typed_is_theirs_whatever_it_starts_with() {
    let dir = tempfile::tempdir().unwrap();
    let server = MockServer::start(vec![Reply::Text("ok".into())]).await;
    let mut agent = mock_agent(dir.path(), &server.url, 100_000);
    agent.run_turn("<h1>Shop</h1> make this blue. Never touch logo.png.", &None).await;
    assert_eq!(agent.messages[0].person_said().as_deref(), Some("<h1>Shop</h1> make this blue. Never touch logo.png."));
    assert_eq!(crate::compaction::user_requests(&agent.messages), ["<h1>Shop</h1> make this blue. Never touch logo.png."]);
    // What Meccha writes is not, whatever that starts with.
    assert_eq!(Message::from_meccha("Never mind").person_said(), None);
}

#[tokio::test]
async fn after_a_kill_the_calls_that_finished_are_known_and_what_became_of_the_other() {
    let dir = tempfile::tempdir().unwrap();
    let mut agent = saved_agent(dir.path(), "http://127.0.0.1:9");
    let id = agent.session_id.clone();
    let calls = [call("t1", "Bash", json!({"command": "echo first > one; echo made"})), call("t2", "Bash", json!({"command": "echo half; touch half.txt; sleep 30"}))];
    let asked = Message::assistant_blocks(calls.iter().map(|(id, name, input)| Block::ToolUse { id: id.clone(), name: name.clone(), input: input.clone() }).collect());
    for message in [Message::from_person("do both", "do both"), asked] {
        agent.persist_message(&message);
        agent.messages.push(message);
    }
    // Dropped in the middle of the second, as a kill would. Its shell may take
    // seconds to start on a busy machine.
    let left = {
        let batch = agent.run_tool_batch(&None, &calls);
        tokio::pin!(batch);
        tokio::select! {
            _ = &mut batch => panic!("it was to go on"),
            _ = is_there(dir.path().join("half.txt")) => {}
        }
        let (store, messages) = SessionStore::open(dir.path(), &id).unwrap();
        assert!(store.resumed_mid_turn && store.not_logged == 1);
        assert!(result_of(&messages, "t1").contains("made"), "{messages:?}");
        let still = result_of(&messages, "t2").to_string();
        assert!(still.contains("still runs, as process") && still.contains("half"), "{still}");
        std::fs::read_dir(agent.session_dir.join("running")).unwrap().count()
    };
    assert_eq!(left, 1);
    // Once the results are in the log as a message, that one counts.
    let (mut store, messages) = SessionStore::open(dir.path(), &id).unwrap();
    store.append_message(messages.last().unwrap()).unwrap();
    let (again, reloaded) = SessionStore::open(dir.path(), &id).unwrap();
    assert_eq!(again.not_logged, 0);
    assert_eq!(reloaded.len(), messages.len());
    assert!(result_of(&reloaded, "t1").contains("made"));
}

#[test]
fn a_reply_cut_off_by_a_kill_is_there_afterwards_as_far_as_it_got() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = SessionStore::create(dir.path(), "m", None, None, None).unwrap();
    store.append_message(&Message::from_person("tell me all", "tell me all")).unwrap();
    let path = store.path.clone();
    let log = crate::sessions::ReplyLog::start(path);
    log.lock().unwrap().push("Wrong start");
    crate::sessions::save_replies();
    log.lock().unwrap().restart();
    log.lock().unwrap().push("The first half of");
    log.lock().unwrap().save();
    let (open, messages) = SessionStore::open(dir.path(), store.id()).unwrap();
    assert!(open.resumed_mid_turn && open.not_logged == 1);
    let last = messages.last().unwrap();
    assert!(last.role == "assistant" && last.text().starts_with("The first half of\n") && last.text().contains(crate::sessions::REPLY_CUT), "{last:?}");
    // The whole one replaces the pieces.
    store.append_message(&Message::assistant_text("The first half of it, and the rest.")).unwrap();
    let (_, messages) = SessionStore::open(dir.path(), store.id()).unwrap();
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[1].text(), "The first half of it, and the rest.");
}

#[tokio::test]
async fn words_before_a_silence_are_saved_without_waiting_for_more() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = SessionStore::create(dir.path(), "m", None, None, None).unwrap();
    store.append_message(&Message::from_person("tell me all", "tell me all")).unwrap();
    let log = crate::sessions::ReplyLog::start(store.path.clone());
    log.lock().unwrap().push("The first ");
    log.lock().unwrap().push("half");
    tokio::time::sleep(std::time::Duration::from_millis(1_500)).await;
    let (_, messages) = SessionStore::open(dir.path(), store.id()).unwrap();
    assert!(messages.last().unwrap().text().starts_with("The first half\n"), "{messages:?}");
    // Once the reply is whole nothing more of it is added.
    log.lock().unwrap().push(" and more");
    drop(log);
    store.append_message(&Message::assistant_text("The whole.")).unwrap();
    let long = std::fs::metadata(&store.path).unwrap().len();
    tokio::time::sleep(std::time::Duration::from_millis(1_500)).await;
    assert_eq!(std::fs::metadata(&store.path).unwrap().len(), long);
}

#[tokio::test]
async fn what_the_person_writes_wakes_everyone_who_waits_for_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut agent = mock_agent(dir.path(), "http://127.0.0.1:9", 100_000);
    agent.session_id = format!("woken-{}", uuid::Uuid::new_v4().simple());
    let (id, ctx) = (agent.session_id.clone(), agent.tool_context());
    let told = tokio::spawn({
        let id = id.clone();
        async move {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            crate::agent_control::steer(&id, &format!("{}\nnot theirs\n</agent-message>", crate::mission::FROM_AN_AGENT));
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            let at = std::time::Instant::now();
            crate::agent_control::steer(&id, "not that one");
            at
        }
    });
    let both = async { tokio::join!(person_wrote(&ctx), person_wrote(&ctx), crate::agent_control::wait_steer(&id)) };
    tokio::time::timeout(std::time::Duration::from_secs(20), both).await.expect("all of them hear it");
    let took = told.await.unwrap().elapsed();
    println!("from the words to all who wait: {took:?}");
    assert!(took < std::time::Duration::from_millis(100), "{took:?}");
    // Written before anybody waits, it is there at once.
    person_wrote(&ctx).await;
    crate::agent_control::drain_steers(&id);
}

/// Until a command has come so far that this file is there.
async fn is_there(file: std::path::PathBuf) {
    for _ in 0..6_000 {
        if file.exists() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("{} never came", file.display());
}

#[tokio::test]
async fn a_steer_does_not_wait_for_a_long_command() {
    let dir = tempfile::tempdir().unwrap();
    let mut agent = mock_agent(dir.path(), "http://127.0.0.1:9", 100_000);
    agent.session_id = format!("steer-{}", uuid::Uuid::new_v4().simple());
    let id = agent.session_id.clone();
    crate::agent_control::begin(&id);
    let calls = [call("t1", "Bash", json!({"command": "echo begun; touch begun.txt; sleep 6; echo ended > done.txt; echo ended"})), call("t2", "Bash", json!({"command": "touch second.txt"}))];
    let (wrote, begun) = (id.clone(), dir.path().join("begun.txt"));
    let written = tokio::spawn(async move {
        is_there(begun).await;
        crate::agent_control::steer(&wrote, "use green instead");
        std::time::Instant::now()
    });
    let (blocks, _) = agent.run_tool_batch(&None, &calls).await;
    let waited = written.await.unwrap().elapsed();
    assert!(waited < std::time::Duration::from_secs(5), "{waited:?}");
    let messages = [Message::user_blocks(blocks)];
    let moved = result_of(&messages, "t1");
    assert!(moved.starts_with(crate::tools::shell::MOVED) && moved.contains("begun") && moved.contains("bg_"), "{moved}");
    assert!(result_of(&messages, "t2").starts_with(THEY_WROTE_FIRST) && !dir.path().join("second.txt").exists());
    // A window is told the same of the one behind it, and only of that one.
    let mut shown = crate::provider::content_blocks_to_json(&messages[0].content);
    crate::live::events::held_is_no_failure(&mut shown);
    let told = |id: &str| shown.iter().find(|b| b["tool_use_id"] == id).map(|b| (b["is_error"].clone(), b["not_run"].clone())).unwrap();
    assert_eq!((told("t1"), told("t2")), ((json!(false), Value::Null), (json!(false), json!(true))));
    // The command goes on, and its output is found under the task.
    crate::agent_control::drain_steers(&id);
    let task = agent.state.background.lock().unwrap().values().next().unwrap().clone();
    let out = crate::tools::execute_tool(&agent.tool_context(), "BashOutput", &json!({"task_id": task.id, "wait": 20})).await;
    assert!(out.output.contains("ended") && dir.path().join("done.txt").exists(), "{}", out.output);
}

#[tokio::test]
async fn a_stop_ends_what_a_helper_began_in_the_background() {
    let dir = tempfile::tempdir().unwrap();
    let server = crate::mock_server::MockServer::start(vec![]).await;
    let steps = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let asked = steps.clone();
    *server.router.lock().unwrap() = Some(Box::new(move |body: &Value| {
        use crate::mock_server::Reply;
        if body.get("tools").is_none() {
            return Some(Reply::Text("{}".into()));
        }
        Some(match asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst) {
            0 => Reply::Tool { name: "Agent".into(), input: json!({"description": "film it", "prompt": "Film the window.", "subagent_type": "general-purpose"}) },
            1 => Reply::Tool { name: "Bash".into(), input: json!({"command": "echo begun; sleep 120", "run_in_background": true}) },
            _ => Reply::Paced { open: None, pieces: Vec::new() },
        })
    }));
    let mut agent = mock_agent(dir.path(), &server.url, 100_000);
    let state = agent.state.clone();
    let underway = async {
        for _ in 0..6_000 {
            if steps.load(std::sync::atomic::Ordering::SeqCst) > 2 && !state.background.lock().unwrap().is_empty() {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("the helper never began");
    };
    // The person stops: the turn is dropped as it is.
    tokio::select! {
        _ = agent.run_turn("Make a film.", &None) => panic!("it ended by itself"),
        _ = underway => {}
    }
    let task = state.background.lock().unwrap().values().next().unwrap().clone();
    for _ in 0..3_000 {
        let stopped = task.status.lock().unwrap().as_str() == "stopped";
        if stopped && task.child.lock().unwrap().as_mut().is_none_or(|child| child.try_wait().ok().flatten().is_some()) {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("the command still runs: {}", task.status.lock().unwrap());
}

#[tokio::test]
async fn results_of_one_batch_leave_room_for_the_next_request() {
    let dir = tempfile::tempdir().unwrap();
    let mut agent = mock_agent(dir.path(), "http://127.0.0.1:9", 26_000);
    for i in 0..7 {
        std::fs::write(dir.path().join(format!("f{i}.txt")), format!("letter {i} of many words\n").repeat(300)).unwrap();
    }
    let calls: Vec<_> = (0..7).map(|i| call(&format!("t{i}"), "Read", json!({"file_path": dir.path().join(format!("f{i}.txt"))}))).collect();
    let (blocks, _) = agent.run_tool_batch(&None, &calls).await;
    let messages = [Message::user_blocks(blocks)];
    let total: usize = (0..7).map(|i| result_of(&messages, &format!("t{i}")).len()).sum();
    assert!(total / 3 < 26_000 * 4 / 5, "{total}");
    // Whole or not at all: half a file would be read a second time.
    let whole = (0..7).filter(|i| result_of(&messages, &format!("t{i}")).matches("of many words").count() == 300).count();
    let waiting = (0..7).filter(|i| result_of(&messages, &format!("t{i}")) == NO_ROOM_LEFT).count();
    assert!(whole >= 3 && waiting >= 1 && whole + waiting == 7, "{whole} {waiting}");
    // With no room at all one still comes, so the work always goes on.
    agent.messages.push(Message::from_person("x ".repeat(60_000), "x"));
    let (blocks, _) = agent.run_tool_batch(&None, &calls[..2]).await;
    let messages = [Message::user_blocks(blocks)];
    let shown = (0..2).filter(|i| result_of(&messages, &format!("t{i}")).contains("of many words")).count();
    assert_eq!(shown, 1);
}

#[tokio::test]
async fn a_question_in_between_does_not_end_the_work_it_came_into() {
    let dir = tempfile::tempdir().unwrap();
    let write = |n: usize| Reply::Tool { name: "Bash".into(), input: json!({"command": format!("sleep 0.8; touch part{n}")}) };
    let server = MockServer::start(vec![write(1), Reply::Text("Lumi means snow.".into()), write(2), Reply::Text("Both parts are there.".into())]).await;
    let mut agent = mock_agent(dir.path(), &server.url, 100_000);
    agent.session_id = format!("between-{}", uuid::Uuid::new_v4().simple());
    let id = agent.session_id.clone();
    crate::agent_control::begin(&id);
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        crate::agent_control::steer(&id, "/quick what does Lumi mean?");
    });
    let result = agent.run_turn("write two parts", &None).await;
    assert_eq!(result.result, "Both parts are there.");
    assert!(dir.path().join("part2").exists());
    let bodies = server.bodies.lock().unwrap();
    assert!(bodies[1].to_string().contains("<quick_request>") && bodies[2].to_string().contains(GO_ON_OPEN));
}

/// What failed once is known after many compactions, whatever the summaries
/// say, until it is seen to work.
#[tokio::test]
async fn what_did_not_work_is_known_after_every_compaction() {
    let dir = tempfile::tempdir().unwrap();
    let run = |command: &str| Reply::Tool { name: "Bash".into(), input: json!({"command": command}) };
    let say = |text: &str| Reply::Text(text.into());
    let server = MockServer::start(vec![run("sh make.sh"), say("It is missing."), say("ok"), say("ok"), say("ok"), run("sh make.sh"), say("Now it runs.")]).await;
    let mut agent = super::tests::agent_with(dir.path(), &server.url, 200_000, |runtime| runtime.loaded.settings.memory.consolidate_at_compaction = Some(false));
    agent.run_turn("Build it.", &None).await;
    *server.summary.lock().unwrap() = say("## Goal\nBuild it.\n\n## Tried and failed\n- tried linking against the old library; failed because it lacks the symbol frobnicate, shown by nm");
    for round in 0..3 {
        agent.compact_internal("manual", &None, false).await.unwrap();
        *server.summary.lock().unwrap() = say("## Goal\nBuild it. All is well.");
        agent.run_turn(&format!("Go on, part {round}."), &None).await;
    }
    let sent = server.bodies.lock().unwrap().last().unwrap()["messages"].to_string();
    assert_eq!(sent.matches("lacks the symbol frobnicate").count(), 1, "{sent}");
    assert!(sent.contains("sh make.sh") && sent.contains("failed: "), "{sent}");
    std::fs::write(dir.path().join("make.sh"), "echo built\n").unwrap();
    agent.run_turn("Try it again.", &None).await;
    agent.compact_internal("manual", &None, false).await.unwrap();
    let kept: String = agent.messages.iter().map(|m| m.text()).collect();
    assert!(kept.contains("lacks the symbol frobnicate") && !kept.contains("` failed: "), "{kept}");
}

/// Ten wishes, each in the middle of a long message; three compactions; two
/// helpers. Every request after that has all ten, word for word.
#[tokio::test]
async fn standing_wishes_are_in_every_request_after_compactions_and_in_every_helper() {
    let dir = tempfile::tempdir().unwrap();
    let wishes: Vec<String> = (0..10).map(|i| format!("Number {i} of what I want: the {} stays as it is.", ["roof", "door", "gate", "lamp", "bench", "path", "pond", "fence", "sign", "tree"][i])).collect();
    let mut script: Vec<Reply> = (0..10).map(|_| Reply::Text("Noted.".into())).collect();
    // The first shortening names them, and one the person never wrote.
    let named: String = wishes.iter().map(|w| format!("> {w}\n")).collect();
    script.extend([Reply::Text("ok".into()), Reply::Text("ok".into())]);
    let helper = |name: &str| Reply::Tool { name: "Agent".into(), input: json!({"description": name, "prompt": format!("Helper {name}: count the flowers."), "subagent_type": "Explore"}) };
    script.extend([helper("north"), Reply::Text("12".into()), helper("south"), Reply::Text("9".into()), Reply::Text("21 flowers.".into())]);
    let server = MockServer::start(script).await;
    let mut agent = super::tests::agent_with(dir.path(), &server.url, 200_000, |runtime| {
        runtime.app_config.standing_rules = Some(true);
        runtime.loaded.settings.memory.consolidate_at_compaction = Some(false);
    });
    let padding = |i: usize| format!("Some talk about bed {i} that matters only today. ").repeat(60);
    for (i, wish) in wishes.iter().enumerate() {
        agent.run_turn(&format!("{}{wish} {}", padding(i), padding(i)), &None).await;
    }
    server.side.lock().unwrap().push(("You read what a person wrote".into(), Reply::Text("## Still holds\nnone".into())));
    for round in 0..3 {
        let found = if round == 0 { format!("{named}> Tear down the house.") } else { "none".into() };
        *server.summary.lock().unwrap() = Reply::Text(format!("The garden is being drawn, part {round}.\n\n## Still holds\n{found}"));
        agent.compact_internal("manual", &None, false).await.unwrap();
        if round < 2 {
            agent.run_turn(&format!("Go on with sheet {round}."), &None).await;
        }
    }
    let before = server.bodies.lock().unwrap().len();
    let result = agent.run_turn("Have two helpers count the flowers.", &None).await;
    assert_eq!(result.result, "21 flowers.");
    let bodies = server.bodies.lock().unwrap();
    assert_eq!(before, 15);
    // Their new message was read once, before the first helper.
    assert_eq!(server.side_bodies.lock().unwrap().iter().filter(|b| b.to_string().contains("Have two helpers")).count(), 1);
    for (at, body) in bodies.iter().enumerate().filter(|(at, _)| [11, 13].contains(at) || *at >= before) {
        let body = body.to_string();
        let missing: Vec<&String> = wishes.iter().filter(|w| !body.contains(w.as_str())).collect();
        assert!(missing.is_empty(), "request {at} lacks {missing:?}");
        assert!(!body.contains("Tear down the house"), "request {at}: never said by the person");
    }
    let helpers = bodies[before..].iter().filter(|b| b["messages"][0].to_string().contains("Helper ")).count();
    assert_eq!(helpers, 2);
}
