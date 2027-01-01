//! Weeks of work: what an agent has before it, and what it finds again,
//! after many compactions in a row.

use super::*;
use crate::mock_server::{MockServer, Reply};
use crate::sessions::SessionStore;
use serde_json::json;
use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::Duration;

type Script = Arc<Mutex<VecDeque<Reply>>>;

/// One whose old outputs are not cleared between two summaries.
fn agent_on(dir: &Path, url: &str, window: usize, store: SessionStore, messages: Vec<Message>) -> Agent {
    agent_that_clears(Some(usize::MAX / 8), dir, url, window, store, messages)
}

/// One that clears old outputs when that frees so many tokens.
fn agent_that_clears(least: Option<usize>, dir: &Path, url: &str, window: usize, store: SessionStore, messages: Vec<Message>) -> Agent {
    let mut runtime = crate::tools::tests::test_runtime(dir, url, window, usize::MAX);
    Arc::get_mut(&mut runtime).expect("fresh runtime").loaded.settings.memory = crate::memory::MemorySettings {
        mask_min_free_tokens: least,
        consolidate_at_compaction: Some(false),
        ..Default::default()
    };
    let (id, files) = (store.id().to_string(), store.files_dir());
    let mut agent = Agent::build(
        runtime.clone(),
        runtime.permissions.clone(),
        Arc::new(AppState::default()),
        Some(store),
        id,
        files,
        messages,
        Arc::new(crate::ui::DenyPrompter),
        false,
        0,
        usize::MAX,
        "You are a test agent.".to_string(),
        "test".to_string(),
        None,
        Vec::new(),
    );
    agent.restore_harness_state();
    agent
}

fn tool(name: &str, input: Value) -> Reply {
    Reply::Tool { name: name.into(), input }
}

/// One step of the work: what the person says, what the model does, and then
/// the context is summed up.
async fn step(agent: &mut Agent, server: &MockServer, script: &Script, say: &str, does: Vec<Reply>, summary: Reply) {
    *script.lock().unwrap() = does.into();
    *server.summary.lock().unwrap() = summary;
    tokio::time::timeout(Duration::from_secs(60), agent.run_turn(say, &None)).await.expect("a step without an end");
    agent.compact_internal("auto", &None, true).await.unwrap();
}

/// What the next request holds: one text a message, in order.
fn next_request(agent: &Agent) -> String {
    let mut messages = agent.messages.clone();
    messages.push(Message::user_text("Go on."));
    agent.live.send(&messages, &agent.live_state_text()).iter().flat_map(|m| m.content.clone()).map(|block| match block {
        Block::Text { text } => text,
        Block::ToolResult { content, .. } => content,
        Block::ToolUse { input, .. } => input.to_string(),
        _ => String::new(),
    }).collect::<Vec<_>>().join("\n")
}

