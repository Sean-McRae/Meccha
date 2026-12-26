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
    // The clock of a test says nothing about the work.
    agent.work_took = Some(std::time::Duration::from_secs(3_600));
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
async fn prepared_options_are_decided_by_the_charters_checks_before_any_adviser_is_asked() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = (dir.path().join("opt-1"), dir.path().join("opt-2"));
    repo_at(&a, &[("ok.txt", "ready\n")]);
    repo_at(&b, &[("other.txt", "x\n")]);
    let server = MockServer::start(vec![text("CHOICE: SQLite\nWHY: never asked")]).await;
    let ctx = ctx_with_mission(dir.path(), &server.url, &["test -e ok.txt"]);
    let q = store_question(vec![("Postgres".into(), a.to_string_lossy().to_string()), ("SQLite".into(), b.to_string_lossy().to_string())]);
    let record = crate::mission::collective::decide(&ctx, &q, &crate::mission::collective::FreshAuditor).await;
    assert_eq!((record.method.as_str(), record.decision.as_str()), ("evidence", "Postgres"), "{}", record.judge);
    assert!(record.votes.is_empty(), "no adviser ran");
    assert_eq!(server.hits.load(std::sync::atomic::Ordering::SeqCst), 0, "no model call at all");
    assert_eq!(record.readout, vec!["oracle `test -e ok.txt`: Postgres pass · SQLite FAIL".to_string()]);
    assert!(record.judge.contains("Postgres beat SQLite"), "{}", record.judge);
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
    let record = crate::mission::collective::decide(&ctx, &q, &crate::mission::collective::FreshAuditor).await;
    assert_eq!((record.method.as_str(), record.decision.as_str()), ("evidence", "SQLite"), "{} {:?}", record.judge, record.readout);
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
    // The refuted hypothesis is a dead end, kept for later.
    let dead = crate::memory::registers::dead_ends(&crate::memory::project_root(root));
    assert!(dead.iter().any(|d| d.tried.contains("H-BETA")), "{dead:?}");
    let org = org_of(&agent);
    assert!(std::fs::read_to_string(org.path().join("refuted.jsonl")).unwrap().contains("H-BETA"));
    let track = crate::org::track::load(root);
    assert_eq!(crate::org::track::counts(&track, "test", crate::org::track::role::ADVOCATE), (1, 1));
    assert_eq!(crate::org::track::counts(&track, "test", crate::org::track::role::FALSIFIER), (1, 0));
}

#[tokio::test]
async fn a_question_nothing_can_run_is_answered_by_aggregating_independent_drafts() {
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
            ("draft 3 of 3", vec![text("DRAFT-THREE proc macros")]),
            ("aggregating independent drafts", vec![text("RECOMBINED the linker on debug info")]),
            ("most consistent with the others", vec![text("PICK: 1\nWHY: the others agree")]),
        ],
    );
    let mut agent = steward(dir.path(), &server.url, crate::org::OrgSettings { maintenance: Some(false), contract: Some(false), ..Default::default() });
    super::org_tests::started_by_the_person(&agent, "Speed up the build", "organized");
    agent.max_turns = 4;
    let _ = agent.run_turn("Speed up the build", &None).await;
    let out = results(&agent).into_iter().find(|(t, _)| t.contains("Aggregated from")).map(|(t, _)| t).expect("an answer");
    assert!(out.contains("RECOMBINED the linker on debug info"), "{out}");
    // Drafts never saw each other; each aggregator saw a subset of two.
    for (i, key) in ["draft 1 of 3", "draft 2 of 3", "draft 3 of 3"].iter().enumerate() {
        for b in bodies_for(&seen, key) {
            for (j, marker) in ["DRAFT-ONE", "DRAFT-TWO", "DRAFT-THREE"].iter().enumerate() {
                assert!(i == j || !b.contains(marker), "{key} saw {marker}");
            }
        }
    }
    let agg = bodies_for(&seen, "aggregating independent drafts");
    assert_eq!(agg.len(), 3);
    assert!(agg.iter().all(|b| ["DRAFT-ONE", "DRAFT-TWO", "DRAFT-THREE"].iter().filter(|m| b.contains(*m)).count() == 2));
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

