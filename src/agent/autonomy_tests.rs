//! The autonomy layer end to end: a root agent on the mock model server in
//! a local git fixture repository.

use super::*;
use crate::mock_server::{MockServer, Reply};

fn tool(name: &str, input: Value) -> Reply {
    Reply::Tool { name: name.into(), input }
}

fn text(t: &str) -> Reply {
    Reply::Text(t.into())
}

/// A git repository with `files`, committed (the mission's base).
fn repo(dir: &Path, files: &[(&str, &str)]) {
    let git = |args: &[&str]| {
        let ok = std::process::Command::new("git").args(args).current_dir(dir).output().unwrap().status.success();
        assert!(ok, "git {args:?}");
    };
    git(&["init", "-q"]);
    git(&["config", "core.autocrlf", "false"]);
    for (path, content) in files {
        let p = dir.join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, content).unwrap();
    }
    git(&["add", "-A"]);
    git(&["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false", "commit", "-q", "-m", "base"]);
}

/// A root agent in `dir` with these settings changes.
fn agent_in(dir: &Path, url: &str, configure: impl FnOnce(&mut Runtime)) -> Agent {
    crate::daemon::notify::silence_for_tests();
    let mut runtime = crate::tools::tests::test_runtime(dir, url, 200_000, usize::MAX);
    {
        let rt = Arc::get_mut(&mut runtime).expect("fresh runtime");
        rt.unattended = true;
        configure(rt);
    }
    let mut agent = Agent::build(
        runtime.clone(),
        runtime.permissions.clone(),
        Arc::new(AppState::default()),
        None,
        format!("autonomy-test-{}", uuid::Uuid::new_v4().simple()),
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
    agent.max_turns = 60;
    agent
}

fn audit_body(server: &MockServer) -> String {
    server.bodies.lock().unwrap().iter().map(|b| b.to_string()).find(|b| b.contains("Executor's last message")).unwrap_or_default()
}

fn mission(agent: &Agent) -> harness::Mission {
    agent.state.mission.lock().unwrap().clone().unwrap()
}

#[tokio::test]
async fn what_the_person_writes_during_the_audit_comes_first_and_counts_in_the_next() {
    let dir = tempfile::tempdir().unwrap();
    repo(dir.path(), &[("greeting.txt", "hello\n")]);
    let server = MockServer::start(vec![]).await;
    let (audits, asked) = (Arc::new(std::sync::Mutex::new(Vec::<String>::new())), Arc::new(std::sync::atomic::AtomicUsize::new(0)));
    let (seen, steps) = (audits.clone(), asked.clone());
    *server.router.lock().unwrap() = Some(Box::new(move |body: &Value| {
        let whole = body.to_string();
        if body.get("tools").is_none() {
            return Some(text("{}"));
        }
        if whole.contains("Executor's last message") {
            let mut seen = seen.lock().unwrap();
            seen.push(whole);
            // The first never comes to an end by itself.
            return Some(if seen.len() == 1 { Reply::Paced { open: None, pieces: Vec::new() } } else { text("AUDIT: MET\nVerified: greeting") });
        }
        let done = json!({"criteria": [{"text": "greeting says hello", "status": "done", "proof": [{"command": "grep -q hello greeting.txt"}]}], "status": "done"});
        Some(match steps.fetch_add(1, std::sync::atomic::Ordering::SeqCst) {
            0 | 3 => tool("Bash", json!({"command": "grep -q hello greeting.txt"})),
            1 | 4 => tool("GoalUpdate", done),
            _ => text("Done."),
        })
    }));
    let mut agent = agent_in(dir.path(), &server.url, |_| {});
    agent.session_id = format!("audit-heard-{}", uuid::Uuid::new_v4().simple());
    agent.set_mission_goal("Write the greeting").unwrap();
    let id = agent.session_id.clone();
    let writes = async {
        while audits.lock().unwrap().is_empty() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        crate::agent_control::steer(&id, "and let it be polite");
    };
    tokio::time::timeout(std::time::Duration::from_secs(90), async { tokio::join!(agent.run_turn("Go.", &None), writes) }).await.expect("the audit gives way");
    let audits = audits.lock().unwrap();
    assert!(!audits[0].contains("let it be polite") && audits.last().unwrap().contains("let it be polite"), "{}", audits.len());
    let m = mission(&agent);
    assert_eq!((m.status.as_str(), m.autonomy.audits.len()), ("done", 1), "the one left does not count");
}

#[tokio::test]
async fn differential_proof_tells_the_auditor_which_checks_show_the_change() {
    let dir = tempfile::tempdir().unwrap();
    repo(dir.path(), &[("greeting.txt", "hello\n")]);
    let server = MockServer::start(vec![
        tool("GoalUpdate", json!({"criteria": [
            {"text": "greeting says hello", "check": "grep -q hello greeting.txt"},
            {"text": "farewell file says bye", "check": "bash tests/farewell_test.sh"}
        ]})),
        tool("Bash", json!({"command": "mkdir -p tests && echo 'grep -q bye farewell.txt' > tests/farewell_test.sh && echo bye > farewell.txt"})),
        tool("GoalUpdate", json!({"criteria": [
            {"text": "greeting says hello", "status": "done", "check": "grep -q hello greeting.txt", "proof": [{"command": "grep -q hello greeting.txt"}]},
            {"text": "farewell file says bye", "status": "done", "check": "bash tests/farewell_test.sh", "proof": [{"command": "bash tests/farewell_test.sh"}]}
        ], "status": "done"})),
        tool("Bash", json!({"command": "grep -q hello greeting.txt && bash tests/farewell_test.sh"})),
        text("Done."),
        text("AUDIT: MET\nVerified: both files"),
    ])
    .await;
    let mut agent = agent_in(dir.path(), &server.url, |_| {});
    agent.set_mission_goal("Write the greeting and farewell files").unwrap();
    agent.run_turn("Go.", &None).await;
    let m = mission(&agent);
    let strength = |label: &str| m.autonomy.proofs.iter().find(|p| p.label.starts_with(label)).map(|p| p.strength);
    assert_eq!(strength("C1"), Some(crate::autonomy::proof::Strength::PassToPass), "{:?}", m.autonomy.proofs);
    assert_eq!(strength("C2"), Some(crate::autonomy::proof::Strength::FailToPass), "{:?}", m.autonomy.proofs);
    let body = audit_body(&server);
    assert!(body.contains("Check strength") && body.contains("pass-to-pass") && body.contains("fail-to-pass"), "{body}");
    assert_eq!(m.status, "done");
    // The pre-mission baseline worktree is gone once the mission settled.
    assert!(!crate::autonomy::proof::baseline_dir(&agent.session_dir).exists());
    // One audit, recorded with its timing and verdict.
    assert_eq!(m.autonomy.audits.len(), 1);
    assert_eq!((m.autonomy.audits[0].verdict.as_str(), m.autonomy.audits[0].auditor_verdict.as_str()), ("met", "met"));
}

#[tokio::test]
async fn an_untested_pre_registered_expectation_overrides_the_auditors_met_and_the_audit_model_differs() {
    let dir = tempfile::tempdir().unwrap();
    repo(dir.path(), &[("a.txt", "a\n")]);
    let server = MockServer::start(vec![
        tool("GoalUpdate", json!({"criteria": [{"text": "b.txt exists", "check": "test -f b.txt"}]})),
        tool("Bash", json!({"command": "touch b.txt"})),
        tool("GoalUpdate", json!({"criteria": [{"text": "b.txt exists", "status": "done", "check": "test -f b.txt", "proof": [{"command": "test -f b.txt"}]}], "status": "done"})),
        text("Done."),
        text("AUDIT: MET\nVerified: b.txt\nASSERTIONS:\n- E1 | untested | did not look\nOmitted requirements: none"),
    ])
    .await;
    server.side.lock().unwrap().insert(0, ("pre-registered audit plan".into(), text("PLAN:\n- E1 | expect: b.txt is listed by `ls` | how: run ls")));
    let mut agent = agent_in(dir.path(), &server.url, |rt| {
        rt.loaded.settings.autonomy.audit_models = vec!["test".into(), "auditor-model".into()];
        rt.loaded.settings.autonomy.knobs.insert("auditRounds".into(), json!(1));
    });
    agent.set_mission_goal("Create b.txt").unwrap();
    agent.run_turn("Go.", &None).await;
    let m = mission(&agent);
    let a = &m.autonomy.audits[0];
    assert_eq!((a.auditor_verdict.as_str(), a.verdict.as_str()), ("met", "not_met"), "{a:?}");
    assert_eq!(a.model, "auditor-model", "a model other than the session's");
    assert!(a.assertions.iter().any(|x| x.id == "E1"));
    assert_ne!(m.status, "done");
    assert_eq!(m.autonomy.plan[0].id, "E1");
    let body = audit_body(&server);
    assert!(body.contains("Pre-registered expectations") && body.contains("b.txt is listed by `ls`"), "{body}");
    assert!(body.contains("\"model\":\"auditor-model\""), "{body}");
    // The planner saw no workspace and no account of the work.
    let plan_body = server.side_bodies.lock().unwrap().iter().map(|b| b.to_string()).find(|b| b.contains("pre-registered audit plan")).unwrap();
    assert!(!plan_body.contains("Done.") && plan_body.contains("\"tools\":[]") || !plan_body.contains("\"tools\""), "{plan_body}");
}

#[tokio::test]
async fn a_hidden_rubric_is_sealed_from_the_worker_and_given_to_the_auditor() {
    let dir = tempfile::tempdir().unwrap();
    repo(dir.path(), &[("README.md", "# tool\n")]);
    let server = MockServer::start(vec![
        tool("GoalUpdate", json!({"criteria": [{"text": "the README explains the --fast flag"}]})),
        tool("Bash", json!({"command": "echo 'Use --fast to skip checks.' >> README.md"})),
        tool("GoalUpdate", json!({"criteria": [{"text": "the README explains the --fast flag", "status": "done", "proof": [{"file": "README.md", "quote": "Use --fast to skip checks."}]}], "status": "done"})),
        text("Done."),
        // "none" is the report's last line: the resume trailer Meccha adds to a
        // subagent's result is not an omitted requirement.
        text("AUDIT: MET\nVerified: README\nASSERTIONS:\n- R1 | passed | README.md line 2\nOmitted requirements: none"),
    ])
    .await;
    server.side.lock().unwrap().insert(0, (crate::autonomy::rubric::MARKER.into(), text("Looked at README.md.\nRUBRIC:\n- C1 | README.md mentions that --fast skips checks | README.md")));
    let mut agent = agent_in(dir.path(), &server.url, |_| {});
    agent.set_mission_goal("Document the --fast flag").unwrap();
    agent.run_turn("Go.", &None).await;
    let rubric = crate::autonomy::rubric::load(&agent.session_dir);
    assert_eq!(rubric.len(), 1);
    // Never in a worker request; in the audit prompt.
    let bodies = server.bodies.lock().unwrap().clone();
    let leaked = bodies.iter().map(|b| b.to_string()).filter(|b| !b.contains("Executor's last message")).any(|b| b.contains("mentions that --fast skips checks"));
    assert!(!leaked, "the rubric reached the worker");
    assert!(audit_body(&server).contains("mentions that --fast skips checks"));
    let m = mission(&agent);
    assert_eq!(m.status, "done");
    assert_eq!(m.autonomy.rubric.as_ref().map(|r| r.count), Some(1));
}

#[tokio::test]
async fn a_met_milestone_whose_check_fails_later_is_reopened_and_its_dependents_wait() {
    let dir = tempfile::tempdir().unwrap();
    repo(dir.path(), &[("x.txt", "x\n")]);
    let server = MockServer::start(vec![
        tool("GoalUpdate", json!({"criteria": [
            {"text": "a.txt exists", "check": "test -f a.txt", "milestone": "M1"},
            {"text": "b.txt exists", "check": "test -f b.txt", "dependsOn": ["C1"], "milestone": "M2"}
        ]})),
        tool("Bash", json!({"command": "touch a.txt"})),
        tool("GoalUpdate", json!({"criteria": [
            {"text": "a.txt exists", "status": "done", "check": "test -f a.txt", "milestone": "M1", "proof": [{"command": "test -f a.txt"}]},
            {"text": "b.txt exists", "check": "test -f b.txt", "dependsOn": ["C1"], "milestone": "M2"}
        ]})),
        // Breaks milestone 1 while doing milestone 2.
        tool("Bash", json!({"command": "rm a.txt && touch b.txt"})),
        tool("GoalUpdate", json!({"criteria": [
            {"text": "a.txt exists", "status": "done", "check": "test -f a.txt", "milestone": "M1", "proof": [{"command": "test -f a.txt"}]},
            {"text": "b.txt exists", "status": "done", "check": "test -f b.txt", "dependsOn": ["C1"], "milestone": "M2", "proof": [{"command": "test -f b.txt"}]}
        ]})),
        text("Stopping here."),
    ])
    .await;
    let mut agent = agent_in(dir.path(), &server.url, |rt| {
        rt.loaded.settings.autonomy.knobs.insert("continuations".into(), json!(1));
    });
    agent.set_mission_goal("Create a.txt then b.txt").unwrap();
    agent.run_turn("Go.", &None).await;
    let m = mission(&agent);
    assert!(m.ext.log.iter().any(|e| e.kind == "reopen"), "{:?}", m.ext.log);
    let c1 = m.criteria.iter().find(|c| c.id == "C1").unwrap();
    assert!(!c1.is_met(), "C1 reopened: {c1:?}");
    assert_eq!(m.criteria[1].depends_on, vec!["C1".to_string()]);
    // The open-work line says what waits on what.
    let state = agent.harness_state();
    assert!(state.open_work_lines().iter().any(|l| l.contains("C1")), "{:?}", state.open_work_lines());
}

#[tokio::test]
async fn oracles_named_at_charter_time_are_validated_by_running_them_and_run_at_the_audit() {
    let dir = tempfile::tempdir().unwrap();
    repo(dir.path(), &[("prog.sh", "echo 1\n"), ("expected.txt", "2\n")]);
    let server = MockServer::start(vec![
        tool("GoalUpdate", json!({"criteria": [{"text": "prog prints 2", "check": "test \"$(bash prog.sh)\" = 2"}], "oracles": [
            {"kind": "golden", "command": "bash prog.sh", "golden": "expected.txt"},
            {"kind": "reference", "command": "definitely-not-a-command-xyz"}
        ]})),
        tool("Bash", json!({"command": "echo 'echo 2' > prog.sh"})),
        tool("GoalUpdate", json!({"criteria": [{"text": "prog prints 2", "status": "done", "check": "test \"$(bash prog.sh)\" = 2", "proof": [{"command": "bash prog.sh"}]}], "status": "done"})),
        text("Done."),
        text("AUDIT: MET\nVerified: prog prints 2"),
    ])
    .await;
    let mut agent = agent_in(dir.path(), &server.url, |_| {});
    agent.set_mission_goal("Make prog print 2").unwrap();
    agent.run_turn("Go.", &None).await;
    let m = mission(&agent);
    assert!(m.autonomy.oracles_declared);
    let status: Vec<&str> = m.autonomy.oracles.iter().map(|o| o.status.as_str()).collect();
    assert_eq!(status, vec!["valid", "valid"], "{:?}", m.autonomy.oracles);
    // The golden oracle disagreed before the change and agrees at the audit.
    assert!(m.measured.checks.iter().any(|c| c.label.contains("oracle") && c.passed), "{:?}", m.measured.checks);
    // The failing reference oracle is a check the audit saw fail.
    assert!(audit_body(&server).contains("definitely-not-a-command-xyz"));
    assert_ne!(m.status, "done", "a failing oracle is a gap");
}

#[tokio::test]
async fn a_failing_check_after_a_done_claim_closes_the_attempt_with_its_summary_for_the_next_shift() {
    let dir = tempfile::tempdir().unwrap();
    repo(dir.path(), &[("greeting.txt", "hi\n")]);
    let server = MockServer::start(vec![
        tool("GoalUpdate", json!({"criteria": [{"text": "greeting says hello", "check": "grep -q hello greeting.txt"}], "attempt": {"hypothesis": "the file only needs a rewrite", "approach": "sed in place", "untried": ["regenerate it from the template"]}})),
        tool("Bash", json!({"command": "sed -i 's/hi/hey/' greeting.txt"})),
        tool("GoalUpdate", json!({"criteria": [{"text": "greeting says hello", "status": "done", "check": "grep -q hello greeting.txt", "proof": [{"command": "cat greeting.txt"}]}]})),
        tool("Bash", json!({"command": "echo hello > greeting.txt"})),
        tool("GoalUpdate", json!({"criteria": [{"text": "greeting says hello", "status": "done", "check": "grep -q hello greeting.txt", "proof": [{"command": "grep -q hello greeting.txt"}]}], "status": "done"})),
        text("Done."),
        text("AUDIT: MET\nVerified: greeting"),
    ])
    .await;
    let mut agent = agent_in(dir.path(), &server.url, |_| {});
    agent.set_mission_goal("Make the greeting say hello").unwrap();
    agent.run_turn("Go.", &None).await;
    let m = mission(&agent);
    assert_eq!(m.autonomy.attempts.len(), 1, "{:?}", m.autonomy.attempts);
    let a = &m.autonomy.attempts[0];
    assert_eq!((a.trigger.as_str(), a.hypothesis.as_str()), ("check", "the file only needs a rewrite"));
    assert_eq!(a.untried, vec!["regenerate it from the template".to_string()]);
    assert!(a.failure.contains("grep -q hello greeting.txt") || a.checks.iter().any(|c| !c.passed), "{a:?}");
    assert_eq!(m.status, "done");
    // A shift's ground truth carries it.
    let ground = crate::shift::render(&crate::shift::gather(&agent.harness_state(), &agent.runtime.cwd));
    assert!(ground.contains("Attempt summaries") && ground.contains("the file only needs a rewrite"), "{ground}");
}

#[tokio::test]
async fn an_audit_that_finds_a_failing_sealed_check_opens_the_next_attempt_with_the_summaries() {
    let dir = tempfile::tempdir().unwrap();
    repo(dir.path(), &[("v.txt", "1\n")]);
    let server = MockServer::start(vec![
        tool("GoalUpdate", json!({"criteria": [{"text": "v.txt holds 2"}]})),
        tool("Bash", json!({"command": "echo 2 > v.txt"})),
        tool("Bash", json!({"command": "cat v.txt"})),
        tool("GoalUpdate", json!({"criteria": [{"text": "v.txt holds 2", "status": "done", "proof": [{"command": "cat v.txt"}]}], "status": "done"})),
        text("Done."),
        text("AUDIT: MET\nVerified: v.txt"),
        text("Retrying."),
    ])
    .await;
    let mut agent = agent_in(dir.path(), &server.url, |rt| {
        rt.loaded.settings.autonomy.knobs.insert("continuations".into(), json!(1));
    });
    agent.set_mission_goal("Set v.txt to 2").unwrap();
    agent.add_sealed_check("grep -qx 3 v.txt").unwrap();
    agent.run_turn("Go.", &None).await;
    let bodies = server.bodies.lock().unwrap().clone();
    let retry = bodies.iter().map(|b| b.to_string()).find(|b| b.contains("<attempt_closed>")).unwrap_or_default();
    assert!(retry.contains("Attempt A1 ended"), "the next request opens the new attempt");
    assert!(!retry.contains("grep -qx 3"), "the sealed command stays hidden");
    let m = mission(&agent);
    assert_eq!(m.autonomy.attempts[0].trigger, "audit");
}

#[tokio::test]
async fn slack_with_weak_verification_buys_one_strengthening_round_before_the_audit() {
    let dir = tempfile::tempdir().unwrap();
    repo(dir.path(), &[("ok.txt", "ok\n")]);
    let server = MockServer::start(vec![
        tool("GoalUpdate", json!({"criteria": [{"text": "ok.txt says ok", "check": "grep -q ok ok.txt"}], "charter": {"estimate": "~1h", "budgetMinutes": 600}})),
        tool("GoalUpdate", json!({"criteria": [{"text": "ok.txt says ok", "status": "done", "check": "grep -q ok ok.txt", "proof": [{"command": "grep -q ok ok.txt"}]}], "status": "done"})),
        text("Done."),
        text("Strengthened: nothing more to add."),
        text("AUDIT: MET\nVerified: ok"),
    ])
    .await;
    let mut agent = agent_in(dir.path(), &server.url, |_| {});
    agent.set_mission_goal("Make sure ok.txt says ok").unwrap();
    crate::mission::edit_charter(agent.state.mission.lock().unwrap().as_mut().unwrap(), "budget", "10h").unwrap();
    let (tx, mut rx) = unbounded_channel();
    agent.run_turn("Go.", &Some(tx)).await;
    let mut notices = Vec::new();
    while let Ok(e) = rx.try_recv() {
        if let AgentEvent::Notice(n) | AgentEvent::Checking(n) = e {
            notices.push(n);
        }
    }
    assert!(notices.iter().any(|n| n.contains("strengthening weak verification")), "{notices:?}");
    let bodies = server.bodies.lock().unwrap().clone();
    let slack = bodies.iter().map(|b| b.to_string()).find(|b| b.contains("<verification_slack>")).unwrap_or_default();
    assert!(slack.contains("passes on the pre-mission code too"), "{slack}");
    let m = mission(&agent);
    assert!(m.autonomy.strengthened && m.autonomy.reserve_secs > 0);
    assert_eq!(m.autonomy.audits.len(), 1);
    // The calibration history got this mission once it ended.
    let records = crate::autonomy::calibration::load(&agent.runtime.config_dir);
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].estimate, "~1h");
    assert_eq!(records[0].first_audit, "met");
}

