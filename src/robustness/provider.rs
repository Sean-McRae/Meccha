//! Provider streams: framing split at every byte, wrong or missing
//! Content-Type, malformed and corrupted events, partial tool calls,
//! unexpected stop reasons and block types, huge deltas, in-stream errors,
//! slow-loris servers, drops mid-tool-call, 429/5xx with Retry-After.

use super::Rng;
use crate::config::{Protocol, ProviderConfig};
use crate::mock_server::{MockServer, Reply};
use crate::provider::stream::{AnthropicReply, OpenAiReply, ReplyGrammar, ReplyReader, SseDecoder};
use crate::provider::{Block, ChatRequest, Delta, LlmResponse, Message, ProviderClient, ProviderError, RetryClass, RetryStatus};
use serde_json::{json, Value};
use std::sync::atomic::Ordering;
use std::sync::Mutex;
use std::time::{Duration, Instant};

fn sse(event: &Value) -> String {
    format!("event: {}\ndata: {}\n\n", event["type"].as_str().unwrap_or(""), event)
}

/// A reply with every kind of block: thinking (with a signature), text with
/// multi-byte characters, a tool call streamed in pieces, usage, pings.
fn anthropic_stream() -> String {
    let mut out = String::from(": keep-alive comment\n\n");
    out += &sse(&json!({"type": "message_start", "message": {"model": "model-x", "usage": {"input_tokens": 42, "cache_read_input_tokens": 7}}}));
    out += &sse(&json!({"type": "ping"}));
    out += &sse(&json!({"type": "content_block_start", "index": 0, "content_block": {"type": "thinking", "thinking": ""}}));
    out += &sse(&json!({"type": "content_block_delta", "index": 0, "delta": {"type": "thinking_delta", "thinking": "Plan: read ✓ then édit"}}));
    out += &sse(&json!({"type": "content_block_delta", "index": 0, "delta": {"type": "signature_delta", "signature": "sig=="}}));
    out += &sse(&json!({"type": "content_block_stop", "index": 0}));
    out += &sse(&json!({"type": "content_block_start", "index": 1, "content_block": {"type": "text", "text": ""}}));
    for piece in ["Héllo ", "wörld 🦀", "\nline two"] {
        out += &sse(&json!({"type": "content_block_delta", "index": 1, "delta": {"type": "text_delta", "text": piece}}));
    }
    out += &sse(&json!({"type": "content_block_stop", "index": 1}));
    out += &sse(&json!({"type": "content_block_start", "index": 2, "content_block": {"type": "tool_use", "id": "toolu_A", "name": "Write", "input": {}}}));
    for piece in ["{\"file_path\": \"/tmp/ü.txt\", ", "\"content\": \"a\\nb 🦀\"", "}"] {
        out += &sse(&json!({"type": "content_block_delta", "index": 2, "delta": {"type": "input_json_delta", "partial_json": piece}}));
    }
    out += &sse(&json!({"type": "content_block_stop", "index": 2}));
    out += &sse(&json!({"type": "message_delta", "delta": {"stop_reason": "tool_use"}, "usage": {"output_tokens": 99}}));
    out += &sse(&json!({"type": "message_stop"}));
    out
}

