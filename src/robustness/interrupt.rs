//! Interrupt at every stage of a turn: before the request, while the reply
//! streams, between a tool call and its result, while a command runs,
//! between rounds. After any of them the history must still be one every
//! provider accepts, and the next prompt must just work.

use crate::agent::tests::mock_agent;
use crate::mock_server::{MockServer, Reply};
use serde_json::{json, Value};
use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

/// Drops the turn on the (n+1)th time it is polled: the same thing the
/// interactive loop does when Esc is pressed, at a point that moves one
/// await at a time.
struct InterruptAfter<F: Future> {
    turn: Pin<Box<F>>,
    polls_left: usize,
}

impl<F: Future> Future for InterruptAfter<F> {
    type Output = Option<F::Output>;
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        if self.polls_left == 0 {
            return Poll::Ready(None);
        }
        self.polls_left -= 1;
        self.turn.as_mut().poll(cx).map(Some)
    }
}

/// What the provider would reject in a request body: a tool call with no
/// result right after it, a result that answers no call in the message
/// before it, two results for one call.
fn check_request(body: &Value, context: &str) {
    let messages = body["messages"].as_array().cloned().unwrap_or_default();
    let blocks = |m: &Value, kind: &str, key: &str| -> Vec<String> {
        m["content"]
            .as_array()
            .map(|c| c.iter().filter(|b| b["type"] == kind).filter_map(|b| b[key].as_str().map(String::from)).collect())
            .unwrap_or_default()
    };
    for (i, message) in messages.iter().enumerate() {
        let calls = blocks(message, "tool_use", "id");
        if message["role"] == "assistant" && !calls.is_empty() {
            let next = messages.get(i + 1).unwrap_or_else(|| panic!("{context}: calls at {i} are the last message"));
            assert_eq!(next["role"], "user", "{context}");
            let answered = blocks(next, "tool_result", "tool_use_id");
            for id in &calls {
                assert!(answered.contains(id), "{context}: call {id} at {i} unanswered: {next}");
            }
        }
        if message["role"] == "user" {
            let asked = i.checked_sub(1).map(|p| blocks(&messages[p], "tool_use", "id")).unwrap_or_default();
            let results = blocks(message, "tool_result", "tool_use_id");
            for (n, id) in results.iter().enumerate() {
                assert!(asked.contains(id), "{context}: result {id} at {i} answers no call");
                assert!(!results[..n].contains(id), "{context}: two results for {id}");
            }
        }
    }
}

fn last_user_text(body: &Value) -> String {
    let last = body["messages"].as_array().and_then(|m| m.last()).cloned().unwrap_or(Value::Null);
    match &last["content"] {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => blocks.iter().filter_map(|b| b["text"].as_str()).collect::<Vec<_>>().join("\n"),
        _ => String::new(),
    }
}

/// A turn of three rounds: a command, a file write, then the answer. A
/// second prompt is answered at once.
async fn scripted_server(work: &std::path::Path) -> MockServer {
    let server = MockServer::start(vec![Reply::Text("unused".into())]).await;
    let target = work.join("out.txt").display().to_string();
    *server.router.lock().unwrap() = Some(Box::new(move |body: &Value| {
        if last_user_text(body).contains("second prompt") {
            return Some(Reply::Text("recovered".into()));
        }
        let results = body["messages"]
            .as_array()
            .map(|m| m.iter().flat_map(|m| m["content"].as_array().cloned().unwrap_or_default()).filter(|b| b["type"] == "tool_result").count())
            .unwrap_or(0);
        Some(match results {
            0 => Reply::Tool { name: "Bash".into(), input: json!({"command": "sleep 0.05; echo one"}) },
            1 => Reply::Tool { name: "Write".into(), input: json!({"file_path": target, "content": "written\n"}) },
            _ => Reply::Text("done".into()),
        })
    }));
    server
}

/// Interrupt where `stop` says, then check the history and send a second
/// prompt. Returns whether the first turn finished before the interrupt.
async fn interrupt_then_continue(stop: Stop) -> bool {
    let dir = tempfile::tempdir().unwrap();
    let server = scripted_server(dir.path()).await;
    let mut agent = mock_agent(dir.path(), &server.url, 100_000);
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let tx = Some(tx);
    let finished = {
        let turn = agent.run_turn("first prompt: run the steps", &tx);
        match stop {
            Stop::Polls(n) => InterruptAfter { turn: Box::pin(turn), polls_left: n }.await.is_some(),
            Stop::After(wait) => tokio::time::timeout(wait, turn).await.is_ok(),
        }
    };
    if !finished {
        agent.abort_interrupted_turn();
    }
    let second = agent.run_turn("second prompt", &None).await;
    let context = format!("{stop:?}");
    assert_eq!(second.subtype, "success", "{context}: {}", second.result);
    assert_eq!(second.result.trim(), "recovered", "{context}");
    for body in server.bodies.lock().unwrap().iter() {
        check_request(body, &context);
    }
    finished
}

#[derive(Clone, Copy, Debug)]
enum Stop {
    Polls(usize),
    After(Duration),
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_interrupt_after_any_number_of_steps_leaves_a_history_the_next_prompt_can_use() {
    let mut finished_at = None;
    for polls in 0..2000 {
        if interrupt_then_continue(Stop::Polls(polls)).await {
            finished_at = Some(polls);
            break;
        }
    }
    let finished_at = finished_at.expect("the turn never finished");
    assert!(finished_at > 3, "the turn finished in {finished_at} polls; the test interrupts nothing");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_interrupt_at_any_moment_leaves_a_history_the_next_prompt_can_use() {
    let mut ms = 0;
    while !interrupt_then_continue(Stop::After(Duration::from_millis(ms))).await {
        ms += 7;
        assert!(ms < 20_000, "the turn never finished");
    }
}
