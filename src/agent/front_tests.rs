//! The first minutes: a server that is not there is said at once, talk goes
//! straight to the answer, a call written as text still runs, and what was
//! left as it is is not brought up again.

use super::*;
use crate::mock_server::{DeadPort, MockServer, Reply};
use std::time::Duration;

/// What the look asks begins with this.
const QUESTION: &str = "Somebody is about to do the request below";

fn agent_on(dir: &Path, url: &str, set: impl FnOnce(&mut Runtime)) -> Agent {
    let mut runtime = crate::tools::tests::test_runtime(dir, url, 200_000, usize::MAX);
    set(Arc::get_mut(&mut runtime).expect("fresh runtime"));
    test_agent(runtime, dir, &format!("front-test-{}", uuid::Uuid::new_v4().simple()))
}

/// Main calls to `server`: those that are no question of the look.
fn main_calls(server: &MockServer) -> usize {
    server.bodies.lock().unwrap().iter().filter(|b| !b["system"].to_string().contains(QUESTION)).count()
}

/// Answers the look's questions with `reply`, everything else as scripted.
fn look_gets(server: &MockServer, reply: Reply) {
    *server.router.lock().unwrap() = Some(Box::new(move |body: &Value| body["system"].to_string().contains(QUESTION).then(|| reply.clone())));
}

fn never() -> Reply {
    Reply::Trickle { content_type: "text/event-stream".into(), head: Vec::new(), piece: b": wait\n\n".to_vec(), every: Duration::from_millis(100) }
}

#[tokio::test]
async fn a_dead_server_is_said_at_once_though_a_look_comes_first() {
    let dir = tempfile::tempdir().unwrap();
    let dead = DeadPort::reserve();
    let mut agent = agent_on(dir.path(), &format!("http://{}", dead.addr), |rt| rt.app_config.look_first = Some(true));
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let tx = Some(tx);
    let turn = agent.run_turn("make a landing page for my bakery", &tx);
    let said = async {
        while let Some(event) = rx.recv().await {
            match event {
                AgentEvent::Retrying { reason, .. } => return reason,
                AgentEvent::Notice(text) => assert!(!text.contains("no usable answer"), "{text}"),
                _ => {}
            }
        }
        String::new()
    };
    let reason = tokio::select! {
        _ = turn => panic!("the turn goes on trying"),
        reason = tokio::time::timeout(Duration::from_secs(5), said) => reason.expect("said within seconds"),
    };
    assert!(reason.contains("Can't reach"), "{reason}");
}

#[tokio::test]
async fn talk_is_answered_while_the_look_is_still_asked_about() {
    let dir = tempfile::tempdir().unwrap();
    let server = MockServer::start(vec![Reply::Text("Hello! What shall we do?".into())]).await;
    look_gets(&server, never());
    let mut agent = agent_on(dir.path(), &server.url, |rt| rt.app_config.look_first = Some(true));
    let began = std::time::Instant::now();
    let done = tokio::time::timeout(Duration::from_secs(20), agent.run_turn("hello", &None)).await.expect("not held up");
    assert_eq!(done.result, "Hello! What shall we do?");
    assert!(began.elapsed() < Duration::from_secs(10), "{:?}", began.elapsed());
    assert_eq!(main_calls(&server), 1, "asked once");
    assert_eq!(agent.messages.len(), 2);
}

#[tokio::test]
async fn an_answer_begun_early_is_the_answer_when_nothing_has_to_be_looked_at() {
    let dir = tempfile::tempdir().unwrap();
    let server = MockServer::start(vec![Reply::Text("Four.".into())]).await;
    look_gets(&server, Reply::Text("{\"hard\": false, \"look\": [], \"made\": \"\", \"methods\": [], \"supplies\": []}".into()));
    let mut agent = agent_on(dir.path(), &server.url, |rt| rt.app_config.look_first = Some(true));
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let done = agent.run_turn("how much is two and two", &Some(tx)).await;
    assert_eq!((done.result.as_str(), main_calls(&server)), ("Four.", 1));
    let mut shown = String::new();
    while let Ok(event) = rx.try_recv() {
        if let AgentEvent::TextDelta(text) = event {
            shown.push_str(&text);
        }
    }
    assert_eq!(shown, "Four.", "shown once");
}

