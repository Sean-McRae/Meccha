//! Plain timing benchmarks (no bench framework), ignored by default:
//! `cargo test --release -j 4 perf_ -- --ignored --nocapture --test-threads=1`
//! Each prints `PERF <what> <number> <unit>` lines on stderr.
//! `PERF_TREE=<dir>` points the Grep/Glob benchmark at a large tree; without
//! it a 20k-file tree is generated in a temporary directory.

use crate::agent::{estimate_tokens, Agent};
use crate::tools::AppState;
use crate::provider::{Block, Message};
use serde_json::json;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1e3
}

/// Median of `runs` timings of `f`.
fn time<T>(runs: usize, mut f: impl FnMut() -> T) -> Duration {
    let mut times: Vec<Duration> = (0..runs.max(1))
        .map(|_| {
            let start = Instant::now();
            std::hint::black_box(f());
            start.elapsed()
        })
        .collect();
    times.sort();
    times[times.len() / 2]
}

/// Resident and peak memory of this process, in MB.
pub(crate) fn rss_mb() -> (f64, f64) {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let field = |name: &str| {
        status
            .lines()
            .find(|l| l.starts_with(name))
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|v| v.parse::<f64>().ok())
            .map(|kb| kb / 1024.0)
            .unwrap_or(0.0)
    };
    (field("VmRSS:"), field("VmHWM:"))
}

/// A long tool-loop history: `turns` Bash calls, each with an output of
/// `output_bytes`, and every 50th turn one large output.
pub(crate) fn long_history(turns: usize, output_bytes: usize) -> Vec<Message> {
    let line = "test result: ok. 120 passed; 0 failed; 0 ignored; finished in 0.42s\n";
    let body = line.repeat(output_bytes / line.len() + 1);
    let big = line.repeat(200_000 / line.len());
    let mut messages = vec![Message::user_text("Run the whole test suite and fix every failure.")];
    for i in 0..turns {
        messages.push(Message::assistant_blocks(vec![
            Block::Text { text: format!("Running step {i} of the suite.") },
            Block::ToolUse { id: format!("toolu_{i}"), name: "Bash".into(), input: json!({"command": format!("cargo test --package core step_{i}"), "description": "Run tests"}) },
        ]));
        let content = if i % 50 == 49 { big.clone() } else { body[..output_bytes].to_string() };
        messages.push(Message::user_blocks(vec![Block::ToolResult { tool_use_id: format!("toolu_{i}"), content, is_error: false }]));
    }
    messages
}

fn agent(dir: &Path, context_window: usize) -> Agent {
    let runtime = crate::tools::tests::test_runtime(dir, "http://127.0.0.1:9", context_window, usize::MAX);
    Agent::build(
        runtime.clone(),
        runtime.permissions.clone(),
        Arc::new(AppState::default()),
        None,
        "perf-session".to_string(),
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
    )
}

/// What one model request costs to build and serialize, as the history grows.
#[test]
#[ignore]
fn perf_request_build_and_serialize() {
    let dir = tempfile::tempdir().unwrap();
    for (turns, output) in [(100, 2_000), (1_000, 2_000), (3_000, 4_000)] {
        let mut agent = agent(dir.path(), 1_000_000);
        agent.messages = long_history(turns, output);
        let history_bytes: usize = serde_json::to_string(&agent.messages).unwrap().len();
        let build = time(5, || agent.build_request());
        let request = agent.build_request();
        let provider = &agent.runtime.provider;
        let body = time(5, || provider.request_body(&request));
        let bytes = time(5, || serde_json::to_vec(&provider.request_body(&request)).unwrap().len());
        let sent = serde_json::to_vec(&provider.request_body(&request)).unwrap().len();
        let estimate = time(5, || agent.estimate_request_tokens());
        eprintln!(
            "PERF request history={:>5} msgs {:>7.1} MB  build_request {:>7.2} ms  body {:>7.2} ms  build+body+serialize {:>7.2} ms  estimate {:>6.2} ms  sent {:.1} MB",
            agent.messages.len(),
            history_bytes as f64 / 1e6,
            ms(build),
            ms(body),
            ms(build) + ms(bytes),
            ms(estimate),
            sent as f64 / 1e6,
        );
    }
}