/// Fifty compactions, by a model that writes down what is new and tells
/// nothing twice. What was said, found, decided and begun on the way is in
/// every later request, or found with one search.
#[tokio::test]
async fn after_fifty_compactions_the_agent_knows_what_matters() {
    let dir = tempfile::tempdir().unwrap();
    let script: Script = Arc::new(Mutex::new(VecDeque::from([Reply::Text("ok".into())])));
    let server = MockServer::start_with(script.clone()).await;
    std::fs::create_dir_all(dir.path().join("tides")).unwrap();
    std::fs::write(dir.path().join("tides/level.txt"), "412\n398\n").unwrap();
    std::fs::write(dir.path().join("tides/MECCHA.md"), "Levels are centimetres above chart datum.\n").unwrap();
    let store = SessionStore::create(dir.path(), "test", None, None, None).unwrap();
    let id = store.id().to_string();
    let mut agent = agent_on(dir.path(), &server.url, 32_000, store, Vec::new());
    // What, and from which step on it has to be there.
    let mut planted: Vec<(&str, &str, usize)> = Vec::new();
    let mut lost: std::collections::BTreeMap<&str, usize> = Default::default();
    let mut sizes = Vec::new();
    let began = Instant::now();
    for at in 0..50usize {
        let text = |text: &str| Reply::Text(text.into());
        let (mut say, mut does, mut found) = ("Go on.", Vec::new(), String::new());
        let mut ends = format!("Sheet {at} is done.");
        match at {
            0 => {
                say = "Make the tide calendar for Husum, with all times in UTC.";
                does.push(tool("Write", json!({"file_path": dir.path().join("tables/march.txt"), "content": "1 March\n"})));
                planted.extend([("the first request", "Make the tide calendar for Husum, with all times in UTC.", 0), ("a changed file", "- tables/march.txt", 0)]);
            }
            1 => {
                does.push(tool("TodoWrite", json!({"todos": [{"content": "Read the gauge", "status": "completed"}, {"content": "Write the table for March", "status": "in_progress"}, {"content": "Have the harbour office check it", "status": "pending"}]})));
                planted.extend([("the step it is at", "Write the table for March", 1), ("the steps to come", "Have the harbour office check it", 1)]);
            }
            2 => does.push(tool("Read", json!({"file_path": dir.path().join("tides/level.txt")}))),
            3 => {
                found = "- The gauge answers on port 47113; its settings are in /srv/gauge/husum.toml\n- E-TIDE-0417 means that the table is locked by the office\n\n## Decisions\n- The constants come from the table of 2024, because the one of 2025 lacks Husum".into();
                planted.extend([("a value", "port 47113", 3), ("a path", "/srv/gauge/husum.toml", 3), ("an error text", "E-TIDE-0417 means", 3), ("a decision with its reason", "because the one of 2025 lacks Husum", 3)]);
            }
            4 => {
                does.push(tool("Bash", json!({"command": "sh fetch-2025.sh"})));
                found = "- nothing\n\n## Tried and failed\n- tried to read the levels off the chart picture; failed because its scale is cut off".into();
                planted.extend([("a call that failed", "fetch-2025.sh", 4), ("a dead end", "its scale is cut off", 4)]);
            }
            5 => {
                say = "Not UTC after all: all times are local time.";
                planted.push(("a correction", "Not UTC after all: all times are local time.", 5));
            }
            6 => {
                does.push(tool("Bash", json!({"command": "sleep 300 # the long fetch", "run_in_background": true})));
                planted.push(("a command that still runs", "sleep 300 # the long fetch", 6));
            }
            8 => ends = "Shall the tides of Büsum go in as well?".into(),
            9 => {
                say = "Yes, those too.";
                planted.extend([("an answer", "Yes, those too.", 9), ("what it answered", "Shall the tides of Büsum go in as well?", 9)]);
            }
            10 => {
                does.push(tool("ContextStatus", json!({"note": "the key to the hut hangs behind the map"})));
                planted.push(("a note to itself", "the key to the hut hangs behind the map", 10));
            }
            12 => {
                found = "- The gauge was moved: it answers on port 47200 now".into();
                planted.push(("a value that changed", "port 47200 now", 12));
            }
            _ => {}
        }
        does.push(tool("Bash", json!({"command": format!("echo sheet {at}; head -c 7000 /dev/zero | tr '\\0' b")})));
        does.push(text(&ends));
        let line = format!("- Sheet {at}: the highest tide is {} cm on day {}, from sheets/{at}.csv", 300 + at * 7, at % 28 + 1);
        let summary = match at {
            // The model has a bad day.
            24 => text(""),
            25 => text("OK."),
            26 => Reply::Status { code: 400, headers: vec![], body: json!({"type": "error", "error": {"type": "invalid_request_error", "message": "no"}}).to_string() },
            27 => text("I am sorry, I can not help with that."),
            _ => text(&format!("## Goal\nThe tide calendar.\n\n## Current state\nSheet {at} is done. {}\n\n## Key findings and evidence\n{line}\n{found}\n\n## Next steps\n- Sheet {}, then the next", "The sheets are read one after the other, and each is checked. ".repeat(5), at + 1)),
        };
        step(&mut agent, &server, &script, say, does, summary).await;
        let now = next_request(&agent);
        for (what, needle, since) in &planted {
            if at >= *since && !now.contains(*needle) {
                lost.entry(*what).or_insert(at);
            }
        }
        // Where the work is stands in every summary, whatever the model said.
        if !now.contains("Sheet ") || at > 0 && !now.contains(", then the next") {
            lost.entry("where the work is").or_insert(at);
        }
        assert!(!now.contains("What it is for: Make the tide"), "the first request is not said again after what changed it: {now}");
        if let (Some(old), Some(new)) = (now.find("with all times in UTC"), now.find("all times are local time")) {
            assert!(old < new, "the later word stands later");
        }
        let summary = agent.messages[0].text();
        if [0, 9, 49].contains(&at) {
            let part = |from: &str| summary.find(from).map_or(0, |start| summary[start + 3..].find("\n## ").unwrap_or(summary.len() - start - 3));
            sizes.push(format!("after {}: {} in all, requests {}, files {}, history {}, summary {}, calls {}, failed {}, notes {}", at + 1, summary.len(), part("## User requests"), part("## Files edited"), part("## History"), part("## Summary"), part("## What the harness"), part("## Did not work"), part("## Your notes")));
            sizes.push(format!("  the next request: {} tokens of 32000", agent.estimate_request_tokens()));
        }
        // The program is killed and started again.
        if at == 30 {
            let url = server.url.clone();
            let (store, messages) = SessionStore::open(dir.path(), &id).unwrap();
            let before = std::mem::replace(&mut agent, agent_on(dir.path(), &url, 32_000, store, messages));
            *agent.state.background.lock().unwrap() = before.state.background.lock().unwrap().clone();
        }
    }
    println!("fifty steps took {:?}\n{}", began.elapsed(), sizes.join("\n"));
    // A helper that works on.
    agent.state.background_agents.register("agent-tide", &agent.session_id, "reads the harbour notices");
    if !next_request(&agent).contains("reads the harbour notices") {
        lost.insert("a helper at work", 50);
    }
    agent.state.background_agents.stop("agent-tide");
    let task = agent.state.background.lock().unwrap().keys().next().cloned().unwrap_or_default();
    let ctx = agent.tool_context();
    crate::tools::execute_tool(&ctx, "TaskStop", &json!({"task_id": task})).await;
    if next_request(&agent).contains("Still running in the background") {
        lost.insert("that a command has ended", 50);
    }
    // One search brings back what is not in view.
    for (query, needle) in [("sheet 7 highest tide", "349 cm on day 8"), ("sheet 23 highest tide", "461 cm on day 24"), ("gauge port", "47200"), ("constants table 2025", "lacks Husum"), ("key hut", "behind the map")] {
        let found = crate::memory::tool::memory_search(&ctx, &json!({"query": query})).output;
        if !found.contains(needle) {
            lost.insert(needle, 50);
        }
    }
    let exact = crate::tools::execute_tool(&ctx, "History", &json!({"action": "grep", "pattern": "echo sheet 2;"})).await.output;
    if !exact.contains("sheet 2") {
        lost.insert("the exact history", 50);
    }
    assert!(lost.is_empty(), "lost, and since which compaction: {lost:#?}\n{}\n{}", sizes.join("\n"), agent.messages[0].text());
    assert!(agent.estimate_request_tokens() < 32_000 / 2, "half the window is for the work: {}", sizes.join("\n"));
}

