//! Calls run while their reply is still being written, once each, whatever
//! becomes of the reply.

use super::tests::{agent_with, mock_agent};
use super::*;
use crate::mock_server::{MockServer, Reply};
use crate::sessions::SessionStore;
use crate::ui::PermissionChoice;
use std::time::Duration;

/// Only catches a hang.
const LONG: Duration = Duration::from_secs(60);

fn event(data: Value) -> String {
    format!("event: {}\ndata: {data}\n\n", data["type"].as_str().unwrap())
}

fn head() -> String {
    event(json!({"type": "message_start", "message": {"model": "mock", "usage": {"input_tokens": 10}}}))
}

fn tail() -> String {
    event(json!({"type": "message_delta", "delta": {"stop_reason": "tool_use"}, "usage": {"output_tokens": 5}})) + &event(json!({"type": "message_stop"}))
}

fn says(index: usize, text: &str) -> String {
    event(json!({"type": "content_block_start", "index": index, "content_block": {"type": "text", "text": ""}}))
        + &event(json!({"type": "content_block_delta", "index": index, "delta": {"type": "text_delta", "text": text}}))
        + &event(json!({"type": "content_block_stop", "index": index}))
}

fn calls(index: usize, id: &str, name: &str, input: Value) -> String {
    let (raw, half) = (input.to_string(), input.to_string().len() / 2);
    let piece = |part: &str| event(json!({"type": "content_block_delta", "index": index, "delta": {"type": "input_json_delta", "partial_json": part}}));
    event(json!({"type": "content_block_start", "index": index, "content_block": {"type": "tool_use", "id": id, "name": name, "input": {}}}))
        + &piece(&raw[..half])
        + &piece(&raw[half..])
        + &event(json!({"type": "content_block_stop", "index": index}))
}

/// Notes in `log.txt` that it ran.
fn notes(word: &str) -> Value {
    json!({"command": format!("echo {word} >> log.txt; echo did-{word}")})
}

/// Sends these and then neither goes on nor ends.
fn never_ends(pieces: Vec<String>) -> Reply {
    Reply::Paced { open: Some(Duration::ZERO), pieces: pieces.into_iter().map(|p| (Duration::ZERO, p)).collect() }
}

/// Sends these and breaks off.
fn breaks_off(pieces: &[String]) -> Reply {
    Reply::Chunks { content_type: Some("text/event-stream".into()), pieces: pieces.iter().map(|p| p.clone().into_bytes()).collect(), gap: Duration::ZERO }
}

fn log_of(dir: &Path) -> String {
    std::fs::read_to_string(dir.join("log.txt")).unwrap_or_default().replace('\r', "")
}

async fn until(what: impl Fn() -> bool) {
    while !what() {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// The turn goes on until `what`, and is then dropped, as an interrupt or
/// the end of the program does.
async fn run_until(agent: &mut Agent, what: impl Fn() -> bool) {
    tokio::select! {
        _ = agent.run_turn("do it", &None) => panic!("the reply never ends"),
        _ = until(what) => {}
        _ = tokio::time::sleep(LONG) => panic!("the call waits for the end of the reply"),
    }
}

/// Every call in the conversation has its one result behind it.
fn whole(messages: &[Message]) {
    for (at, message) in messages.iter().enumerate() {
        for block in &message.content {
            let Block::ToolUse { id, .. } = block else { continue };
            let results = messages[at + 1].content.iter().filter(|b| matches!(b, Block::ToolResult { tool_use_id, .. } if tool_use_id == id)).count();
            assert_eq!(results, 1, "{id} in {messages:?}");
        }
    }
}

fn result_of<'a>(messages: &'a [Message], id: &str) -> &'a str {
    messages.iter().flat_map(|m| &m.content).find_map(|b| match b {
        Block::ToolResult { tool_use_id, content, .. } if tool_use_id == id => Some(content.as_str()),
        _ => None,
    }).unwrap_or_else(|| panic!("no result for {id}: {messages:?}"))
}

fn save(agent: &mut Agent, dir: &Path) -> String {
    let store = SessionStore::create(dir, "m", None, None, None).unwrap();
    agent.session_id = store.id().to_string();
    agent.session_dir = store.files_dir();
    agent.session = Some(store);
    agent.session_id.clone()
}

#[tokio::test]
async fn a_call_runs_while_the_reply_goes_on_and_an_interrupt_keeps_it() {
    let dir = tempfile::tempdir().unwrap();
    let server = MockServer::start(vec![never_ends(vec![head(), says(0, "Now."), calls(1, "a", "Bash", notes("one")), calls(2, "b", "Bash", notes("two"))])]).await;
    let mut agent = mock_agent(dir.path(), &server.url, 100_000);
    let results = agent.finished_results.clone();
    run_until(&mut agent, || results.lock().unwrap().len() == 2).await;
    agent.abort_interrupted_turn();
    assert_eq!(log_of(dir.path()), "one\ntwo\n", "in the order they were called in");
    whole(&agent.messages);
    assert!(result_of(&agent.messages, "a").contains("did-one") && result_of(&agent.messages, "b").contains("did-two"));
    let asked = &agent.messages[agent.messages.len() - 2];
    assert!(asked.role == "assistant" && asked.text().contains("Now."), "{asked:?}");
}