#[tokio::test]
async fn a_call_written_between_sentences_runs_when_it_comes_again() {
    let dir = tempfile::tempdir().unwrap();
    let written = "I write it down.\n{\"name\": \"Write\", \"arguments\": {\"file_path\": \"note.txt\", \"content\": \"hi\"}}\nThat is done.";
    let server = MockServer::start(vec![Reply::Text(written.into()), Reply::Text(written.into()), Reply::Text("The note is there.".into())]).await;
    let mut agent = agent_on(dir.path(), &server.url, |_| {});
    let done = agent.run_turn("write a note that says hi", &None).await;
    let sent = server.bodies.lock().unwrap()[1].to_string();
    assert!(sent.contains("a call of Write written out as text"), "told once how: {sent}");
    let calls = agent.messages.iter().flat_map(|m| &m.content).filter(|b| matches!(b, Block::ToolUse { name, .. } if name == "Write")).count();
    assert_eq!((calls, done.result.as_str()), (1, "The note is there."));
}

#[tokio::test]
async fn a_session_opened_before_the_server_answered_is_planned_by_its_answer() {
    let dir = tempfile::tempdir().unwrap();
    let mut agent = agent_on(dir.path(), "http://127.0.0.1:1", |rt| rt.system_prompt = "Raw prompt.".into());
    agent.system_prompt = format!("{} Learned since.", agent.runtime.system_prompt);
    let (done, asked) = tokio::sync::watch::channel(false);
    agent.opening = Some(crate::models::session::Opening::new(asked, None, "Whole prompt.".into(), crate::tools::builtin_tool_defs()));
    assert!(!agent.opening.as_ref().unwrap().is_answered());
    let mut report = crate::models::probe::ProbeReport::default();
    crate::models::probe::parse_model_list(&json!({"data": [{"id": agent.model, "max_model_len": 32_768}]}), &mut report);
    agent.runtime.provider.models.set_probe(report);
    done.send(true).unwrap();
    agent.settle();
    assert_eq!((agent.window(), agent.opening.is_none()), (32_768, true));
    assert!(agent.system_prompt.starts_with(&agent.runtime.system_prompt) && agent.system_prompt.ends_with(" Learned since."), "{}", agent.system_prompt);
}

#[tokio::test]
async fn a_message_sent_during_a_reply_is_read_before_any_of_its_edits() {
    let dir = tempfile::tempdir().unwrap();
    let file = |n: usize| dir.path().join(format!("mod{n}.txt"));
    let mut reply = crate::mock_server::OpenAiReply::text("");
    for n in 1..=3 {
        reply = reply.and_tool(&format!("c{n}"), "Write", &json!({"file_path": file(n), "content": "x"}).to_string());
    }
    let server = MockServer::start(vec![Reply::Text("Stopped after the first.".into())]).await;
    let provider = crate::provider::ProviderClient::new(crate::config::ProviderConfig { protocol: crate::config::Protocol::Openai, base_url: format!("{}/v1", server.url), model: "test".into(), ..Default::default() }).unwrap();
    let mut agent = agent_on(dir.path(), &server.url, |rt| rt.provider = provider);
    let (id, mut first) = (agent.session_id.clone(), Some(reply));
    *server.router.lock().unwrap() = Some(Box::new(move |_: &Value| {
        Some(Reply::OpenAi(match first.take() {
            // The person writes while the model does.
            Some(reply) => { crate::agent_control::steer(&id, "stop after the first one"); reply }
            None => crate::mock_server::OpenAiReply::text("Stopped after the first."),
        }))
    }));
    let done = agent.run_turn("write the three files", &None).await;
    assert_eq!(done.result, "Stopped after the first.");
    assert_eq!([1, 2, 3].map(|n| file(n).exists()), [false; 3]);
    // Broken off, or held back when it was there at once: said before their words.
    let sent = server.bodies.lock().unwrap()[1].to_string();
    let told = sent.find("Not run, nothing").or(sent.find(BROKEN_OFF_OPEN)).unwrap_or(0);
    assert!(told < sent.find("stop after the first one").unwrap(), "{sent}");
}