fn openai_stream(crlf: bool) -> String {
    let chunk = |v: Value| format!("data: {v}\n\n");
    let mut out = String::new();
    out += &chunk(json!({"model": "qwen-x", "choices": [{"index": 0, "delta": {"role": "assistant", "reasoning_content": "think ✓"}}]}));
    out += &chunk(json!({"choices": [{"index": 0, "delta": {"content": "Héllo 🦀"}}]}));
    out += &chunk(json!({"choices": [{"index": 0, "delta": {"tool_calls": [{"index": 0, "id": "call_a", "type": "function", "function": {"name": "Bash", "arguments": ""}}]}}]}));
    out += &chunk(json!({"choices": [{"index": 0, "delta": {"tool_calls": [{"index": 0, "function": {"arguments": "{\"command\": "}}]}}]}));
    out += &chunk(json!({"choices": [{"index": 0, "delta": {"tool_calls": [{"index": 0, "function": {"arguments": "\"ls ü\"}"}}]}}]}));
    out += &chunk(json!({"choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}], "usage": {"prompt_tokens": 11, "completion_tokens": 5}}));
    out += "data: [DONE]\n\n";
    if crlf {
        out = out.replace('\n', "\r\n");
    }
    out
}

/// What a reply looks like from outside: blocks, stop reason, usage, model,
/// and everything streamed to the screen.
#[derive(Debug, PartialEq)]
struct Seen {
    content: Vec<Value>,
    stop_reason: String,
    usage: (u64, u64, u64),
    model: String,
    text: String,
    thinking: String,
    tool_chars: usize,
}

fn seen(response: &LlmResponse, deltas: &Mutex<(String, String, usize)>) -> Seen {
    let d = deltas.lock().unwrap();
    Seen {
        content: crate::provider::content_blocks_to_json(&response.content),
        stop_reason: response.stop_reason.clone(),
        usage: (response.usage.input_tokens, response.usage.output_tokens, response.usage.cache_read_input_tokens),
        model: response.model.clone(),
        text: d.0.clone(),
        thinking: d.1.clone(),
        tool_chars: d.2,
    }
}

fn parse<G: ReplyGrammar>(grammar: G, content_type: &str, chunks: &[Vec<u8>]) -> anyhow::Result<Seen> {
    let deltas = Mutex::new((String::new(), String::new(), 0usize));
    let on_delta = |d: Delta| {
        let mut g = deltas.lock().unwrap();
        match d {
            Delta::Text(t) => g.0.push_str(&t),
            Delta::Thinking(t) => g.1.push_str(&t),
            Delta::ToolInput(n) => g.2 += n,
            Delta::Reading(..) | Delta::Arguments(..) | Delta::Call(_) | Delta::Writing(_) => {}
        }
    };
    let mut reader = ReplyReader::new(grammar, content_type);
    for chunk in chunks {
        reader.feed(chunk, &on_delta)?;
    }
    let response = reader.finish(&on_delta)?;
    Ok(seen(&response, &deltas))
}

fn anthropic(content_type: &str, chunks: &[Vec<u8>]) -> anyhow::Result<Seen> {
    parse(AnthropicReply::new("asked", true), content_type, chunks)
}

fn openai(content_type: &str, chunks: &[Vec<u8>]) -> anyhow::Result<Seen> {
    parse(OpenAiReply::new("asked", true), content_type, chunks)
}

fn provider_error(err: &anyhow::Error) -> &ProviderError {
    err.downcast_ref::<ProviderError>().unwrap_or_else(|| panic!("not a provider error: {err:#}"))
}

/// Thousands of helpers begun in one reply: what was before a call is told
/// with it only as long as somebody can begin it.
#[test]
fn behind_a_call_that_waits_for_the_end_each_call_is_told_alone() {
    let names = ["Read", "Agent", "Agent", "Read"];
    let (mut theirs, mut ours) = (String::new(), String::new());
    theirs += &format!("data: {}\n\n", json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": "So."}}));
    ours += &format!("data: {}\n\n", json!({"choices": [{"index": 0, "delta": {"content": "So."}}]}));
    for (n, name) in names.iter().enumerate() {
        let args = json!({"n": n}).to_string();
        theirs += &format!("data: {}\n\n", json!({"type": "content_block_start", "index": n + 1, "content_block": {"type": "tool_use", "id": format!("c{n}"), "name": name, "input": {}}}));
        theirs += &format!("data: {}\n\n", json!({"type": "content_block_delta", "index": n + 1, "delta": {"type": "input_json_delta", "partial_json": args}}));
        theirs += &format!("data: {}\n\n", json!({"type": "content_block_stop", "index": n + 1}));
        ours += &format!("data: {}\n\n", json!({"choices": [{"index": 0, "delta": {"tool_calls": [{"index": n, "id": format!("c{n}"), "function": {"name": name, "arguments": args}}]}}]}));
    }
    fn told<G: ReplyGrammar>(grammar: G, bytes: &str) -> Vec<(usize, String)> {
        let told = Mutex::new(Vec::new());
        let on_delta = |d: Delta| {
            if let Delta::Call(so_far) = d {
                let Some(Block::ToolUse { id, .. }) = so_far.last() else { panic!("{so_far:?}") };
                told.lock().unwrap().push((so_far.len(), id.clone()));
            }
        };
        ReplyReader::new(grammar, "text/event-stream").feed(bytes.as_bytes(), &on_delta).unwrap();
        told.into_inner().unwrap()
    }
    let want: Vec<(usize, String)> = [(2, "c0"), (3, "c1"), (1, "c2"), (1, "c3")].map(|(n, id)| (n, id.to_string())).into();
    assert_eq!(told(AnthropicReply::new("asked", true), &theirs), want);
    assert_eq!(told(OpenAiReply::new("asked", true), &ours), want);
}

/// What llama.cpp sends when it is asked how far it has read.
#[test]
fn a_server_that_tells_how_far_it_has_read_is_heard_and_the_reply_stays_the_same() {
    let mut bytes = String::new();
    for processed in [2048, 4096, 5000] {
        bytes += &format!("data: {}\n\n", json!({"model": "qwen-x", "choices": [{"index": 0, "finish_reason": null, "delta": {"role": "assistant", "content": null}}], "prompt_progress": {"total": 5000, "cache": 0, "processed": processed, "time_ms": 9}}));
    }
    bytes += &openai_stream(false);
    let read = Mutex::new(Vec::new());
    let mut reader = ReplyReader::new(OpenAiReply::new("asked", true), "text/event-stream");
    let on_delta = |d: Delta| {
        if let Delta::Reading(n, of) = d {
            read.lock().unwrap().push((n, of));
        }
    };
    reader.feed(bytes.as_bytes(), &on_delta).unwrap();
    assert_eq!(*read.lock().unwrap(), [(2048, 5000), (4096, 5000), (5000, 5000)]);
    assert_eq!(openai("text/event-stream", &[bytes.into_bytes()]).unwrap(), openai("text/event-stream", &[openai_stream(false).into_bytes()]).unwrap());
}

#[test]
fn every_split_of_a_stream_parses_to_the_same_reply_whatever_the_content_type() {
    for (name, bytes, parse_fn) in [
        ("anthropic", anthropic_stream().into_bytes(), anthropic as fn(&str, &[Vec<u8>]) -> anyhow::Result<Seen>),
        ("openai", openai_stream(false).into_bytes(), openai),
        ("openai-crlf", openai_stream(true).into_bytes(), openai),
    ] {
        let whole = parse_fn("text/event-stream", &[bytes.clone()]).unwrap();
        assert!(whole.content.len() >= 2, "{name}: {whole:?}");
        // Servers that label SSE wrongly or not at all.
        for content_type in ["text/event-stream", "", "application/json", "text/plain; charset=utf-8"] {
            // Two pieces, split at every byte boundary (inside multi-byte
            // characters, inside `data:`, between `\r` and `\n`).
            for cut in 0..=bytes.len() {
                let got = parse_fn(content_type, &[bytes[..cut].to_vec(), bytes[cut..].to_vec()])
                    .unwrap_or_else(|e| panic!("{name} [{content_type}] cut at {cut}: {e:#}"));
                assert_eq!(got, whole, "{name} [{content_type}] cut at {cut}");
            }
            // One byte at a time.
            let bytewise: Vec<Vec<u8>> = bytes.iter().map(|b| vec![*b]).collect();
            assert_eq!(parse_fn(content_type, &bytewise).unwrap(), whole, "{name} [{content_type}] bytewise");
        }
        // Random chunkings, empty pieces included.
        let mut rng = Rng::new(7);
        for round in 0..300 {
            let chunks = rng.chunks(&bytes);
            assert_eq!(parse_fn("", &chunks).unwrap(), whole, "{name} round {round}");
        }
    }
}

#[test]
fn a_stream_cut_anywhere_before_its_end_is_a_dropped_connection_never_a_short_reply() {
    for (name, bytes, parse_fn) in [
        ("anthropic", anthropic_stream().into_bytes(), anthropic as fn(&str, &[Vec<u8>]) -> anyhow::Result<Seen>),
        ("openai", openai_stream(false).into_bytes(), openai),
    ] {
        // The end of the stream: where the terminal event (or stop reason)
        // begins. Any cut before it leaves the reply unfinished.
        // (The OpenAI one is the `data:` line carrying `finish_reason`,
        // whatever order its keys serialize in.)
        let text = String::from_utf8_lossy(&bytes).to_string();
        let complete_from = if name == "anthropic" {
            text.find("event: message_delta")
        } else {
            text.find("\"finish_reason\"").and_then(|at| text[..at].rfind("data: "))
        }
        .unwrap_or_else(|| panic!("{name}: marker"));
        for cut in 0..complete_from {
            match parse_fn("text/event-stream", &[bytes[..cut].to_vec()]) {
                Ok(seen) => panic!("{name}: cut at {cut} parsed as a reply: {seen:?}"),
                Err(err) => {
                    let perr = provider_error(&err);
                    assert_eq!(perr.retry_class(), RetryClass::Transient, "{name} cut at {cut}: {perr}");
                }
            }
        }
    }
}

#[test]
fn corrupted_streams_never_panic_and_fail_as_provider_errors() {
    let bases = [anthropic_stream().into_bytes(), openai_stream(false).into_bytes()];
    let mut rng = Rng::new(42);
    for round in 0..2000 {
        let mut bytes = rng.pick(&bases).clone();
        for _ in 0..=rng.below(6) {
            if bytes.is_empty() {
                break;
            }
            let at = rng.below(bytes.len());
            match rng.below(5) {
                0 => bytes[at] = rng.next() as u8,
                1 => {
                    bytes.remove(at);
                }
                2 => bytes.insert(at, *rng.pick(b"{}[]\":,\n\r\\ \x00\xff")),
                3 => bytes.truncate(at),
                _ => {
                    let dup = bytes[at..(at + rng.below(40)).min(bytes.len())].to_vec();
                    bytes.splice(at..at, dup);
                }
            }
        }
        let chunks = rng.chunks(&bytes);
        let ct = *rng.pick(&["text/event-stream", "", "application/json"]);
        for result in [anthropic(ct, &chunks), openai(ct, &chunks)] {
            if let Err(err) = result {
                // Every failure is classified, so the retry loop knows what to do.
                let _ = provider_error(&err).retry_class();
            }
            let _ = round;
        }
    }
}

#[test]
fn malformed_json_in_an_event_asks_for_a_fresh_sample() {
    let body = "data: {\"type\": \"message_start\", \"message\": {}}\n\ndata: {not json\n\n";
    let err = anthropic("text/event-stream", &[body.as_bytes().to_vec()]).unwrap_err();
    assert_eq!(provider_error(&err).retry_class(), RetryClass::Resample);
    let err = openai("text/event-stream", &[b"data: {\"choices\": [\n\n".to_vec()]).unwrap_err();
    assert_eq!(provider_error(&err).retry_class(), RetryClass::Resample);
}

#[test]
fn a_tool_call_cut_off_by_the_output_limit_is_marked_incomplete_on_both_protocols() {
    let body = format!(
        "{}{}{}{}",
        sse(&json!({"type": "content_block_start", "index": 0, "content_block": {"type": "tool_use", "id": "t1", "name": "Write", "input": {}}})),
        sse(&json!({"type": "content_block_delta", "index": 0, "delta": {"type": "input_json_delta", "partial_json": "{\"file_path\": \"a\", \"content\": \"hal"}})),
        sse(&json!({"type": "message_delta", "delta": {"stop_reason": "max_tokens"}})),
        sse(&json!({"type": "message_stop"})),
    );
    let got = anthropic("text/event-stream", &[body.into_bytes()]).unwrap();
    assert_eq!(got.stop_reason, "max_tokens");
    assert!(got.content[0]["input"].get(crate::provider::INCOMPLETE_ARGS_KEY).is_some(), "{:?}", got.content);

    let body = "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"c\",\"function\":{\"name\":\"Write\",\"arguments\":\"{\\\"content\\\": \\\"hal\"}}]}}]}\n\ndata: {\"choices\":[{\"delta\":{},\"finish_reason\":\"length\"}]}\n\ndata: [DONE]\n\n";
    let got = openai("text/event-stream", &[body.as_bytes().to_vec()]).unwrap();
    // Not reported as an ordinary tool call: the agent must know it was cut.
    assert_eq!(got.stop_reason, "max_tokens");
    assert!(got.content[0]["input"].get(crate::provider::INCOMPLETE_ARGS_KEY).is_some(), "{:?}", got.content);
}

#[test]
fn unknown_block_types_and_stop_reasons_keep_the_rest_of_the_reply() {
    let mut body = String::new();
    body += &sse(&json!({"type": "message_start", "message": {"model": "m"}}));
    body += &sse(&json!({"type": "content_block_start", "index": 0, "content_block": {"type": "redacted_thinking", "data": "xyz"}}));
    body += &sse(&json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "must not appear"}}));
    body += &sse(&json!({"type": "content_block_start", "index": 1, "content_block": {"type": "server_tool_use", "id": "s", "name": "web_search"}}));
    body += &sse(&json!({"type": "content_block_delta", "index": 1, "delta": {"type": "input_json_delta", "partial_json": "{\"q\":1}"}}));
    body += &sse(&json!({"type": "content_block_start", "index": 2, "content_block": {"type": "text", "text": "kept"}}));
    body += &sse(&json!({"type": "some_future_event", "x": 1}));
    body += &sse(&json!({"type": "message_delta", "delta": {"stop_reason": "refusal"}}));
    body += &sse(&json!({"type": "message_stop"}));
    let got = anthropic("text/event-stream", &[body.into_bytes()]).unwrap();
    assert_eq!(got.content, vec![json!({"type": "text", "text": "kept"})]);
    assert_eq!(got.stop_reason, "refusal");
    assert_eq!(got.text, "kept");
    for reason in ["content_filter", "model_context_window_exceeded", "pause_turn"] {
        let body = format!("data: {{\"choices\":[{{\"delta\":{{\"content\":\"x\"}},\"finish_reason\":\"{reason}\"}}]}}\n\n");
        assert_eq!(openai("", &[body.into_bytes()]).unwrap().stop_reason, reason);
    }
}

#[test]
fn sloppy_openai_tool_call_streams_still_make_the_right_calls() {
    // Names repeated in every piece, no `index` at all, a second call told
    // apart only by its id, an empty keep-alive call delta.
    let pieces = [
        json!({"choices": [{"delta": {"tool_calls": [{"id": "a", "function": {"name": "Read", "arguments": "{\"file_path\":"}}]}}]}),
        json!({"choices": [{"delta": {"tool_calls": [{"function": {"name": "Read", "arguments": " \"x\"}"}}]}}]}),
        json!({"choices": [{"delta": {"tool_calls": [{"id": "b", "function": {"name": "Bash", "arguments": "{\"command\": \"ls\"}"}}]}}]}),
        json!({"choices": [{"delta": {"tool_calls": [{"index": 5}]}}]}),
        json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}),
    ];
    let body: String = pieces.iter().map(|p| format!("data: {p}\n\n")).collect();
    let got = openai("text/event-stream", &[body.into_bytes()]).unwrap();
    assert_eq!(
        got.content,
        vec![
            json!({"type": "tool_use", "id": "a", "name": "Read", "input": {"file_path": "x"}}),
            json!({"type": "tool_use", "id": "b", "name": "Bash", "input": {"command": "ls"}}),
        ],
        "{:?}",
        got.content
    );
    assert_eq!(got.stop_reason, "tool_use");
}