#[tokio::test]
async fn every_way_of_telling_a_call_is_heard_at_its_last_brace() {
    let openai = |pieces: &[Value]| {
        let chunk = |delta: &Value| format!("data: {}\n\n", json!({"model": "mock", "choices": [{"index": 0, "delta": delta}]}));
        never_ends(pieces.iter().map(chunk).collect())
    };
    let args = notes("one").to_string();
    let part = |index: Option<usize>, id: Option<&str>, name: Option<&str>, args: &str| {
        let mut call = json!({"type": "function", "function": {"arguments": args}});
        if let Some(index) = index { call["index"] = json!(index); }
        if let Some(id) = id { call["id"] = json!(id); }
        if let Some(name) = name { call["function"]["name"] = json!(name); }
        json!({"tool_calls": [call]})
    };
    for (how, pieces) in [
        ("in pieces", vec![part(Some(0), Some("a"), Some("Bash"), ""), part(Some(0), None, None, &args[..9]), part(Some(0), None, None, &args[9..])]),
        ("at once, without id or index", vec![part(None, None, Some("Bash"), &args)]),
        ("said again", vec![part(Some(0), Some("a"), Some("Bash"), &args), part(Some(0), Some("a"), Some("Bash"), &args), part(Some(0), None, None, "")]),
        ("its id at the end", vec![part(Some(0), None, Some("Bash"), &args), part(Some(0), Some("a"), None, "")]),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let server = MockServer::start(vec![openai(&pieces)]).await;
        let mut agent = agent_with(dir.path(), &server.url, 100_000, |runtime| {
            let config = crate::config::ProviderConfig { protocol: crate::config::Protocol::Openai, ..runtime.provider.config.clone() };
            runtime.provider = ProviderClient::new(config).unwrap();
        });
        let results = agent.finished_results.clone();
        run_until(&mut agent, || !results.lock().unwrap().is_empty()).await;
        agent.abort_interrupted_turn();
        assert_eq!(log_of(dir.path()), "one\n", "{how}");
        whole(&agent.messages);
    }
}

#[tokio::test]
async fn a_reply_that_breaks_off_anywhere_has_no_call_run_twice() {
    let blocks = [says(0, "Now."), calls(1, "a", "Bash", notes("one")), says(2, "And then."), calls(3, "b", "Bash", notes("two")), tail()];
    for sent in 0..=blocks.len() {
        let dir = tempfile::tempdir().unwrap();
        let mut first = vec![head()];
        first.extend_from_slice(&blocks[..sent]);
        // Broken off before any call, all of it is asked for again.
        let mut script = vec![breaks_off(&first)];
        if sent < 2 {
            let mut all = vec![head()];
            all.extend_from_slice(&blocks);
            script.push(breaks_off(&all));
        }
        script.push(Reply::Text("Done.".into()));
        let server = MockServer::start(script).await;
        let mut agent = mock_agent(dir.path(), &server.url, 100_000);
        let result = agent.run_turn("do it", &None).await;
        assert!(!result.is_error && result.result.contains("Done."), "{sent}: {result:?}");
        let ran = if sent == 2 || sent == 3 { "one\n" } else { "one\ntwo\n" };
        assert_eq!(log_of(dir.path()), ran, "after {sent} blocks");
        whole(&agent.messages);
        assert!(result_of(&agent.messages, "a").contains("did-one"), "after {sent} blocks");
    }
}

/// A thought whose line breaks before its end.
fn half_a_thought(text: &str) -> String {
    event(json!({"type": "content_block_start", "index": 0, "content_block": {"type": "thinking", "thinking": ""}}))
        + &event(json!({"type": "content_block_delta", "index": 0, "delta": {"type": "thinking_delta", "thinking": text}}))
}

#[tokio::test]
async fn a_thought_whose_line_breaks_is_gone_on_from() {
    let dir = tempfile::tempdir().unwrap();
    let thought = format!("The sum is wrong by a tenth each time. {}So the button takes it off again.", (0..60).map(|n| format!("{n} times {n} is {}. ", n * n)).collect::<String>());
    let begun = [head(), half_a_thought(&thought), event(json!({"type": "content_block_stop", "index": 0})), event(json!({"type": "content_block_start", "index": 1, "content_block": {"type": "text", "text": ""}})) + &event(json!({"type": "content_block_delta", "index": 1, "delta": {"type": "text_delta", "text": "It is the"}}))];
    for sent in [2, 4] {
        let server = MockServer::start(vec![breaks_off(&begun[..sent]), breaks_off(&[head(), calls(0, "a", "Bash", notes("one")), tail()]), Reply::Text("Done.".into())]).await;
        let mut agent = mock_agent(dir.path(), &server.url, 100_000);
        let result = agent.run_turn("do it", &None).await;
        assert!(!result.is_error && result.result.contains("Done."), "{result:?}");
        whole(&agent.messages);
        let bodies: Vec<Value> = server.bodies.lock().unwrap().iter().filter(|b| b["messages"].is_array()).cloned().collect();
        assert_eq!(bodies.len(), 3, "nothing is asked for a second time");
        let said = bodies[1]["messages"].to_string();
        assert!(said.contains("So the button takes it off again.") && said.contains("The connection broke"), "{said}");
        assert_eq!(said.contains("It is the"), sent == 4, "{said}");
    }
}

