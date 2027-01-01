//! The collaboration mechanisms end to end against the mock model server:
//! execution-first selection, the merge-gate reviewer, bounded
//! falsification, aggregation, Consult. Requests are routed by a marker in
//! their system prompt or first message, so concurrent runs each get their
//! own script.

use super::*;
use crate::mock_server::{MockServer, Reply};
use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;

fn tool(name: &str, input: Value) -> Reply {
    Reply::Tool { name: name.into(), input }
}

fn text(t: &str) -> Reply {
    Reply::Text(t.into())
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git").args(args).current_dir(dir).output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn repo_at(dir: &Path, files: &[(&str, &str)]) {
    std::fs::create_dir_all(dir).unwrap();
    git(dir, &["init", "-q", "-b", "main"]);
    git(dir, &["config", "core.autocrlf", "false"]);
    git(dir, &["config", "user.name", "Test"]);
    git(dir, &["config", "user.email", "test@example.com"]);
    std::fs::write(dir.join(".gitignore"), ".meccha/\n.meccha-test/\n").unwrap();
    for (path, body) in files {
        std::fs::write(dir.join(path), body).unwrap();
    }
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", "init"]);
}

fn repo(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    repo_at(dir.path(), files);
    dir
}

/// Route requests by marker; each marker's replies are served in order,
/// the last one repeating.
fn route(server: &MockServer, scripts: Vec<(&str, Vec<Reply>)>) -> Arc<Mutex<Vec<(String, String)>>> {
    let seen: Arc<Mutex<Vec<(String, String)>>> = Arc::new(Mutex::new(Vec::new()));
    let mut queues: HashMap<String, VecDeque<Reply>> = scripts.into_iter().map(|(k, v)| (k.to_string(), v.into())).collect();
    let keys: Vec<String> = queues.keys().cloned().collect();
    let log = seen.clone();
    *server.router.lock().unwrap() = Some(Box::new(move |body: &Value| {
        let system = body.get("system").map(|s| s.to_string()).unwrap_or_default();
        let first = body["messages"].get(0).map(|m| m.to_string()).unwrap_or_default();
        let model = body["model"].as_str().unwrap_or("").to_string();
        let key = keys.iter().find(|k| system.contains(k.as_str()) || first.contains(k.as_str()) || model == **k)?.clone();
        log.lock().unwrap().push((key.clone(), body.to_string()));
        let q = queues.get_mut(&key)?;
        if q.len() > 1 { q.pop_front() } else { q.front().cloned() }
    }));
    seen
}

fn bodies_for(seen: &Arc<Mutex<Vec<(String, String)>>>, key: &str) -> Vec<String> {
    seen.lock().unwrap().iter().filter(|(k, _)| k == key).map(|(_, b)| b.clone()).collect()
}

fn steward(dir: &Path, url: &str, org: crate::org::OrgSettings) -> Agent {
    steward_with(dir, url, |rt| rt.loaded.settings.org = org)
}

fn steward_with(dir: &Path, url: &str, set: impl FnOnce(&mut Runtime)) -> Agent {
    crate::daemon::notify::silence_for_tests();
    let mut runtime = crate::tools::tests::test_runtime(dir, url, 200_000, usize::MAX);
    {
        let rt = Arc::get_mut(&mut runtime).expect("fresh runtime");
        rt.unattended = true;
        set(rt);
    }
    let mut agent = Agent::build(
        runtime.clone(),
        runtime.permissions.clone(),
        Arc::new(AppState::default()),
        None,
        format!("collab-test-{}", uuid::Uuid::new_v4().simple()),
        dir.join(".meccha-test/session"),
        Vec::new(),
        Arc::new(crate::ui::DenyPrompter),
        false,
        0,
        usize::MAX,
        "You are the steward under test.".to_string(),
        "test".to_string(),
        None,
        Vec::new(),
    );
    agent.max_turns = 14;
    agent
}

fn results(agent: &Agent) -> Vec<(String, bool)> {
    agent
        .messages
        .iter()
        .flat_map(|m| &m.content)
        .filter_map(|b| match b {
            Block::ToolResult { content, is_error, .. } => Some((content.clone(), *is_error)),
            _ => None,
        })
        .collect()
}

fn org_of(agent: &Agent) -> crate::org::OrgState {
    agent.state.mission.lock().unwrap().as_ref().and_then(|m| m.ext.org.clone()).expect("an organization")
}

/// A tool context on the mock server with a live mission whose charter has
/// these oracles.
fn ctx_with_mission(dir: &Path, url: &str, oracles: &[&str]) -> crate::tools::ToolContext {
    let mut ctx = crate::tools::tests::test_context(dir);
    ctx.runtime = crate::tools::tests::test_runtime(dir, url, 200_000, 20);
    ctx.permissions = ctx.runtime.permissions.clone();
    let mut m = crate::harness::Mission::new("Add a cache to the service");
    m.ext.charter = Some(crate::mission::Charter { oracles: oracles.iter().map(|o| o.to_string()).collect(), ..Default::default() });
    *ctx.state.mission.lock().unwrap() = Some(m);
    ctx
}

fn store_question(worktrees: Vec<(String, String)>) -> crate::mission::PendingQuestion {
    crate::mission::PendingQuestion {
        id: "Q1".into(),
        header: "Store".into(),
        question: "Which store should the cache use?".into(),
        options: vec![
            crate::mission::QOption { label: "Postgres".into(), description: "the existing db".into(), reversible: Some(false) },
            crate::mission::QOption { label: "SQLite".into(), description: "a local file".into(), reversible: Some(true) },
        ],
        default: "SQLite".into(),
        worktrees,
        ..Default::default()
    }
}

#[tokio::test]
async fn the_charters_checks_weigh_prepared_options_before_any_adviser_is_asked() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = (dir.path().join("opt-1"), dir.path().join("opt-2"));
    repo_at(&a, &[("ok.txt", "ready\n")]);
    repo_at(&b, &[("other.txt", "x\n")]);
    let server = MockServer::start(vec![text("CHOICE: SQLite\nWHY: never asked")]).await;
    let ctx = ctx_with_mission(dir.path(), &server.url, &["test -e ok.txt"]);
    let q = store_question(vec![("Postgres".into(), a.to_string_lossy().to_string()), ("SQLite".into(), b.to_string_lossy().to_string())]);
    let record = crate::mission::collective::weigh(&ctx, &q, &crate::mission::collective::FreshAuditor).await;
    assert_eq!((record.pick.as_str(), record.decision.as_str()), ("Postgres", ""), "advice, no decision: {}", record.advice);
    assert!(record.votes.is_empty(), "no adviser ran");
    assert_eq!(server.hits.load(std::sync::atomic::Ordering::SeqCst), 0, "no model call at all");
    assert_eq!(record.readout, vec!["oracle `test -e ok.txt`: Postgres pass · SQLite FAIL".to_string()]);
    assert!(record.advice.contains("Postgres beat SQLite"), "{}", record.advice);
}