#[test]
fn huge_deltas_parse_in_linear_time() {
    // An 8 MiB text delta arriving in 1 KiB pieces, and a 4 MiB tool input.
    let text = "abcdefgh".repeat(1 << 20);
    let args = json!({"content": "z".repeat(4 << 20)}).to_string();
    let mut body = sse(&json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}));
    body += &sse(&json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": text}}));
    body += &sse(&json!({"type": "content_block_start", "index": 1, "content_block": {"type": "tool_use", "id": "t", "name": "Write", "input": {}}}));
    body += &sse(&json!({"type": "content_block_delta", "index": 1, "delta": {"type": "input_json_delta", "partial_json": args}}));
    body += &sse(&json!({"type": "message_stop"}));
    let chunks: Vec<Vec<u8>> = body.as_bytes().chunks(1024).map(<[u8]>::to_vec).collect();
    let cpu = super::CpuTimer::start();
    let got = anthropic("", &chunks).unwrap();
    assert_eq!(got.text.len(), text.len());
    assert_eq!(got.content[1]["input"]["content"].as_str().unwrap().len(), 4 << 20);
    // Quadratic rescanning would take minutes here.
    assert!(cpu.spent() < Duration::from_secs(20), "{:?}", cpu.spent());
}

#[test]
fn a_line_that_never_ends_is_refused_before_it_exhausts_memory() {
    let mut decoder = SseDecoder::default();
    let block = vec![b'a'; 1 << 20];
    let mut failed = false;
    for _ in 0..70 {
        if decoder.try_push(&block).is_err() {
            failed = true;
            break;
        }
    }
    assert!(failed, "64 MiB without a newline must be refused");
}