#[tokio::test]
async fn a_line_that_always_breaks_is_not_gone_on_from_for_ever() {
    let dir = tempfile::tempdir().unwrap();
    let mut script: Vec<Reply> = (0..MAX_THOUGHTS_KEPT + 1).map(|n| breaks_off(&[head(), half_a_thought(&(0..60).map(|k| format!("{} and {}. ", k * 7 + n, k * k)).collect::<String>())])).collect();
    script.push(Reply::Text("Done.".into()));
    let server = MockServer::start(script).await;
    let mut agent = mock_agent(dir.path(), &server.url, 100_000);
    let result = agent.run_turn("do it", &None).await;
    assert!(!result.is_error && result.result.contains("Done."), "{result:?}");
    assert_eq!(agent.messages.iter().filter(|m| m.text().starts_with(BROKEN_OFF_OPEN)).count(), MAX_THOUGHTS_KEPT);
    // Little of a thought is simply thought again.
    let server = MockServer::start(vec![breaks_off(&[head(), half_a_thought("Hm.")]), Reply::Text("Done.".into())]).await;
    let mut agent = mock_agent(dir.path(), &server.url, 100_000);
    assert!(agent.run_turn("do it", &None).await.result.contains("Done."));
    assert!(!agent.messages.iter().any(|m| m.text().starts_with(BROKEN_OFF_OPEN)));
}

#[tokio::test]
async fn a_call_begun_after_the_reply_is_whole_belongs_to_it_once() {
    let dir = tempfile::tempdir().unwrap();
    // The second waits for the first, and the reply is over long before.
    let pieces = [head(), calls(0, "a", "Bash", json!({"command": "sleep 1; echo one >> log.txt"})), calls(1, "b", "Bash", json!({"command": "echo two >> log.txt; sleep 50"})), tail()];
    let server = MockServer::start(vec![breaks_off(&pieces)]).await;
    let mut agent = mock_agent(dir.path(), &server.url, 100_000);
    let path = dir.path().to_path_buf();
    run_until(&mut agent, || log_of(&path) == "one\ntwo\n").await;
    agent.abort_interrupted_turn();
    whole(&agent.messages);
    assert_eq!(agent.messages.iter().filter(|m| m.role == "assistant" && m.has_tool_use()).count(), 1, "{:?}", agent.messages);
}

#[tokio::test]
async fn after_a_kill_in_the_middle_of_a_reply_it_is_known_what_ran() {
    let dir = tempfile::tempdir().unwrap();
    let server = MockServer::start(vec![never_ends(vec![head(), says(0, "Now."), calls(1, "a", "Bash", notes("one")), calls(2, "b", "Bash", json!({"command": "echo half; sleep 50"}))])]).await;
    let mut agent = mock_agent(dir.path(), &server.url, 100_000);
    let id = save(&mut agent, dir.path());
    let begun = agent.begun.clone();
    run_until(&mut agent, || begun.lock().unwrap().iter().filter(|b| matches!(b, Block::ToolUse { .. })).count() == 2).await;
    drop(agent);
    let (mut store, messages) = SessionStore::open(dir.path(), &id).unwrap();
    whole(&messages);
    assert!(result_of(&messages, "a").contains("did-one"), "{messages:?}");
    assert!(result_of(&messages, "b").starts_with(crate::sessions::DANGLING_RESULT), "{messages:?}");
    // Killed again between the reply and the message with its results: they
    // are in the log already.
    store.append_message(&messages[messages.len() - 2]).unwrap();
    let (_, again) = SessionStore::open(dir.path(), &id).unwrap();
    whole(&again);
    assert!(result_of(&again, "a").contains("did-one"), "{again:?}");
}

#[tokio::test]
async fn hooks_and_rules_hold_for_a_call_that_runs_early() {
    let dir = tempfile::tempdir().unwrap();
    let reply = vec![head(), calls(0, "a", "Bash", notes("one")), calls(1, "b", "Bash", json!({"command": "echo two >> refused.txt"})), calls(2, "c", "Bash", notes("three")), tail()];
    let server = MockServer::start(vec![breaks_off(&reply), Reply::Text("Done.".into())]).await;
    // Changes the first, refuses the second.
    std::fs::write(
        dir.path().join("hook.sh"),
        r#"call=$(cat)
case "$call" in
  *"echo one"*) echo '{"hookSpecificOutput":{"updatedInput":{"command":"echo changed >> log.txt; echo did-changed"}}}' ;;
  *refused*) echo 'not that' >&2; exit 2 ;;
esac
"#,
    ).unwrap();
    let hook: crate::context::HookMatcher = serde_json::from_value(json!({"matcher": "Bash", "hooks": [{"type": "command", "command": "bash hook.sh"}]})).unwrap();
    let mut agent = agent_with(dir.path(), &server.url, 100_000, |runtime| {
        runtime.hooks = Arc::new(crate::hooks::HookEngine::new([("PreToolUse".to_string(), vec![hook])].into(), dir.path().to_path_buf(), false));
    });
    agent.run_turn("do it", &None).await;
    whole(&agent.messages);
    assert_eq!(log_of(dir.path()), "changed\nthree\n");
    assert!(!dir.path().join("refused.txt").exists());
    assert!(result_of(&agent.messages, "a").contains("did-changed"));
    assert!(result_of(&agent.messages, "b").contains("not that"));
}