#[tokio::test]
async fn when_the_working_budget_is_spent_the_reserve_still_pays_for_one_audit() {
    let dir = tempfile::tempdir().unwrap();
    repo(dir.path(), &[("a.txt", "a\n")]);
    let server = MockServer::start(vec![
        tool("GoalUpdate", json!({"criteria": [{"text": "a.txt exists", "check": "test -f a.txt"}, {"text": "z.txt exists", "check": "test -f z.txt"}], "charter": {"budgetMinutes": 4}})),
        text("Out of time."),
        text("AUDIT: NOT MET\nGaps: z.txt is missing"),
    ])
    .await;
    let mut agent = agent_in(dir.path(), &server.url, |_| {});
    agent.set_mission_goal("Create the files").unwrap();
    crate::mission::edit_charter(agent.state.mission.lock().unwrap().as_mut().unwrap(), "budget", "4m").unwrap();
    // The mission began three and a half minutes ago: past the working
    // budget (4 min less the 1 min reserve), inside the whole budget.
    if let Some(m) = agent.state.mission.lock().unwrap().as_mut() {
        m.created_at = (chrono::Utc::now() - chrono::Duration::seconds(210)).to_rfc3339();
    }
    let (tx, mut rx) = unbounded_channel();
    let result = agent.run_turn("Go.", &Some(tx)).await;
    let mut notices = Vec::new();
    while let Ok(e) = rx.try_recv() {
        if let AgentEvent::Notice(n) | AgentEvent::Checking(n) = e {
            notices.push(n);
        }
    }
    let m = mission(&agent);
    assert_eq!(m.status, "stopped");
    assert_eq!(m.autonomy.audits.len(), 1, "one audit inside the reserve");
    assert!(notices.iter().any(|n| n.contains("the reserved time goes to the independent audit")), "{notices:?}");
    assert_eq!(m.autonomy.audits[0].auditor_verdict, "not_met");
    assert!(result.result.contains("Mission report") && result.result.contains("Checks re-run at the audit"), "{}", result.result);
}