/// Figures in an answer that nothing showed go back once, and the person is
/// told of those that stay.
#[tokio::test]
async fn figures_from_nowhere_are_asked_about_once_and_named_if_they_stay() {
    let dir = repo(&[("trips.csv", "a\nb\n")]);
    let play = |replies: Vec<Reply>| {
        let dir = dir.path().to_path_buf();
        async move {
            let server = MockServer::start(vec![]).await;
            let mut all = vec![tool("Read", json!({"file_path": dir.join("trips.csv")}))];
            all.extend(replies);
            let seen = route(&server, vec![("You are the steward under test.", all), ("a colleague had it checked", vec![text("{\"gets\": \"Y\"}")])]);
            let mut agent = steward_with(&dir, &server.url, |rt| rt.app_config.finish_check = Some(true));
            let turn = agent.run_turn("How many trips are there?", &None).await;
            (turn.result, bodies_for(&seen, "You are the steward under test."))
        }
    };
    let (result, bodies) = play(vec![text("There are 1000 trips."), text("There are 2.")]).await;
    assert_eq!(result, "There are 2.");
    assert_eq!(bodies.len(), 3);
    assert!(bodies[2].contains("never worked out at all: 1000."), "{}", bodies[2]);
    let (result, bodies) = play(vec![text("There are 1000 trips."), text("OK"), text("not reached")]).await;
    assert_eq!(result, "There are 1000 trips.\n\nNot found in anything that was read or run for this answer: 1000.");
    assert_eq!(bodies.len(), 3);
    let (result, bodies) = play(vec![text("There are 2 trips.")]).await;
    assert_eq!((result.as_str(), bodies.len()), ("There are 2 trips.", 2));
}