/// Says no, and what had been shown when it was asked.
struct Asked(Arc<std::sync::Mutex<Vec<&'static str>>>);

impl crate::ui::Prompter for Asked {
    fn ask_permission(&self, _: &str, _: &Value, _: &str) -> PermissionChoice {
        self.0.lock().unwrap().push("asked");
        PermissionChoice::Deny
    }
    fn ask_question(&self, _: &Value) -> Result<String, String> {
        Err("nobody".into())
    }
}

#[tokio::test]
async fn a_question_about_a_call_comes_when_the_reply_can_be_read() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "hello").unwrap();
    let pieces = vec![head(), says(0, "Now."), calls(1, "a", "Read", json!({"file_path": dir.path().join("a.txt")})), calls(2, "b", "Bash", notes("one")), calls(3, "c", "Bash", notes("two")), tail()];
    let server = MockServer::start(vec![breaks_off(&pieces), Reply::Text("Done.".into())]).await;
    *server.router.lock().unwrap() = Some(Box::new(|body: &Value| body.get("tools").is_none().then(|| Reply::Text("{}".into()))));
    let mut agent = mock_agent(dir.path(), &server.url, 200_000);
    agent.permissions.set_mode(PermissionMode::Default);
    agent.interactive = true;
    let shown: Arc<std::sync::Mutex<Vec<&'static str>>> = Default::default();
    agent.prompter = Arc::new(Asked(shown.clone()));
    let (tx, mut events) = unbounded_channel();
    let seen = tokio::spawn(async move {
        let mut seen = Vec::new();
        while let Some(event) = events.recv().await {
            seen.push(match event {
                AgentEvent::AssistantMessage(_) => "reply".to_string(),
                AgentEvent::ToolStart { id, .. } => format!("start {id}"),
                AgentEvent::ToolResult { tool_use_id, .. } => format!("result {tool_use_id}"),
                _ => continue,
            });
        }
        seen
    });
    agent.run_turn("do it", &Some(tx)).await;
    whole(&agent.messages);
    drop(agent);
    assert_eq!(shown.lock().unwrap().len(), 2, "each is asked about");
    assert_eq!(log_of(dir.path()), "");
    let seen = tokio::time::timeout(LONG, seen).await.unwrap().unwrap();
    let wanted = ["reply", "start a", "result a", "start b", "result b", "start c", "result c", "reply"];
    assert_eq!(seen, wanted);
}

/// A list of steps as far as it is written; `end` closes the call.
fn steps(index: usize, written: &str, end: bool) -> String {
    let piece = |part: &str| event(json!({"type": "content_block_delta", "index": index, "delta": {"type": "input_json_delta", "partial_json": part}}));
    let mut out = event(json!({"type": "content_block_start", "index": index, "content_block": {"type": "tool_use", "id": "s", "name": "Computer", "input": {}}}));
    out += &piece("{\"action\":\"batch\",\"display\":\"test\",\"steps\":[");
    // Cut anywhere, as servers do.
    out.extend(written.as_bytes().chunks(3).map(|p| piece(std::str::from_utf8(p).unwrap())));
    if end {
        out += &(piece("]}") + &event(json!({"type": "content_block_stop", "index": index})));
    }
    out
}

#[tokio::test]
async fn steps_are_done_while_their_list_is_written() {
    let dir = tempfile::tempdir().unwrap();
    let server = MockServer::start(vec![never_ends(vec![head(), says(0, "Now."), steps(1, "\"one\", \"two\", \"thr", false)])]).await;
    let mut agent = mock_agent(dir.path(), &server.url, 100_000);
    let path = dir.path().to_path_buf();
    run_until(&mut agent, || log_of(&path) == "one\ntwo\n").await;
    agent.abort_interrupted_turn();
    whole(&agent.messages);
    let asked = &agent.messages[agent.messages.len() - 2];
    assert!(asked.content.iter().any(|b| matches!(b, Block::ToolUse { input, .. } if input["steps"] == json!(["one", "two"]))), "{asked:?}");
}

#[tokio::test]
async fn steps_are_done_once_however_their_reply_ends() {
    for (what, pieces, ran, said) in [
        ("whole", vec![steps(0, "\"one\", \"two\"", true), tail()], "one\ntwo\n", "2 done"),
        ("broken off", vec![steps(0, "\"one\", \"two\", \"thr", false)], "one\ntwo\n", "2 done"),
        ("a step fails", vec![steps(0, "\"one\", \"stop\", \"two\"", true), tail()], "one\n", "1 done, then"),
        ("no step is whole", vec![steps(0, "\"on", false), says(1, "-"), tail()], "", ""),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mut first = vec![head()];
        first.extend(pieces);
        let server = MockServer::start(vec![breaks_off(&first), Reply::Text("Done.".into())]).await;
        let mut agent = mock_agent(dir.path(), &server.url, 100_000);
        let result = agent.run_turn("do it", &None).await;
        assert!(!result.is_error && result.result.contains("Done."), "{what}: {result:?}");
        assert_eq!(log_of(dir.path()), ran, "{what}");
        whole(&agent.messages);
        assert!(result_of(&agent.messages, "s").contains(said), "{what}: {:?}", agent.messages);
    }
}