#[tokio::test]
async fn when_the_checks_tie_blind_distinguishers_propose_a_command_meccha_runs_in_each_option() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = (dir.path().join("opt-1"), dir.path().join("opt-2"));
    repo_at(&a, &[("ok.txt", "x\n"), ("impl.txt", "fast\n")]);
    repo_at(&b, &[("ok.txt", "x\n"), ("impl.txt", "fast\nfast\nfast\n")]);
    let server = MockServer::start(vec![text("unrouted")]).await;
    let seen = route(
        &server,
        vec![
            ("distinguisher 1 of 2", vec![text("COMMAND: `grep -c fast impl.txt`\nBETTER: higher\nWHY: more fast paths")]),
            ("distinguisher 2 of 2", vec![text("COMMAND: `rm -rf /`\nBETTER: exit 0")]),
        ],
    );
    let ctx = ctx_with_mission(dir.path(), &server.url, &["test -e ok.txt"]);
    // Only plain read-only commands may run without asking.
    ctx.permissions.set_mode(crate::config::PermissionMode::Default);
    let q = store_question(vec![("Postgres".into(), a.to_string_lossy().to_string()), ("SQLite".into(), b.to_string_lossy().to_string())]);
    let record = crate::mission::collective::weigh(&ctx, &q, &crate::mission::collective::FreshAuditor).await;
    assert_eq!(record.pick, "SQLite", "{} {:?}", record.advice, record.readout);
    assert!(record.readout.iter().any(|r| r.contains("(same everywhere: dropped)")), "the oracle could not split them: {:?}", record.readout);
    assert!(record.readout.iter().any(|r| r.starts_with("distinguishing command `grep -c fast impl.txt`")), "{:?}", record.readout);
    assert!(!record.readout.iter().any(|r| r.contains("rm -rf")), "an unsafe proposal is never run");
    // Each distinguisher saw both directories and not the other's command.
    for key in ["distinguisher 1 of 2", "distinguisher 2 of 2"] {
        let bodies = bodies_for(&seen, key);
        assert!(!bodies.is_empty() && bodies.iter().all(|b| b.contains("opt-1") && b.contains("opt-2")));
    }
    assert!(!bodies_for(&seen, "distinguisher 2 of 2").iter().any(|b| b.contains("grep -c fast")));
    let track = crate::org::track::load(dir.path());
    assert_eq!(crate::org::track::counts(&track, "test", crate::org::track::role::DISTINGUISHER), (1, 0));
}

#[tokio::test]
async fn a_reviewers_confirmed_finding_sends_the_task_back_and_the_next_attempt_fixes_it() {
    let dir = repo(&[("README.md", "# project\n")]);
    let root = dir.path();
    let server = MockServer::start(vec![
        tool("GoalUpdate", json!({"goal": "Write the alpha file", "criteria": [{"text": "alpha.txt says alpha"}], "charter": {"mode": "organized", "oracles": ["test -e alpha.txt"]}})),
        tool("Board", json!({"action": "post", "tasks": [{"title": "Write alpha", "detail": "alpha.txt with the word alpha", "writes": true, "scope": ["alpha.txt"]}]})),
        tool("Board", json!({"action": "run"})),
        tool("Board", json!({"action": "run"})),
        text("Alpha is merged."),
    ])
    .await;
    let seen = route(
        &server,
        vec![
            (
                "Assigned task: T1 ",
                vec![
                    tool("Write", json!({"file_path": "alpha.txt", "content": "alpah\n"})),
                    tool("Talk", json!({"action": "post", "handoff": {"did": "wrote alpha.txt"}})),
                    text("T1 done."),
                    tool("Write", json!({"file_path": "alpha.txt", "content": "alpha\n"})),
                    tool("Talk", json!({"action": "post", "handoff": {"did": "fixed the spelling"}})),
                    text("T1 fixed."),
                ],
            ),
            (
                "Assigned task: Reviewer of T1",
                vec![
                    text("FINDING: alpha.txt misspells the word | HUNK: alpha.txt:1 | REPRO: `grep -q alpha alpha.txt`\nFINDING: the file could use a header | HUNK: alpha.txt:1"),
                    text("NO FINDINGS"),
                ],
            ),
        ],
    );
    let mut agent = steward(root, &server.url, crate::org::OrgSettings { maintenance: Some(false), contract: Some(false), ..Default::default() });
    super::org_tests::started_by_the_person(&agent, "Write the alpha file", "organized");
    let _ = agent.run_turn("Write the alpha file", &None).await;
    let r = results(&agent);
    let first = r.iter().find(|(t, _)| t.contains("T1 re-queued · review:")).map(|(t, _)| t.clone()).expect("the first run was sent back");
    assert!(first.contains("misspells") && first.contains("fails when Meccha runs it"), "{first}");
    assert_eq!(first.matches("T1 re-queued").count() + first.matches("T1 done ·").count(), 1, "not re-run within the same Board run: {first}");
    let org = org_of(&agent);
    let t1 = crate::org::board::get(&org.path(), "T1").unwrap();
    assert_eq!(t1.status, "done", "{t1:?}");
    assert!(!t1.merged.is_empty() && t1.findings.is_empty(), "{t1:?}");
    assert_eq!(std::fs::read_to_string(root.join("alpha.txt")).unwrap(), "alpha\n");
    // The second worker was told what the reviewer found, with Meccha's
    // confirmation; the opinion-only finding stayed advisory.
    let worker = bodies_for(&seen, "Assigned task: T1 ");
    let blocking: Vec<&str> = worker.iter().filter_map(|b| b.split("reviewer found these").nth(1)).map(|rest| rest.split("\\n\\n").next().unwrap_or(rest)).collect();
    assert!(blocking.iter().any(|s| s.contains("misspells")), "the next attempt saw the finding");
    assert!(!blocking.iter().any(|s| s.contains("could use a header")), "the opinion-only finding stayed advisory");
    // The advisory one reached the next attempt as a finding on Talk.
    assert!(worker.iter().any(|b| b.contains("<findings>") && b.contains("could use a header")), "advisory findings go to the findings board");
    // The reviewer never had write tools.
    for b in bodies_for(&seen, "Assigned task: Reviewer of T1") {
        let v: Value = serde_json::from_str(&b).unwrap();
        let tools: Vec<&str> = v["tools"].as_array().map(|a| a.iter().filter_map(|t| t["name"].as_str()).collect()).unwrap_or_default();
        assert!(!tools.iter().any(|t| matches!(*t, "Write" | "Edit" | "MultiEdit")), "{tools:?}");
    }
    let track = crate::org::track::load(root);
    assert_eq!(crate::org::track::counts(&track, "test", crate::org::track::role::REVIEWER), (1, 0));
}

