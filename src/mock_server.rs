//! A scriptable local model server for tests: replies in order from a script
//! (Anthropic-style SSE, HTTP errors with headers, streams cut off midway,
//! connections closed without a reply), then repeats the last reply.

use serde_json::{json, Value};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[derive(Clone, Debug)]
pub enum Reply {
    /// A complete streamed reply with this text.
    Text(String),
    /// A complete streamed reply that calls one tool.
    Tool { name: String, input: Value },
    /// A tool call whose arguments stop partway: the output limit was hit.
    CutOffTool { name: String, partial_json: String },
    /// An HTTP error status with extra headers and a body.
    Status { code: u16, headers: Vec<(String, String)>, body: String },
    /// Start streaming this text, then close the connection mid-response.
    DropMidStream(String),
    /// Accept the connection and close it without answering.
    Hangup,
    /// A 200 whose body is written in these pieces, each flushed and
    /// followed by `gap`, then the connection is closed. `content_type`
    /// `None` sends no Content-Type header.
    Chunks { content_type: Option<String>, pieces: Vec<Vec<u8>>, gap: std::time::Duration },
    /// A 200 that sends `head` once, then `piece` every `every` until the
    /// client goes away (a stream that never finishes: keep-alives only, or
    /// bytes trickling in).
    Trickle { content_type: String, head: Vec<u8>, piece: Vec<u8>, every: std::time::Duration },
}

pub struct MockServer {
    pub url: String,
    /// Requests received so far.
    pub hits: Arc<AtomicUsize>,
    /// Request bodies received (JSON), in order.
    pub bodies: Arc<Mutex<Vec<Value>>>,
    /// Compaction (summary) requests are answered with this instead of the
    /// script, so scripts only describe the agent's own turns.
    pub summary: Arc<Mutex<Reply>>,
    /// Summary requests received.
    pub summaries: Arc<AtomicUsize>,
    /// When set, picks the reply for a request from its body (None falls
    /// through to the script), so concurrent agents can each get their own.
    pub router: Router,
    /// Harness side calls (the auditor's pre-registered plan, the hidden
    /// rubric writer) are answered by the reply whose marker appears in the
    /// request's system prompt or first message, so scripts only describe
    /// the agents' own turns. Defaults: an empty plan and an empty rubric.
    pub side: Arc<Mutex<Vec<(String, Reply)>>>,
    /// Side calls received (kept out of `bodies`).
    pub side_hits: Arc<AtomicUsize>,
    pub side_bodies: Arc<Mutex<Vec<Value>>>,
}

fn side_reply(body: &Value, side: &Mutex<Vec<(String, Reply)>>) -> Option<Reply> {
    let system = body.get("system").map(|s| s.to_string()).unwrap_or_default();
    let first = body.get("messages").and_then(|m| m.get(0)).map(|m| m.to_string()).unwrap_or_default();
    side.lock().unwrap().iter().find(|(marker, _)| system.contains(marker.as_str()) || first.contains(marker.as_str())).map(|(_, r)| r.clone())
}

pub type Router = Arc<Mutex<Option<Box<dyn FnMut(&Value) -> Option<Reply> + Send>>>>;

fn is_summary_request(body: &Value) -> bool {
    let flattened = body.get("tools").is_none()
        && body.get("system").and_then(|v| v.as_str()).map(|s| s.contains("handoff notes")).unwrap_or(false);
    // A cache-sharing summary request: the history plus the instruction.
    let shared = body["messages"]
        .as_array()
        .and_then(|m| m.last())
        .map(|m| m.to_string().contains(crate::compaction::COMPACTION_OPEN))
        .unwrap_or(false);
    flattened || shared
}

fn sse(event: &Value) -> String {
    format!("event: {}\ndata: {}\n\n", event["type"].as_str().unwrap_or(""), event)
}