/// A mission whose check cannot pass, on a model that keeps working at it.
/// `stops_every`: how many tries before it says so and stops (0 = never).
async fn stuck(stops_every: usize, more: Vec<Reply>) -> (tempfile::TempDir, MockServer, Agent, String) {
    let dir = tempfile::tempdir().unwrap();
    repo(dir.path(), &[("check.sh", "echo expected 5 and 4 from the same call; exit 1\n")]);
    let server = MockServer::start(more).await;
    let tries = std::sync::Mutex::new(0usize);
    *server.router.lock().unwrap() = Some(Box::new(move |body: &Value| {
        let last = body["messages"].as_array().and_then(|m| m.last()).map(|m| m.to_string()).unwrap_or_default();
        if last.contains("<hand_over>") {
            return Some(Reply::Text("The check asks for two answers to one call, so it cannot pass. Three ways were tried.".into()));
        }
        let mut n = tries.lock().unwrap();
        *n += 1;
        assert!(*n < 200, "it never ends");
        // Another command each time, and other words for what is left.
        Some(if stops_every > 0 && *n % stops_every == 0 { Reply::Text(format!("Not passing yet, idea {n}.")) } else { tool("Bash", json!({"command": format!("echo {n} > try.txt; sh check.sh"), "description": "try again"})) })
    }));
    let mut agent = agent_in(dir.path(), &server.url, |_| {});
    agent.set_mission_goal("Make check.sh pass without changing it").unwrap();
    let result = agent.run_turn("Go.", &None).await;
    (dir, server, agent, result.result)
}

