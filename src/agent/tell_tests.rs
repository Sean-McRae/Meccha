//! Agents of one team write to each other while they work, against the mock
//! model server: when a word is read, that it is read once, and that nobody
//! waits for good.

use super::tests::mock_agent;
use super::*;
use crate::mock_server::{MockServer, Reply};
use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::Duration;

fn tool(name: &str, input: Value) -> Reply {
    Reply::Tool { name: name.into(), input }
}

fn text(t: &str) -> Reply {
    Reply::Text(t.into())
}

type Script = Vec<(&'static str, VecDeque<Reply>)>;

/// Requests by what their first message says, each with its own replies in
/// order; one that has none left says so. Helpers stand first: a brief may
/// carry words of whoever wrote it.
fn route(server: &MockServer, mut scripts: Script) -> Arc<Mutex<Vec<(String, Value)>>> {
    let seen: Arc<Mutex<Vec<(String, Value)>>> = Default::default();
    let log = seen.clone();
    *server.router.lock().unwrap() = Some(Box::new(move |body: &Value| {
        let first = body["messages"].get(0).map(Value::to_string).unwrap_or_default();
        let (key, replies) = scripts.iter_mut().find(|(key, _)| first.contains(*key))?;
        log.lock().unwrap().push((key.to_string(), body.clone()));
        Some(replies.pop_front().unwrap_or_else(|| text("Nothing more.")))
    }));
    seen
}

fn asked(seen: &Arc<Mutex<Vec<(String, Value)>>>, key: &str) -> Vec<Value> {
    seen.lock().unwrap().iter().filter(|(k, _)| k == key).map(|(_, body)| body.clone()).collect()
}

fn agent_in(dir: &Path, url: &str) -> Agent {
    let mut agent = mock_agent(dir, url, 200_000);
    agent.session_id = format!("tells-{}", uuid::Uuid::new_v4().simple());
    agent.max_turns = 14;
    agent
}

async fn in_time(agent: &mut Agent, prompt: &str, tx: &Option<UnboundedSender<AgentEvent>>) -> TurnResult {
    tokio::time::timeout(Duration::from_secs(60), agent.run_turn(prompt, tx)).await.expect("nobody waits for good")
}

/// How often the agent was given `words` as somebody's word.
fn given(agent: &Agent, words: &str) -> usize {
    agent.messages.iter().filter(|m| m.role == "user").map(|m| {
        m.content.iter().map(|b| match b {
            Block::Text { text } => text.matches(words).count(),
            Block::ToolResult { content, .. } => content.matches(words).count(),
            _ => 0,
        }).sum::<usize>()
    }).sum()
}

/// The same one floor down: a helper that waits for a helper of its own is
/// reached too, and nobody in the team stands still for it.
#[tokio::test]
async fn a_helper_that_waits_for_its_own_helper_hears_what_is_written_to_it() {
    let dir = tempfile::tempdir().unwrap();
    let server = MockServer::start(vec![]).await;
    let seen = route(&server, vec![
        ("LOWEST WORK", vec![
            tool("Tell", json!({"to": "h1", "text": "Which slip is next?", "answer": true})),
            text("The slip says Clara."),
        ].into()),
        ("MIDDLE WORK", vec![
            tool("Agent", json!({"description": "check the chain", "subagent_type": "general-purpose", "prompt": "LOWEST WORK: check the chain"})),
            tool("Tell", json!({"to": "h2", "text": "Number 2805."})),
            text("It was Clara."),
            text("It was Clara."),
        ].into()),
        ("ROOT WORK", vec![
            tool("Agent", json!({"description": "follow the lantern", "subagent_type": "general-purpose", "prompt": "MIDDLE WORK: follow the lantern"})),
            text("Clara, in the chapel."),
            text("Clara, in the chapel."),
        ].into()),
    ]);
    let mut agent = agent_in(dir.path(), &server.url);
    let turn = in_time(&mut agent, "ROOT WORK", &None).await;
    assert!(turn.result.contains("Clara, in the chapel."), "{}", turn.result);
    let middle = asked(&seen, "MIDDLE WORK");
    let second = middle[1]["messages"].to_string();
    assert!(second.contains("Another agent wrote to you while") && second.contains("Which slip is next?"), "{second}");
    let lowest = asked(&seen, "LOWEST WORK");
    assert!(lowest[1]["messages"].to_string().contains("Number 2805."), "{}", lowest[1]["messages"]);
}

/// A helper asks the one that waits for it, is answered, and goes on: who
/// waits has its turn back, and the person sees both sides.
#[tokio::test]
async fn a_helper_asks_and_the_one_that_waits_for_it_answers() {
    let dir = tempfile::tempdir().unwrap();
    let server = MockServer::start(vec![]).await;
    let seen = route(&server, vec![
        ("HELPER WORK", vec![
            tool("Tell", json!({"to": "main", "text": "What is the field called?", "answer": true})),
            text("Client written with startsAt."),
        ].into()),
        ("ROOT WORK", vec![
            tool("Agent", json!({"description": "write the client", "subagent_type": "general-purpose", "prompt": "HELPER WORK: write the client"})),
            tool("Tell", json!({"to": "h1", "text": "It is called startsAt."})),
            text("Both parts fit."),
            text("Both parts fit."),
        ].into()),
    ]);
    let mut agent = agent_in(dir.path(), &server.url);
    let (tx, mut rx) = unbounded_channel();
    let turn = in_time(&mut agent, "ROOT WORK", &Some(tx)).await;
    assert!(turn.result.contains("Both parts fit."), "{}", turn.result);

    let root = asked(&seen, "ROOT WORK");
    let second = root[1]["messages"].to_string();
    assert!(second.contains("Another agent wrote to you while") && second.contains("What is the field called?") && second.contains("not the person's"), "{second}");
    assert_eq!(given(&agent, "What is the field called?"), 1);
    // Who is there is known on both sides.
    let helper = asked(&seen, "HELPER WORK");
    assert!(helper[0]["messages"].to_string().contains("At work with you (Tell reaches them): main (started you)"), "{}", helper[0]["messages"]);
    assert!(second.contains("h1 «write the client»"), "{second}");
    // The answer is what its call returned.
    assert!(helper[1]["messages"].to_string().contains("It is called startsAt."), "{}", helper[1]["messages"]);
    assert!(helper[0]["tools"].to_string().contains("\"Tell\""));
    // Its report came as well.
    assert_eq!(given(&agent, "Client written with startsAt."), 1);
    let mut lines = Vec::new();
    while let Ok(event) = rx.try_recv() {
        if let AgentEvent::Notice(line) = event {
            lines.push(line);
        }
    }
    assert_eq!(lines.iter().filter(|l| l.as_str() == "h1 «write the client» ▸ What is the field called?").count(), 1, "{lines:?}");
    // It is no wish of the person's.
    assert!(!agent.state.security.user_text().contains("What is the field called?"));
    assert!(!crate::compaction::user_requests(&agent.messages).iter().any(|r| r.contains("What is the field")));
}

/// A word that comes while its reader is in a long command, says its last
/// sentence, or gives up part of what it remembers is read, once.
#[tokio::test]
async fn a_word_is_read_once_whenever_it_comes() {
    // Into a command that runs.
    let dir = tempfile::tempdir().unwrap();
    let server = MockServer::start(vec![]).await;
    let mut agent = agent_in(dir.path(), &server.url);
    let (main, helper) = (agent.session_id.clone(), format!("{}-sub-1", agent.session_id));
    let at = crate::tools::tell::join(&helper, &main, "look");
    let writes = {
        let ctx = crate::tools::ToolContext { session_id: helper.clone(), ..agent.tool_context() };
        move |words: &'static str| {
            let ctx = ctx.clone();
            async move { crate::tools::tell::tell(&ctx, &json!({"to": "main", "text": words})).await }
        }
    };
    route(&server, vec![("LONG WORK", vec![tool("Bash", json!({"command": "sleep 2; echo ready"})), text("Read it."), text("Read it.")].into())]);
    let (turn, _) = tokio::join!(in_time(&mut agent, "LONG WORK", &None), async {
        tokio::time::sleep(Duration::from_millis(900)).await;
        assert!(!writes("into the command").await.is_error);
    });
    assert_eq!((turn.is_error, given(&agent, "into the command")), (false, 1));

    // While the last sentence is on its way: the turn does not end over it.
    let calls = {
        let (mut left, ctx) = (3, crate::tools::ToolContext { session_id: helper.clone(), ..agent.tool_context() });
        let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let hits = count.clone();
        *server.router.lock().unwrap() = Some(Box::new(move |_: &Value| {
            left -= 1;
            hits.fetch_add(1, Ordering::SeqCst);
            if left == 2 {
                // Without an answer to wait for it is done at once.
                let word = json!({"to": "main", "text": "into the last sentence"});
                let done = futures_util::FutureExt::now_or_never(crate::tools::tell::tell(&ctx, &word)).expect("it returns at once");
                assert!(!done.is_error, "{}", done.output);
            }
            Some(text(if left == 2 { "That was all." } else { "That was all, and I read it." }))
        }));
        count
    };
    let turn = in_time(&mut agent, "SHORT WORK", &None).await;
    assert_eq!((calls.load(Ordering::SeqCst), given(&agent, "into the last sentence")), (2, 1), "{}", turn.result);

    // While what it remembers is made shorter: it comes after that, whole.
    assert!(!writes("into the summary").await.is_error);
    let _ = agent.compact_internal("auto", &None, true).await;
    in_time(&mut agent, "MORE WORK", &None).await;
    in_time(&mut agent, "STILL MORE", &None).await;
    assert_eq!(given(&agent, "into the summary"), 1);

    // In the middle of it: the summary is being written when the word comes.
    let event = |v: Value| format!("event: {}\ndata: {v}\n\n", v["type"].as_str().unwrap()).into_bytes();
    let pieces = vec![
        event(json!({"type": "message_start", "message": {"model": "mock", "usage": {"input_tokens": 10}}})),
        event(json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}})),
        event(json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "## Goal\nThe work goes on."}})),
        event(json!({"type": "content_block_stop", "index": 0})),
        event(json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 5}})),
        event(json!({"type": "message_stop"})),
    ];
    *server.summary.lock().unwrap() = Reply::Chunks { content_type: Some("text/event-stream".into()), pieces, gap: Duration::from_millis(200) };
    let before = server.summaries.load(Ordering::SeqCst);
    let over = std::sync::atomic::AtomicBool::new(false);
    let shorten = async {
        let _ = agent.compact_internal("auto", &None, true).await;
        over.store(true, Ordering::SeqCst);
    };
    let write = async {
        while server.summaries.load(Ordering::SeqCst) == before {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(!writes("into the middle").await.is_error);
        assert!(!over.load(Ordering::SeqCst), "it came while the summary was written");
    };
    tokio::time::timeout(Duration::from_secs(60), async { tokio::join!(shorten, write) }).await.expect("a summary is asked for");
    in_time(&mut agent, "AFTER IT", &None).await;
    in_time(&mut agent, "AND ON", &None).await;
    assert_eq!(given(&agent, "into the middle"), 1);

    // Its turn is over, and nobody rings for what nobody will read.
    drop(at);
    assert!(!crate::tools::registry::has_notices(&main));
}

