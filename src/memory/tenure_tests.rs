//! Memory tenure: a deterministic eight-week project history (fixed
//! timestamps, generated noise, no model) and questions a long-lived agent
//! must still answer from memory at week eight, scored by the ids the
//! answers cite. Also counts what a long session loses to compaction:
//! every message must stay findable in the session log.

use super::episodes::{self, Event};
use super::registers::{self, Claim, NewDecision};
use super::search::{self, Corpus, Options, Window};
use super::{project_root, SessionMemory, Trust};
use std::path::Path;

fn day(week: usize, offset: usize) -> String {
    let start = chrono::NaiveDate::from_ymd_opt(2026, 9, 7).unwrap();
    let date = start + chrono::Duration::days(((week - 1) * 7 + offset) as i64);
    format!("{}T10:{:02}:00Z", date.format("%Y-%m-%d"), offset * 3)
}

/// One event as the harness writes it: (kind, text, timestamp).
fn append(root: &Path, session: &str, mem: &SessionMemory, (kind, text, ts): (&str, &str, &str), data: serde_json::Value, derived: &[String]) -> String {
    let mut event = Event::new(kind, text);
    event.ts = ts.to_string();
    event.data = data;
    event.derived_from = derived.to_vec();
    episodes::append_at(root, session, mem, event).unwrap()
}

/// A failed command as `record_command` writes it (with its signature).
fn failed(root: &Path, session: &str, mem: &SessionMemory, command: &str, output: &str, ts: &str) -> String {
    let (sig, sig_text) = super::recall::episode_fields(output).unwrap();
    let data = serde_json::json!({"command": command, "exit": 1, "ok": false, "sig": sig, "sig_text": sig_text});
    append(root, session, mem, ("command", &format!("$ {command}\n{output}"), ts), data, &[])
}

/// A command that passed after failing, and its fail→pass transition.
fn fixed(root: &Path, session: &str, mem: &SessionMemory, command: &str, failed_id: &str, ts: &str) -> String {
    let passed = append(root, session, mem, ("command", &format!("$ {command}\nok"), ts), serde_json::json!({"command": command, "exit": 0, "ok": true}), &[]);
    append(
        root,
        session,
        mem,
        ("fail_to_pass", &format!("now passes: $ {command}"), ts),
        serde_json::json!({"command": command, "failed": failed_id, "passed": passed}),
        &[format!("ep:{failed_id}"), format!("ep:{passed}")],
    )
}

/// Weeks of ordinary work: builds, lints, tests, unrelated failures.
fn noise(root: &Path) {
    let tools = ["cargo build -p crate{n}", "npm run lint -- src/view{n}.tsx", "pytest tests/test_mod{n}.py", "make docs SECTION={n}", "go test ./pkg{n}/..."];
    let outputs = ["Finished in {n}s", "{n} passed, 0 failed", "warning: unused variable `x{n}`", "built target {n}", "ok  	pkg{n}	0.{n}s"];
    let errors = ["error[E0308]: mismatched types in src/m{n}.rs", "ModuleNotFoundError: No module named 'pkg{n}'", "TypeError: cannot read properties of undefined (reading 'v{n}')"];
    for week in 1..=8 {
        for s in 0..5 {
            let session = format!("w{week}-s{s}-noise");
            let mem = SessionMemory::default();
            for i in 0..10 {
                let n = week * 100 + s * 10 + i;
                let command = tools[(n + s) % tools.len()].replace("{n}", &n.to_string());
                let ts = day(week, (s + i) % 7);
                if n % 7 == 3 {
                    failed(root, &session, &mem, &command, &errors[n % errors.len()].replace("{n}", &n.to_string()), &ts);
                } else {
                    let out = outputs[n % outputs.len()].replace("{n}", &n.to_string());
                    append(root, &session, &mem, ("command", &format!("$ {command}\n{out}"), &ts), serde_json::json!({"command": command, "exit": 0, "ok": true}), &[]);
                }
            }
            append(root, &session, &mem, ("user", &format!("tidy module {} and keep the tests green", week * 10 + s), &day(week, s)), serde_json::Value::Null, &[]);
        }
    }
}

struct Question {
    asked: &'static str,
    query: String,
    window: Window,
    expect: String,
}

/// Rank (1-based) of the expected id in the answer, if found.
fn answer_rank(corpus: &Corpus, q: &Question) -> Option<usize> {
    let (hits, _) = search::rank_corpus(corpus, &q.query, &Options { kinds: None, limit: 10, window: q.window.clone() });
    hits.iter().position(|h| h.doc.id == q.expect || h.similar.contains(&q.expect)).map(|i| i + 1)
}

