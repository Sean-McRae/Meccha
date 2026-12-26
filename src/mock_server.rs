//! A scriptable local model server for tests: replies in order from a script
//! (Anthropic-style or OpenAI-style SSE, HTTP errors with headers, streams
//! cut off midway, connections closed without a reply), then repeats the
//! last reply. Fixed JSON answers can be routed by path (`/v1/models`,
//! `/props`) for probe tests; every request's method and path is recorded.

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
    /// A text that stops partway: the output limit was hit.
    CutOffText(String),
    /// Nothing but signed thought, its text not shown, up to the output limit.
    Thought { signature: String },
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
    /// Takes the request, answers after `open` (`None`: never), sends each
    /// piece after its pause, and then nothing: the connection stays open.
    Paced { open: Option<std::time::Duration>, pieces: Vec<(std::time::Duration, String)> },
    /// An OpenAI-style streamed reply (`chat.completion.chunk` events).
    OpenAi(OpenAiReply),
}

/// An OpenAI-style streamed reply: reasoning in a named delta field (or
/// `reasoning_details`), content deltas, tool calls whose arguments arrive
/// in pieces, and a usage chunk after the finish reason.
#[derive(Clone, Debug, Default)]
pub struct OpenAiReply {
    /// (field, deltas): `reasoning_content`, `reasoning` or `thinking`.
    pub reasoning: Option<(String, Vec<String>)>,
    /// Sent once as the delta's `reasoning_details`.
    pub reasoning_details: Option<Value>,
    pub content: Vec<String>,
    /// (id, name, argument pieces).
    pub tool_calls: Vec<(String, String, Vec<String>)>,
    pub finish_reason: String,
    /// Sent in a chunk of its own after the finish reason.
    pub usage: Option<Value>,
    /// llama.cpp's `timings`, on the final chunk.
    pub timings: Option<Value>,
}

impl OpenAiReply {
    pub fn text(text: &str) -> OpenAiReply {
        OpenAiReply { content: vec![text.to_string()], finish_reason: "stop".into(), ..Default::default() }
    }

    pub fn tool(id: &str, name: &str, arguments: &str) -> OpenAiReply {
        // Split the arguments in three, as servers stream them.
        let chars: Vec<char> = arguments.chars().collect();
        let third = (chars.len() / 3).max(1);
        let pieces: Vec<String> = chars.chunks(third).map(|c| c.iter().collect()).collect();
        OpenAiReply { tool_calls: vec![(id.into(), name.into(), pieces)], finish_reason: "tool_calls".into(), ..Default::default() }
    }

    pub fn reasoning(mut self, field: &str, text: &str) -> OpenAiReply {
        let mid = text.char_indices().nth(text.chars().count() / 2).map(|(i, _)| i).unwrap_or(0);
        self.reasoning = Some((field.into(), vec![text[..mid].to_string(), text[mid..].to_string()]));
        self
    }

    pub fn and_tool(mut self, id: &str, name: &str, arguments: &str) -> OpenAiReply {
        self.tool_calls.push((id.into(), name.into(), vec![arguments.to_string()]));
        self.finish_reason = "tool_calls".into();
        self
    }

    pub fn usage(mut self, prompt: u64, completion: u64) -> OpenAiReply {
        self.usage = Some(json!({"prompt_tokens": prompt, "completion_tokens": completion, "total_tokens": prompt + completion}));
        self
    }
}