fn asked(server: &MockServer, what: &str) -> usize {
    server.bodies.lock().unwrap().iter().filter(|b| b["messages"].as_array().and_then(|m| m.last()).is_some_and(|m| m.to_string().contains(what))).count()
}

#[tokio::test]
async fn a_mission_that_stands_still_begins_again_another_way_twice_and_then_ends_honestly() {
    // It stops every few tries, and it never stops by itself: both end.
    for stops_every in [4, 0] {
        let (_dir, server, agent, said) = stuck(stops_every, Vec::new()).await;
        let m = mission(&agent);
        assert_eq!(asked(&server, "<attempt_closed>"), 2, "two fresh starts with stops every {stops_every}");
        assert_eq!(asked(&server, "<hand_over>"), 1);
        let triggers: Vec<&str> = m.autonomy.attempts.iter().map(|a| a.trigger.as_str()).collect();
        assert_eq!(triggers, ["stall"; 3], "{:?}", m.autonomy.attempts);
        assert!(m.autonomy.attempts[0].failure.contains("expected 5 and 4 from the same call"), "{:?}", m.autonomy.attempts[0]);
        // The next attempt hears what failed, and where the best version is.
        let bodies = server.bodies.lock().unwrap().iter().map(|b| b.to_string()).collect::<Vec<_>>();
        assert!(bodies.iter().any(|b| b.contains("Attempt A2 got no further") && b.contains("A1 on the goal") && b.contains("best-A1")), "what was tried is in view");
        assert!(said.contains("cannot pass"), "it hands over in its own words: {said}");
        assert_ne!(m.status, "done");
    }
}

