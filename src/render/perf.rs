//! Render cost of a long streamed reply. Plain timing, no bench framework:
//! `cargo test --release -j 4 render::perf -- --ignored --nocapture`
//! (stdout carries terminal output; the numbers go to stderr).

use super::*;
use std::time::Instant;

/// A long Markdown reply split into ~4-character tokens, by section, so a
/// slow construct shows up on its own line of the report.
pub(crate) fn sections() -> Vec<(&'static str, String)> {
    let words = ["render", "the", "stream", "token", "**bold**", "value", "`code`", "parser", "and", "buffer"];
    let word = |i: usize| words[i % words.len()];
    let mut prose = String::new();
    for p in 0..40 {
        let line: Vec<&str> = (0..80).map(|i| word(i + p)).collect();
        prose.push_str(&line.join(" "));
        prose.push_str("\n\n");
    }
    let mut list = String::new();
    for i in 0..200 {
        list.push_str(&format!("- item {i}: {} {} {}\n", word(i), word(i + 1), word(i + 2)));
    }
    let mut code = String::from("```rust\n");
    for i in 0..400 {
        code.push_str(&format!("    let value_{i} = buffer.get({i}).map(|v| v * 2).unwrap_or(0); // note\n"));
    }
    code.push_str("```\n");
    let mut table = String::from("| name | kind | size | note |\n| --- | --- | ---: | --- |\n");
    for i in 0..60 {
        table.push_str(&format!("| file_{i}.rs | source | {} | {} {} |\n", i * 37, word(i), word(i + 3)));
    }
    table.push('\n');
    let long: Vec<&str> = (0..3000).map(word).collect();
    let long = format!("{}\n", long.join(" "));
    vec![("prose (40 paragraphs)", prose), ("list (200 items)", list), ("code (400 lines)", code), ("table (60 rows)", table), ("one 3000-word line", long)]
}