#[test]
fn eight_weeks_on_the_answers_are_still_cited() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path();
    let root = project_root(cwd);
    noise(&root);

    // Week 1: the database port. Week 5: it moves.
    let claim = |value: &str, ts: String| Claim { key: "db.port".into(), value: value.into(), by: "main".into(), ts: ts.clone(), observed_at: Some(ts), ..Default::default() };
    registers::claim(&root, claim("5432", day(1, 2)), false).unwrap();
    registers::claim(&root, claim("6543", day(5, 1)), false).unwrap();

    // Week 2: the GPU tests fail on a missing symbol, then pass.
    let mem = SessionMemory::default();
    let gpu_fail = failed(&root, "w2-gpu", &mem, "cargo test --features gpu", "error: undefined symbol: cuInit (libcuda.so.1 not on the loader path)", &day(2, 3));
    append(&root, "w2-gpu", &mem, ("command", "$ export LD_LIBRARY_PATH=/opt/cuda/lib64\n", &day(2, 3)), serde_json::json!({"command": "export LD_LIBRARY_PATH=/opt/cuda/lib64", "exit": 0, "ok": true}), &[]);
    let gpu_fix = fixed(&root, "w2-gpu", &mem, "cargo test --features gpu", &gpu_fail, &day(2, 3));

    // Week 3: parallel parsing is tried and rejected, with the benchmark.
    let mem = SessionMemory::default();
    let bench = append(&root, "w3-perf", &mem, ("command", "$ cargo bench parse\nparse/large  time: [412 ms] change: +31% (regressed)", &day(3, 4)), serde_json::json!({"command": "cargo bench parse", "exit": 0, "ok": true}), &[]);
    let dead = registers::dead_end(&root, "parallelizing the parser with rayon", "lock contention on the shared symbol table made parsing 31% slower", &[format!("ep:{bench}")], "main", Trust::Trusted).unwrap();

    // Week 4 decides the job queue store; week 6 replaces the decision.
    let decide = |title: &str, decision: &str, supersedes: Option<u32>| {
        registers::decide(&root, NewDecision { title, context: "the job queue needs durable storage", decision, consequences: "", supersedes, status: "accepted", by: "main", trust: Trust::Trusted, door: "", blast_radius: "", rejected: &[] }).unwrap()
    };
    let first = decide("Use SQLite for the job queue", "SQLite in WAL mode, one file per worker", None);
    let second = decide("Use Postgres for the job queue", "Postgres with SKIP LOCKED; SQLite locked under 8 workers", Some(first.number));

    let corpus = Corpus::for_project(cwd, &dir.path().join("cfg"));
    let questions = vec![
        Question { asked: "Which command fixed the cuInit failure?", query: "undefined symbol cuInit fixed passes".into(), window: Window::default(), expect: format!("ep:{gpu_fix}") },
        Question {
            asked: "What was db.port before the week-5 move?",
            query: "db.port".into(),
            window: search::window_from("", "", &day(3, 0)[..10]),
            expect: "claim:db.port".into(),
        },
        Question { asked: "Why was rayon rejected for the parser?", query: "why not parallelize the parser with rayon".into(), window: Window::default(), expect: dead.id.clone() },
        Question { asked: "Which store does the job queue use now?", query: "job queue database decision".into(), window: Window::default(), expect: format!("adr:{:04}", second.number) },
        Question { asked: "What did week 3's benchmark show?", query: "parse benchmark regressed".into(), window: search::window_from(&day(3, 0)[..10], &day(3, 6)[..10], ""), expect: format!("ep:{bench}") },
    ];
    let mut report = Vec::new();
    for q in &questions {
        let rank = answer_rank(&corpus, q);
        report.push(format!("{:<48} {:<22} {}", q.asked, q.expect, rank.map(|r| format!("rank {r}")).unwrap_or_else(|| "MISSED".into())));
    }
    let score = questions.iter().filter(|q| answer_rank(&corpus, q).is_some_and(|r| r <= 3)).count();
    eprintln!("memory tenure at week 8: {score}/{} answered in the top 3\n{}", questions.len(), report.join("\n"));
    assert_eq!(score, questions.len(), "{}", report.join("\n"));

    // The as-of answer is the old value, not the current one.
    let (then, _) = search::rank_corpus(&corpus, "db.port", &Options { kinds: Some(&["claim"]), limit: 5, window: search::window_from("", "", &day(3, 0)[..10]) });
    assert!(then[0].doc.text.contains("5432") && then.iter().all(|h| !h.doc.text.contains("6543")), "{then:?}");
    // The superseded decision is still there, flagged, below the current one.
    let out = search::search(&corpus, "job queue database decision", None, 5);
    let (new_at, old_at) = (out.find(&format!("adr:{:04}", second.number)).unwrap(), out.find(&format!("adr:{:04}", first.number)).unwrap());
    assert!(new_at < old_at && out.contains("(superseded"), "{out}");

    // Week 8: the same failure again, from another checkout: one factual
    // line citing the week-2 failure and its fix.
    let sig = super::recall::signature("error: undefined symbol: cuInit (libcuda.so.1 not on the loader path)").unwrap();
    let line = super::recall::recall_line(&root, &sig, 0.8, Vec::new()).unwrap();
    assert!(line.contains(&format!("ep:{gpu_fail} failed the same way ({})", &day(2, 3)[..10])) && line.contains("$ cargo test --features gpu"), "{line}");
}

#[test]
fn a_long_session_loses_nothing_to_compaction() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("0badc0de-1111.jsonl");
    let mut text = String::new();
    for i in 0..120 {
        let message = if i % 2 == 0 {
            crate::provider::Message::user_text(format!("step {i}: tenure-marker-{i}-{}", 7919 * (i + 1)))
        } else {
            crate::provider::Message::assistant_text(format!("did step {i}; result tenure-marker-{i}-{}", 7919 * (i + 1)))
        };
        let record = crate::sessions::SessionRecord::Message { message, timestamp: day(1 + i / 20, i % 7) };
        text.push_str(&serde_json::to_string(&record).unwrap());
        text.push('\n');
    }
    std::fs::write(&log, text).unwrap();
    let corpus = Corpus { history: vec![(log.clone(), "0badc0de-1111".into())], ..Default::default() };
    let lost: Vec<usize> = (0..120)
        .filter(|i| {
            let (hits, _) = search::rank_corpus(&corpus, &format!("tenure-marker-{i}-{}", 7919 * (i + 1)), &Options { kinds: None, limit: 1, window: Window::default() });
            hits.first().map(|h| h.doc.id.clone()) != Some(super::history::id_of("0badc0de-1111", *i as u64 + 1))
        })
        .collect();
    eprintln!("compaction loss: {} of 120 messages not findable by id", lost.len());
    assert!(lost.is_empty(), "lost {lost:?}");
}