/// The same search for ever: the agent hears it, and a mission does not let
/// it go on like that.
#[tokio::test]
async fn an_agent_that_goes_in_circles_hears_it_and_begins_another_way() {
    let dir = tempfile::tempdir().unwrap();
    repo(dir.path(), &[("a.txt", "alpha\n")]);
    let server = MockServer::start(Vec::new()).await;
    *server.router.lock().unwrap() = Some(Box::new(|body: &Value| {
        let all = body["messages"].to_string();
        Some(if all.contains("<attempt_closed>") || all.contains("<hand_over>") { text("I look in another place.") } else { tool("Grep", json!({"pattern": "omega"})) })
    }));
    let mut agent = agent_in(dir.path(), &server.url, |_| {});
    agent.set_mission_goal("Find omega").unwrap();
    agent.run_turn("Go.", &None).await;
    let bodies: Vec<String> = server.bodies.lock().unwrap().iter().map(|b| b["messages"].to_string()).collect();
    let circles = bodies.iter().take_while(|b| !b.contains("<attempt_closed>")).count();
    assert_eq!(circles, crate::again::BARREN + 1);
    assert!(!bodies[2].contains("[Meccha:") && bodies[3].contains("The same call, 3 times now, with the same result each time"), "{}", bodies[3]);
    assert!(bodies[circles].contains("The last 12 calls brought nothing that was not known already"), "{}", bodies[circles]);
    assert_eq!(mission(&agent).autonomy.attempts[0].trigger, "stall");
}