pub(crate) fn tokens(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for ch in text.chars() {
        cur.push(ch);
        if cur.len() >= 4 && (ch == ' ' || ch == '\n') {
            out.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn ui(sink: Sink) -> InteractiveUi {
    InteractiveUi::with_sink(
        RenderOptions {
            format: OutputFormat::Text,
            include_partial: false,
            verbose: false,
            interactive: true,
            color: true,
            cwd: PathBuf::from("/w"),
        },
        sink,
    )
}

/// Per token: feed it, then build the live region as `refresh_live` does
/// on every delta (and on every 50 ms tick).
#[test]
#[ignore]
fn perf_render_streamed_reply() {
    let mut total_tokens = 0usize;
    let mut total = Duration::ZERO;
    for (name, text) in sections() {
        let toks = tokens(&text);
        let mut ui = ui(Sink::Buffer { rows: Vec::new(), seq: 0, width: 100 });
        let start = Instant::now();
        for tok in &toks {
            ui.handle_event(AgentEvent::TextDelta(tok.clone()));
            let rows = ui.live_rows(100, 50, &[]);
            std::hint::black_box(rows);
        }
        ui.end_text();
        let took = start.elapsed();
        total += took;
        total_tokens += toks.len();
        eprintln!(
            "PERF render {name:<24} {:>6} tokens  {:>8.1} us/token  {:>8.1} ms",
            toks.len(),
            took.as_secs_f64() * 1e6 / toks.len() as f64,
            took.as_secs_f64() * 1e3
        );
    }
    eprintln!(
        "PERF render total {total_tokens} tokens {:.1} us/token {:.1} ms",
        total.as_secs_f64() * 1e6 / total_tokens as f64,
        total.as_secs_f64() * 1e3
    );
}

/// The same stream through the whole terminal path (`refresh_live`, the
/// live region's diff and paint) into stdout; run with stdout sent to
/// /dev/null.
#[test]
#[ignore]
fn perf_render_streamed_reply_to_terminal() {
    crate::input::begin_live_region();
    let text: String = sections().into_iter().map(|(_, t)| t).collect();
    let toks = tokens(&text);
    let mut ui = ui(Sink::Terminal);
    let start = Instant::now();
    for tok in &toks {
        ui.handle_event(AgentEvent::TextDelta(tok.clone()));
        ui.refresh_live();
    }
    ui.finish();
    let took = start.elapsed();
    eprintln!(
        "PERF render-terminal {} tokens {:.1} us/token {:.1} ms",
        toks.len(),
        took.as_secs_f64() * 1e6 / toks.len() as f64,
        took.as_secs_f64() * 1e3
    );
}

/// Where one preview of a long partial line spends its time.
#[test]
#[ignore]
fn perf_render_long_line_breakdown() {
    let words = ["render", "the", "stream", "token", "**bold**", "value", "`code`", "parser", "and", "buffer"];
    let line: Vec<&str> = (0..3000).map(|i| words[i % words.len()]).collect();
    let line = line.join(" ");
    let runs = 20;
    let t = |f: &mut dyn FnMut()| {
        let start = Instant::now();
        for _ in 0..runs {
            f();
        }
        start.elapsed().as_secs_f64() * 1e3 / runs as f64
    };
    let closed = close_inline(&line);
    let chars = parse_inline(&closed, Style::default());
    let wrapped = wrap_styled(&chars, 96);
    let close_ms = t(&mut || {
        std::hint::black_box(close_inline(&line));
    });
    let parse_ms = t(&mut || {
        std::hint::black_box(parse_inline(&closed, Style::default()));
    });
    let wrap_ms = t(&mut || {
        std::hint::black_box(wrap_styled(&chars, 96));
    });
    let paint_ms = t(&mut || {
        for row in &wrapped {
            std::hint::black_box(render_styled(row, true));
        }
    });
    let md = Markdown::new(100, true);
    let preview_ms = t(&mut || {
        std::hint::black_box(md.preview(&line));
    });
    eprintln!(
        "PERF long-line {} chars {} rows: close_inline {close_ms:.2} ms  parse_inline {parse_ms:.2} ms  wrap {wrap_ms:.2} ms  paint {paint_ms:.2} ms  whole preview {preview_ms:.2} ms",
        line.len(),
        wrapped.len()
    );
}

fn cpu_secs() -> f64 {
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) };
    let t = |tv: libc::timeval| tv.tv_sec as f64 + tv.tv_usec as f64 / 1e6;
    t(usage.ru_utime) + t(usage.ru_stime)
}

/// Serve one streamed reply of `tokens` text deltas, `gap` apart.
async fn paced_sse_server(tokens: usize, gap: Duration) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 65536];
                loop {
                    let n = stream.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&buf[..pos]).to_ascii_lowercase();
                        let len: usize = head.lines().find_map(|l| l.strip_prefix("content-length:")).and_then(|v| v.trim().parse().ok()).unwrap_or(0);
                        if buf.len() >= pos + 4 + len {
                            break;
                        }
                    }
                }
                let sse = |v: serde_json::Value| format!("event: {}\ndata: {}\n\n", v["type"].as_str().unwrap_or(""), v);
                let mut head = String::from("HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n");
                head.push_str(&sse(serde_json::json!({"type": "message_start", "message": {"model": "mock", "usage": {"input_tokens": 10}}})));
                head.push_str(&sse(serde_json::json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}})));
                let _ = stream.write_all(head.as_bytes()).await;
                for i in 0..tokens {
                    let text = if i % 15 == 14 { "word\n" } else { "word " };
                    let event = sse(serde_json::json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": text}}));
                    let _ = stream.write_all(event.as_bytes()).await;
                    tokio::time::sleep(gap).await;
                }
                let mut tail = sse(serde_json::json!({"type": "content_block_stop", "index": 0}));
                tail.push_str(&sse(serde_json::json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 5}})));
                tail.push_str(&sse(serde_json::json!({"type": "message_stop"})));
                let _ = stream.write_all(tail.as_bytes()).await;
                let _ = stream.shutdown().await;
            });
        }
    });
    url
}