/// A kill between a note and the next compaction, and one right in the
/// middle of the first: the note is there afterwards.
#[tokio::test]
async fn a_note_survives_a_kill_before_it_was_summed_up() {
    let dir = tempfile::tempdir().unwrap();
    let script: Script = Arc::new(Mutex::new(VecDeque::from([tool("ContextStatus", json!({"note": "the spare fuse lies in the blue tin"})), Reply::Text("Noted.".into())])));
    let server = MockServer::start_with(script.clone()).await;
    let store = SessionStore::create(dir.path(), "test", None, None, None).unwrap();
    let id = store.id().to_string();
    let mut agent = agent_on(dir.path(), &server.url, 32_000, store, Vec::new());
    agent.run_turn("Mend the lamp.", &None).await;
    drop(agent);
    // What only the process knew is gone with it.
    crate::tools::context_tools::take_notes(&id);
    let (store, messages) = SessionStore::open(dir.path(), &id).unwrap();
    let mut agent = agent_on(dir.path(), &server.url, 32_000, store, messages);
    agent.run_turn("Go on.", &None).await;
    agent.compact_internal("auto", &None, true).await.unwrap();
    assert!(agent.messages[0].text().contains("N1 the spare fuse lies in the blue tin"), "{}", agent.messages[0].text());
}