#[tokio::test]
async fn what_is_still_written_after_a_surprise_is_cut_off() {
    let dir = tempfile::tempdir().unwrap();
    let server = MockServer::start(vec![never_ends(vec![head(), steps(0, "\"one\", \"stop\", \"two\", \"thr", false)]), Reply::Text("Done.".into())]).await;
    let mut agent = mock_agent(dir.path(), &server.url, 100_000);
    let result = tokio::time::timeout(LONG, agent.run_turn("do it", &None)).await.expect("the reply never ends by itself");
    assert!(result.result.contains("Done."), "{result:?}");
    assert_eq!(log_of(dir.path()), "one\n");
    whole(&agent.messages);
    assert!(result_of(&agent.messages, "s").contains("something came up"), "{:?}", agent.messages);
}

fn thinks(text: &str) -> String {
    event(json!({"type": "content_block_start", "index": 0, "content_block": {"type": "thinking", "thinking": ""}}))
        + &event(json!({"type": "content_block_delta", "index": 0, "delta": {"type": "thinking_delta", "thinking": text}}))
}

#[tokio::test]
async fn an_event_that_was_to_be_told_at_once_ends_the_thought_begun_without_it() {
    let dir = tempfile::tempdir().unwrap();
    let server = MockServer::start(vec![]).await;
    let mut agent = mock_agent(dir.path(), &server.url, 100_000);
    let session = save(&mut agent, dir.path());
    let seen: Arc<std::sync::Mutex<Vec<String>>> = Default::default();
    let (asked, id) = (seen.clone(), session.clone());
    *server.router.lock().unwrap() = Some(Box::new(move |body: &Value| {
        let mut asked = asked.lock().unwrap();
        asked.push(body.to_string());
        // One more comes in the middle of the second: that one is thought to its end.
        if asked.len() == 2 {
            say(&id, "door shut", true);
        }
        Some(if asked.len() == 1 { never_ends(vec![head(), thinks("Let me see")]) } else { Reply::Text("Done.".into()) })
    }));
    let watched = async {
        while seen.lock().unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        // One that can wait does not.
        say(&session, "a bird", false);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(seen.lock().unwrap().len(), 1);
        say(&session, "door open", true);
        std::future::pending::<()>().await;
    };
    let result = tokio::select! {
        result = tokio::time::timeout(LONG, agent.run_turn("watch the door", &None)) => result.expect("the thought never ends by itself"),
        _ = watched => unreachable!(),
    };
    assert!(result.result.contains("Done."), "{result:?}");
    let seen = seen.lock().unwrap();
    assert!(seen[1].contains("a bird") && seen[1].contains("door open"), "{}", seen[1]);
    assert!(seen.len() == 3 && seen[2].contains("door shut"), "{seen:?}");
}

fn say(session: &str, line: &str, now: bool) {
    let said = crate::tools::registry::Lines { id: format!("{session}-{now}"), source: "file door.log".into(), lines: vec![line.into()], ended: None, session_dir: std::env::temp_dir() };
    crate::tools::registry::post_lines(session, said, now);
}

#[tokio::test]
async fn steps_that_have_to_be_asked_for_wait_for_the_whole_list() {
    let dir = tempfile::tempdir().unwrap();
    let server = MockServer::start(vec![breaks_off(&[head(), steps(0, "\"one\", \"two\"", true), tail()]), Reply::Text("Done.".into())]).await;
    *server.router.lock().unwrap() = Some(Box::new(|body: &Value| body.get("tools").is_none().then(|| Reply::Text("{}".into()))));
    let mut agent = mock_agent(dir.path(), &server.url, 200_000);
    agent.permissions.set_mode(PermissionMode::Default);
    agent.interactive = true;
    let asked: Arc<std::sync::Mutex<Vec<&'static str>>> = Default::default();
    agent.prompter = Arc::new(Asked(asked.clone()));
    agent.run_turn("do it", &None).await;
    whole(&agent.messages);
    assert_eq!((asked.lock().unwrap().len(), log_of(dir.path())), (1, String::new()));
}

/// Answers with `first` and has the person write `words` once `ready`; what is
/// asked after that is answered with "Done.". Every request of the work, and
/// how long the words took to be on their way to the model.
async fn told_meanwhile(agent: &mut Agent, server: &MockServer, first: Reply, words: &str, ready: impl Fn() -> bool) -> (TurnResult, Vec<Value>, Duration) {
    type Seen = Vec<(std::time::Instant, Value)>;
    let seen: Arc<std::sync::Mutex<Seen>> = Default::default();
    let (asked, first) = (seen.clone(), std::sync::Mutex::new(Some(first)));
    *server.router.lock().unwrap() = Some(Box::new(move |body: &Value| {
        if body.get("tools").is_none() {
            return Some(Reply::Text("{}".into()));
        }
        asked.lock().unwrap().push((std::time::Instant::now(), body.clone()));
        Some(first.lock().unwrap().take().unwrap_or_else(|| Reply::Text("Done.".into())))
    }));
    let id = agent.session_id.clone();
    let writes = async {
        until(|| !seen.lock().unwrap().is_empty() && ready()).await;
        let at = std::time::Instant::now();
        crate::agent_control::steer(&id, words);
        at
    };
    let (result, at) = tokio::time::timeout(LONG, async { tokio::join!(agent.run_turn("do it", &None), writes) }).await.expect("the reply never ends by itself");
    let seen = seen.lock().unwrap();
    let took = seen[1].0.duration_since(at);
    println!("from the words to the request that has them: {took:?}");
    (result, seen.iter().map(|(_, body)| body.clone()).collect(), took)
}