#[test]
fn errors_inside_a_200_stream_are_classified_by_what_they_say() {
    let cases: Vec<(&str, Value, RetryClass)> = vec![
        ("anthropic", json!({"type": "error", "error": {"type": "overloaded_error", "message": "Overloaded"}}), RetryClass::Transient),
        ("anthropic", json!({"type": "error", "error": {"type": "api_error", "message": "Internal"}}), RetryClass::Transient),
        ("anthropic", json!({"type": "error", "error": {"type": "invalid_request_error", "message": "prompt is too long"}}), RetryClass::Fatal),
        ("anthropic", json!({"error": {"type": "authentication_error", "message": "bad key"}}), RetryClass::Fatal),
        ("openai", json!({"error": {"message": "This model's maximum context length is 8192 tokens", "code": "context_length_exceeded"}}), RetryClass::Fatal),
        ("openai", json!({"error": {"object": "error", "message": "bad", "type": "BadRequestError", "code": 400}}), RetryClass::Fatal),
        ("openai", json!({"error": {"message": "model not found", "code": 404}}), RetryClass::Fatal),
        ("openai", json!({"error": {"message": "slow down", "code": 429}}), RetryClass::Transient),
        ("openai", json!({"error": {"message": "engine crashed"}}), RetryClass::Transient),
        ("openai", json!({"error": "upstream timeout"}), RetryClass::Transient),
    ];
    for (protocol, event, class) in cases {
        for framing in ["text/event-stream", "application/json"] {
            let body = if framing == "application/json" { event.to_string() } else { format!("data: {event}\n\n") };
            let result = if protocol == "anthropic" { anthropic(framing, &[body.into_bytes()]) } else { openai(framing, &[body.into_bytes()]) };
            let err = result.expect_err("an error event is an error");
            assert_eq!(provider_error(&err).retry_class(), class, "{protocol} [{framing}] {event}");
        }
    }
}