#[tokio::test]
async fn investigations_get_one_falsification_round_decided_by_the_checks_meccha_runs() {
    let dir = repo(&[("cache.txt", ""), ("lexer.rs", "fn lex() { fast_loop() }\n")]);
    let root = dir.path();
    let server = MockServer::start(vec![
        tool("GoalUpdate", json!({"goal": "Find why parsing is slow", "charter": {"mode": "organized"}})),
        tool("Board", json!({"action": "investigate", "hypotheses": ["H-ALPHA the cache is never filled", "H-BETA the lexer loop is slow"]})),
        text("Noted."),
    ])
    .await;
    let seen = route(
        &server,
        vec![
            ("Assigned task: Investigator 1 of 2", vec![text("FOR: ADVOCATE-CASE-ONE\nVERDICT: supported\nPREDICTION: the cache file is empty | CHECK: `test ! -s cache.txt` | EXPECT: exit 0")]),
            ("Assigned task: Investigator 2 of 2", vec![text("FOR: ADVOCATE-CASE-TWO\nVERDICT: supported\nPREDICTION: the lexer has a slow loop | AT: lexer.rs:1 | QUOTE: \"slow_loop\"")]),
            ("Assigned task: Falsifier 1 of 2", vec![text("NONE")]),
            ("Assigned task: Falsifier 2 of 2", vec![text("REFUTE: P1 | CHECK: `grep -q fast_loop lexer.rs` | EXPECT: exit 0")]),
        ],
    );
    let mut agent = steward(root, &server.url, crate::org::OrgSettings { maintenance: Some(false), contract: Some(false), ..Default::default() });
    super::org_tests::started_by_the_person(&agent, "Find why parsing is slow", "organized");
    agent.max_turns = 4;
    let _ = agent.run_turn("Find why parsing is slow", &None).await;
    let r = results(&agent);
    let out = r.iter().find(|(t, _)| t.contains("Competing hypotheses")).map(|(t, _)| t.clone()).expect("an investigation");
    let alpha = out.find("1. H-ALPHA").expect("H-ALPHA ranks first");
    let beta = out.find("2. H-BETA").expect("H-BETA second");
    assert!(alpha < beta);
    assert!(out.contains("1 of 1 predictions held, 0 refuted") && out.contains("0 of 1 predictions held, 1 refuted · dead end"), "{out}");
    // The falsifier saw the hypothesis and its predictions, not the case.
    let falsifier = bodies_for(&seen, "Assigned task: Falsifier 2 of 2");
    assert!(falsifier.iter().any(|b| b.contains("P1: the lexer has a slow loop")));
    assert!(!falsifier.iter().any(|b| b.contains("ADVOCATE-CASE-TWO") || b.contains("ADVOCATE-CASE-ONE")));
    // The refuted hypothesis is kept for later, in the brain of the mission.
    let brain = agent.state.brain.brain().expect("a mission has a brain");
    assert!(brain.entries.iter().any(|e| e.state == "refuted" && e.text.contains("H-BETA")), "{:?}", brain.entries);
    let org = org_of(&agent);
    assert!(std::fs::read_to_string(org.path().join("refuted.jsonl")).unwrap().contains("H-BETA"));
    let track = crate::org::track::load(root);
    assert_eq!(crate::org::track::counts(&track, "test", crate::org::track::role::ADVOCATE), (1, 1));
    assert_eq!(crate::org::track::counts(&track, "test", crate::org::track::role::FALSIFIER), (1, 0));
}

#[tokio::test]
async fn a_question_nothing_can_run_brings_every_draft_and_what_they_differ_in_and_no_winner() {
    let dir = repo(&[("README.md", "# project\n")]);
    let server = MockServer::start(vec![
        tool("GoalUpdate", json!({"goal": "Speed up the build", "charter": {"mode": "organized"}})),
        tool("Board", json!({"action": "aggregate", "question": "Why is the build slow?"})),
        text("Noted."),
    ])
    .await;
    let seen = route(
        &server,
        vec![
            ("draft 1 of 3", vec![text("DRAFT-ONE the linker")]),
            ("draft 2 of 3", vec![text("DRAFT-TWO debug info")]),
            ("draft 3 of 3", vec![text("DRAFT-THREE the linker")]),
            ("without sight of each other", vec![text("DIFFERENCE: linker or debug info; time the link step")]),
        ],
    );
    let mut agent = steward(dir.path(), &server.url, crate::org::OrgSettings { maintenance: Some(false), contract: Some(false), ..Default::default() });
    super::org_tests::started_by_the_person(&agent, "Speed up the build", "organized");
    agent.max_turns = 4;
    let _ = agent.run_turn("Speed up the build", &None).await;
    let out = results(&agent).into_iter().find(|(t, _)| t.contains("What they differ in")).map(|(t, _)| t).expect("an answer");
    // The one that stands alone reaches the caller like the two that agree.
    for part in ["DRAFT-ONE", "DRAFT-TWO", "DRAFT-THREE", "DIFFERENCE: linker or debug info"] {
        assert!(out.contains(part), "{part}: {out}");
    }
    // Drafts never saw each other, and nobody was asked to pick one.
    for (i, key) in ["draft 1 of 3", "draft 2 of 3", "draft 3 of 3"].iter().enumerate() {
        for b in bodies_for(&seen, key) {
            for (j, marker) in ["DRAFT-ONE", "DRAFT-TWO", "DRAFT-THREE"].iter().enumerate() {
                assert!(i == j || !b.contains(marker), "{key} saw {marker}");
            }
        }
    }
    assert_eq!(bodies_for(&seen, "without sight of each other").len(), 1);
    assert!(!server.bodies.lock().unwrap().iter().any(|b| b.to_string().contains("most consistent with the others")));
}

fn consult_agent(dir: &Path, url: &str, consult: Option<&str>) -> Agent {
    crate::daemon::notify::silence_for_tests();
    let mut runtime = crate::tools::tests::test_runtime(dir, url, 200_000, usize::MAX);
    Arc::get_mut(&mut runtime).unwrap().loaded.settings.models.consult = consult.map(str::to_string);
    let mut agent = Agent::build(
        runtime.clone(),
        runtime.permissions.clone(),
        Arc::new(AppState::default()),
        None,
        format!("consult-test-{}", uuid::Uuid::new_v4().simple()),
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
    );
    agent.max_turns = 4;
    agent
}