#[tokio::test]
async fn a_mission_somebody_can_stop_goes_on_with_growing_pauses() {
    let dir = tempfile::tempdir().unwrap();
    repo(dir.path(), &[("a.txt", "a\n")]);
    let server = MockServer::start(Vec::new()).await;
    let mut agent = agent_in(dir.path(), &server.url, |_| {});
    agent.set_mission_goal("Prove it").unwrap();
    agent.interactive = true;
    let (tx, mut rx) = unbounded_channel();
    for n in 0..5 {
        let next = agent.try_afresh(&Some(tx.clone()), &format!("Tried way {n}.")).await.unwrap();
        assert!(next.contains("<attempt_closed>") && !next.contains("<hand_over>"), "{n}: {next}");
    }
    assert_eq!(mission(&agent).status, "active");
    let mut said = Vec::new();
    while let Ok(e) = rx.try_recv() {
        if let AgentEvent::Notice(n) = e {
            said.push(n);
        }
    }
    assert_eq!(said.iter().filter(|n| n.contains("trying another in")).count(), 3, "it says that it waits: {said:?}");
    assert!(said.iter().any(|n| n.starts_with("5 approaches got no further")), "{said:?}");
}

#[tokio::test]
async fn a_mission_outlasts_a_model_that_gives_no_answer_for_a_while() {
    let refused = |code: u16| Reply::Status { code, headers: vec![], body: "{\"error\": {\"message\": \"not now\"}}".into() };
    let empty = || Reply::Text(String::new());
    let run = |replies: Vec<Reply>, attended: bool| async move {
        let dir = tempfile::tempdir().unwrap();
        repo(dir.path(), &[("a.txt", "a\n")]);
        let server = MockServer::start(replies).await;
        let mut agent = agent_in(dir.path(), &server.url, |_| {});
        agent.set_mission_goal("Prove it").unwrap();
        agent.interactive = attended;
        let (tx, mut rx) = unbounded_channel();
        let some = Some(tx);
        let ended = tokio::time::timeout(std::time::Duration::from_secs(20), agent.run_turn("go", &some)).await.map(|r| r.subtype).unwrap_or_else(|_| "goes on".into());
        let mut said = Vec::new();
        while let Ok(e) = rx.try_recv() {
            if let AgentEvent::Notice(n) = e {
                said.push(n);
            }
        }
        (ended, said.iter().filter(|n| n.contains("the mission is kept and tries again")).count(), said)
    };
    let replies = || vec![refused(401), refused(404), empty(), empty(), empty(), empty(), empty(), Reply::Text("Nothing to prove.".into())];
    let (ended, pauses, said) = run(replies(), true).await;
    assert_eq!(pauses, 3, "{ended} {said:?}");
    assert!(!ended.contains("execution") && !ended.contains("empty"), "{ended}");
    // Where nobody sits, the turn ends and whoever runs it decides.
    let (ended, pauses, _) = run(replies(), false).await;
    assert_eq!((ended.as_str(), pauses), ("error_during_execution", 0));
    // Refused with a history: once from a summary of the work, and where even
    // that is refused, with pauses.
    let work = || tool("Bash", json!({"command": "echo b > b.txt"}));
    let (ended, pauses, said) = run(vec![work(), refused(400), Reply::Text("Nothing to prove.".into())], true).await;
    assert!(pauses == 0 && !ended.contains("execution"), "{ended} {said:?}");
    assert_eq!(said.iter().filter(|n| n.contains("going on from a summary of the work")).count(), 1, "{said:?}");
    let (ended, pauses, said) = run(vec![work(), refused(400), refused(400), Reply::Text("Nothing to prove.".into())], true).await;
    assert!(pauses == 1 && !ended.contains("execution"), "{ended} {said:?}");
    // What the server cannot read is not sent again and again.
    let (ended, pauses, _) = run(vec![refused(400)], true).await;
    assert_eq!((ended.as_str(), pauses), ("error_during_execution", 0));
}