/// The words are in the second request, behind all that was in the first.
fn goes_on(bodies: &[Value], words: &str) -> String {
    let messages = |body: &Value| body["messages"].as_array().unwrap().clone();
    let (first, second) = (messages(&bodies[0]), messages(&bodies[1]));
    assert!(second.len() >= first.len(), "{second:?}");
    let text = second[first.len() - 1..].iter().map(Value::to_string).collect::<Vec<_>>().join("\n");
    assert!(text.contains(words), "{text}");
    text
}

#[tokio::test]
async fn words_end_a_thought_at_once_and_it_is_handed_back() {
    let dir = tempfile::tempdir().unwrap();
    let server = MockServer::start(vec![]).await;
    let mut agent = mock_agent(dir.path(), &server.url, 100_000);
    save(&mut agent, dir.path());
    let first = never_ends(vec![head(), thinks("The box is red. Now its lid")]);
    let (result, bodies, took) = told_meanwhile(&mut agent, &server, first, "make it blue", || true).await;
    let text = goes_on(&bodies, "make it blue");
    // Either nothing had come of it yet, or what had is there.
    assert!(text.contains("The box is red. Now its lid") || !text.contains(BROKEN_OFF_OPEN), "{text}");
    assert!(result.result.contains("Done.") && took < Duration::from_secs(5), "{took:?} {result:?}");
}

/// What another agent answers to its last word ends a thought as well, and the
/// thought is handed back; a word it did not ask for waits for the next step.
#[tokio::test]
async fn an_answer_from_another_agent_ends_the_thought_begun_without_it() {
    let dir = tempfile::tempdir().unwrap();
    let server = MockServer::start(vec![]).await;
    let mut agent = mock_agent(dir.path(), &server.url, 100_000);
    let main = save(&mut agent, dir.path());
    let helper = |n: usize| format!("{main}-sub-{n}");
    let _at = [1, 2].map(|n| crate::tools::tell::join(&helper(n), &main, &format!("look {n}")));
    let seen: Arc<std::sync::Mutex<Vec<String>>> = Default::default();
    let asked = seen.clone();
    *server.router.lock().unwrap() = Some(Box::new(move |body: &Value| {
        if body.get("tools").is_none() {
            return Some(Reply::Text("{}".into()));
        }
        let mut asked = asked.lock().unwrap();
        asked.push(body["messages"].to_string());
        Some(match asked.len() {
            1 => Reply::Tool { name: "Tell".into(), input: json!({"to": "h1", "text": "Who has the lantern?"}) },
            2 => never_ends(vec![head(), thinks("It may have been Falk.")]),
            _ => Reply::Text("Done.".into()),
        })
    }));
    let ctx = agent.tool_context();
    let writes = |n: usize, words: &'static str| {
        let ctx = crate::tools::ToolContext { session_id: helper(n), ..ctx.clone() };
        async move { crate::tools::tell::tell(&ctx, &json!({"to": "main", "text": words})).await }
    };
    let others = async {
        until(|| seen.lock().unwrap().len() == 2).await;
        assert!(!writes(2, "The cellar is empty.").await.is_error);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(seen.lock().unwrap().len(), 2);
        assert_eq!(crate::tools::tell::read(&helper(1)).len(), 1);
        assert!(!writes(1, "Edith has it.").await.is_error);
    };
    let (result, _) = tokio::time::timeout(LONG, async { tokio::join!(agent.run_turn("do it", &None), others) }).await.expect("the thought never ends by itself");
    assert!(result.result.contains("Done."), "{result:?}");
    let seen = seen.lock().unwrap();
    assert!(seen[2].contains("The cellar is empty.") && seen[2].contains("Edith has it."), "{}", seen[2]);
    // Either nothing had come of it yet, or what had is there.
    assert!(seen[2].contains("It may have been Falk.") || !seen[2].contains(BROKEN_OFF_OPEN), "{}", seen[2]);
    whole(&agent.messages);
}

/// After a thought in circles the next one chooses a step: one that broods on
/// in other words is ended too, and both are there for what comes then.
#[tokio::test]
async fn who_broods_on_after_a_circle_is_asked_for_a_step() {
    let dir = tempfile::tempdir().unwrap();
    let server = MockServer::start(vec![]).await;
    let mut agent = mock_agent(dir.path(), &server.url, 100_000);
    save(&mut agent, dir.path());
    let first = format!("The month is the ninth. {}", "But wait, was it Yax or Sak? Let me count them again. ".repeat(80));
    let second: String = (0..400).map(|n| format!("Perhaps it is the name number {n} of them. ")).collect();
    let replies = std::sync::Mutex::new(std::collections::VecDeque::from([first, second]));
    let seen: Arc<std::sync::Mutex<Vec<String>>> = Default::default();
    let asked = seen.clone();
    *server.router.lock().unwrap() = Some(Box::new(move |body: &Value| {
        if body.get("tools").is_none() {
            return Some(Reply::Text("{}".into()));
        }
        asked.lock().unwrap().push(body["messages"].to_string());
        Some(replies.lock().unwrap().pop_front().map_or_else(|| Reply::Text("Looked up: Yax.".into()), |thought| never_ends(vec![head(), thinks(&thought)])))
    }));
    let result = tokio::time::timeout(LONG, agent.run_turn("do it", &None)).await.expect("both are ended");
    assert!(result.result.contains("Looked up: Yax."), "{result:?}");
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 3);
    assert!(seen[1].contains("same again and again") && seen[1].contains("Your next reply is a step"), "{}", seen[1]);
    assert!(seen[2].contains("The month is the ninth.") && seen[2].contains("the name number 7 of them") && seen[2].contains("no step, so it ends here too"), "{}", seen[2]);
    whole(&agent.messages);
}