fn text_events(text: &str, complete: bool) -> String {
    let mut out = String::new();
    out.push_str(&sse(&json!({"type": "message_start", "message": {"model": "mock", "usage": {"input_tokens": 10}}})));
    out.push_str(&sse(&json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}})));
    out.push_str(&sse(&json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": text}})));
    if complete {
        out.push_str(&sse(&json!({"type": "content_block_stop", "index": 0})));
        out.push_str(&sse(&json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 5}})));
        out.push_str(&sse(&json!({"type": "message_stop"})));
    }
    out
}

fn tool_events(name: &str, input: &Value, n: usize) -> String {
    partial_tool_events(name, &input.to_string(), "tool_use", n)
}

fn partial_tool_events(name: &str, partial_json: &str, stop_reason: &str, n: usize) -> String {
    let mut out = String::new();
    out.push_str(&sse(&json!({"type": "message_start", "message": {"model": "mock", "usage": {"input_tokens": 10}}})));
    out.push_str(&sse(&json!({"type": "content_block_start", "index": 0, "content_block": {"type": "tool_use", "id": format!("toolu_{n}"), "name": name, "input": {}}})));
    out.push_str(&sse(&json!({"type": "content_block_delta", "index": 0, "delta": {"type": "input_json_delta", "partial_json": partial_json}})));
    out.push_str(&sse(&json!({"type": "content_block_stop", "index": 0})));
    out.push_str(&sse(&json!({"type": "message_delta", "delta": {"stop_reason": stop_reason}, "usage": {"output_tokens": 5}})));
    out.push_str(&sse(&json!({"type": "message_stop"})));
    out
}

async fn read_request(stream: &mut tokio::net::TcpStream) -> Option<Value> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let n = stream.read(&mut chunk).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&buf[..pos]).to_ascii_lowercase();
            let len = head
                .lines()
                .find_map(|l| l.strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap_or(0)))
                .unwrap_or(0);
            while buf.len() < pos + 4 + len {
                let n = stream.read(&mut chunk).await.ok()?;
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&chunk[..n]);
            }
            let body = &buf[pos + 4..(pos + 4 + len).min(buf.len())];
            return Some(serde_json::from_slice(body).unwrap_or(Value::Null));
        }
    }
}

/// Tests that free a port and later bind it again hold this for writing, so
/// no mock server can be handed that port in between (tests run in parallel).
pub static PORT_LOCK: tokio::sync::RwLock<()> = tokio::sync::RwLock::const_new(());

impl MockServer {
    /// Serve `script` on a random localhost port.
    pub async fn start(script: Vec<Reply>) -> Self {
        Self::start_with(Arc::new(Mutex::new(script.into()))).await
    }