#[tokio::test]
async fn the_best_version_is_kept_and_named_when_later_attempts_are_worse() {
    let dir = tempfile::tempdir().unwrap();
    repo(dir.path(), &[("a.txt", "a\n")]);
    let server = MockServer::start(Vec::new()).await;
    let mut agent = agent_in(dir.path(), &server.url, |_| {});
    agent.set_mission_goal("Write the page").unwrap();
    std::fs::write(dir.path().join("page.txt"), "good").unwrap();
    let first = agent.try_afresh(&None, "Tried one way.").await.unwrap();
    assert!(first.contains("best-A1") && first.contains("Never leave the work worse"), "{first}");
    std::fs::write(dir.path().join("page.txt"), "worse").unwrap();
    assert!(agent.try_afresh(&None, "Tried a second way.").await.unwrap().contains("A2 got no further"));
    let last = agent.try_afresh(&None, "Tried a third way.").await.unwrap();
    assert!(last.contains("<hand_over>") && last.contains("best-A1") && last.contains("Tried one way."), "{last}");
    assert!(agent.try_afresh(&None, "").await.is_none(), "then it ends");
    let kept = crate::snapshot::list(&agent.session_dir, dir.path(), "save-best-A1").unwrap();
    crate::snapshot::restore(&agent.session_dir, dir.path(), &kept[0].1).unwrap();
    assert_eq!(std::fs::read_to_string(dir.path().join("page.txt")).unwrap(), "good");
}