/// A finding in a call that a message held back is not lost when the model
/// never makes that call again: it stands in the ledger and says so.
#[tokio::test]
async fn a_fact_in_a_call_that_was_held_back_is_kept_as_it_stood() {
    let dir = tempfile::tempdir().unwrap();
    let mut agent = agent_on(dir.path(), "http://127.0.0.1:9", |_| {});
    agent.set_mission_goal("Check the books").unwrap();
    let update = json!({"facts": ["The till of May is off by 11", {"text": ""}, 7, {"text": "June is empty", "proof": [{"call": "never"}]}], "status": "done", "goal": "Something else"});
    crate::agent_control::steer(&agent.session_id, "use list B from now on");
    let (results, stopped) = agent.run_batch(&None, &[("c1".into(), "GoalUpdate".into(), update.clone())], None).await;
    let Some(Block::ToolResult { content, .. }) = results.first() else { panic!("{results:?}") };
    assert!(!stopped && content.starts_with("Not run") && content.contains("The facts in it are in the ledger"), "{content}");
    let mission = agent.state.mission.lock().unwrap().clone().unwrap();
    assert_eq!((mission.goal.as_str(), mission.status.as_str()), ("Check the books", "active"), "nothing else of it is done");
    let tags: Vec<_> = mission.facts.iter().map(|f| (f.text.as_str(), f.tag())).collect();
    assert_eq!(tags, [("The till of May is off by 11", "inferred · kept as it stood, not looked at again".to_string()), ("June is empty", "inferred · kept as it stood, not looked at again".to_string())]);
    // A note to itself is kept too; anything else is only not run.
    crate::agent_control::steer(&agent.session_id, "and sign it");
    let calls = [("c2".to_string(), "Bash".to_string(), json!({"command": "touch x"})), ("c3".to_string(), "ContextStatus".to_string(), json!({"note": "the keys are with Ida"}))];
    let (results, _) = agent.run_batch(&None, &calls, None).await;
    let said: Vec<_> = results.iter().map(|b| match b { Block::ToolResult { content, .. } => content.as_str(), _ => "" }).collect();
    assert!(said[0] == HELD_BACK && said[1].ends_with("The note in it is kept."), "{said:?}");
    assert_eq!(crate::tools::context_tools::take_notes(&agent.session_id), ["the keys are with Ida"]);
    // Written down by the agent after all, it is a fact like any other.
    crate::tools::execute_tool(&agent.tool_context(), "GoalUpdate", &json!({"facts": ["June is empty"]})).await;
    let facts = agent.state.mission.lock().unwrap().clone().unwrap().facts;
    assert_eq!((facts.len(), facts[0].unlooked, facts[1].unlooked), (2, true, false));
}

#[tokio::test]
async fn an_agent_type_is_known_however_it_is_capitalized() {
    let dir = tempfile::tempdir().unwrap();
    let server = MockServer::start(vec![Reply::Text("ok".into())]).await;
    let agent = agent_on(dir.path(), &server.url, |rt| rt.agents = crate::context::builtin_agents().into_iter().map(|a| (a.name.clone(), a)).collect());
    let call = |kind: &str| json!({"subagent_type": kind, "description": "look", "prompt": "look around"});
    let known = agent.prepare_tool_call(&None, "a", "Agent", &call("explore")).await;
    assert_eq!(known.input["subagent_type"], "Explore");
    let unknown = agent.prepare_tool_call(&None, "b", "Agent", &call("wizard")).await;
    let said = unknown.pre_outcome.expect("refused before anyone is asked").output;
    assert!(said.contains("wizard") && said.contains("Explore"), "{said}");
}

#[tokio::test]
async fn a_file_the_request_speaks_of_comes_with_it() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("calc.py"), "def mean(xs):\n    return sum(xs) / len(xs)\n").unwrap();
    std::fs::write(dir.path().join("other.py"), "def median(xs):\n    return 1\n").unwrap();
    let say = |text: &str| Reply::Text(text.into());
    let server = MockServer::start(vec![say("Hello."), say("It fails."), say("As I said.")]).await;
    look_gets(&server, say("{\"hard\": false, \"look\": [], \"made\": \"\", \"methods\": [], \"supplies\": []}"));
    let mut agent = agent_on(dir.path(), &server.url, |rt| rt.app_config.look_first = Some(true));
    let handed = |agent: &Agent| agent.messages.iter().flat_map(|m| &m.content).filter_map(|b| match b {
        Block::Text { text } if text.starts_with("<already_read>") => Some(text.clone()),
        _ => None,
    }).collect::<Vec<_>>();
    agent.run_turn("hello", &None).await;
    assert!(handed(&agent).is_empty(), "talk carries no files");
    agent.run_turn("what does mean do when the list is empty?", &None).await;
    agent.run_turn("and is mean slow?", &None).await;
    let given = handed(&agent);
    assert_eq!(given.len(), 1, "once: {given:?}");
    assert!(given[0].contains("len(xs)") && !given[0].contains("median"), "{given:?}");
}