#[test]
fn an_empty_200_is_a_lost_connection_not_an_empty_answer() {
    for body in [&b""[..], b"\n\n  \r\n"] {
        let err = anthropic("", &[body.to_vec()]).unwrap_err();
        assert_eq!(provider_error(&err).retry_class(), RetryClass::Transient);
        let err = openai("text/event-stream", &[body.to_vec()]).unwrap_err();
        assert_eq!(provider_error(&err).retry_class(), RetryClass::Transient);
    }
    // Keep-alives alone, then the end: also not a reply.
    let err = anthropic("text/event-stream", &[b": ping\n\nevent: ping\ndata: {\"type\":\"ping\"}\n\n".to_vec()]).unwrap_err();
    assert_eq!(provider_error(&err).retry_class(), RetryClass::Transient);
}

#[test]
fn newline_delimited_json_without_sse_framing_is_read_as_events() {
    let body = "{\"choices\":[{\"delta\":{\"content\":\"a\"}}]}\n{\"choices\":[{\"delta\":{\"content\":\"b\"},\"finish_reason\":\"stop\"}]}\n";
    let got = openai("application/x-ndjson", &[body.as_bytes().to_vec()]).unwrap();
    assert_eq!(got.text, "ab");
    assert_eq!(got.stop_reason, "end_turn");
}

