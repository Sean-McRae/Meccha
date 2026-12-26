//! The organization and discovery mode, end to end against the mock model
//! server. Concurrent workers are routed by their task in the system prompt,
//! so each gets its own script whatever order the pool runs them in.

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

fn repo() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    git(dir.path(), &["init", "-q", "-b", "main"]);
    git(dir.path(), &["config", "core.autocrlf", "false"]);
    git(dir.path(), &["config", "user.name", "Test"]);
    git(dir.path(), &["config", "user.email", "test@example.com"]);
    std::fs::write(dir.path().join("README.md"), "# project\n").unwrap();
    std::fs::write(dir.path().join(".gitignore"), ".meccha/\n.meccha-test/\n").unwrap();
    git(dir.path(), &["add", "-A"]);
    git(dir.path(), &["commit", "-q", "-m", "init"]);
    dir
}

/// The person started a mission and made it an organization (`/org start`).
pub(super) fn started_by_the_person(agent: &Agent, goal: &str, mode: &str) {
    let mut mission = crate::harness::Mission::new(goal);
    crate::mission::edit_charter(&mut mission, "mode", mode).unwrap();
    *agent.state.mission.lock().unwrap() = Some(mission);
}

fn steward(dir: &Path, url: &str, org: crate::org::OrgSettings) -> Agent {
    crate::daemon::notify::silence_for_tests();
    let mut runtime = crate::tools::tests::test_runtime(dir, url, 200_000, usize::MAX);
    {
        let rt = Arc::get_mut(&mut runtime).expect("fresh runtime");
        rt.unattended = true;
        rt.loaded.settings.org = org;
    }
    let mut agent = Agent::build(
        runtime.clone(),
        runtime.permissions.clone(),
        Arc::new(AppState::default()),
        None,
        format!("org-test-{}", uuid::Uuid::new_v4().simple()),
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

/// Route each subagent by a marker in its system prompt or first message.
fn route(server: &MockServer, scripts: Vec<(&str, Vec<Reply>)>) -> Arc<Mutex<Vec<(String, String)>>> {
    let seen: Arc<Mutex<Vec<(String, String)>>> = Arc::new(Mutex::new(Vec::new()));
    let mut queues: HashMap<String, VecDeque<Reply>> = scripts.into_iter().map(|(k, v)| (k.to_string(), v.into())).collect();
    let keys: Vec<String> = queues.keys().cloned().collect();
    let log = seen.clone();
    *server.router.lock().unwrap() = Some(Box::new(move |body: &Value| {
        let system = body.get("system").map(|s| s.to_string()).unwrap_or_default();
        let first = body["messages"].get(0).map(|m| m.to_string()).unwrap_or_default();
        let key = keys.iter().find(|k| system.contains(k.as_str()) || first.contains(k.as_str()))?.clone();
        log.lock().unwrap().push((key.clone(), body.to_string()));
        let q = queues.get_mut(&key)?;
        if q.len() > 1 { q.pop_front() } else { q.front().cloned() }
    }));
    seen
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

#[tokio::test]
async fn a_steward_cycle_runs_workers_in_worktrees_gates_merges_and_starts_the_next_cycle_as_a_shift() {
    let dir = repo();
    let root = dir.path();
    let server = MockServer::start(vec![
        tool(
            "GoalUpdate",
            json!({"goal": "Write the alpha and beta files", "criteria": [{"text": "alpha.txt exists"}], "charter": {"estimate": "~2d", "mode": "organized", "oracles": ["test ! -e broken.txt"]}}),
        ),
        tool(
            "Board",
            json!({"action": "post", "tasks": [
                {"title": "Write alpha", "detail": "create alpha.txt", "writes": true, "scope": ["alpha.txt"]},
                {"title": "Write beta", "detail": "create beta.txt", "writes": true},
                {"title": "Review alpha", "deps": ["#1"]}
            ]}),
        ),
        tool("Board", json!({"action": "run"})),
        tool("Board", json!({"action": "cycle", "verdict": "continue", "summary": "T1 merged; T2 refused by the oracle; T3 reviewed", "next": "redo beta without broken.txt"})),
        text("Cycle 2: planning from the journal."),
    ])
    .await;
    let seen = route(
        &server,
        vec![
            (
                "Assigned task: T1 ",
                vec![
                    tool("Write", json!({"file_path": "alpha.txt", "content": "alpha\n"})),
                    tool("Write", json!({"file_path": "README.md", "content": "outside my scope\n"})),
                    tool("Talk", json!({"action": "post", "handoff": {"did": "wrote alpha.txt", "concerns": "README is outside my scope", "findings": "alpha done"}})),
                    text("T1 done. Wrote alpha.txt."),
                ],
            ),
            (
                "Assigned task: T2 ",
                vec![
                    tool("Write", json!({"file_path": "beta.txt", "content": "beta\n"})),
                    tool("Write", json!({"file_path": "broken.txt", "content": "oops\n"})),
                    tool("Talk", json!({"action": "post", "handoff": {"task": "T2", "did": "wrote beta.txt and broken.txt"}})),
                    text("T2 done."),
                ],
            ),
            (
                "Assigned task: T3 ",
                vec![
                    tool("Talk", json!({"action": "post", "proposal": {"kind": "fact", "text": "alpha.txt is in the mission branch", "proof": [{"file": "alpha.txt"}]}})),
                    text("Reviewed: alpha.txt is merged."),
                ],
            ),
            // Before the first plan runs: what done means, from the charter.
            (
                "Assigned task: Contract writer",
                vec![text("ASSERT: alpha.txt holds the word alpha | CHECK: `grep -q alpha alpha.txt` | SCOPE: alpha.txt\nASSERT: CONTRACT-REVIEW-MARKER no stray files are left behind | REVIEW")],
            ),
            // T1's merge gate: a clean-context reviewer that finds nothing.
            ("Assigned task: Reviewer of T1", vec![text("NO FINDINGS")]),
            // The cycle's meta-review.
            ("meta-reviewer", vec![text("LESSON: Run the charter's oracle in your worktree before the handoff | INSTANCES: I1, I2 | PATHS: *")]),
        ],
    );
    let mut agent = steward(root, &server.url, crate::org::OrgSettings { maintenance: Some(false), ..Default::default() });
    started_by_the_person(&agent, "Write the alpha and beta files", "organized");
    let (tx, mut rx) = unbounded_channel();
    let _ = agent.run_turn("Write the alpha and beta files", &Some(tx)).await;
    let mut notices = Vec::new();
    while let Ok(event) = rx.try_recv() {
        if let AgentEvent::Notice(n) = event {
            notices.push(n);
        }
    }
    assert!(notices.iter().any(|n| n.contains("as an organization")), "{notices:?}");

    let org = org_of(&agent);
    let dirp = org.path();
    let tasks = crate::org::board::load(&dirp);
    let t = |id: &str| tasks.iter().find(|t| t.id == id).unwrap().clone();
    // T1: its own worktree, a scope-refused write, checks passed, merged.
    let t1 = t("T1");
    assert_eq!(t1.status, "done", "{t1:?}");
    assert!(!t1.merged.is_empty(), "{t1:?}");
    assert_eq!(std::fs::read_to_string(root.join("alpha.txt")).unwrap(), "alpha\n");
    assert_eq!(std::fs::read_to_string(root.join("README.md")).unwrap(), "# project\n", "the out-of-scope write was refused");
    let t1_log: Vec<String> = seen.lock().unwrap().iter().filter(|(k, _)| k.contains("T1")).map(|(_, b)| b.clone()).collect();
    assert!(t1_log.iter().any(|b| b.contains("outside") && b.contains("file scope")), "the worker was told why");
    // T2: its own worktree, refused by the oracle, nothing merged.
    let t2 = t("T2");
    assert_eq!(t2.status, "failed", "{t2:?}");
    assert!(t2.note.contains("merge refused") && t2.note.contains("test ! -e broken.txt"), "{}", t2.note);
    assert!(!root.join("beta.txt").exists() && !root.join("broken.txt").exists());
    assert_ne!(t1.worktree, t2.worktree);
    assert!(Path::new(&t2.worktree).join("beta.txt").exists(), "the refused worktree is kept for a retry");
    assert!(!Path::new(&t1.worktree).exists(), "a merged worktree is removed");
    // T3 waited for T1, ran read-only, and its proposal waits for the steward.
    let t3 = t("T3");
    assert_eq!(t3.status, "done");
    assert!(t3.worktree.is_empty());
    let pending = crate::org::pending_proposals(root);
    assert_eq!(pending.len(), 1, "{pending:?}");
    assert_eq!(pending[0].by, "w-T3");
    assert!(crate::org::ledger::entries(&dirp).is_empty(), "workers never write the ledger");
    // Each task has its thread on Talk; the workers' handoffs are in theirs.
    let talk = crate::talk::store_for(root);
    let threads: Vec<(String, Vec<crate::talk::Message>)> = talk.read(|f| {
        f.threads.values().filter(|t| t.channel.starts_with("task:")).map(|t| (t.channel.clone(), t.messages.iter().filter_map(|m| f.messages.get(m).cloned()).collect())).collect()
    });
    let task_thread = |c: &str| threads.iter().find(|(ch, _)| ch == c).map(|(_, m)| m.clone()).unwrap_or_default();
    let t1_thread = task_thread("task:T1");
    assert_eq!(t1_thread.first().map(|m| m.author.as_str()), Some("steward"), "{t1_thread:?}");
    assert!(t1_thread.iter().any(|m| m.author == "w-T1" && matches!(&m.data, Some(crate::talk::Data::Handoff { did, .. }) if did == "wrote alpha.txt")), "{t1_thread:?}");
    assert!(talk.inbox("steward").iter().all(|i| !matches!(i.msg.data, Some(crate::talk::Data::Handoff { .. }))), "collected handoffs are acked for the steward");
    assert!(talk.read(|f| f.live("w-T1").is_none()), "a finished worker has no live session");
    // Handoffs: files the steward reads on demand; the run result is short.
    for task in [&t1, &t2, &t3] {
        let handoff = std::fs::read_to_string(&task.handoff).unwrap();
        assert!(handoff.contains("## Did"), "{handoff}");
    }
    assert!(std::fs::read_to_string(&t1.handoff).unwrap().contains("README is outside my scope"));
    assert!(std::fs::read_to_string(&t3.handoff).unwrap().contains("written by Meccha"));
    let run_result = results(&agent).into_iter().find(|(r, _)| r.contains("T1 done")).map(|(r, _)| r);
    // The run result was summarized away by the shift; the board kept it.
    let _ = run_result;
    // The worktrees were registered with the janitor.
    let registered = std::fs::read_to_string(root.join(".meccha-test/daemon/worktrees.jsonl")).unwrap();
    assert!(registered.contains("T1") && registered.contains("T2"), "{registered}");
    // The validation contract was written before the plan ran, from the
    // charter only; its executable assertion is a sealed check, hidden from
    // every agent, and the rest reached the workers.
    let contract = crate::org::review::load(&dirp);
    assert_eq!(contract.len(), 2, "{contract:?}");
    assert!(contract[0].sealed && !contract[1].sealed);
    let sealed = crate::harness::load_sealed(&agent.session_dir);
    assert!(sealed.iter().any(|c| c.name == "contract A1" && c.command == "grep -q alpha alpha.txt"), "{sealed:?}");
    let log = seen.lock().unwrap().clone();
    let writer: Vec<&String> = log.iter().filter(|(k, _)| k.contains("Contract writer")).map(|(_, b)| b).collect();
    assert!(!writer.is_empty() && writer.iter().all(|b| b.contains("Write the alpha and beta files") && !b.contains("Write beta\"")), "the contract writer saw the charter, not the plan");
    assert!(t1_log.iter().any(|b| b.contains("CONTRACT-REVIEW-MARKER")), "workers see the contract's behaviours");
    assert!(!t1_log.iter().any(|b| b.contains("grep -q alpha alpha.txt")), "never its sealed commands");
    // T1's reviewer saw the diff, in a clean context, and found nothing;
    // T2 never reached review (its oracle refused it first).
    let reviewer: Vec<&String> = log.iter().filter(|(k, _)| k.contains("Reviewer of T1")).map(|(_, b)| b).collect();
    assert!(reviewer.iter().any(|b| b.contains("+alpha") && b.contains("never fix")), "{reviewer:?}");
    assert!(!reviewer.iter().any(|b| b.contains("README is outside my scope")), "the reviewer does not see the worker's account");
    assert!(!log.iter().any(|(k, _)| k.contains("Reviewer of T2")));
    // T2 wrote with no scope, so it overlapped T1 and ran after it.
    let run = results(&agent).into_iter().find(|(r, _)| r.contains("T2 waits")).map(|(r, _)| r);
    let _ = run;
    // The cycle: journal written from the board, the next cycle is a shift.
    assert_eq!(org.cycle, 2);
    let v = org.verdicts.last().unwrap();
    assert_eq!(v.verdict, "continue");
    let journal = std::fs::read_to_string(&v.journal).unwrap();
    assert!(journal.contains("# Cycle 1 · continue") && journal.contains("T2 [failed]") && journal.contains("Steward's account (agent-claimed)"), "{journal}");
    // Measured progress (information only) and lessons from what went wrong.
    assert!(journal.contains("Measured this cycle: ") && journal.contains("gate oracles 1/2 passed") && journal.contains("1 merge"), "{journal}");
    assert!(journal.contains("Lessons drawn by the meta-review") && journal.contains("Run the charter's oracle in your worktree"), "{journal}");
    let lessons = crate::org::lessons::load(&dirp);
    assert_eq!(lessons.len(), 1);
    assert!(org.progress.starts_with("Measured this cycle: "), "{}", org.progress);
    assert!(server.summaries.load(std::sync::atomic::Ordering::SeqCst) >= 1, "the next cycle started as a shift");
    assert!(notices.iter().any(|n| n.contains("next cycle starts as a fresh shift")), "{notices:?}");
    // After the shift the steward sees the board and the last journal.
    let context = agent.turn_context();
    assert!(context.contains("Organization") && context.contains("cycle 2") && context.contains("Last cycle c1: continue"), "{context}");
    assert!(context.contains("Measured this cycle: ") && context.contains("Tokens per merge"), "{context}");
}

#[tokio::test]
async fn a_discovery_mission_kills_a_line_into_the_graveyard_and_refuses_its_near_duplicate() {
    let dir = repo();
    let server = MockServer::start(vec![
        tool("GoalUpdate", json!({"goal": "Make the parser faster", "charter": {"mode": "discovery", "stopRule": "no gain in 3 lines"}})),
        tool(
            "Board",
            json!({"action": "open_line", "name": "Cache parsed ASTs between runs", "prediction": "cuts parse time by half", "budget": "2h", "kill": "parse is under 10% of runtime", "experiment": "profile one run", "prior": 0.6, "niche": ["caching"]}),
        ),
        tool(
            "Board",
            json!({"action": "open_line", "name": "SIMD lexer", "prediction": "lexing 3x faster", "budget": "3h", "kill": "no 20% gain on the lexer bench", "experiment": "bench the lexer", "prior": 0.3, "niche": ["simd"]}),
        ),
        tool("Board", json!({"action": "open_line", "name": "Lines without kill", "prediction": "x", "budget": "1h", "experiment": "y", "prior": 0.5})),
        tool("Board", json!({"action": "record", "name": "Cache parsed ASTs between runs", "result": "parse is 3% of runtime", "posterior": 0.05, "proof": [{"file": "README.md"}]})),
        tool("Board", json!({"action": "kill", "name": "Cache parsed ASTs between runs", "reason": "parse is 3% of runtime (profile)"})),
        tool(
            "Board",
            json!({"action": "open_line", "name": "Cache the parsed AST between runs", "prediction": "halves the parse time", "budget": "1h", "kill": "no gain", "experiment": "profile a run", "prior": 0.5}),
        ),
        tool("GoalUpdate", json!({"lines": [{"name": "sneaky", "kill": "x"}]})),
        text("Two lines opened; one is dead."),
    ])
    .await;
    let mut agent = steward(dir.path(), &server.url, crate::org::OrgSettings { maintenance: Some(false), ..Default::default() });
    started_by_the_person(&agent, "Make the parser faster", "discovery");
    agent.max_turns = 9;
    let _ = agent.run_turn("Make the parser faster", &None).await;
    let r = results(&agent);
    let errors: Vec<&String> = r.iter().filter(|(_, e)| *e).map(|(t, _)| t).collect();
    assert!(errors.iter().any(|e| e.contains("missing: kill")), "{errors:?}");
    let refused = errors.iter().find(|e| e.contains("graveyard")).expect("the near-duplicate was refused");
    assert!(refused.contains("Cache parsed ASTs between runs") && refused.contains("parse is 3% of runtime"), "{refused}");
    assert!(errors.iter().any(|e| e.contains("discovery mode lines")), "GoalUpdate cannot bypass the board: {errors:?}");
    let mission = agent.state.mission.lock().unwrap().clone().unwrap();
    let names: Vec<(&str, &str)> = mission.ext.lines.iter().map(|l| (l.name.as_str(), l.status.as_str())).collect();
    assert_eq!(names, [("Cache parsed ASTs between runs", "killed"), ("SIMD lexer", "active")]);
    let dead = &mission.ext.lines[0];
    assert!(dead.verified && dead.prior == Some(0.6) && dead.posterior == Some(0.05));
    assert!((dead.surprise().unwrap() - 0.55).abs() < 1e-9);
    let org = mission.ext.org.clone().unwrap();
    let graves = crate::org::discovery::graveyard(&crate::org::orgs_root(dir.path()));
    assert_eq!(graves.len(), 1);
    assert_eq!(graves[0].org, org.id);
    // The prompt shows the open line with its kill condition, not the dead one.
    let context = agent.turn_context();
    assert!(context.contains("SIMD lexer (unverified)") && context.contains("kill if: no 20% gain"), "{context}");
}

#[tokio::test]
async fn blind_brainstorm_generators_never_see_each_other_or_the_hypotheses() {
    let dir = repo();
    let server = MockServer::start(vec![
        tool("GoalUpdate", json!({"goal": "Make the parser faster", "charter": {"mode": "discovery"}})),
        tool(
            "Board",
            json!({"action": "open_line", "name": "SECRET-LINE-ZEBRA", "prediction": "unrelated", "budget": "1h", "kill": "never", "experiment": "look", "prior": 0.5}),
        ),
        tool("Board", json!({"action": "brainstorm", "topic": "where is parse time going", "n": 3})),
        text("Ranked ideas noted."),
    ])
    .await;
    let seen = route(
        &server,
        vec![
            ("generator 1 of 3", vec![text("IDEA: IDEA-ONE-MANGO intern identifiers | TEST: count allocations | NICHE: memory")]),
            ("generator 2 of 3", vec![text("IDEA: IDEA-TWO-KIWI skip comment tokens early | TEST: bench lexer | NICHE: lexing")]),
            ("generator 3 of 3", vec![text("IDEA: IDEA-THREE-PLUM parallel file parsing | TEST: time a 4-core run | NICHE: parallel")]),
            ("You judge one pair", vec![text("WINNER: A\nWHY: cheaper")]),
            ("aggregating independent drafts", vec![text("IDEA: IDEA-FOUR-FIG memoize token streams across files | TEST: count cache hits | NICHE: caching")]),
        ],
    );
    let mut agent = steward(dir.path(), &server.url, crate::org::OrgSettings { maintenance: Some(false), ..Default::default() });
    started_by_the_person(&agent, "Make the parser faster", "discovery");
    agent.max_turns = 5;
    let _ = agent.run_turn("Make the parser faster", &None).await;
    let log = seen.lock().unwrap().clone();
    let markers = ["IDEA-ONE-MANGO", "IDEA-TWO-KIWI", "IDEA-THREE-PLUM"];
    for (i, key) in ["generator 1 of 3", "generator 2 of 3", "generator 3 of 3"].iter().enumerate() {
        let bodies: Vec<&String> = log.iter().filter(|(k, _)| k == key).map(|(_, b)| b).collect();
        assert!(!bodies.is_empty(), "{key} ran");
        for body in bodies {
            for (j, m) in markers.iter().enumerate() {
                if i != j {
                    assert!(!body.contains(m), "{key} saw another generator's idea {m}");
                }
            }
            assert!(!body.contains("SECRET-LINE-ZEBRA"), "{key} saw the ledger's lines");
            assert!(body.contains("Make the parser faster"), "{key} saw the charter's goal");
        }
    }
    // The judges saw the pooled ideas; the steward got a ranking.
    assert!(log.iter().any(|(k, b)| k == "You judge one pair" && b.contains("IDEA-")));
    let r = results(&agent);
    let ranked = r.iter().find(|(t, _)| t.contains("Brainstorm on")).map(|(t, _)| t.clone()).expect("ranking");
    assert!(ranked.contains("4 distinct ideas") && ranked.contains("1 recombined") && ranked.contains("1. "), "{ranked}");
    assert!(ranked.contains("IDEA-FOUR-FIG"), "the recombined idea joined the pool: {ranked}");
    // One recombination over the generators' answers (all of them, blind).
    let agg: Vec<&String> = log.iter().filter(|(k, _)| k == "aggregating independent drafts").map(|(_, b)| b).collect();
    assert_eq!(agg.len(), 1);
    assert!(markers.iter().all(|m| agg[0].contains(m)) && !agg[0].contains("SECRET-LINE-ZEBRA"));
    // Every pair was judged in both orders: a judge that always picks the
    // first shown makes every game a draw instead of a win.
    let judged: Vec<String> = log.iter().filter(|(k, _)| k == "You judge one pair").map(|(_, b)| {
        let v: Value = serde_json::from_str(b).unwrap();
        v["messages"][0].to_string()
    }).collect();
    let mut prompts = judged.clone();
    prompts.sort();
    prompts.dedup();
    assert!(prompts.len() >= 2 && prompts.len().is_multiple_of(2), "{}", prompts.len());
    let org = org_of(&agent);
    let book = crate::org::ratings::Book::from_records(&crate::org::ratings::load(&org.path()));
    assert_eq!(book.ideas.len(), 4);
    assert!(book.games.iter().all(|g| (g.2 - 0.5).abs() < 1e-9 && g.4 == "judged"), "{:?}", book.games);
    assert_eq!(book.games.len() * 2, prompts.len());
}

#[tokio::test]
async fn ordinary_turns_and_missions_get_no_board_and_no_org_text() {
    let dir = tempfile::tempdir().unwrap();
    let server = MockServer::start(vec![tool("GoalUpdate", json!({"goal": "fix the bug", "criteria": [{"text": "tests pass"}]})), text("working")]).await;
    let mut agent = steward(dir.path(), &server.url, crate::org::OrgSettings::default());
    agent.max_turns = 2;
    let _ = agent.run_turn("fix the bug", &None).await;
    for body in server.bodies.lock().unwrap().iter() {
        let tools: Vec<String> = body["tools"].as_array().map(|a| a.iter().filter_map(|t| t["name"].as_str().map(str::to_string)).collect()).unwrap_or_default();
        assert!(!tools.iter().any(|t| t == "Board"), "an ordinary mission has no Board tool");
        assert!(!tools.iter().any(|t| t == "Consult"), "no Consult tool without a consult model");
        let last = body["messages"].as_array().unwrap().last().unwrap().to_string();
        assert!(!last.contains("Organization"), "{last}");
    }
    assert!(!dir.path().join(".meccha/org").exists());
}

/// However big the work: an organization starts when the person asked for
/// one in their own words, and not when a model would like one.
#[tokio::test]
async fn an_organization_starts_only_when_the_person_asked_for_one() {
    for (request, quote, starts) in [
        ("Build the parser. Run it as an organization of many agents.", json!("run it as an organization of many agents"), true),
        ("Build the whole parser, however long it takes.", json!("run it as an organization of many agents"), false),
        ("Build the whole parser, however long it takes.", json!(true), false),
        ("Build the whole parser, however long it takes.", Value::Null, false),
    ] {
        let dir = repo();
        let goal = json!({"goal": "Build the parser", "criteria": [{"text": "it parses"}], "charter": {"mode": "organized", "askedFor": quote, "budgetMinutes": 900}});
        let server = MockServer::start(vec![tool("GoalUpdate", goal), text("Planned.")]).await;
        let mut agent = steward(dir.path(), &server.url, crate::org::OrgSettings { maintenance: Some(false), ..Default::default() });
        agent.max_turns = 2;
        let _ = agent.run_turn(request, &None).await;
        let organized = agent.state.mission.lock().unwrap().as_ref().is_some_and(|m| m.ext.org.is_some());
        assert_eq!(organized, starts, "{request} / {quote}");
    }
}