/// A helper ends without having read a word: whoever wrote it knows.
#[tokio::test]
async fn what_a_helper_did_not_read_comes_back() {
    let dir = tempfile::tempdir().unwrap();
    let server = MockServer::start(vec![]).await;
    route(&server, vec![
        ("HELPER WORK", vec![text("Two files counted.")].into()),
        ("ROOT WORK", vec![
            tool("Agent", json!({"description": "count", "subagent_type": "general-purpose", "prompt": "HELPER WORK: count", "run_in_background": true})),
            tool("Bash", json!({"command": "sleep 1; echo waited"})),
            tool("Tell", json!({"to": "h1", "text": "Count the third file too."})),
            text("Done."),
            text("Done."),
        ].into()),
    ]);
    let mut agent = agent_in(dir.path(), &server.url);
    in_time(&mut agent, "ROOT WORK", &None).await;
    let results: Vec<String> = agent.messages.iter().flat_map(|m| &m.content).filter_map(|b| match b {
        Block::ToolResult { content, .. } => Some(content.clone()),
        _ => None,
    }).collect();
    assert!(results.iter().any(|r| r.contains("h1 «count» has ended") && r.contains("resume=\"")), "{results:#?}");
}

/// Two that share a question: each writes down what it thinks, and reads the
/// other's only then.
#[tokio::test]
async fn first_views_are_exchanged_when_both_are_there() {
    let dir = tempfile::tempdir().unwrap();
    let server = MockServer::start(vec![]).await;
    let seen = route(&server, vec![
        ("HELPER WORK", vec![
            tool("Tell", json!({"to": "main", "text": "I think it is the PUMP.", "first": true, "answer": true})),
            text("The pump: it runs three hours before."),
        ].into()),
        ("ROOT WORK", vec![
            tool("Agent", json!({"description": "same question", "subagent_type": "general-purpose", "prompt": "HELPER WORK: which machine?", "run_in_background": true})),
            tool("Tell", json!({"to": "h1", "text": "I think it is the OVEN.", "first": true, "answer": true})),
            text("It is the pump."),
            text("It is the pump."),
        ].into()),
    ]);
    let mut agent = agent_in(dir.path(), &server.url);
    in_time(&mut agent, "ROOT WORK", &None).await;
    let (root, helper) = (asked(&seen, "ROOT WORK"), asked(&seen, "HELPER WORK"));
    let said = |body: &Value| body["messages"].to_string();
    assert!(!said(&root[1]).contains("is the PUMP") && said(&root[2]).contains("is the PUMP"), "{}", said(&root[2]));
    assert!(!said(&helper[0]).contains("is the OVEN") && said(&helper[1]).contains("is the OVEN"), "{}", said(&helper[1]));
    assert_eq!(given(&agent, "is the PUMP"), 1);
}