#[tokio::test]
async fn consult_exists_only_with_a_different_model_and_sends_the_conversation_as_its_context() {
    let dir = tempfile::tempdir().unwrap();
    let server = MockServer::start(vec![tool("Consult", json!({"question": "Is the lexer or the parser wrong?"})), text("Following the advice.")]).await;
    let seen = route(&server, vec![("big-model", vec![text("CONSULT-ANSWER: the lexer")])]);
    let mut agent = consult_agent(dir.path(), &server.url, Some("big-model"));
    let _ = agent.run_turn("PARSER-BUG-MARKER fix the parser", &None).await;
    let bodies = server.bodies.lock().unwrap().clone();
    let main_tools: Vec<String> = bodies[0]["tools"].as_array().unwrap().iter().filter_map(|t| t["name"].as_str().map(str::to_string)).collect();
    assert!(main_tools.iter().any(|t| t == "Consult"));
    let consulted = bodies_for(&seen, "big-model");
    assert_eq!(consulted.len(), 1);
    let c: Value = serde_json::from_str(&consulted[0]).unwrap();
    assert!(c.get("tools").is_none() || c["tools"].as_array().is_some_and(|a| a.is_empty()), "the consult has no tools");
    assert!(consulted[0].contains("PARSER-BUG-MARKER") && consulted[0].contains("Is the lexer or the parser wrong?"), "it sees the caller's conversation");
    assert!(results(&agent).iter().any(|(t, e)| !e && t.contains("CONSULT-ANSWER: the lexer")));
    // Without a consult model, or with the session's own, there is no tool.
    for consult in [None, Some("test")] {
        let server = MockServer::start(vec![text("ok")]).await;
        let mut agent = consult_agent(dir.path(), &server.url, consult);
        let _ = agent.run_turn("hello", &None).await;
        let body = server.bodies.lock().unwrap()[0].clone();
        assert!(!body["tools"].as_array().unwrap().iter().any(|t| t["name"] == "Consult"), "{consult:?}");
    }
}

#[tokio::test]
async fn measured_results_of_lines_become_rating_games_that_outweigh_the_judges() {
    let dir = repo(&[("README.md", "# project\n"), ("score.txt", "score 5\n")]);
    let root = dir.path();
    let line = |name: &str, idea: &str, parent: &str| {
        json!({"action": "open_line", "name": name, "prediction": format!("{name} raises the score"), "budget": "1h", "kill": "no gain", "experiment": "run the bench", "prior": 0.5, "idea": idea, "parent": parent})
    };
    let server = MockServer::start(vec![
        tool("GoalUpdate", json!({"goal": "Raise the score", "charter": {"mode": "discovery", "metric": "cat score.txt"}})),
        tool("Board", line("line-a", "IA", "")),
        tool("Board", json!({"action": "record", "name": "line-a", "result": "score 5", "posterior": 0.4, "proof": [{"file": "README.md"}]})),
        tool("Bash", json!({"command": "echo 'score 9' > score.txt"})),
        tool("Board", line("line-b", "IB", "no-such-line")),
        tool("Board", line("line-b", "IB", "line-a")),
        tool("Board", json!({"action": "record", "name": "line-b", "result": "score 9", "posterior": 0.8, "proof": [{"file": "README.md"}]})),
        text("Two lines measured."),
    ])
    .await;
    let mut agent = steward(root, &server.url, crate::org::OrgSettings { maintenance: Some(false), ..Default::default() });
    super::org_tests::started_by_the_person(&agent, "Raise the score", "discovery");
    agent.max_turns = 9;
    let _ = agent.run_turn("Raise the score", &None).await;
    let r = results(&agent);
    assert!(r.iter().any(|(t, e)| *e && t.contains("'parent' names no line")), "{r:?}");
    let recorded = r.iter().filter(|(t, _)| t.starts_with("Recorded for \"line-b\"")).map(|(t, _)| t.clone()).next().expect("line-b recorded");
    assert!(recorded.contains("measured the metric: 9") && recorded.contains("1 measured comparison"), "{recorded}");
    let mission = agent.state.mission.lock().unwrap().clone().unwrap();
    let b = mission.ext.lines.iter().find(|l| l.name == "line-b").unwrap();
    assert_eq!((b.parent.as_str(), b.idea.as_str()), ("line-a", "IB"));
    let org = mission.ext.org.clone().unwrap();
    let records = crate::org::ratings::load(&org.path());
    assert!(
        records.iter().any(|r| matches!(r, crate::org::ratings::Record::Game { a, b, score, weight, source, .. } if a == "IB" && b == "IA" && *score == 1.0 && *weight == 5.0 && source == "experiment")),
        "{records:?}"
    );
    // The steward's context suggests which line to extend next.
    let context = agent.turn_context();
    assert!(context.contains("Line to extend next"), "{context}");
}

/// The automatic review judges a change by what it was for, so it is told:
/// the request reaches the reviewer verbatim, line breaks and all.
#[tokio::test]
async fn the_automatic_review_is_given_the_users_request() {
    let dir = repo(&[("a.txt", "one\n"), ("b.txt", "one\n")]);
    let server = MockServer::start(vec![]).await;
    let seen = route(&server, vec![
        ("You check changes before they reach", vec![text("No blocking issues found")]),
        ("You are the steward under test.", vec![
            tool("Write", json!({"file_path": dir.path().join("c.txt"), "content": "two\n"})),
            tool("Write", json!({"file_path": dir.path().join("d.txt"), "content": "two\n"})),
            text("Both files say two."),
        ]),
    ]);
    let mut agent = steward_with(dir.path(), &server.url, |rt| rt.auto_verify = true);
    let turn = agent.run_turn("add two files:\n  c.txt\n  d.txt", &None).await;
    assert_eq!(turn.result, "Both files say two.");
    let reviews = bodies_for(&seen, "You check changes before they reach");
    assert_eq!(reviews.len(), 1, "one review of the turn");
    assert!(reviews[0].contains("<request>\\nadd two files:\\n  c.txt\\n  d.txt\\n</request>"), "{}", reviews[0]);
}