/// What the model saw is read once more when it is summed up. What only a
/// command said stays until then; a file that was read may make room before,
/// and its text goes to the summary from the log.
#[tokio::test]
async fn nothing_is_cleared_that_no_summary_has_read() {
    for (tool_name, cleared) in [("Bash", false), ("Read", true)] {
        let dir = tempfile::tempdir().unwrap();
        let script: Script = Arc::new(Mutex::new(VecDeque::new()));
        let server = MockServer::start_with(script.clone()).await;
        *server.summary.lock().unwrap() = Reply::Text("## 1 Goal\nRead the pages.\n\n## 9 Next steps\n- The next page".into());
        let store = SessionStore::create(dir.path(), "test", None, None, None).unwrap();
        let mut agent = agent_that_clears(None, dir.path(), &server.url, 32_000, store, Vec::new());
        let line = "The old pilot looked over the long oars while the tide ran out.\n";
        let mut read = 0;
        for n in 0..40 {
            std::fs::write(dir.path().join(format!("page{n}.txt")), format!("{}Crate {n} bears the number {}.\n{}", line.repeat(8 + n % 20), 4_711 + n * 13, line.repeat(70 - n % 20))).unwrap();
            let input = if tool_name == "Bash" { json!({"command": format!("cat page{n}.txt")}) } else { json!({"file_path": dir.path().join(format!("page{n}.txt"))}) };
            *script.lock().unwrap() = [tool(tool_name, input), Reply::Text("Read.".into())].into();
            agent.run_turn("The next page.", &None).await;
            read = n + 1;
            if serde_json::to_string(&agent.messages).unwrap().contains(crate::compaction::MASKED_PREFIX) {
                break;
            }
        }
        // The newest of the cleared ones are short now and may stay behind the
        // first summary; then the next one gets them whole.
        agent.compact_internal("auto", &None, true).await.unwrap();
        agent.run_turn("That was the last one.", &None).await;
        agent.compact_internal("cycle", &None, true).await.unwrap();
        let bodies: Vec<String> = server.bodies.lock().unwrap().iter().map(|b| b.to_string()).collect();
        let asked: Vec<&String> = bodies.iter().filter(|b| b.contains(crate::compaction::COMPACTION_OPEN)).collect();
        let unread: Vec<usize> = (0..read).filter(|n| { let said = format!("Crate {n} bears the number {}.", 4_711 + n * 13); !asked.iter().any(|b| b.contains(&said)) && !agent.messages.iter().any(|m| serde_json::to_string(m).unwrap().contains(&said)) }).collect();
        assert!(read > 9 && asked.len() > usize::from(!cleared) && unread.is_empty(), "{tool_name}: {} summaries of {read} pages never read {unread:?}", asked.len());
        assert_eq!(asked.iter().any(|b| b.contains("These results were cleared from the conversation above")), cleared, "{tool_name}");
    }
}