/// A reviewer or critic that an agent sent hears nothing from the others while
/// it judges, and what it found comes to whoever asked.
#[tokio::test]
async fn who_judges_is_not_written_to_and_still_reports() {
    for kind in ["code-reviewer", "critic"] {
        let dir = tempfile::tempdir().unwrap();
        let server = MockServer::start(vec![]).await;
        let seen = route(&server, vec![
            ("REVIEW WORK", vec![tool("Bash", json!({"command": "sleep 2; echo looked"})), text("There is a hole in it.")].into()),
            ("HELPER WORK", vec![
                tool("Bash", json!({"command": "sleep 1; echo ready"})),
                tool("Tell", json!({"to": "all", "text": "It is FINE, I am sure."})),
                text("Written."),
            ].into()),
            ("ROOT WORK", vec![
                tool("Agent", json!({"description": "judge it", "subagent_type": kind, "prompt": "REVIEW WORK: is it right?", "run_in_background": true})),
                tool("Agent", json!({"description": "write on", "subagent_type": "general-purpose", "prompt": "HELPER WORK: go on", "run_in_background": true})),
                tool("Tell", json!({"to": "judge it", "text": "I think it is FINE."})),
                text("Read it."),
                text("Read it."),
                text("Read it."),
            ].into()),
        ]);
        let mut agent = agent_in(dir.path(), &server.url);
        in_time(&mut agent, "ROOT WORK", &None).await;
        let judge = asked(&seen, "REVIEW WORK");
        assert!(judge.len() >= 2, "{kind}: it did its work");
        for body in &judge {
            assert!(!body["tools"].to_string().contains("\"Tell\"") && !body.to_string().contains("FINE"), "{kind}: {body}");
        }
        assert!(asked(&seen, "HELPER WORK")[0]["tools"].to_string().contains("\"Tell\""), "one that works is in the team");
        assert_eq!((given(&agent, "It is FINE, I am sure."), given(&agent, "There is a hole in it.")), (1, 1), "{kind}");
        let sent = agent.messages.iter().flat_map(|m| &m.content).any(|b| matches!(b, Block::ToolResult { content, is_error: true, .. } if content.contains("judge it")));
        assert!(sent, "{kind}: whoever writes to it is told that it is not reached");
    }
}

/// Whoever is to judge alone is not in the team, and one that has nobody to
/// send is not offered the tool.
#[tokio::test]
async fn who_judges_alone_is_not_offered_it() {
    let dir = tempfile::tempdir().unwrap();
    let agent = agent_in(dir.path(), "http://127.0.0.1:9");
    let has = |agent: &Agent| agent.tool_definitions().iter().any(|d| d.name == crate::tools::tell::TOOL);
    assert!(has(&agent));
    let ctx = agent.tool_context();
    let mut alone = agent_in(dir.path(), "http://127.0.0.1:9");
    alone.depth = 1;
    alone.session_id = format!("{}-sub-9", ctx.session_id);
    assert!(!has(&alone));
    // One that only reads may speak all the same.
    let _at = crate::tools::tell::join(&alone.session_id, &ctx.session_id, "read");
    alone.allowed_tools = Some(vec!["Read".into()]);
    assert!(has(&alone));
    let mut narrow = agent_in(dir.path(), "http://127.0.0.1:9");
    narrow.allowed_tools = Some(vec!["Read".into()]);
    assert!(!has(&narrow));
}