/// A result a person looks at is checked by a fresh critic before it reaches
/// them; the findings go back to the maker, and the fixed result is checked
/// once more before the turn ends.
#[tokio::test]
async fn a_visual_result_is_checked_by_a_critic_before_the_person_sees_it() {
    let dir = repo(&[("a.txt", "one\n")]);
    let server = MockServer::start(vec![]).await;
    let seen = route(&server, vec![
        ("You judge a result somebody else made", vec![
            text("The hero section overlaps the menu on a small screen; a real page keeps them apart."),
            text("No difference that matters"),
        ]),
        (STEWARD, vec![
            tool("Write", json!({"file_path": dir.path().join("index.html"), "content": "<!doctype html><title>shop</title>"})),
            text("Here is your page."),
            text("Fixed the small-screen overlap and checked it."),
        ]),
    ]);
    let mut agent = steward_with(dir.path(), &server.url, |rt| rt.auto_verify = true);
    let turn = agent.run_turn("make a landing page for the shop", &None).await;
    let critics = bodies_for(&seen, "You judge a result somebody else made");
    assert_eq!(critics.len(), 2, "one check before the fix and one after");
    assert!(critics[0].contains("index.html") && critics[0].contains("make a landing page for the shop"), "{}", critics[0]);
    let last = bodies_for(&seen, STEWARD).pop().unwrap();
    assert!(last.contains("overlaps the menu"), "{last}");
    // It is a claim until the maker has seen it, and no note before that.
    assert!(last.contains("A finding is real once you see it yourself") && last.contains("Only what you confirmed goes into a lasting note"), "{last}");
    assert!(turn.result.ends_with("Fixed the small-screen overlap and checked it."), "{}", turn.result);
}

/// A check has its time. When that is over it is asked for what it has seen
/// so far, and that counts; one that does not come to an end even then is not
/// waited for.
#[tokio::test]
async fn a_check_whose_time_is_over_says_what_it_has_seen() {
    let dir = repo(&[("index.html", "<!doctype html><title>shop</title>")]);
    let server = MockServer::start(vec![]).await;
    let page = dir.path().join("index.html");
    let seen = route(&server, vec![
        ("You judge a result somebody else made", vec![
            tool("Read", json!({"file_path": page})),
            text("The price is missing; a real shop shows it."),
            text("Never asked for."),
        ]),
    ]);
    let agent = steward_with(dir.path(), &server.url, |_| {});
    let job = visual_check::VisualJob::new("make a shop", vec![page], vec![], std::time::Duration::ZERO);
    let found = agent.run_visual_check(&None, &job).await;
    assert_eq!(found.as_deref(), Some("The price is missing; a real shop shows it."));
    let asked = bodies_for(&seen, "You judge a result somebody else made");
    assert!(asked[0].contains("The person waits for this: you have about "), "{}", asked[0]);
    assert!(asked[1].contains("<time_to_report>") && asked[1].contains("what you have seen so far"), "{}", asked[1]);
    let late = agent.checked_in(std::time::Duration::ZERO, std::time::Duration::ZERO, &job.call(dir.path())).await;
    assert!(late.unwrap_err().to_string().contains("not done after"));
}

/// Asked for approval, it fails the test: nobody is at this dialog.
struct NoDialogs;

impl crate::ui::Prompter for NoDialogs {
    fn ask_permission(&self, tool: &str, input: &Value, _reason: &str) -> crate::ui::PermissionChoice {
        panic!("a dialog opened for {tool} {input}");
    }
    fn ask_question(&self, _questions: &Value) -> std::result::Result<String, String> {
        panic!("a question opened");
    }
}

/// A steward with a person at the prompt.
fn attended(dir: &Path, url: &str) -> Agent {
    attended_with(dir, url, |_| {})
}

fn attended_with(dir: &Path, url: &str, set: impl FnOnce(&mut Runtime)) -> Agent {
    let mut agent = steward_with(dir, url, |rt| {
        set(rt);
        rt.auto_verify = true;
        rt.interactive = true;
        rt.unattended = false;
    });
    agent.interactive = true;
    agent.prompter = Arc::new(NoDialogs);
    agent
}