    /// Serve from a shared queue the test can extend while it runs; when the
    /// queue holds one reply it is repeated forever.
    pub async fn start_with(queue: Arc<Mutex<std::collections::VecDeque<Reply>>>) -> Self {
        let listener = {
            let _bind = PORT_LOCK.read().await;
            TcpListener::bind("127.0.0.1:0").await.unwrap()
        };
        let url = format!("http://{}", listener.local_addr().unwrap());
        let hits = Arc::new(AtomicUsize::new(0));
        let bodies = Arc::new(Mutex::new(Vec::new()));
        let summary = Arc::new(Mutex::new(Reply::Text("## Goal\nMock summary of earlier work.".to_string())));
        let summaries = Arc::new(AtomicUsize::new(0));
        let router: Router = Arc::new(Mutex::new(None));
        let side = Arc::new(Mutex::new(vec![
            ("pre-registered audit plan".to_string(), Reply::Text("PLAN:\n- none | expect: nothing pre-registered".to_string())),
            (crate::autonomy::rubric::MARKER.to_string(), Reply::Text("RUBRIC:\n".to_string())),
        ]));
        let side_hits = Arc::new(AtomicUsize::new(0));
        let side_bodies = Arc::new(Mutex::new(Vec::new()));
        let (h, b, sm, sc, rt) = (hits.clone(), bodies.clone(), summary.clone(), summaries.clone(), router.clone());
        let (sd, sh, sb) = (side.clone(), side_hits.clone(), side_bodies.clone());
        tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else { break };
                let (h, b, queue, sm, sc, rt) = (h.clone(), b.clone(), queue.clone(), sm.clone(), sc.clone(), rt.clone());
                let (sd, sh, sb) = (sd.clone(), sh.clone(), sb.clone());
                tokio::spawn(async move {
                    let Some(body) = read_request(&mut stream).await else { return };
                    let summarize = is_summary_request(&body);
                    let sided = if summarize { None } else { side_reply(&body, &sd) };
                    let n = if sided.is_some() {
                        sb.lock().unwrap().push(body.clone());
                        sh.fetch_add(1, Ordering::SeqCst) + 1_000_000
                    } else {
                        h.fetch_add(1, Ordering::SeqCst) + 1
                    };
                    let routed = if summarize || sided.is_some() { sided } else { rt.lock().unwrap().as_mut().and_then(|route| route(&body)) };
                    if n < 1_000_000 {
                        b.lock().unwrap().push(body);
                    }
                    let reply = if summarize {
                        sc.fetch_add(1, Ordering::SeqCst);
                        Some(sm.lock().unwrap().clone())
                    } else if routed.is_some() {
                        routed
                    } else {
                        let mut q = queue.lock().unwrap();
                        if q.len() > 1 { q.pop_front() } else { q.front().cloned() }
                    };
                    let Some(reply) = reply else { return };
                    let sse_head = "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n";
                    let out = match reply {
                        Reply::Text(text) => format!("{sse_head}{}", text_events(&text, true)),
                        Reply::Tool { name, input } => format!("{sse_head}{}", tool_events(&name, &input, n)),
                        Reply::CutOffTool { name, partial_json } => {
                            format!("{sse_head}{}", partial_tool_events(&name, &partial_json, "max_tokens", n))
                        }
                        Reply::DropMidStream(text) => format!("{sse_head}{}", text_events(&text, false)),
                        Reply::Status { code, headers, body } => {
                            let mut head = format!("HTTP/1.1 {code} Error\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n", body.len());
                            for (k, v) in headers {
                                head.push_str(&format!("{k}: {v}\r\n"));
                            }
                            format!("{head}\r\n{body}")
                        }
                        Reply::Hangup => return,
                        Reply::Chunks { content_type, pieces, gap } => {
                            let mut head = "HTTP/1.1 200 OK\r\nconnection: close\r\n".to_string();
                            if let Some(kind) = content_type {
                                head.push_str(&format!("content-type: {kind}\r\n"));
                            }
                            head.push_str("\r\n");
                            if stream.write_all(head.as_bytes()).await.is_err() {
                                return;
                            }
                            for piece in pieces {
                                if stream.write_all(&piece).await.is_err() || stream.flush().await.is_err() {
                                    return;
                                }
                                if !gap.is_zero() {
                                    tokio::time::sleep(gap).await;
                                }
                            }
                            let _ = stream.shutdown().await;
                            return;
                        }
                        Reply::Trickle { content_type, head, piece, every } => {
                            let start = format!("HTTP/1.1 200 OK\r\ncontent-type: {content_type}\r\nconnection: close\r\n\r\n");
                            if stream.write_all(start.as_bytes()).await.is_err() || stream.write_all(&head).await.is_err() {
                                return;
                            }
                            loop {
                                tokio::time::sleep(every).await;
                                if stream.write_all(&piece).await.is_err() || stream.flush().await.is_err() {
                                    return;
                                }
                            }
                        }
                    };
                    let _ = stream.write_all(out.as_bytes()).await;
                    let _ = stream.shutdown().await;
                });
            }
        });
        Self { url, hits, bodies, summary, summaries, router, side, side_hits, side_bodies }
    }
}