/// A reply may take half of a small window, as with models that think a lot.
/// Work goes on for some steps between two summaries all the same, and what
/// is sent and what may come back fit the window together.
#[tokio::test]
async fn a_large_reply_budget_does_not_make_every_step_a_summary() {
    for budget in [7_000, 8_192, 32_000] {
        let dir = tempfile::tempdir().unwrap();
        let steps = 30;
        let mut script: VecDeque<Reply> = (0..steps).map(|n| tool("Bash", json!({"command": format!("echo page {n}; head -c 4000 /dev/zero | tr '\\0' a")}))).collect();
        script.push_back(Reply::Text("All read.".into()));
        let server = MockServer::start_with(Arc::new(Mutex::new(script))).await;
        let mut runtime = crate::tools::tests::test_runtime(dir.path(), &server.url, 14_000, usize::MAX);
        Arc::get_mut(&mut runtime).expect("fresh runtime").max_tokens = budget;
        let store = SessionStore::create(dir.path(), "test", None, None, None).unwrap();
        let (id, files) = (store.id().to_string(), store.files_dir());
        let mut agent = Agent::build(runtime.clone(), runtime.permissions.clone(), Arc::new(AppState::default()), Some(store), id, files, Vec::new(), Arc::new(crate::ui::DenyPrompter), false, 0, usize::MAX, "You are a test agent.".to_string(), "test".to_string(), None, Vec::new());
        let result = agent.run_turn("Read all pages.", &None).await;
        assert_eq!(result.result.trim(), "All read.", "{budget}");
        let summaries = server.summaries.load(std::sync::atomic::Ordering::SeqCst);
        assert!(summaries >= 2 && summaries * 2 <= steps, "a budget of {budget}: {summaries} summaries in {steps} steps");
        for body in server.bodies.lock().unwrap().iter() {
            let Some(back) = body["max_tokens"].as_u64().map(|most| most as usize) else { continue };
            let sent = body.to_string().len() / 4;
            assert!(sent + back <= 14_000 * 11 / 10 && back >= 2_800, "a budget of {budget}: {sent} sent, {back} may come back");
        }
    }
}

/// What goes into the notes does not make a summary too long: it is not asked
/// for a second time, and nothing of it is cut.
#[tokio::test]
async fn many_findings_do_not_make_a_summary_too_long() {
    let dir = tempfile::tempdir().unwrap();
    let script: Script = Arc::new(Mutex::new(VecDeque::from([Reply::Text("Begun.".into())])));
    let server = MockServer::start_with(script.clone()).await;
    let store = SessionStore::create(dir.path(), "test", None, None, None).unwrap();
    let mut agent = agent_on(dir.path(), &server.url, 32_000, store, Vec::new());
    agent.run_turn("Measure the piers.", &None).await;
    let found: String = (1..=40).map(|n| format!("- Pier number {n} stands {} cm deep, measured at low tide by the old gauge\n", 300 + n * 7)).collect();
    let summary = Reply::Text(format!("## 1 Goal\nMeasure the piers.\n\n## 3 Key findings and evidence\n{found}\n## 9 Next steps\n- Pier 41"));
    let before = server.summaries.load(std::sync::atomic::Ordering::SeqCst);
    step(&mut agent, &server, &script, "Go on.", vec![Reply::Text("Done.".into())], summary).await;
    assert_eq!(server.summaries.load(std::sync::atomic::Ordering::SeqCst) - before, 1);
    assert_eq!(crate::in_view::Kept::load(&agent.session_dir).notes.len(), 40);
}

/// Models name the parts of a summary as they like, or leave names out.
#[tokio::test]
async fn what_was_found_holds_however_a_model_shapes_its_summaries() {
    let (found, chosen) = ("The gauge at the mole answers on port 47113", "The constants of 2024 are used, as those of 2025 lack Husum");
    for (shape, first, later) in [
        ("another language", format!("# 1. Ziel\nDer Kalender.\n# 3. Erkenntnisse\n- {found}\n# 4. Entscheidungen\n- {chosen}\n# 9. Weiter\n- Blatt 1"), "# 1. Ziel\nDer Kalender.\n# 9. Weiter\n- Blatt {n}"),
        ("other names", format!("**Objective**\nThe calendar.\n\n**What I learned:**\n* {found}\n\n**Design decisions:**\n* {chosen}\n\n**Next:**\n* Sheet 1"), "**Objective**\nThe calendar.\n\n**Next:**\n* Sheet {n}"),
        ("names nobody asked for", format!("## Was ich weiß\n- {found}\n- {chosen}\n## Danach\n- Blatt 1"), "## Was ich weiß\n- Alles wie zuvor\n## Danach\n- Blatt {n}"),
        ("no headings at all", format!("The calendar is begun. {found}. {chosen}. Sheet 1 is next."), "The calendar goes on well so far. Sheet {n} is next."),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let script: Script = Arc::new(Mutex::new(VecDeque::new()));
        let server = MockServer::start_with(script.clone()).await;
        let store = SessionStore::create(dir.path(), "test", None, None, None).unwrap();
        let mut agent = agent_on(dir.path(), &server.url, 32_000, store, Vec::new());
        *script.lock().unwrap() = [Reply::Text("Begun.".into())].into();
        agent.run_turn("Make the calendar.", &None).await;
        for n in 1..=12 {
            let summary = if n == 1 { first.clone() } else { later.replace("{n}", &n.to_string()) };
            step(&mut agent, &server, &script, "Go on.", vec![Reply::Text(format!("Sheet {n} is done."))], Reply::Text(summary)).await;
            let now = next_request(&agent);
            assert!(now.contains(found) && now.contains(chosen), "{shape}, after {n}: {now}");
            assert!(now.matches(found).count() == 1, "{shape}, after {n}, said twice: {now}");
        }
    }
}