async fn until(what: &str, done: impl Fn() -> bool) {
    for _ in 0..400 {
        if done() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    panic!("never: {what}");
}

const REVIEWER: &str = "You check changes before they reach";
const STEWARD: &str = "You are the steward under test.";

#[tokio::test]
async fn with_a_person_the_review_runs_beside_the_prompt_and_gives_way_to_it() {
    let dir = repo(&[("a.txt", "one\n")]);
    let server = MockServer::start(vec![]).await;
    let endless = Reply::Trickle { content_type: "text/event-stream".into(), head: Vec::new(), piece: b": ping\n\n".to_vec(), every: std::time::Duration::from_millis(50) };
    let seen = route(&server, vec![
        (REVIEWER, vec![endless, text("c.txt:1 says two where three was asked")]),
        (STEWARD, vec![
            tool("Write", json!({"file_path": dir.path().join("c.txt"), "content": "two\n"})),
            tool("Write", json!({"file_path": dir.path().join("d.txt"), "content": "two\n"})),
            text("Both files are written."),
            text("It says two."),
            text("Fixed."),
        ]),
    ]);
    let mut agent = attended(dir.path(), &server.url);
    // The reviewer never answers, and the turn is over all the same.
    let turn = agent.run_turn("write c and d", &None).await;
    assert_eq!(turn.result, "Both files are written.");
    until("the review starts", || bodies_for(&seen, REVIEWER).len() == 1).await;
    assert!(agent.state.review.is_running());
    // The next message stops it, and its files join the review after that.
    let turn = agent.run_turn("what does d say?", &None).await;
    assert_eq!(turn.result, "It says two.");
    until("the second review ends", || agent.state.review.note().is_some()).await;
    let reviews = bodies_for(&seen, REVIEWER);
    assert_eq!(reviews.len(), 2);
    assert!(reviews[1].contains("write c and d") && reviews[1].contains("what does d say?") && reviews[1].contains("- c.txt\\n- d.txt"), "{}", reviews[1]);
    assert_eq!(agent.state.review.take_note(), Some(crate::agent::side_review::ReviewNote::Findings { files: 2 }));
    // It started nothing by itself: the findings come with the next message.
    assert_eq!(bodies_for(&seen, STEWARD).len(), 4);
    agent.run_turn("carry on", &None).await;
    let last = bodies_for(&seen, STEWARD).pop().unwrap();
    let (asked, found) = (last.find("carry on").unwrap(), last.find("says two where three was asked").unwrap());
    assert!(asked < found, "{last}");
}

#[tokio::test]
async fn a_review_beside_the_prompt_never_opens_a_dialog() {
    let dir = repo(&[("a.txt", "one\n")]);
    let server = MockServer::start(vec![]).await;
    let seen = route(&server, vec![
        (REVIEWER, vec![tool("Bash", json!({"command": "touch made-by-review"})), text("No blocking issues found")]),
        (STEWARD, vec![
            tool("Write", json!({"file_path": dir.path().join("c.txt"), "content": "two\n"})),
            tool("Write", json!({"file_path": dir.path().join("d.txt"), "content": "two\n"})),
            text("Done."),
        ]),
    ]);
    let mut agent = attended(dir.path(), &server.url);
    agent.permissions.set_mode(PermissionMode::AcceptEdits);
    agent.run_turn("write c and d", &None).await;
    until("the review ends", || agent.state.review.note().is_some()).await;
    assert_eq!(agent.state.review.take_note(), Some(crate::agent::side_review::ReviewNote::Clean { files: 2 }));
    assert!(bodies_for(&seen, REVIEWER)[1].contains("cannot ask the user for approval"));
    assert!(!dir.path().join("made-by-review").exists());
    assert!(!crate::tools::registry::has_notices(&agent.session_id));
}

/// The person's own hook sends word back about an answer: the answer stays,
/// and what is said for the hook comes behind it.
#[tokio::test]
async fn a_hook_never_takes_the_place_of_the_answer() {
    const REPORT: &str = "Six findings about the shop.\n\n1. Any order can be read by its number.\n2. The template runs what is typed into it.\n3. The price of an order is taken from the browser.";
    let again = REPORT.replace("Six", "Five");
    for (reply, want) in [("The tests pass.", format!("{REPORT}\n\nThe tests pass.")), ("OK", REPORT.to_string()), (again.as_str(), again.clone())] {
        let dir = repo(&[]);
        let server = MockServer::start(vec![]).await;
        let seen = route(&server, vec![(STEWARD, vec![text(REPORT), text(reply)])]);
        let mut agent = steward_with(dir.path(), &server.url, |rt| {
            let script = dir.path().join("stop.sh");
            std::fs::write(&script, "test -e said && exit 0; touch said; echo look again >&2; exit 2").unwrap();
            let hooks = serde_json::from_value(json!({"Stop": [{"hooks": [{"type": "command", "command": format!("sh {}", meccha_sys::path::shown(&script))}]}]})).unwrap();
            rt.hooks = Arc::new(crate::hooks::HookEngine::new(hooks, dir.path().to_path_buf(), false));
        });
        let turn = agent.run_turn("What is wrong with the shop?", &None).await;
        assert_eq!((turn.result.as_str(), turn.subtype.as_str()), (want.as_str(), "success"));
        assert_eq!(agent.last_word, Some((agent.messages.len(), want)));
        assert!(bodies_for(&seen, STEWARD).last().unwrap().contains("<stop_hook_feedback>"));
        // Nobody is asked which of the two it is.
        assert_eq!(server.hits.load(std::sync::atomic::Ordering::SeqCst), 2);
    }
}

fn stop_hook(rt: &mut Runtime, dir: &std::path::Path, script: &str) {
    let file = dir.join("stop.sh");
    std::fs::write(&file, script).unwrap();
    let hooks = serde_json::from_value(json!({"Stop": [{"hooks": [{"type": "command", "command": format!("sh {}", meccha_sys::path::shown(&file))}]}]})).unwrap();
    rt.hooks = Arc::new(crate::hooks::HookEngine::new(hooks, dir.to_path_buf(), false));
}

/// A hook may object as often as it has something new to say. The same again,
/// with nothing done in between, is the agent's to decide, and the person
/// reads that it finished over it.
#[tokio::test]
async fn an_objection_is_heard_while_it_is_new_and_never_passed_over_in_silence() {
    let dir = repo(&[]);
    let server = MockServer::start(vec![]).await;
    let seen = route(&server, vec![(STEWARD, (1..=5).map(|n| text(&format!("Done, try {n}."))).collect())]);
    let mut agent = steward_with(dir.path(), &server.url, |rt| {
        stop_hook(rt, dir.path(), "n=$(cat n 2>/dev/null || echo 0); n=$((n+1)); echo $n > n; test $n -gt 4 && exit 0; echo $((5-n)) checks are red >&2; exit 2");
    });
    let turn = agent.run_turn("Make the checks green.", &None).await;
    assert_eq!((turn.subtype.as_str(), bodies_for(&seen, STEWARD).len()), ("success", 5));
    assert!(turn.result.contains("Done, try 5.") && !turn.result.contains("objection"), "{}", turn.result);

    let dir = repo(&[]);
    let server = MockServer::start(vec![]).await;
    let seen = route(&server, vec![(STEWARD, vec![text("Done."), text("Really done."), text("They need a card this machine does not have.")])]);
    let mut agent = steward_with(dir.path(), &server.url, |rt| stop_hook(rt, dir.path(), "echo checks are red >&2; exit 2"));
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let turn = agent.run_turn("Make the checks green.", &Some(tx)).await;
    let asked = bodies_for(&seen, STEWARD);
    assert_eq!((turn.subtype.as_str(), asked.len()), ("success", 3));
    assert!(!asked[1].contains("It said the same before") && asked[2].contains("It said the same before, and nothing was changed since. Decide"));
    let note = "Finished over an objection of a Stop hook: checks are red";
    assert!(turn.result.contains("They need a card") && turn.result.ends_with(note), "{}", turn.result);
    let mut told = 0;
    while let Ok(event) = rx.try_recv() {
        told += usize::from(matches!(&event, AgentEvent::Notice(text) if text == note));
    }
    assert_eq!(told, 1, "the person sees it once");
}

/// The form of an answer is asked for while each try is wrong in another way
/// than the ones before; an answer that never gets there is still handed out.
#[tokio::test]
async fn an_answer_in_the_wrong_form_is_mended_or_handed_out_as_it_is() {
    let schema = json!({"type": "object", "properties": {"a": {"type": "integer"}, "b": {"type": "integer"}, "c": {"type": "integer"}, "d": {"type": "integer"}}, "required": ["a", "b", "c", "d"]});
    for (replies, subtype) in [
        (vec!["{}", r#"{"a":1}"#, r#"{"a":1,"b":2}"#, r#"{"a":1,"b":2,"c":3}"#, r#"{"a":1,"b":2,"c":3,"d":4}"#], "success"),
        (vec!["It is 42, by the second table.", "It is 42, by the second table.", "It is 42, by the second table."], "error_invalid_output"),
    ] {
        let dir = repo(&[]);
        let server = MockServer::start(vec![]).await;
        let seen = route(&server, vec![(STEWARD, replies.iter().map(|r| text(r)).collect())]);
        let mut agent = steward_with(dir.path(), &server.url, |_| {});
        agent.output_schema = Some(schema.clone());
        let turn = agent.run_turn("Count them.", &None).await;
        assert_eq!((turn.subtype.as_str(), bodies_for(&seen, STEWARD).len()), (subtype, replies.len()), "{}", turn.result);
        assert!(turn.result.contains(replies[replies.len() - 1]), "{}", turn.result);
        assert_eq!(turn.structured_output.is_some(), subtype == "success");
    }
}

/// News from outside is no reply to a check: what comes after a watched
/// program's line, a finished command or a helper's report is the answer.
/// A report that was given stays, and a short aside comes after it.
#[tokio::test]
async fn what_comes_after_news_from_outside_is_the_answer() {
    const WAITS: &str = "I started it and wait until it is up; then I will tell you where to find it.";
    const REPORT: &str = "Six findings about the shop.\n\n1. Any order can be read by its number.\n2. The template runs what is typed into it.\n3. The price of an order is taken from the browser.";
    let again = REPORT.replace("Six", "Five");
    const EVENT: &str = "<monitor-event id=\"mon_1\">\nready on 3000\n</monitor-event>";
    const ENDED: &str = "<background-command id=\"bg_1\">\nexited 0\n</background-command>";
    let both = |then: &str| format!("{REPORT}\n\n{then}");
    // What is said and what comes in right after it; what they get.
    type Case<'a> = (&'a str, Vec<(&'a str, Option<&'a str>)>, String);
    let cases: Vec<Case> = vec![
        ("an event", vec![("waiting for the server", Some(EVENT)), ("the server is ready", None)], "the server is ready".into()),
        ("a second event", vec![("waiting for the server", Some(EVENT)), ("the first is up, one to go", Some(EVENT)), ("both servers are up", None)], "both servers are up".into()),
        ("a short answer after a long wait", vec![(WAITS, Some(EVENT)), ("Up: port 3000.", None)], "Up: port 3000.".into()),
        ("a finished command", vec![("The build still runs.", Some(ENDED)), ("The build is done.", None)], "The build is done.".into()),
        ("a report, then a short aside", vec![(REPORT, Some(ENDED)), ("The build ended too, that changes nothing above.", None)], both("The build ended too, that changes nothing above.")),
        ("a report given again", vec![(REPORT, Some(ENDED)), (again.as_str(), None)], again.clone()),
        ("only OK", vec![(REPORT, Some(ENDED)), ("OK", None)], REPORT.into()),
    ];
    for (name, said, want) in cases {
        let dir = repo(&[]);
        let server = MockServer::start(vec![]).await;
        let mut agent = steward_with(dir.path(), &server.url, |_| {});
        let session = agent.session_id.clone();
        let mut script: VecDeque<(String, Option<String>)> = said.iter().map(|(t, n)| (t.to_string(), n.map(str::to_string))).collect();
        let calls = script.len();
        *server.router.lock().unwrap() = Some(Box::new(move |_: &Value| {
            let (reply, news) = script.pop_front()?;
            if let Some(news) = news {
                crate::tools::registry::post_notice(&session, news);
            }
            Some(text(&reply))
        }));
        let turn = agent.run_turn("Start it and tell me when it is up", &None).await;
        assert_eq!(turn.result, want, "{name}");
        assert_eq!(server.hits.load(std::sync::atomic::Ordering::SeqCst), calls, "{name}: nobody is asked which text it is");
    }

    // A helper's report, both ways.
    for (first, then, want) in [
        ("A helper counts them; you will hear how many there are.", "There are 2 trips.", "There are 2 trips.".to_string()),
        (REPORT, "The helper agrees; all of it stays as I wrote.", both("The helper agrees; all of it stays as I wrote.")),
    ] {
        let dir = repo(&[]);
        let server = MockServer::start(vec![]).await;
        let seen = route(&server, vec![
            ("Count the trips in the file", vec![text("2 trips")]),
            ("You are the steward under test.", vec![
                tool("Agent", json!({"description": "count", "subagent_type": "general-purpose", "prompt": "Count the trips in the file", "run_in_background": true})),
                text(first),
                text(then),
            ]),
        ]);
        let mut agent = steward_with(dir.path(), &server.url, |_| {});
        let turn = agent.run_turn("How many are there?", &None).await;
        let bodies = bodies_for(&seen, "You are the steward under test.");
        // The report may be there before the first words are said.
        if bodies.len() == 3 {
            assert_eq!(turn.result, want);
        }
    }
}

/// A call written between sentences was meant to go on: the turn does not end
/// there. Neither does a turn that breaks off lose what was said before.
#[tokio::test]
async fn only_an_answer_ends_a_turn() {
    const REPORT: &str = "Six findings about the shop, each with its place in the source and what it costs.\n\n1. Any order can be read by its number.\n2. The template runs what is typed into it.\n3. The price of an order is taken from the browser.";
    let written = "I will look first.\n{\"name\": \"Bash\", \"arguments\": {\"command\": \"wc -l trips.csv\"}}\nThen I will tell you.";
    let dir = repo(&[("trips.csv", "a\nb\n")]);
    let server = MockServer::start(vec![]).await;
    let seen = route(&server, vec![(STEWARD, vec![text(written), tool("Bash", json!({"command": "wc -l trips.csv"})), text("There are 2 trips.")])]);
    let mut agent = steward_with(dir.path(), &server.url, |_| {});
    assert_eq!(agent.run_turn("How many trips?", &None).await.result, "There are 2 trips.");
    assert!(bodies_for(&seen, STEWARD)[1].contains("nothing was run"));

    // The calls run out after a report, with a file made since.
    let server = MockServer::start(vec![]).await;
    let mut agent = steward_with(dir.path(), &server.url, |_| {});
    agent.max_turns = 2;
    let session = agent.session_id.clone();
    let song = tool("Bash", json!({"command": "sleep 0.1; echo x > song.wav"}));
    let mut script: VecDeque<Reply> = vec![text(REPORT), song].into();
    *server.router.lock().unwrap() = Some(Box::new(move |_: &Value| {
        if script.len() == 2 {
            crate::tools::registry::post_notice(&session, "<background-command id=\"bg_1\">\nexited 0\n</background-command>".into());
        }
        script.pop_front()
    }));
    let turn = agent.run_turn("What is wrong with the shop?", &None).await;
    assert!(turn.is_error && turn.result.contains(REPORT) && turn.result.contains("song.wav") && turn.result.contains("--max-turns"), "{}", turn.result);
}

/// Without a person at the prompt the review comes after the answer too: what
/// was put right for it is said behind the answer, never in its place.
#[tokio::test]
async fn a_review_never_takes_the_place_of_the_answer() {
    for (then, want) in [("c.txt says three now.", "Both files say two.\n\nc.txt says three now."), ("OK", "Both files say two.")] {
        let dir = repo(&[("a.txt", "one\n")]);
        let write = |name: &str, what: &str| tool("Write", json!({"file_path": dir.path().join(name), "content": what}));
        let server = MockServer::start(vec![]).await;
        let mut maker = vec![write("c.txt", "two\n"), write("d.txt", "two\n"), text("Both files say two.")];
        if then != "OK" {
            maker.push(tool("Bash", json!({"command": "echo three > c.txt"})));
        }
        maker.push(text(then));
        route(&server, vec![(REVIEWER, vec![text("c.txt:1 says two where three was asked")]), (STEWARD, maker)]);
        let mut agent = steward_with(dir.path(), &server.url, |rt| rt.auto_verify = true);
        assert_eq!(agent.run_turn("write three into c and two into d", &None).await.result, want);
    }
}

/// Work that goes on after an answer may come to its end, however short the
/// work before it was, and what came of it stands behind the answer.
#[tokio::test]
async fn work_begun_after_an_answer_comes_to_its_end() {
    let dir = repo(&[("a.txt", "one\n")]);
    let write = |name: &str| tool("Write", json!({"file_path": dir.path().join(name), "content": "two\n"}));
    let server = MockServer::start(vec![]).await;
    let seen = route(&server, vec![
        (REVIEWER, vec![text("app.py:3 two servers at once can sell a seat twice")]),
        (STEWARD, vec![write("c.txt"), write("d.txt"), text("Fixed, and a test covers it."), tool("Bash", json!({"command": "sleep 18; echo sold once > proof.txt"})), text("Two servers no longer sell a seat twice: proof.txt.")]),
    ]);
    let mut agent = steward_with(dir.path(), &server.url, |rt| rt.auto_verify = true);
    let turn = agent.run_turn("The shop sells a seat twice. Fix it.", &None).await;
    assert_eq!(turn.result, "Fixed, and a test covers it.\n\nTwo servers no longer sell a seat twice: proof.txt.");
    assert_eq!(std::fs::read_to_string(dir.path().join("proof.txt")).unwrap(), "sold once\n");
    assert!(!bodies_for(&seen, STEWARD).last().unwrap().contains("Stopped: "));
}

/// A one-shot run does not end under a command the model put in the
/// background, without a word: it is told once, and may wait.
#[tokio::test]
async fn a_run_does_not_end_under_what_it_started_in_the_background() {
    let dir = repo(&[("a.txt", "one\n")]);
    let server = MockServer::start(vec![]).await;
    let seen = route(&server, vec![(STEWARD, vec![
        tool("Bash", json!({"command": "sleep 5; echo done > film.txt", "run_in_background": true})),
        text("It is rendering."),
        tool("BashOutput", json!({"task_id": "bg_1", "wait": 60})),
        text("The film is film.txt."),
    ])]);
    let mut agent = steward_with(dir.path(), &server.url, |_| {});
    assert_eq!(agent.run_turn("Make a film.", &None).await.result, "The film is film.txt.");
    assert_eq!(std::fs::read_to_string(dir.path().join("film.txt")).unwrap(), "done\n");
    assert_eq!(bodies_for(&seen, STEWARD).last().unwrap().matches("It ends with this run.").count(), 1);
}

/// The first complete answer is the last request of a run, whatever there
/// would be to say about it.
#[tokio::test]
async fn nothing_is_asked_after_the_answer() {
    const ANSWER: &str = "There are 7351 trips, says https://made.up.org/trips. missing.csv is not here.";
    let trips = "7,1\n".repeat(200);
    // A setting from before changes nothing.
    for wanted in [None, Some(json!(true))] {
        let dir = repo(&[("trips.csv", trips.as_str())]);
        let server = MockServer::start(vec![]).await;
        let count = |what: &str| tool("Write", json!({"file_path": dir.path().join("count.py"), "content": format!("{what}\n").repeat(200)}));
        // A command that failed, a file changed after it ran, a figure and
        // an address from nowhere.
        let mut script = vec![tool("Read", json!({"file_path": dir.path().join("trips.csv")})), count("a = 1"), tool("Bash", json!({"command": "test -e count.py && python3 count.py x && false"})), count("a = 2")];
        let steps = script.len();
        script.extend([text(ANSWER), text("not reached")]);
        route(&server, vec![(STEWARD, script)]);
        let mut agent = steward_with(dir.path(), &server.url, |rt| rt.app_config.finish_check = wanted);
        assert_eq!(agent.run_turn("How many trips are in trips.csv and missing.csv?", &None).await.result, ANSWER);
        assert_eq!(server.hits.load(std::sync::atomic::Ordering::SeqCst), steps + 1);
    }
}

/// The person's whole home is the working folder and other programs write
/// pages and pictures into it. A program is opened: one command, one answer,
/// and nothing goes on behind it.
#[tokio::test]
async fn opening_a_program_in_a_home_folder_ends_with_the_answer() {
    let dir = tempfile::tempdir().unwrap();
    crate::config::stands_for_home(dir.path());
    for n in 0..2_000 {
        let folder = dir.path().join(format!("Documents/d{}", n % 40));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join(format!("letter{n}.html")), "<p>private</p>").unwrap();
    }
    let answer = "Chrome is open.";
    let server = MockServer::start(vec![tool("Bash", json!({"command": "echo started; sh -c 'exit 0'"})), text(answer), text("There is more to do."), text("No difference that matters")]).await;
    let mut agent = steward_with(dir.path(), &server.url, |rt| rt.auto_verify = true);
    let (stop, folder) = (Arc::new(std::sync::atomic::AtomicBool::new(false)), dir.path().to_path_buf());
    let done = stop.clone();
    let others = std::thread::spawn(move || {
        let mut n = 0;
        while !done.load(std::sync::atomic::Ordering::SeqCst) {
            for place in ["report.html", "Documents/page.html", "Documents/d1/photo.png"] {
                let _ = std::fs::write(folder.join(place), format!("{n}"));
            }
            n += 1;
            std::thread::sleep(std::time::Duration::from_millis(3));
        }
    });
    let began = std::time::Instant::now();
    let result = agent.run_turn("can you open chrome?", &None).await;
    let took = began.elapsed();
    stop.store(true, std::sync::atomic::Ordering::SeqCst);
    others.join().unwrap();
    println!("opening a program in a home folder: the whole turn took {took:?}");
    assert_eq!(result.result, answer);
    assert_eq!(server.bodies.lock().unwrap().len(), 2, "nothing is asked after the answer");
    assert!(took < std::time::Duration::from_secs(5), "{took:?}");
    let changes: Vec<PathBuf> = agent.tool_context().state.checkpoints.lock().unwrap().iter().filter(|c| !c.aside).map(|c| c.path.clone()).collect();
    assert!(changes.is_empty(), "what other programs changed is not the command's: {changes:?}");
}