/// CPU per streamed token through each stage: the provider's SSE parsing
/// alone, then through the event channel into the interactive renderer
/// (events handled, live region drawn to stdout). Run with stdout sent to
/// /dev/null.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore]
async fn perf_stream_pipeline() {
    let tokens = 2_000;
    let gap = Duration::from_millis(2);
    let config = crate::config::ProviderConfig {
        protocol: crate::config::Protocol::Anthropic,
        model: "mock".into(),
        auth: Some("none".into()),
        ..Default::default()
    };
    let request = crate::provider::ChatRequest::new("mock", "system", vec![crate::provider::Message::user_text("hi")], vec![], 1024);
    // The floor: the same bytes read off the socket and dropped.
    {
        let url = paced_sse_server(tokens, gap).await;
        let c0 = cpu_secs();
        let t0 = Instant::now();
        let response = reqwest::Client::new().post(&url).body("{}").send().await.unwrap();
        let mut stream = response.bytes_stream();
        let mut decoder = crate::provider::SseDecoder::default();
        let mut events = 0usize;
        use futures_util::StreamExt as _;
        while let Some(chunk) = stream.next().await {
            events += decoder.push(&chunk.unwrap()).len();
        }
        let cpu = cpu_secs() - c0;
        eprintln!(
            "PERF pipeline {:<20} {tokens} tokens over {:.2} s: {:.1} us CPU/token ({events} events)",
            "http + SSE decode",
            t0.elapsed().as_secs_f64(),
            cpu * 1e6 / tokens as f64
        );
    }
    for stage in ["provider only", "provider + renderer"] {
        let url = paced_sse_server(tokens, gap).await;
        let client = crate::provider::ProviderClient::new(crate::config::ProviderConfig { base_url: url, ..config.clone() }).unwrap();
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<AgentEvent>();
        let render = stage != "provider only";
        let renderer = render.then(|| {
            crate::input::begin_live_region();
            tokio::spawn(render_interactive_events(
                rx,
                RenderOptions { format: OutputFormat::Text, include_partial: false, verbose: false, interactive: true, color: true, cwd: PathBuf::from("/w") },
            ))
        });
        let c0 = cpu_secs();
        let t0 = Instant::now();
        let on_delta = |delta: crate::provider::Delta| {
            if let crate::provider::Delta::Text(text) = delta {
                let _ = tx.send(AgentEvent::TextDelta(text));
            }
        };
        client.stream(&request, &on_delta).await.unwrap();
        let mut result = crate::agent::TurnResult::new("perf", "success", false);
        result.result = String::new();
        let _ = tx.send(AgentEvent::Result(result));
        drop(tx);
        if let Some(handle) = renderer {
            let _ = handle.await;
        }
        let wall = t0.elapsed();
        let cpu = cpu_secs() - c0;
        eprintln!(
            "PERF pipeline {stage:<20} {tokens} tokens over {:.2} s: {:.1} us CPU/token",
            wall.as_secs_f64(),
            cpu * 1e6 / tokens as f64
        );
    }
}

/// Memory the subagent session screens hold over a long run: every
/// subagent gets one, and each keeps its whole event stream.
#[test]
#[ignore]
fn perf_subagent_screens_memory() {
    screen::configure(&RenderOptions {
        format: OutputFormat::Text,
        include_partial: false,
        verbose: false,
        interactive: true,
        color: true,
        cwd: PathBuf::from("/w"),
    });
    let output: String = (0..400).map(|i| format!("line {i:04} of a tool output that fills the screen\n")).collect();
    let (rss0, _) = crate::perf_tests::rss_mb();
    let agents = 200;
    let t0 = Instant::now();
    for a in 0..agents {
        let id = format!("perf-agent-{a}");
        let screen = screen::start(&id, "look into it").expect("screens are on");
        let mut screen = screen.lock().unwrap();
        for call in 0..30 {
            let tool_id = format!("t{call}");
            screen.feed(AgentEvent::TextDelta("Reading the next file to see how it fits.\n".into()));
            screen.feed(AgentEvent::ToolStart { id: tool_id.clone(), name: "Read".into(), input: serde_json::json!({"file_path": format!("/w/src/f{call}.rs")}) });
            screen.feed(AgentEvent::ToolResult { tool_use_id: tool_id, name: "Read".into(), output: output.clone(), is_error: false });
        }
        screen.end(screen::Ending::Finished { ok: true });
    }
    let (rss1, hwm) = crate::perf_tests::rss_mb();
    eprintln!(
        "PERF screens {agents} ended subagents x 30 calls x {} KB: {:.1} s, RSS {:.0} -> {:.0} MB ({:.2} MB each), peak {:.0} MB, registered {}",
        output.len() / 1024,
        t0.elapsed().as_secs_f64(),
        rss0,
        rss1,
        (rss1 - rss0) / agents as f64,
        hwm,
        (0..agents).filter(|a| screen::get(&format!("perf-agent-{a}")).is_some()).count()
    );
}