/// The stable prefix every request re-sends: tool schemas and system prompt.
#[test]
#[ignore]
fn perf_prompt_prefix_size() {
    let dir = tempfile::tempdir().unwrap();
    let agent = agent(dir.path(), 200_000);
    let tools = agent.tool_definitions();
    let tools_json = serde_json::to_string(&tools).unwrap();
    eprintln!("PERF prefix tools {} defs {} bytes ~{} tokens", tools.len(), tools_json.len(), tools_json.len() / 4);
    let mut by_size: Vec<(usize, String)> = tools.iter().map(|t| (serde_json::to_string(t).unwrap().len(), t.name.clone())).collect();
    by_size.sort_by(|a, b| b.0.cmp(&a.0));
    for (size, name) in by_size.iter().take(8) {
        eprintln!("PERF prefix   tool {name:<14} {size} bytes");
    }
    // The real system prompt for this repository's checkout.
    let cwd = std::env::current_dir().unwrap();
    let loaded = crate::context::load_context(&crate::context::LoadOptions {
        cwd: cwd.clone(),
        add_dirs: vec![],
        sources: crate::context::SettingSources { user: false, project: true, local: true },
        settings_override: None,
        agents_json: None,
        plugin_dirs: vec![],
        mcp_configs: vec![],
        bare: false,
        trust: Some(true),
    });
    let system = crate::context::build_system_prompt(&crate::context::PromptContext {
        loaded: &loaded,
        cwd: &cwd,
        model: "mock",
        base_system_prompt: None,
        append_system_prompt: None,
        auto_verify: true,
        memory_extra: None,
    });
    eprintln!("PERF prefix system prompt {} bytes ~{} tokens (memory {} bytes)", system.len(), system.len() / 4, loaded.memory.len());
    let tool_defs_time = time(50, crate::tools::builtin_tool_defs);
    let agent_defs_time = time(50, || agent.tool_definitions());
    eprintln!("PERF prefix builtin_tool_defs {:.3} ms  Agent::tool_definitions {:.3} ms", ms(tool_defs_time), ms(agent_defs_time));
    let turn = agent.turn_context();
    eprintln!("PERF prefix turn context {} bytes", turn.len());
}

/// Session logs: appending as a session runs, loading, listing.
#[test]
#[ignore]
fn perf_session_save_load() {
    let dir = tempfile::tempdir().unwrap();
    std::env::set_var("MECCHA_CONFIG_DIR", dir.path().join("config"));
    let cwd = dir.path().join("proj");
    std::fs::create_dir_all(&cwd).unwrap();
    let history = long_history(2_500, 4_000);
    let mut store = crate::sessions::SessionStore::create(&cwd, "mock", None, None, None).unwrap();
    let start = Instant::now();
    for message in &history {
        store.append_message(message).unwrap();
    }
    let append = start.elapsed();
    // Three compactions' worth of snapshots of the whole history.
    let start = Instant::now();
    for _ in 0..3 {
        store.save_snapshot(&history).unwrap();
    }
    let snapshot = start.elapsed() / 3;
    let size = std::fs::metadata(&store.path).unwrap().len();
    let load = time(3, || crate::sessions::SessionStore::open(&cwd, store.id()).unwrap().1.len());
    let list = time(3, || crate::sessions::list_sessions(Some(&cwd)).unwrap().len());
    let latest = time(3, || crate::sessions::SessionStore::latest(&cwd).unwrap().map(|s| s.1.len()));
    eprintln!(
        "PERF session {} msgs file {:.1} MB  append {:.3} ms/msg  snapshot {:.1} ms  open {:.1} ms  list {:.1} ms  latest {:.1} ms",
        history.len(),
        size as f64 / 1e6,
        ms(append) / history.len() as f64,
        ms(snapshot),
        ms(load),
        ms(list),
        ms(latest),
    );
    std::env::remove_var("MECCHA_CONFIG_DIR");
}