/// Thousands of notes, hundreds of compactions and a month of events cost
/// neither the next step nor a search time that anybody would notice.
#[tokio::test]
async fn weeks_of_memory_cost_no_time() {
    let dir = tempfile::tempdir().unwrap();
    let script: Script = Arc::new(Mutex::new(VecDeque::from([Reply::Text("Done.".into())])));
    let server = MockServer::start_with(script.clone()).await;
    let store = SessionStore::create(dir.path(), "test", None, None, None).unwrap();
    let (id, log) = (store.id().to_string(), store.path.clone());
    let kept = crate::in_view::Kept {
        notes: (1..=3_000).map(|n| (n, format!("Sheet {n}: the highest tide at pier {} is {} cm, from sheets/{n}.csv", n * 31 % 997, 300 + n))).collect(),
        failed: (1..=600).map(|n| (n, format!("tried mirror {} for sheet {n}; failed because its list ends in {}", n * 17 % 499, 1900 + n % 120))).collect(),
        ..Default::default()
    };
    kept.save(&store.files_dir());
    drop(store);
    let root = crate::memory::project_root(dir.path());
    let events = crate::memory::episodes::episodes_dir(&root).join("2026-12");
    std::fs::create_dir_all(&events).unwrap();
    let mut lines = String::new();
    for n in 0..20_000 {
        let mut event = crate::memory::episodes::Event::new("command", format!("$ make sheet-{n} at pier {}", n * 31 % 997));
        (event.id, event.ts, event.session) = (format!("oldwork1-{n}"), format!("2026-12-{:02}T10:00:00Z", n % 28 + 1), "oldwork1".into());
        lines.push_str(&format!("{}\n", serde_json::to_string(&event).unwrap()));
    }
    std::fs::write(events.join("oldwork1.jsonl"), lines).unwrap();
    // The log of hundreds of compactions: messages, and what was left each time.
    let summary = Message::from_meccha(format!("{}\n(compaction 400)\n\n## Summary\n{}\n{}", crate::compaction::SUMMARY_OPEN, "The sheets are read one after the other. ".repeat(600), crate::compaction::SUMMARY_CLOSE));
    for n in 0..400 {
        for k in 0..6 {
            crate::sessions::append_log_message(&log, &Message::assistant_text(format!("Sheet {n}.{k} {}", "is read and checked. ".repeat(60)))).unwrap();
        }
        crate::sessions::append_log_snapshot(&log, &[summary.clone(), Message::assistant_text("Go on.")]).unwrap();
    }
    let mut times: Vec<(&str, Duration)> = Vec::new();
    let mut began = Instant::now();
    let mut took = |what, times: &mut Vec<(&'static str, Duration)>| {
        times.push((what, began.elapsed()));
        began = Instant::now();
    };
    let (store, messages) = SessionStore::open(dir.path(), &id).unwrap();
    took("open the chat again", &mut times);
    let mut agent = agent_on(dir.path(), &server.url, 32_000, store, messages);
    took("build the agent", &mut times);
    agent.run_turn("Read sheet 41 at pier 7 again.", &None).await;
    took("the first step", &mut times);
    agent.compact_internal("auto", &None, true).await.unwrap();
    took("the first compaction", &mut times);
    agent.run_turn("Go on.", &None).await;
    took("the step after it", &mut times);
    agent.compact_internal("auto", &None, true).await.unwrap();
    took("the next compaction", &mut times);
    agent.run_turn("Go on with pier 9.", &None).await;
    took("a step", &mut times);
    agent.live_state_text();
    took("the live state", &mut times);
    let ctx = agent.tool_context();
    crate::memory::tool::memory_search(&ctx, &json!({"query": "highest tide pier 31"}));
    took("the first search", &mut times);
    let found = crate::memory::tool::memory_search(&ctx, &json!({"query": "sheet 2024 highest tide"})).output;
    took("a search", &mut times);
    assert!(found.contains("2324 cm"), "{found}");
    crate::tools::execute_tool(&ctx, "History", &json!({"action": "grep", "pattern": "Sheet 17.3"})).await;
    took("a look through the history", &mut times);
    let brain = agent.state.brain.path().and_then(|p| std::fs::metadata(p).ok()).map_or(0, |m| m.len());
    let report = times.iter().map(|(what, time)| format!("{what}: {time:?}")).collect::<Vec<_>>().join("\n");
    println!("{report}\nthe brain's file: {brain} bytes");
    let slow: Vec<_> = times.iter().filter(|(what, time)| !what.contains("first") && *time > Duration::from_secs(2)).collect();
    assert!(slow.is_empty(), "{report}\nthe brain's file: {brain} bytes");
}