// ── Through the network, against the mock server ───────────────────────────

fn client(url: &str, protocol: Protocol) -> ProviderClient {
    let mut client = ProviderClient::new(ProviderConfig {
        protocol,
        base_url: url.to_string(),
        auth: Some("none".into()),
        model: "mock".into(),
        ..ProviderConfig::default()
    })
    .unwrap();
    client.retry.base_delay = Duration::from_millis(5);
    client.retry.max_delay = Duration::from_millis(40);
    client
}

async fn run(client: &ProviderClient) -> (anyhow::Result<LlmResponse>, Vec<RetryStatus>) {
    let retries = Mutex::new(Vec::new());
    let req = ChatRequest::new("mock", "", vec![Message::user_text("hi")], vec![], 100);
    let result = client.stream_with_retry(&req, &|_| {}, &|r| retries.lock().unwrap().push(r)).await;
    (result, retries.into_inner().unwrap())
}

fn pieces(text: &str, size: usize) -> Vec<Vec<u8>> {
    text.as_bytes().chunks(size.max(1)).map(<[u8]>::to_vec).collect()
}

#[tokio::test]
async fn a_mislabelled_stream_arriving_in_tiny_pieces_is_read_whole() {
    let stream = anthropic_stream();
    let server = MockServer::start(vec![Reply::Chunks {
        content_type: Some("application/json".into()),
        pieces: pieces(&stream, 7),
        gap: Duration::from_millis(1),
    }])
    .await;
    let (result, retries) = run(&client(&server.url, Protocol::Anthropic)).await;
    let response = result.unwrap();
    assert!(retries.is_empty(), "{retries:?}");
    assert_eq!(response.text(), "Héllo wörld 🦀\nline two");
    assert!(matches!(&response.content[2], Block::ToolUse { name, .. } if name == "Write"));
}

#[tokio::test]
async fn a_connection_dropped_mid_tool_call_is_retried_and_the_partial_call_never_surfaces() {
    let stream = anthropic_stream();
    let cut = stream.find("\"}\"").unwrap();
    let server = MockServer::start(vec![
        Reply::Chunks { content_type: Some("text/event-stream".into()), pieces: vec![stream[..cut].as_bytes().to_vec()], gap: Duration::ZERO },
        Reply::Chunks { content_type: Some("text/event-stream".into()), pieces: pieces(&stream, 64), gap: Duration::ZERO },
    ])
    .await;
    let (result, retries) = run(&client(&server.url, Protocol::Anthropic)).await;
    let response = result.unwrap();
    assert_eq!(retries.len(), 1);
    assert!(retries[0].discarded_partial);
    let Block::ToolUse { input, .. } = &response.content[2] else { panic!("{:?}", response.content) };
    assert_eq!(input["content"], "a\nb 🦀");
}