/// Compaction's local work (the model call aside) on a long history.
#[test]
#[ignore]
fn perf_compaction_local_work() {
    let history = long_history(3_000, 4_000);
    let tail = time(5, || crate::compaction::tail_start(&history, 40_000));
    let transcript = time(3, || crate::compaction::transcript(&history, history.len(), 600_000).len());
    let mask = time(3, || {
        let mut copy = history.clone();
        crate::compaction::mask_old_observations(&mut copy, 5_000)
    });
    let clone = time(3, || history.clone().len());
    let estimate = time(5, || estimate_tokens("", &history));
    eprintln!(
        "PERF compaction {} msgs  tail_start {:.2} ms  transcript {:.2} ms  mask(+clone) {:.2} ms  clone {:.2} ms  estimate_tokens {:.2} ms",
        history.len(),
        ms(tail),
        ms(transcript),
        ms(mask),
        ms(clone),
        ms(estimate)
    );
}

/// Memory held by a long session's history and the requests built from it.
#[test]
#[ignore]
fn perf_memory_long_history() {
    let dir = tempfile::tempdir().unwrap();
    let (rss0, _) = rss_mb();
    let mut agent = agent(dir.path(), 1_000_000);
    agent.messages = long_history(3_000, 4_000);
    let (rss1, _) = rss_mb();
    for _ in 0..20 {
        let request = agent.build_request();
        let body = serde_json::to_vec(&agent.runtime.provider.request_body(&request)).unwrap();
        std::hint::black_box(body.len());
    }
    let (rss2, peak) = rss_mb();
    eprintln!(
        "PERF memory start {rss0:.0} MB  with 6k-message history {rss1:.0} MB  after 20 requests {rss2:.0} MB  peak {peak:.0} MB"
    );
}

fn make_tree(root: &Path, files: usize) {
    let words = ["fn", "let", "mut", "struct", "impl", "pub", "use", "return", "match", "value", "config", "parse"];
    let exts = ["rs", "py", "ts", "md", "json", "go"];
    for i in 0..files {
        let dir = root.join(format!("pkg{:02}/mod{:02}", i / 5_000, (i / 100) % 50));
        if i % 100 == 0 {
            std::fs::create_dir_all(&dir).unwrap();
        }
        let mut text = String::new();
        for l in 0..30 {
            for w in 0..6 {
                text.push_str(words[(i + l * 7 + w) % words.len()]);
                text.push(' ');
            }
            text.push('\n');
        }
        if i % 997 == 0 {
            text.push_str("// NEEDLE_UNIQUE_MARKER found here\n");
        }
        std::fs::write(dir.join(format!("file{:03}.{}", i % 100, exts[i % exts.len()])), text).unwrap();
    }
}

/// Grep and Glob over a large tree (`PERF_TREE`, or 20k generated files).
#[tokio::test]
#[ignore]
async fn perf_grep_glob_large_tree() {
    let tmp = tempfile::tempdir().unwrap();
    let root = match std::env::var("PERF_TREE") {
        Ok(path) if !path.is_empty() => std::path::PathBuf::from(path),
        _ => {
            make_tree(tmp.path(), 20_000);
            tmp.path().to_path_buf()
        }
    };
    let ctx = crate::tools::tests::test_context(&root);
    let cases = [
        ("Grep files rare", "Grep", json!({"pattern": "NEEDLE_UNIQUE_MARKER"})),
        ("Grep content rare", "Grep", json!({"pattern": "NEEDLE_UNIQUE_MARKER", "output_mode": "content"})),
        ("Grep content common", "Grep", json!({"pattern": "struct impl", "output_mode": "content"})),
        ("Grep count common", "Grep", json!({"pattern": "fn", "output_mode": "count"})),
        ("Grep type=rust rare", "Grep", json!({"pattern": "NEEDLE_UNIQUE_MARKER", "type": "rust"})),
        ("Glob **/*.rs", "Glob", json!({"pattern": "**/*.rs"})),
        ("Glob *.md", "Glob", json!({"pattern": "*.md"})),
        ("Glob **/mod07/*.py", "Glob", json!({"pattern": "**/mod07/*.py"})),
    ];
    // One warm-up so every case reads from the page cache.
    let _ = crate::tools::execute_tool(&ctx, "Grep", &json!({"pattern": "NEEDLE_UNIQUE_MARKER"})).await;
    for (name, tool, input) in cases {
        let start = Instant::now();
        let out = crate::tools::execute_tool(&ctx, tool, &input).await;
        let took = start.elapsed();
        let first = out.output.lines().last().unwrap_or("").chars().take(70).collect::<String>();
        eprintln!("PERF tree {name:<22} {:>8.1} ms  {} bytes  {}", ms(took), out.output.len(), first);
    }
}