fn openai_events(reply: &OpenAiReply) -> String {
    let chunk = |delta: Value, finish: Value| {
        let event = json!({"id": "chatcmpl-mock", "object": "chat.completion.chunk", "model": "mock", "choices": [{"index": 0, "delta": delta, "finish_reason": finish}]});
        format!("data: {event}\n\n")
    };
    let mut out = chunk(json!({"role": "assistant", "content": ""}), Value::Null);
    if let Some((field, deltas)) = &reply.reasoning {
        for d in deltas {
            out.push_str(&chunk(json!({ field.as_str(): d }), Value::Null));
        }
    }
    if let Some(details) = &reply.reasoning_details {
        out.push_str(&chunk(json!({"reasoning_details": details}), Value::Null));
    }
    for d in &reply.content {
        out.push_str(&chunk(json!({"content": d}), Value::Null));
    }
    for (index, (id, name, pieces)) in reply.tool_calls.iter().enumerate() {
        out.push_str(&chunk(json!({"tool_calls": [{"index": index, "id": id, "type": "function", "function": {"name": name, "arguments": ""}}]}), Value::Null));
        for piece in pieces {
            out.push_str(&chunk(json!({"tool_calls": [{"index": index, "function": {"arguments": piece}}]}), Value::Null));
        }
    }
    let mut last = json!({"id": "chatcmpl-mock", "object": "chat.completion.chunk", "model": "mock", "choices": [{"index": 0, "delta": {}, "finish_reason": reply.finish_reason}]});
    if let Some(timings) = &reply.timings {
        last["timings"] = timings.clone();
    }
    out.push_str(&format!("data: {last}\n\n"));
    if let Some(usage) = &reply.usage {
        let event = json!({"id": "chatcmpl-mock", "object": "chat.completion.chunk", "model": "mock", "choices": [], "usage": usage});
        out.push_str(&format!("data: {event}\n\n"));
    }
    out.push_str("data: [DONE]\n\n");
    out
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
    /// Fixed JSON answers by path (any method), checked before the script.
    pub routes: Arc<Mutex<std::collections::HashMap<String, (u16, String)>>>,
    /// `METHOD /path` of every request, in order.
    pub paths: Arc<Mutex<Vec<String>>>,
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
    let system = body
        .get("system")
        .and_then(|v| v.as_str())
        .or_else(|| body.get("messages").and_then(|m| m.get(0)).filter(|m| m["role"] == "system").and_then(|m| m["content"].as_str()));
    let flattened = body.get("tools").is_none() && system.map(|s| s.contains("handoff notes")).unwrap_or(false);
    // A cache-sharing summary request: the history plus the instruction.
    let last = body["messages"].as_array().and_then(|m| m.last()).map(|m| m.to_string()).unwrap_or_default();
    flattened || last.contains(crate::compaction::COMPACTION_OPEN)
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

fn thought_events(signature: &str) -> String {
    [
        json!({"type": "message_start", "message": {"model": "mock", "usage": {"input_tokens": 10}}}),
        json!({"type": "content_block_start", "index": 0, "content_block": {"type": "thinking", "thinking": "", "signature": ""}}),
        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "thinking_delta", "thinking": ""}}),
        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "signature_delta", "signature": signature}}),
        json!({"type": "content_block_stop", "index": 0}),
        json!({"type": "message_delta", "delta": {"stop_reason": "max_tokens"}, "usage": {"output_tokens": 5}}),
        json!({"type": "message_stop"}),
    ].iter().map(sse).collect()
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

/// The request line (`POST /v1/messages`) and the JSON body (Null when
/// there is none).
async fn read_request(stream: &mut tokio::net::TcpStream) -> Option<(String, Value)> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let n = stream.read(&mut chunk).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let head_raw = String::from_utf8_lossy(&buf[..pos]).to_string();
            let line = head_raw.lines().next().unwrap_or("").split_whitespace().take(2).collect::<Vec<_>>().join(" ");
            let head = head_raw.to_ascii_lowercase();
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
            return Some((line, serde_json::from_slice(body).unwrap_or(Value::Null)));
        }
    }
}

static GIVEN: Mutex<std::collections::BTreeSet<u16>> = Mutex::new(std::collections::BTreeSet::new());

/// What `bind` binds, at a port that no server of this test run had before.
/// The program remembers much by a server's address (an open circuit, what it
/// refuses, how slow its line is). That is right for one server, and wrong
/// for two tests whose servers were given the same port one after the other.
pub fn own_port<T>(mut bind: impl FnMut() -> T, port: impl Fn(&T) -> u16) -> T {
    // Those turned down stay bound for now, or the system gives them again.
    let mut had = Vec::new();
    loop {
        let bound = bind();
        if GIVEN.lock().unwrap().insert(port(&bound)) {
            return bound;
        }
        had.push(bound);
    }
}

/// A listener for a server of a test's own, at such a port.
pub fn listener() -> TcpListener {
    listener_at(|| std::net::TcpListener::bind("127.0.0.1:0").unwrap())
}

fn listener_at(bind: impl FnMut() -> std::net::TcpListener) -> TcpListener {
    let bound = own_port(bind, |l| l.local_addr().unwrap().port());
    bound.set_nonblocking(true).unwrap();
    TcpListener::from_std(bound).unwrap()
}

/// A port where connections are refused until a server comes back on it. The
/// socket is bound but not listening: the OS refuses connections and gives
/// the port to nobody else, so tests running in parallel need no lock.
pub struct DeadPort {
    socket: tokio::net::TcpSocket,
    pub addr: std::net::SocketAddr,
}

impl DeadPort {
    pub fn reserve() -> DeadPort {
        let bind = || {
            let socket = tokio::net::TcpSocket::new_v4().unwrap();
            socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
            socket
        };
        let socket = own_port(bind, |s| s.local_addr().unwrap().port());
        let addr = socket.local_addr().unwrap();
        DeadPort { socket, addr }
    }

    /// Start accepting connections on the port.
    pub fn revive(self) -> TcpListener {
        self.socket.listen(16).unwrap()
    }
}