#[tokio::test]
async fn a_server_that_only_sends_keepalives_is_given_up_on_and_retried() {
    for (head, piece) in [
        (&b""[..], &b": keep-alive\n\n"[..]),
        (b"", b"event: ping\ndata: {\"type\": \"ping\"}\n\n"),
        // Bytes trickling in that never complete an event (slow loris).
        (b"data: {\"type\": \"message_start\", ", b" "),
    ] {
        let server = MockServer::start(vec![
            Reply::Trickle { content_type: "text/event-stream".into(), head: head.to_vec(), piece: piece.to_vec(), every: Duration::from_millis(30) },
            Reply::Text("finally".into()),
        ])
        .await;
        let mut c = client(&server.url, Protocol::Anthropic);
        c.retry.stall = Duration::from_millis(400);
        let started = Instant::now();
        let (result, retries) = run(&c).await;
        assert_eq!(result.unwrap().text(), "finally");
        assert_eq!(retries.len(), 1, "{retries:?}");
        assert_eq!(retries[0].reason, "Request timed out");
        assert!(started.elapsed() < Duration::from_secs(60));
    }
}

const MS: Duration = Duration::from_millis(1);

fn paced(open: u32, pieces: &[(u32, String)]) -> Reply {
    Reply::Paced { open: Some(MS * open), pieces: pieces.iter().map(|(ms, piece)| (MS * *ms, piece.clone())).collect() }
}

fn start() -> String {
    sse(&json!({"type": "message_start", "message": {"model": "m", "usage": {"input_tokens": 10}}}))
}

/// The rest of a reply, without the event that ends the stream.
fn rest(text: &str) -> String {
    sse(&json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": text}}))
        + &sse(&json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 5}}))
}

fn end() -> String {
    sse(&json!({"type": "message_stop"}))
}

/// A reply that is thought about for a while, with a ping now and then.
fn with_signs(text: &str) -> Reply {
    let ping = || sse(&json!({"type": "ping"}));
    paced(0, &[(0, start()), (60, ping()), (60, ping()), (60, ping()), (60, rest(text) + &end())])
}

/// The three ways a server falls silent, once it is known to give signs of
/// life while it works: given up on soon after the last of them.
#[tokio::test]
async fn a_server_known_for_its_signs_of_life_is_soon_given_up_on_without_them() {
    let server = MockServer::start(vec![
        with_signs("known"),
        // It begins, and then nothing.
        paced(0, &[(0, start())]),
        Reply::Text("one".into()),
        // It takes the request and never answers.
        Reply::Paced { open: None, pieces: Vec::new() },
        Reply::Text("two".into()),
    ])
    .await;
    let mut c = client(&server.url, Protocol::Anthropic);
    (c.retry.stall, c.retry.quiet) = (Duration::from_secs(600), MS * 1000);
    let (first, retries) = run(&c).await;
    assert_eq!((first.unwrap().text().as_str(), retries.len()), ("known", 0));
    for text in ["one", "two"] {
        let started = Instant::now();
        let (reply, retries) = run(&c).await;
        assert_eq!(reply.unwrap().text(), text);
        assert_eq!(retries.iter().map(|r| r.reason.as_str()).collect::<Vec<_>>(), ["Request timed out"]);
        assert!(started.elapsed() < Duration::from_secs(120));
    }
}

/// A server of one's own that thinks without a word, before it answers and in
/// the middle, is never cut off, however short the silence allowed to others.
#[tokio::test]
async fn a_silent_server_that_lives_is_never_cut_off() {
    let slow = |text: &str| paced(500, &[(500, start()), (500, rest(text)), (500, end())]);
    let server = MockServer::start(vec![slow("one"), slow("two"), slow("three")]).await;
    let mut c = client(&server.url, Protocol::Anthropic);
    c.retry.quiet = MS * 20;
    for text in ["one", "two", "three"] {
        let (reply, retries) = run(&c).await;
        assert_eq!((reply.unwrap().text().as_str(), retries.len()), (text, 0));
    }
}