/// The smallest window keeps room for the work, however long that goes on.
#[tokio::test]
async fn the_smallest_window_has_room_after_forty_compactions() {
    let dir = tempfile::tempdir().unwrap();
    let script: Script = Arc::new(Mutex::new(VecDeque::from([Reply::Text("ok".into())])));
    let server = MockServer::start_with(script.clone()).await;
    let store = SessionStore::create(dir.path(), "test", None, None, None).unwrap();
    let mut agent = agent_on(dir.path(), &server.url, 8_000, store, Vec::new());
    let mut used = Vec::new();
    for at in 0..40usize {
        let say = match at { 0 => "Count the birds on the island.", 3 => "Count only those that breed.", _ => "Go on." };
        let does = vec![tool("Bash", json!({"command": format!("echo bay {at}; ls no-such-{at}-{}; head -c 1500 /dev/zero | tr '\\0' b; false", ["north", "east", "south"][at % 3])})), Reply::Text(format!("Bay {at} is counted."))];
        let summary = if at % 10 == 7 { Reply::Text(String::new()) } else { Reply::Text(format!("## Goal\nThe birds.\n\n## Current state\nBay {at} is counted.\n\n## Key findings and evidence\n- Bay {at} has {} pairs of terns\n- {}\n\n## Next steps\n- Bay {}", 11 + at * 3, if at == 1 { "The boat leaves at 16:40 from pier 3" } else { "none" }, at + 1)) };
        step(&mut agent, &server, &script, say, does, summary).await;
        used.push(agent.estimate_request_tokens());
    }
    let now = next_request(&agent);
    assert!(now.contains("Count the birds on the island.") && now.contains("Count only those that breed."), "{now}");
    assert!(used.iter().skip(1).all(|n| *n < 8_000 * 6 / 10), "{used:?}\n{}", agent.messages[0].text());
    let found = crate::memory::tool::memory_search(&agent.tool_context(), &json!({"query": "when does the boat leave"})).output;
    assert!(found.contains("16:40 from pier 3"), "{found}\n{used:?}");
}

/// What the person changed their mind about, in words they had used before.
#[test]
fn a_later_word_outlives_an_earlier_one_it_changes() {
    let mut said = crate::compaction::Said { requests: vec!["Plan the garden.".into(), "The fence is blue and the door green, as I said".into()], left_out: 0 };
    said.requests.push("No, the other way round: the fence is green, and the door blue".into());
    let about = ["rose", "pond", "bench", "gate", "lamp", "path", "hedge", "tree"];
    said.requests.extend((0..60).map(|i| format!("The {} by the {} at row{i} is to stand {i} steps from the fence and the door, as I said", about[i % 8], about[(i / 8 + 1) % 8])));
    said.fit(3_000);
    assert!(said.requests.iter().any(|r| r.contains("the fence is green")), "{:#?}", said.requests);
    assert!(said.left_out > 0);
}