impl MockServer {
    /// Serve `script` on a random localhost port.
    pub async fn start(script: Vec<Reply>) -> Self {
        Self::start_with(Arc::new(Mutex::new(script.into()))).await
    }

    /// Serve from a shared queue the test can extend while it runs; when the
    /// queue holds one reply it is repeated forever.
    pub async fn start_with(queue: Arc<Mutex<std::collections::VecDeque<Reply>>>) -> Self {
        Self::serve(listener(), queue)
    }

    fn serve(listener: TcpListener, queue: Arc<Mutex<std::collections::VecDeque<Reply>>>) -> Self {
        let url = format!("http://{}", listener.local_addr().unwrap());
        let hits = Arc::new(AtomicUsize::new(0));
        let bodies = Arc::new(Mutex::new(Vec::new()));
        let summary = Arc::new(Mutex::new(Reply::Text("## Goal\nMock summary of earlier work.".to_string())));
        let summaries = Arc::new(AtomicUsize::new(0));
        let router: Router = Arc::new(Mutex::new(None));
        let routes: Arc<Mutex<std::collections::HashMap<String, (u16, String)>>> = Arc::new(Mutex::new(Default::default()));
        let paths = Arc::new(Mutex::new(Vec::new()));
        let (ro, pa) = (routes.clone(), paths.clone());
        let side = Arc::new(Mutex::new(vec![
            ("pre-registered audit plan".to_string(), Reply::Text("PLAN:\n- none | expect: nothing pre-registered".to_string())),
            // A test about parts puts its own answer first.
            ("which pieces of it can be made at the same time".to_string(), Reply::Text(r#"{"pieces": []}"#.to_string())),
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
                let (ro, pa) = (ro.clone(), pa.clone());
                let (sd, sh, sb) = (sd.clone(), sh.clone(), sb.clone());
                tokio::spawn(async move {
                    let Some((line, body)) = read_request(&mut stream).await else { return };
                    pa.lock().unwrap().push(line.clone());
                    let path = line.split_whitespace().nth(1).unwrap_or("").to_string();
                    // A routed path gets its fixed answer; everything else
                    // (GETs included) is answered from the script.
                    let fixed = ro.lock().unwrap().get(&path).cloned();
                    if let Some((code, text)) = fixed {
                        let out = format!("HTTP/1.1 {code} OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{text}", text.len());
                        let _ = stream.write_all(out.as_bytes()).await;
                        let _ = stream.shutdown().await;
                        return;
                    }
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
                        Reply::CutOffText(text) => format!("{sse_head}{}", text_events(&text, true).replace("end_turn", "max_tokens")),
                        Reply::Thought { signature } => format!("{sse_head}{}", thought_events(&signature)),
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
                        Reply::OpenAi(reply) => format!("{sse_head}{}", openai_events(&reply)),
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
                        Reply::Paced { open, pieces } => {
                            if let Some(open) = open {
                                tokio::time::sleep(open).await;
                                let _ = stream.write_all(sse_head.as_bytes()).await;
                                for (pause, piece) in pieces {
                                    tokio::time::sleep(pause).await;
                                    let _ = stream.write_all(piece.as_bytes()).await;
                                }
                            }
                            // Until the client goes away.
                            let _ = stream.read(&mut [0u8; 1]).await;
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
        Self { url, hits, bodies, summary, summaries, router, routes, paths, side, side_hits, side_bodies }
    }

    /// Answer `path` with this JSON (status 200).
    pub fn route(&self, path: &str, body: Value) {
        self.routes.lock().unwrap().insert(path.to_string(), (200, body.to_string()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon::breaker;
    use crate::provider::ProviderError;

    /// The circuit of a server that is gone was found open by the next test
    /// whose server the system gave the same port.
    #[test]
    fn a_new_server_inherits_nothing_from_an_old_one() {
        let run = || tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let old = run().block_on(async {
            let server = MockServer::start(Vec::new()).await;
            breaker::enforce(&server.url, breaker::DEFAULT_THRESHOLD, breaker::DEFAULT_COOLDOWN_SECS);
            breaker::record(&server.url, Err(&ProviderError::Stream("gone".into())));
            assert!(breaker::trip(&server.url) && breaker::gate_open(&server.url));
            server.url.rsplit(':').next().unwrap().parse::<u16>().unwrap()
        });
        run().block_on(async {
            let mut offered = [old].into_iter();
            let listener = listener_at(|| {
                let same = offered.next().and_then(|port| std::net::TcpListener::bind(("127.0.0.1", port)).ok());
                same.unwrap_or_else(|| std::net::TcpListener::bind("127.0.0.1:0").unwrap())
            });
            let server = MockServer::serve(listener, Arc::new(Mutex::new(Default::default())));
            assert!(!breaker::gate_open(&server.url), "{} is known from before", server.url);
        });
    }
}
