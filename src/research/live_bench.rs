//! Live measure of WebSearch over a fixed query set
//! (`tests/fixtures/search_queries.json`). Ignored: it needs the network and
//! spends the free search tiers' allowance, so it only runs when asked for:
//!
//! `SEARCH_BENCH=tuning cargo test --lib live_search_bench -- --ignored --nocapture`
//!
//! `SEARCH_BENCH` is `tuning` (per-query lines) or `held-out` (totals only,
//! so nobody tunes to it); `SEARCH_BENCH_OUT` saves the raw outputs.
//! The rules were fixed before the first measurement: a result is on topic
//! when it is not a home, login, search or store page and every `topic`
//! pattern matches its title, URL or snippet. `good@5`: an on-topic result
//! in the top five; `p@5`: on-topic share of the top five; `primary@8`: a
//! non-home page of an authoritative host in the top eight.

use regex::RegexBuilder;
use serde_json::{json, Value};
use std::time::Instant;

fn matches(pattern: &str, text: &str) -> bool {
    RegexBuilder::new(pattern).case_insensitive(true).build().unwrap().is_match(text)
}

/// The (title, url, snippet) results of a WebSearch output.
fn results_of(output: &str) -> Vec<(String, String, String)> {
    let lines: Vec<&str> = output.lines().collect();
    let numbered = regex::Regex::new(r"^\d+\. (.*)").unwrap();
    let mut out = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        let (Some(title), Some(url)) = (numbered.captures(line), lines.get(i + 1).map(|l| l.trim())) else { continue };
        if !url.starts_with("http") {
            continue;
        }
        let snippet = lines.get(i + 2).map(|l| l.trim()).filter(|l| !l.starts_with("via ")).unwrap_or("");
        out.push((title[1].to_string(), url.to_string(), snippet.to_string()));
    }
    out
}

fn landing(url: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(url) else { return true };
    let segments: Vec<&str> = url.path().split('/').filter(|s| !s.is_empty() && !matches(r"^([a-z]{2}([-_][a-z]{2})?|index\.\w+|home)$", s)).collect();
    segments.is_empty() || (segments.len() == 1 && matches(r"^(login|signin|sign-in|search|store|new|app|apps|shop)$", segments[0]))
}

#[tokio::test]
#[ignore = "live network; see the module docs"]
async fn live_search_bench() {
    let set = std::env::var("SEARCH_BENCH").unwrap_or_else(|_| "tuning".into());
    let all: Vec<Value> = serde_json::from_str(include_str!("../../tests/fixtures/search_queries.json")).unwrap();
    let mut saved = String::new();
    let (mut n, mut good, mut precision, mut primary, mut none) = (0, 0, 0.0, 0, 0);
    let mut times = Vec::new();
    for (i, case) in all.iter().filter(|c| c["set"] == set.as_str()).enumerate() {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = crate::tools::tests::test_context(dir.path());
        ctx.session_id = format!("bench-{i}");
        let started = Instant::now();
        let out = crate::tools::web::web_search(&ctx, &json!({"query": case["query"]})).await.output;
        let secs = started.elapsed().as_secs_f64();
        let results = results_of(&out);
        let topics: Vec<&str> = case["topic"].as_array().unwrap().iter().map(|t| t.as_str().unwrap()).collect();
        let on: Vec<bool> = results
            .iter()
            .map(|(t, u, s)| !landing(u) && topics.iter().all(|p| matches(p, &format!("{t} {u} {s}"))))
            .collect();
        let hits = on.iter().take(5).filter(|o| **o).count();
        let first = results.iter().take(8).any(|(_, u, _)| !landing(u) && matches(case["primary"].as_str().unwrap(), &super::host_of(u)));
        n += 1;
        good += (hits > 0) as usize;
        precision += hits as f64 / 5.0;
        primary += first as usize;
        none += results.is_empty() as usize;
        times.push(secs);
        if set == "tuning" {
            let sources = out.lines().find(|l| l.starts_with("Sources:")).unwrap_or(out.lines().next().unwrap_or(""));
            println!("{hits}/5 {} {secs:5.2}s {} | {sources}", if first { "primary" } else { "   -   " }, case["query"].as_str().unwrap());
        }
        saved.push_str(&format!("{}\n", json!({"query": case["query"], "secs": secs, "hits": hits, "primary": first, "output": out})));
        // An agent reads between searches; a burst would measure rate limits.
        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
    }
    times.sort_by(|a, b| a.total_cmp(b));
    println!(
        "{set}: {n} queries, good@5 {good}, p@5 {:.2}, primary@8 {primary}, no results {none}, median {:.2}s, p90 {:.2}s, max {:.2}s",
        precision / n as f64,
        times[n / 2],
        times[(n * 9 / 10).min(n - 1)],
        times[n - 1]
    );
    if let Ok(path) = std::env::var("SEARCH_BENCH_OUT") {
        std::fs::write(path, saved).unwrap();
    }
}