/// Taken for gone wrongly, a server gets twice as long each time, and what
/// it then took is known.
#[tokio::test]
async fn a_wrong_guess_about_a_silent_server_does_not_repeat_itself() {
    let slow = |text: &str| paced(0, &[(0, start()), (1500, rest(text) + &end())]);
    let server = MockServer::start(vec![with_signs("known"), slow("a"), slow("b"), slow("c"), slow("d"), slow("e"), slow("f")]).await;
    let mut c = client(&server.url, Protocol::Anthropic);
    c.retry.quiet = MS * 400;
    run(&c).await.0.unwrap();
    let (reply, retries) = run(&c).await;
    assert!(!reply.unwrap().text().is_empty());
    assert!((1..4).contains(&retries.len()), "{retries:?}");
    let (reply, retries) = run(&c).await;
    assert!(!reply.unwrap().text().is_empty());
    assert_eq!(retries.len(), 0, "it was seen to come back from that");
}

#[tokio::test]
async fn a_whole_reply_is_kept_when_only_its_last_event_is_missing() {
    let server = MockServer::start(vec![paced(0, &[(0, start() + &rest("whole"))])]).await;
    let mut c = client(&server.url, Protocol::Anthropic);
    c.retry.stall = MS * 500;
    let (reply, retries) = run(&c).await;
    assert_eq!((reply.unwrap().text().as_str(), retries.len()), ("whole", 0));
}

/// A line that vanished without a goodbye looks like a server that thinks:
/// the system asks the other machine whether the connection still stands.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_connection_itself_is_asked_while_a_server_is_silent() {
    let server = MockServer::start(vec![Reply::Paced { open: None, pieces: Vec::new() }]).await;
    let c = client(&server.url, Protocol::Anthropic);
    let port: u16 = server.url.rsplit(':').next().unwrap().trim_end_matches('/').parse().unwrap();
    let asked = async {
        loop {
            let table = std::fs::read_to_string("/proc/net/tcp").unwrap();
            // sl, local, remote, state, queues, timer: 02 is the keep-alive.
            if table.lines().map(|l| l.split_whitespace().collect::<Vec<_>>()).any(|f| f.len() > 5 && f[2].ends_with(&format!(":{port:04X}")) && f[3] == "01" && f[5].starts_with("02:")) {
                return;
            }
            tokio::time::sleep(MS * 20).await;
        }
    };
    tokio::select! {
        _ = run(&c) => panic!("nothing answers"),
        found = tokio::time::timeout(Duration::from_secs(30), asked) => found.expect("no keep-alive timer on the connection"),
    }
}

#[tokio::test]
async fn retry_after_zero_never_turns_into_a_tight_loop() {
    let server = MockServer::start(vec![
        Reply::Status { code: 429, headers: vec![("retry-after".into(), "0".into())], body: "{}".into() },
        Reply::Status { code: 503, headers: vec![("retry-after".into(), "Wed, 21 Oct 2015 07:28:00 GMT".into())], body: "{}".into() },
        Reply::Status { code: 529, headers: vec![("retry-after-ms".into(), "-5".into())], body: "{}".into() },
        Reply::Text("ok".into()),
    ])
    .await;
    let mut c = client(&server.url, Protocol::Anthropic);
    c.retry.base_delay = Duration::from_millis(40);
    c.retry.max_delay = Duration::from_millis(400);
    let (result, retries) = run(&c).await;
    assert_eq!(result.unwrap().text(), "ok");
    assert_eq!(retries.len(), 3);
    for (i, retry) in retries.iter().enumerate() {
        // At least half of the backoff step for this attempt.
        let floor = Duration::from_millis(40 * (1 << i) / 2);
        assert!(retry.delay >= floor, "retry {i}: {:?} < {floor:?}", retry.delay);
    }
}

#[tokio::test]
async fn a_fatal_error_inside_the_stream_fails_at_once_instead_of_retrying_forever() {
    let body = sse(&json!({"type": "error", "error": {"type": "invalid_request_error", "message": "prompt is too long: 250000 tokens > 200000 maximum"}}));
    let server = MockServer::start(vec![Reply::Chunks { content_type: Some("text/event-stream".into()), pieces: vec![body.into_bytes()], gap: Duration::ZERO }]).await;
    let (result, retries) = run(&client(&server.url, Protocol::Anthropic)).await;
    let err = format!("{:#}", result.unwrap_err());
    assert!(retries.is_empty(), "{retries:?}");
    assert!(err.contains("prompt is too long"), "{err}");
    assert_eq!(server.hits.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_huge_error_page_is_read_only_in_part() {
    let page = format!("<html>{}</html>", "x".repeat(8 << 20));
    let server = MockServer::start(vec![Reply::Status { code: 502, headers: vec![], body: page }, Reply::Text("ok".into())]).await;
    let (result, retries) = run(&client(&server.url, Protocol::Anthropic)).await;
    assert_eq!(result.unwrap().text(), "ok");
    let first = retries.first().expect("a retry");
    assert!(first.error.len() < 10_000, "{}", first.error.len());
}