/// Whatever sends word back about an answer, the person gets the answer: the
/// one that was there, or the one put right, and never what the model said
/// to whoever checked.
#[tokio::test]
async fn a_reply_to_a_check_never_takes_the_place_of_the_answer() {
    const REPORT: &str = "Six findings about the 1000 trips.\n\n1. Any order can be read by its number.\n2. The template runs what is typed into it.\n3. The price of an order is taken from the browser.";
    const ASIDE: &str = "OK on the numbers: they agree with mine. The full answer above is unchanged.";
    let checks: &[(&str, &str)] = &[
        ("witness", "<what_happened>"),
        ("unseen", "never worked out at all: 1000."),
        ("apart", crate::apart::OPEN),
        ("judge", crate::judge::OPEN),
        ("hook", "<stop_hook_feedback>"),
    ];
    for (check, mark) in checks {
        // What the model says after the check, what somebody asked about it
        // says, and what the person gets.
        let right = REPORT.replace("Six", "Five");
        let fixed = "Fixed: the third now has a cure too.";
        let cases = [
            (ASIDE, "{\"gets\": \"X\"}", REPORT.to_string()),
            (ASIDE, "I cannot tell.", REPORT.to_string()),
            ("OK", "not asked", REPORT.to_string()),
            (right.as_str(), "not asked", right.clone()),
            (fixed, "{\"gets\": \"Y\"}", fixed.to_string()),
            // News that is no answer: the one text is asked for.
            (fixed, "{\"gets\": \"B\"}", format!("{REPORT} Its cure: look the price up.")),
        ];
        for (reply, said, want) in cases {
            let dir = repo(&[("trips.csv", "a\nb\n")]);
            let at = |n: &str| dir.path().join(n);
            let server = MockServer::start(vec![]).await;
            let read = |n: &str| tool("Read", json!({"file_path": at(n)}));
            let mut maker = match *check {
                "witness" => vec![tool("Bash", json!({"command": "echo 1000"}))],
                "unseen" => vec![read("trips.csv")],
                "judge" => vec![tool("Bash", json!({"command": "cp real1.png mine.png; echo 1000"})), tool("Bash", json!({"command": "cp real2.png mine.png"}))],
                _ => vec![tool("Bash", json!({"command": "echo 1000"}))],
            };
            maker.extend([text(REPORT), text(reply)]);
            if want.contains("Its cure") {
                maker.push(text(&want));
            }
            let seen = route(&server, vec![
                ("a colleague had it checked", vec![text(said)]),
                ("You did not make the work below", vec![text(r#"{"list": [{"n": 1, "line": ""}], "else": []}"#)]),
                ("You are the steward under test.", maker),
            ]);
            let mut agent = steward_with(dir.path(), &server.url, |rt| {
                rt.app_config.finish_check = Some(true);
                if *check == "hook" {
                    let script = at("stop.sh");
                    std::fs::write(&script, "test -e said && exit 0; touch said; echo look again >&2; exit 2").unwrap();
                    let hooks = serde_json::from_value(json!({"Stop": [{"hooks": [{"type": "command", "command": format!("sh {}", script.display())}]}]})).unwrap();
                    rt.hooks = Arc::new(crate::hooks::HookEngine::new(hooks, dir.path().to_path_buf(), false));
                }
            });
            if *check == "apart" {
                *agent.state.apart.lock().unwrap() = crate::apart::Apart::new(vec![crate::apart::Method { name: "threat model".into(), gives: String::new() }]);
            }
            if *check == "judge" {
                let real: Vec<_> = (0..3u8).map(|i| {
                    let p = at(&format!("real{i}.png"));
                    image::RgbImage::from_fn(200, 200, |x, y| image::Rgb([(x as u8) ^ (y as u8).wrapping_mul(i + 3), y as u8, 90 * i])).save(&p).unwrap();
                    p
                }).collect();
                let mut held = crate::judge::Held::new("rooms", real.clone(), true);
                image::RgbImage::new(200, 200).save(at("mine.png")).unwrap();
                held.note(&at("mine.png"));
                *agent.state.held.lock().unwrap() = Some(held);
            }
            let ask = match *check {
                "witness" => "What is wrong in missing.csv?",
                _ => "What is wrong with the shop?",
            };
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            let turn = agent.run_turn(ask, &Some(tx)).await;
            let what = format!("{check}: {reply}");
            let bodies = bodies_for(&seen, "You are the steward under test.");
            assert!(bodies.last().unwrap().contains(mark), "{what}: the check did not speak: {}", turn.result);
            assert_eq!((turn.result.split("\n\nNot found in").next().unwrap(), turn.subtype.as_str()), (want.as_str(), "success"), "{what}");
            assert_eq!(agent.last_word, Some((agent.messages.len(), turn.result.clone())), "{what}");
            // Neither is it shown on the way.
            let mut shown = String::new();
            while let Ok(event) = rx.try_recv() {
                match event {
                    AgentEvent::TextDelta(t) => shown.push_str(&t),
                    AgentEvent::AssistantMessage(m) => shown.push_str(&m.text()),
                    _ => {}
                }
            }
            assert!(shown.contains("Six findings"), "{what}");
            assert_eq!(shown.contains(reply), want == reply, "{what}: {shown}");
            assert_eq!(bodies.last().unwrap().contains("gets one text from you"), want.contains("Its cure"), "{what}");
        }
    }
}

/// An answer that was there is not lost when what came after it broke off,
/// and a helper's report is an answer like any other.
#[tokio::test]
async fn an_answer_survives_a_check_that_breaks_off_and_a_report_is_one_too() {
    let dir = repo(&[("trips.csv", "a\nb\n")]);
    let server = MockServer::start(vec![]).await;
    let run = tool("Bash", json!({"command": "echo 2"}));
    route(&server, vec![("You are the steward under test.", vec![run.clone(), text("There are 2 trips."), run.clone(), run.clone()])]);
    let mut agent = steward_with(dir.path(), &server.url, |rt| rt.app_config.finish_check = Some(true));
    agent.max_turns = 4;
    let turn = agent.run_turn("How many trips are in missing.csv?", &None).await;
    assert!(turn.result.starts_with("There are 2 trips.\n\n[") && turn.result.contains("--max-turns") && !turn.is_error, "{}", turn.result);

    let server = MockServer::start(vec![]).await;
    let seen = route(&server, vec![
        ("a colleague had it checked", vec![text("{\"gets\": \"X\"}")]),
        ("Count what missing.csv holds", vec![run, text("The file holds two trips, both in April."), text("OK, I have looked again and all is as I said.")]),
        ("You are the steward under test.", vec![tool("Agent", json!({"description": "count", "subagent_type": "general-purpose", "prompt": "Count what missing.csv holds"})), text("Two.")]),
    ]);
    let mut agent = steward_with(dir.path(), &server.url, |rt| rt.app_config.finish_check = Some(true));
    agent.run_turn("Count them", &None).await;
    let got = bodies_for(&seen, "You are the steward under test.").last().unwrap().clone();
    assert!(got.contains("both in April") && !got.contains("all is as I said"), "{got}");
}

#[tokio::test]
async fn a_version_that_was_tried_is_looked_at_while_the_work_goes_on() {
    let dir = tempfile::tempdir().unwrap();
    let server = MockServer::start(vec![text("(unrouted)")]).await;
    let found = r#"{"list": [{"n": 1, "line": ""}, {"n": 2, "line": ""}], "else": []}"#;
    let bash = |command: &str| Reply::Tool { name: "Bash".into(), input: json!({"command": command}) };
    let seen = route(&server, vec![
        ("You did not make the work below", vec![Reply::Text(found.into())]),
        ("steward under test", vec![
            Reply::Tool { name: "Write".into(), input: json!({"file_path": "sea.py", "content": "print('a blue sheet')"}) },
            bash("python3 sea.py || true"),
            bash("sleep 1; echo rendered"),
            bash("sleep 1; echo filmed"),
            Reply::Text("Here is your sea.".into()),
            Reply::Text("OK".into()),
        ]),
    ]);
    let mut agent = steward_with(dir.path(), &server.url, |rt| rt.app_config.finish_check = Some(true));
    let method = |name: &str| crate::apart::Method { name: name.into(), gives: String::new() };
    let list = crate::apart::Apart::new(vec![method("Gerstner waves"), method("foam")]).unwrap();
    *agent.state.apart.lock().unwrap() = Some(list.begun(std::time::Duration::from_secs(600)));
    let done = agent.run_turn("make me a sea, really good", &None).await;
    assert_eq!(done.result, "Here is your sea.");
    let seen = seen.lock().unwrap().clone();
    // Asked once: at the finish nothing had changed since.
    assert_eq!(seen.iter().filter(|(key, _)| key.starts_with("You did not make")).count(), 1);
    let held: Vec<String> = agent.messages.iter().map(|m| m.text()).filter(|t| t.starts_with(crate::apart::OPEN)).collect();
    assert_eq!(held.len(), 2, "{held:?}");
    assert!(held[0].contains("Gerstner waves") && !held[0].contains("foam"), "between two steps only the biggest: {}", held[0]);
    assert!(held[1].contains("foam") && !held[1].contains("Gerstner waves"), "the rest at the finish: {}", held[1]);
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

/// A job is done and somebody who looks it over always finds something. The
/// answer goes out all the same, soon, and says what is open.
#[tokio::test]
async fn a_finished_answer_does_not_wait_for_work_somebody_thought_of_afterwards() {
    use std::time::Duration;
    const DONE: &str = "Fixed: a seat that is sold is refused now, and a test covers it.";
    const SETTLED: &str = "Fixed: a seat that is sold is refused now, and a test covers it. Still open: two servers at once can sell a seat twice.";
    const LOOK: &str = "You did not make the work below";
    let found = r#"{"list": [], "else": [{"where": "app.py", "now": "Two servers at once can still sell a seat twice.", "method": "a database transaction", "search": ""}], "fails": [], "open": []}"#;
    let bash = |command: &str| tool("Bash", json!({"command": command}));
    for (took, after, want, looked, told) in [
        // Too short a job for a second pair of eyes.
        (1, vec![], DONE, 0, false),
        // A short one ends what it began once it hears that time is up.
        (2, vec![bash("sleep 60"), text(SETTLED)], SETTLED, 1, true),
        // Or never comes to an end.
        (2, vec![bash("sleep 60")], "Still open: ", 1, true),
        // A long one has the time to put it right.
        (3_600, vec![bash("sleep 3"), bash("true"), bash("true"), bash("true"), text(SETTLED)], SETTLED, 1, false),
    ] {
        let dir = repo(&[]);
        let server = MockServer::start(vec![]).await;
        let mut maker = vec![tool("Write", json!({"file_path": dir.path().join("app.py"), "content": "sold = set()\n".repeat(200)})), bash("python3 app.py || true"), text(DONE)];
        maker.extend(after);
        let seen = route(&server, vec![(LOOK, vec![text(found)]), (STEWARD, maker)]);
        let mut agent = steward_with(dir.path(), &server.url, |rt| rt.app_config.finish_check = Some(true));
        (agent.check_least, agent.work_took) = (Duration::from_secs(if took == 1 { 60 } else { 2 }), Some(Duration::from_secs(took)));
        let began = std::time::Instant::now();
        let turn = agent.run_turn("The shop sells a seat twice. Find out why and fix it.", &None).await;
        assert!(began.elapsed() < Duration::from_secs(30), "{:?}", began.elapsed());
        assert!(!turn.is_error && turn.result.starts_with("Fixed: a seat that is sold is refused now") && turn.result.contains(want), "{}", turn.result);
        assert_eq!(bodies_for(&seen, LOOK).len(), looked);
        assert_eq!(turn.result.contains("sell a seat twice"), looked == 1, "what is open is named: {}", turn.result);
        let last = bodies_for(&seen, STEWARD).last().unwrap().clone();
        assert_eq!(last.contains("The time for checking is over") && last.contains("longer than the finished answer may wait"), told, "{last}");
    }
}

/// With a person at the prompt nothing waits for the look: they have the
/// answer, and what was found comes with their next message.
#[tokio::test]
async fn with_a_person_the_look_runs_beside_the_prompt() {
    const LOOK: &str = "You did not make the work below";
    let dir = repo(&[]);
    let server = MockServer::start(vec![]).await;
    let endless = Reply::Trickle { content_type: "text/event-stream".into(), head: Vec::new(), piece: b": ping\n\n".to_vec(), every: std::time::Duration::from_millis(50) };
    let found = r#"{"list": [], "else": [{"where": "song.py", "now": "The violin is a plain tone.", "method": "recorded strings", "search": ""}], "fails": [], "open": [], "still": "It does not sound like a violin yet."}"#;
    let write = |name: &str| tool("Write", json!({"file_path": dir.path().join(name), "content": "tone\n".repeat(600)}));
    let seen = route(&server, vec![(LOOK, vec![endless, text(found)]), (STEWARD, vec![write("song.txt"), text("The song is written."), write("two.txt"), text("The second one too."), text("Now with strings.")])]);
    let mut agent = attended_with(dir.path(), &server.url, |rt| rt.app_config.finish_check = Some(true));
    let first = std::time::Instant::now();
    assert_eq!(agent.run_turn("write a song", &None).await.result, "The song is written.");
    let took = first.elapsed();
    until("the look starts", || bodies_for(&seen, LOOK).len() == 1).await;
    // They read it for longer than it took to make: that says nothing about
    // the time the next request may take.
    tokio::time::sleep(took * 3).await;
    // Their next message stops it at once.
    assert_eq!(agent.run_turn("one more", &None).await.result, "The second one too.");
    until("the second look starts", || bodies_for(&seen, LOOK).len() == 2).await;
    until("the second look ends", || agent.state.review.note().is_some()).await;
    assert_eq!(agent.state.review.take_note(), Some(crate::agent::side_review::ReviewNote::Noticed { what: "It does not sound like a violin yet.".into(), unsolved: true }));
    let line = |width| crate::interactive::complete::review_line(&crate::agent::side_review::ReviewNote::Noticed { what: "It does not sound like a violin yet.".into(), unsolved: true }, width, false);
    assert!(line(120).contains("Not solved yet: It does not sound like a violin yet. ") && line(120).contains("your next message"), "{}", line(120));
    assert!(line(60).trim_end().ends_with("Not solved yet: It does not sound like a violin yet."), "{}", line(60));
    assert_eq!(bodies_for(&seen, STEWARD).len(), 4, "it started nothing by itself");
    agent.run_turn("carry on", &None).await;
    let last = bodies_for(&seen, STEWARD).pop().unwrap();
    assert!(last.contains("The violin is a plain tone.") && last.contains("that message leads"), "{last}");
}

/// The first complete answer is the last request of a plain run, whatever a
/// check would have to say about it. Who switches the check on gets it.
#[tokio::test]
async fn a_plain_run_asks_nothing_after_the_answer() {
    const ANSWER: &str = "There are 7351 trips, says https://made.up.org/trips. missing.csv is not here.";
    let trips = "7,1\n".repeat(200);
    for wanted in [None, Some(true)] {
        let dir = repo(&[("trips.csv", trips.as_str())]);
        let server = MockServer::start(vec![]).await;
        let count = |what: &str| tool("Write", json!({"file_path": dir.path().join("count.py"), "content": format!("{what}\n").repeat(200)}));
        // A command that failed, a file changed after it ran, a figure and
        // an address from nowhere: all of it speaks when somebody listens.
        let work = vec![tool("Read", json!({"file_path": dir.path().join("trips.csv")})), count("a = 1"), tool("Bash", json!({"command": "test -e count.py && python3 count.py x && false"})), count("a = 2")];
        let steps = work.len();
        let mut script = work;
        script.extend([text(ANSWER), text("OK")]);
        let seen = route(&server, vec![("You did not make the work below", vec![text("nothing")]), (STEWARD, script)]);
        let mut agent = steward_with(dir.path(), &server.url, |rt| rt.app_config.finish_check = wanted);
        let turn = agent.run_turn("How many trips are in trips.csv and missing.csv?", &None).await;
        assert!(turn.result.starts_with(ANSWER), "{}", turn.result);
        let requests = server.hits.load(std::sync::atomic::Ordering::SeqCst);
        if wanted.is_none() {
            assert_eq!(turn.result, ANSWER);
            assert_eq!((requests, bodies_for(&seen, STEWARD).len()), (steps + 1, steps + 1));
        } else {
            assert!(requests > steps + 1 && bodies_for(&seen, STEWARD).last().unwrap().contains("<what_happened>"));
        }
    }
}