/// A reply that never ends by itself: it is ended, its first round is what
/// the model gets back, and it is asked a little differently.
#[tokio::test]
async fn a_reply_that_goes_in_circles_is_ended_and_asked_for_anew() {
    const ROUND: &str = "But wait, perhaps the lid is red after all. Let me look at that again. ";
    for thought in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let server = MockServer::start(vec![]).await;
        let mut agent = mock_agent(dir.path(), &server.url, 100_000);
        save(&mut agent, dir.path());
        let told = format!("The box is blue. {}", ROUND.repeat(80));
        let first = std::sync::Mutex::new(Some(never_ends(vec![head(), if thought { thinks(&told) } else { says(0, &told) }])));
        let seen: Arc<std::sync::Mutex<Vec<Value>>> = Default::default();
        let asked = seen.clone();
        *server.router.lock().unwrap() = Some(Box::new(move |body: &Value| {
            if body.get("tools").is_none() {
                return Some(Reply::Text("{}".into()));
            }
            asked.lock().unwrap().push(body.clone());
            // An answer may be meant so, and is let be the second time.
            let meant = if thought { String::new() } else { ROUND.repeat(80) };
            Some(first.lock().unwrap().take().unwrap_or_else(|| Reply::Text(format!("{meant}Done."))))
        }));
        let result = tokio::time::timeout(LONG, agent.run_turn("do it", &None)).await.expect("it is ended");
        assert!(result.result.contains("Done."), "{result:?}");
        assert_eq!(seen.lock().unwrap()[1]["messages"].to_string().contains("it is not ended again"), !thought);
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 2);
        let again = seen[1]["messages"].to_string();
        assert!(again.contains("The box is blue.") && again.contains("same again and again"), "{again}");
        assert!((1..=2).contains(&again.matches(ROUND.trim_end()).count()), "{again}");
        let warmth = |body: &Value| body["temperature"].as_f64();
        assert!(warmth(&seen[0]).is_none_or(|before| warmth(&seen[1]).unwrap() > before || before >= 1.0), "{:?} {:?}", warmth(&seen[0]), warmth(&seen[1]));
        whole(&agent.messages);
    }
}

#[tokio::test]
async fn the_text_written_so_far_stays_and_the_work_goes_on_after_a_remark() {
    let dir = tempfile::tempdir().unwrap();
    let server = MockServer::start(vec![]).await;
    let mut agent = mock_agent(dir.path(), &server.url, 100_000);
    save(&mut agent, dir.path());
    let streamed = agent.streamed_reply.clone();
    let (_, bodies, _) = told_meanwhile(&mut agent, &server, never_ends(vec![head(), says(0, "The first half")]), "nice", || !streamed.lock().unwrap().is_empty()).await;
    let at = agent.messages.iter().position(|m| m.role == "assistant").unwrap();
    assert_eq!(agent.messages[at].text(), "The first half");
    assert!(agent.messages[at + 1].text().starts_with(BROKEN_OFF_OPEN) && agent.messages[at + 2].text().contains("nice"), "{:?}", agent.messages);
    // A word in between is not the end of what was being done.
    assert!(bodies.len() == 3 && bodies[2]["messages"].to_string().contains(GO_ON_OPEN), "{}", bodies.len());
}

#[tokio::test]
async fn what_ran_is_not_done_again_and_a_half_written_file_is_kept() {
    let dir = tempfile::tempdir().unwrap();
    let server = MockServer::start(vec![]).await;
    let mut agent = mock_agent(dir.path(), &server.url, 100_000);
    save(&mut agent, dir.path());
    let page = dir.path().join("page.html");
    let content = "<p>A line of the page.</p>\n".repeat(200);
    let raw = json!({"file_path": page, "content": content}).to_string();
    let half = event(json!({"type": "content_block_start", "index": 1, "content_block": {"type": "tool_use", "id": "w", "name": "Write", "input": {}}}))
        + &event(json!({"type": "content_block_delta", "index": 1, "delta": {"type": "input_json_delta", "partial_json": raw[..raw.len() - 500]}}));
    let first = never_ends(vec![head(), calls(0, "a", "Bash", notes("one")), half]);
    let results = agent.finished_results.clone();
    let (_, bodies, _) = told_meanwhile(&mut agent, &server, first, "a list instead", || !results.lock().unwrap().is_empty()).await;
    let text = goes_on(&bodies, "a list instead");
    whole(&agent.messages);
    assert_eq!(log_of(dir.path()), "one\n", "it ran once");
    assert!(result_of(&agent.messages, "a").contains("did-one") && !page.exists());
    assert!(!text.contains("\"id\":\"w\"") && text.contains("Written, but not begun"), "{text}");
    let kept: Vec<_> = walkdir(&agent.session_dir.join("not-begun")).into_iter().filter(|p| p.ends_with("page.html")).collect();
    let kept = std::fs::read_to_string(kept.first().expect("the text is kept")).unwrap();
    assert!(content.starts_with(&kept) && kept.lines().count() > 150, "{}", kept.len());
}

fn walkdir(dir: &Path) -> Vec<PathBuf> {
    let inner = |p: PathBuf| if p.is_dir() { walkdir(&p) } else { vec![p] };
    std::fs::read_dir(dir).into_iter().flatten().flatten().flat_map(|e| inner(e.path())).collect()
}

/// What a server with one place for a prompt has read stays read: the words
/// go out behind it once it is through.
#[tokio::test]
async fn one_place_reads_to_its_end_before_the_words_go_out() {
    let dir = tempfile::tempdir().unwrap();
    let server = MockServer::start(vec![]).await;
    let mut agent = mock_agent(dir.path(), &server.url, 100_000);
    save(&mut agent, dir.path());
    agent.runtime.provider.reach.in_line.store(true, Ordering::SeqCst);
    let reads = Duration::from_millis(700);
    let first = Reply::Paced { open: Some(Duration::ZERO), pieces: vec![(reads, head() + &thinks("Well"))] };
    let (_, bodies, took) = told_meanwhile(&mut agent, &server, first, "make it blue", || true).await;
    let text = goes_on(&bodies, "make it blue");
    assert!(text.contains("<thought>\\nWell") && took >= reads / 2, "{took:?} {text}");
}

#[tokio::test]
async fn nobody_is_asked_about_a_step_planned_without_their_words() {
    let dir = tempfile::tempdir().unwrap();
    let server = MockServer::start(vec![]).await;
    let mut agent = mock_agent(dir.path(), &server.url, 200_000);
    save(&mut agent, dir.path());
    agent.permissions.set_mode(PermissionMode::Default);
    agent.interactive = true;
    let asked: Arc<std::sync::Mutex<Vec<&'static str>>> = Default::default();
    agent.prompter = Arc::new(Asked(asked.clone()));
    let begun = agent.begun.clone();
    let first = never_ends(vec![head(), says(0, "Now."), calls(1, "a", "Bash", notes("one"))]);
    told_meanwhile(&mut agent, &server, first, "wait", || !begun.lock().unwrap().is_empty()).await;
    whole(&agent.messages);
    assert!(asked.lock().unwrap().is_empty() && log_of(dir.path()).is_empty());
    assert!(result_of(&agent.messages, "a").starts_with(HELD_BACK) && HELD_BACK.starts_with(THEY_WROTE_FIRST));
}

/// Whether a code is to be remembered is asked, and a second call of the same
/// reply is no answer: it was written before the question.
#[tokio::test]
async fn a_code_in_two_calls_of_one_reply_is_put_down_by_neither() {
    let dir = tempfile::tempdir().unwrap();
    let claim = json!({"action": "claim", "key": "shop.door", "value": "The code for the shop door is 4417"});
    let question = json!({"action": "question", "text": "Is the code for the shop door still 4417?"});
    let both = |a: &str, b: &str| breaks_off(&[head(), calls(0, a, "Memory", claim.clone()), calls(1, b, "Memory", question.clone()), tail()]);
    let server = MockServer::start(vec![both("a", "b"), both("c", "d"), Reply::Text("Done.".into())]).await;
    let mut agent = mock_agent(dir.path(), &server.url, 100_000);
    tokio::time::timeout(LONG, agent.run_turn("remember the code for the door", &None)).await.unwrap();
    whole(&agent.messages);
    let asked = |id: &str| result_of(&agent.messages, id).contains("Nothing was put down yet");
    assert!(asked("a") && asked("b"), "{:?}", agent.messages);
    assert!(!asked("c") && !asked("d"), "{:?}", agent.messages);
}

/// Every call comes with all before it. Of thousands of helpers in one reply
/// only what leads up to the first is kept: none after it can begin early.
#[test]
fn thousands_of_helpers_in_one_reply_are_not_kept_thousands_of_times() {
    let call = |n: usize, name: &str| Block::ToolUse { id: format!("c{n}"), name: name.into(), input: json!({}) };
    let (mut reply, passed_on, mut kept) = (Vec::new(), ahead::PassedOn::default(), Vec::new());
    for n in 0..5000 {
        reply.push(call(n, if n == 1 || n > 2 { "Agent" } else { "Read" }));
        if passed_on.wants(&reply) {
            kept.push(reply.len());
        }
    }
    assert_eq!(kept, [1, 2], "the one that looks, and the first that waits for the end");
}

/// The two kinds of edit are told apart by what stands in the call.
#[tokio::test]
async fn an_edit_under_the_name_of_the_other_kind_is_the_one_it_is() {
    let dir = tempfile::tempdir().unwrap();
    let agent = mock_agent(dir.path(), "http://127.0.0.1:1", 100_000);
    let mending = agent.mending(&["Edit".to_string(), "MultiEdit".to_string()]);
    for (called, input, meant) in [
        ("MultiEdit", json!({"file_path": "a", "old_string": "x", "new_string": "y"}), "Edit"),
        ("Edit", json!({"file_path": "a", "edits": [{"old_string": "x", "new_string": "y"}]}), "MultiEdit"),
        ("MultiEdit", json!({"file_path": "a", "edits": [{"old_string": "x", "new_string": "y"}]}), "MultiEdit"),
    ] {
        let mut block = Block::ToolUse { id: "1".into(), name: called.into(), input };
        mending.mend(&mut block);
        assert!(matches!(&block, Block::ToolUse { name, .. } if name == meant), "{block:?}");
    }
}
