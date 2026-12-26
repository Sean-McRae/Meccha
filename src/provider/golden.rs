//! Offline harness: golden request bodies for both protocols across model
//! profiles (shaped against mock servers, never a real API), and the
//! malformed tool-call corpus in `tests/fixtures/toolcalls`.
//!
//! `MECCHA_BLESS=1 cargo test golden` rewrites the golden files; review
//! the diff before committing it.

use super::*;
use crate::config::ProviderConfig;
use crate::mock_server::{MockServer, OpenAiReply, Reply};
use crate::models::{CallOptions, Lane};
use std::collections::BTreeMap;
use std::path::PathBuf;

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

fn tools() -> Vec<ToolDef> {
    vec![
        ToolDef::new(
            "Read",
            "Read a file. Returns its lines.",
            json!({"type": "object", "properties": {"file_path": {"type": "string"}}, "required": ["file_path"]}),
        ),
        ToolDef::new(
            "Bash",
            "Run a shell command.",
            json!({"type": "object", "properties": {"command": {"type": "string"}, "timeout": {"type": "integer"}}, "required": ["command"]}),
        ),
    ]
}

fn thinking(text: &str, field: Option<&str>, signature: Option<&str>) -> Block {
    Block::Thinking { thinking: text.into(), signature: signature.map(str::to_string), field: field.map(str::to_string), raw: None }
}

/// A finished exchange, then a tool loop in progress: reasoning in both,
/// a long provider id, inline reasoning kept as raw bytes.
fn history(field: Option<&str>, signature: Option<&str>) -> Vec<Message> {
    vec![
        Message::user_text("first task"),
        Message::assistant_blocks(vec![thinking("old reasoning", field, signature), Block::Text { text: "done".into() }]),
        Message::user_text("second task"),
        Message::assistant_blocks(vec![
            thinking("current reasoning", field, signature),
            Block::ToolUse { id: "chatcmpl-tool-6f1c2a9b0d4e4b7f8a3c5e2d1f0a9b8c".into(), name: "Read".into(), input: json!({"file_path": "a.rs"}) },
        ]),
        Message::user_blocks(vec![Block::ToolResult {
            tool_use_id: "chatcmpl-tool-6f1c2a9b0d4e4b7f8a3c5e2d1f0a9b8c".into(),
            content: "fn main() {}".into(),
            is_error: false,
        }]),
        Message::assistant_blocks(vec![
            Block::Thinking {
                thinking: "\nrun it\n".into(),
                signature: None,
                field: Some(think::INLINE_FIELD.into()),
                raw: Some(json!("<think>\nrun it\n</think>\n\n")),
            },
            Block::Text { text: "Running it.".into() },
            Block::ToolUse { id: "toolu_01AbCdEfGhIjKlMnOpQrStUv".into(), name: "Bash".into(), input: json!({"command": "cargo run"}) },
        ]),
        Message::user_blocks(vec![Block::ToolResult { tool_use_id: "toolu_01AbCdEfGhIjKlMnOpQrStUv".into(), content: "ok".into(), is_error: false }]),
    ]
}

struct Case {
    name: &'static str,
    protocol: Protocol,
    model: &'static str,
    routes: Vec<(&'static str, Value)>,
    config: fn(&mut ProviderConfig),
    history: Vec<Message>,
    lane: Lane,
}

fn no_config(_: &mut ProviderConfig) {}

async fn body_of(case: &Case) -> Value {
    let reply = match case.protocol {
        Protocol::Anthropic => Reply::Text("ok".into()),
        Protocol::Openai => Reply::OpenAi(OpenAiReply::text("ok")),
    };
    let server = MockServer::start(vec![reply]).await;
    for (path, body) in &case.routes {
        server.route(path, body.clone());
    }
    let mut config = ProviderConfig {
        protocol: case.protocol,
        base_url: server.url.clone(),
        auth: Some("none".into()),
        model: case.model.into(),
        ..ProviderConfig::default()
    };
    (case.config)(&mut config);
    let client = ProviderClient::new(config).unwrap();
    if !case.routes.is_empty() {
        let report = client.probe_server(case.model).await;
        client.models.set_probe(report);
    }
    let request = ChatRequest::new(case.model, "You are Meccha.", case.history.clone(), tools(), 4096);
    client.stream_with_options(&request, CallOptions::lane(case.lane), &|_| {}, &|_| {}).await.unwrap();
    let bodies = server.bodies.lock().unwrap();
    bodies.last().cloned().unwrap()
}

fn llama_routes(model_path: &str, template: &str) -> Vec<(&'static str, Value)> {
    vec![
        ("/v1/models", json!({"data": [{"id": model_path, "owned_by": "llamacpp", "meta": {"n_ctx_train": 131072, "n_ctx": 32768}}]})),
        ("/props", json!({"default_generation_settings": {"n_ctx": 32768}, "total_slots": 2, "chat_template": template, "build_info": "b6000"})),
    ]
}

fn cases() -> Vec<Case> {
    vec![
        Case {
            name: "anthropic_unknown_server",
            protocol: Protocol::Anthropic,
            model: "my-model",
            routes: vec![],
            config: no_config,
            history: history(None, Some("sig")),
            lane: Lane::Main,
        },
        Case {
            name: "anthropic_unknown_server_side_call_thinks_briefly",
            protocol: Protocol::Anthropic,
            model: "my-model",
            routes: vec![],
            config: no_config,
            history: history(None, Some("sig")),
            lane: Lane::Side,
        },
        Case {
            name: "anthropic_claude_model_with_configured_sampling",
            protocol: Protocol::Anthropic,
            model: "claude-sonnet-4-5",
            routes: vec![],
            config: |c| {
                c.temperature = Some(0.3);
                c.top_p = Some(0.9);
            },
            history: history(None, Some("sig")),
            lane: Lane::Main,
        },
        Case {
            name: "openai_unknown_server",
            protocol: Protocol::Openai,
            model: "my-model",
            routes: vec![],
            config: no_config,
            history: history(Some("reasoning_content"), None),
            lane: Lane::Main,
        },
        Case {
            name: "openai_llama_cpp_qwen3",
            protocol: Protocol::Openai,
            model: "/models/Qwen3-30B-A3B-Q4_K_M.gguf",
            routes: llama_routes("/models/Qwen3-30B-A3B-Q4_K_M.gguf", "{%- if tools %}<|im_start|>system"),
            config: no_config,
            history: history(Some("reasoning_content"), None),
            lane: Lane::Main,
        },
        Case {
            name: "openai_llama_cpp_qwen3_summary_slot_thinking_off",
            protocol: Protocol::Openai,
            model: "/models/Qwen3-30B-A3B-Q4_K_M.gguf",
            routes: llama_routes("/models/Qwen3-30B-A3B-Q4_K_M.gguf", "{%- if tools %}<|im_start|>system"),
            config: no_config,
            history: history(Some("reasoning_content"), None),
            lane: Lane::Side,
        },
        Case {
            name: "openai_gpt_oss_by_template_with_effort",
            protocol: Protocol::Openai,
            model: "/models/model.gguf",
            routes: llama_routes("/models/model.gguf", "<|start|>system<|message|>... <|channel|>analysis"),
            config: |c| c.effort = Some("high".into()),
            history: history(Some("reasoning"), None),
            lane: Lane::Main,
        },
        Case {
            name: "openai_mistral_ids",
            protocol: Protocol::Openai,
            model: "devstral-small-2507",
            routes: vec![],
            config: no_config,
            history: history(None, None),
            lane: Lane::Main,
        },
        Case {
            name: "openai_text_call_mode",
            protocol: Protocol::Openai,
            model: "my-model",
            routes: vec![],
            config: |c| c.profile = Some(json!({"calls": {"mode": "text"}})),
            history: history(None, None),
            lane: Lane::Main,
        },
    ]
}

#[tokio::test]
async fn golden_request_bodies() {
    let bless = std::env::var("MECCHA_BLESS").is_ok_and(|v| v == "1");
    let dir = fixtures().join("requests");
    let mut failures = Vec::new();
    for case in cases() {
        let body = body_of(&case).await;
        let text = serde_json::to_string_pretty(&body).unwrap() + "\n";
        let path = dir.join(format!("{}.json", case.name));
        if bless {
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(&path, &text).unwrap();
            continue;
        }
        match std::fs::read_to_string(&path) {
            Ok(golden) if golden == text => {}
            Ok(_) => failures.push(format!("{} differs from {} (MECCHA_BLESS=1 to update):\n{text}", case.name, path.display())),
            Err(_) => failures.push(format!("{} has no golden file {} (MECCHA_BLESS=1 to write it)", case.name, path.display())),
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}

/// The properties every golden body must have, checked directly so a bad
/// bless cannot hide them.
#[tokio::test]
async fn request_bodies_carry_what_their_profiles_say() {
    let by_name = |name: &str| cases().into_iter().find(|c| c.name == name).unwrap();
    // Unknown Anthropic-style server: sampling set (never a greedy default),
    // only signed thinking, inline reasoning as text. That of older loops
    // stays: taken out at the next prompt, the server reads the whole
    // session again.
    let body = body_of(&by_name("anthropic_unknown_server")).await;
    assert_eq!((body["temperature"].clone(), body["top_p"].clone()), (json!(0.7), json!(0.95)));
    let sent = body.to_string();
    assert!(sent.contains("current reasoning") && sent.contains("old reasoning"), "{sent}");
    assert!(sent.contains("<think>\\nrun it\\n</think>\\n\\nRunning it."), "{sent}");
    assert!(body.get("stream_options").is_none() && body.get("parallel_tool_calls").is_none());
    // A Claude model: configured sampling, one of the exclusive pair.
    let body = body_of(&by_name("anthropic_claude_model_with_configured_sampling")).await;
    assert_eq!(body["temperature"], json!(0.3));
    assert!(body.get("top_p").is_none(), "{body}");
    // Unknown OpenAI-style server: usage in the stream, parallel calls,
    // reasoning in the field it came in.
    let body = body_of(&by_name("openai_unknown_server")).await;
    assert_eq!(body["stream_options"], json!({"include_usage": true}));
    assert_eq!(body["parallel_tool_calls"], json!(true));
    let messages = body["messages"].as_array().unwrap();
    assert_eq!(messages[2]["reasoning_content"], json!("old reasoning"));
    assert_eq!(messages[4]["reasoning_content"], json!("current reasoning"));
    assert_eq!(messages[6]["content"], json!("<think>\nrun it\n</think>\n\nRunning it."));
    // llama.cpp + Qwen3: the model's sampling, every loop's reasoning,
    // the main slot, cache_prompt; the summary lane gets the other slot and
    // thinking off.
    let body = body_of(&by_name("openai_llama_cpp_qwen3")).await;
    assert_eq!((body["temperature"].clone(), body["top_k"].clone(), body["min_p"].clone()), (json!(0.6), json!(20), json!(0.0)));
    assert_eq!(body["id_slot"], json!(0));
    assert_eq!(body["cache_prompt"], json!(true));
    assert_eq!(body["messages"][2]["reasoning_content"], json!("old reasoning"));
    let side = body_of(&by_name("openai_llama_cpp_qwen3_summary_slot_thinking_off")).await;
    assert_eq!(side["id_slot"], json!(1));
    assert_eq!(side["chat_template_kwargs"], json!({"enable_thinking": false}));
    // gpt-oss recognized by its chat template: effort mapped, reasoning
    // replayed in `reasoning`.
    let body = body_of(&by_name("openai_gpt_oss_by_template_with_effort")).await;
    assert_eq!(body["reasoning_effort"], json!("high"));
    assert_eq!(body["messages"][4]["reasoning"], json!("current reasoning"));
    // Mistral-family: call ids of nine letters and digits, consistently.
    let body = body_of(&by_name("openai_mistral_ids")).await;
    let id = body["messages"][4]["tool_calls"][0]["id"].as_str().unwrap().to_string();
    assert!(id.len() == 9 && id.chars().all(|c| c.is_ascii_alphanumeric()), "{id}");
    assert_eq!(body["messages"][5]["tool_call_id"], json!(id));
    // Text call mode: the catalog in the system prompt, no native tools.
    let body = body_of(&by_name("openai_text_call_mode")).await;
    assert!(body.get("tools").is_none());
    assert!(body["messages"][0]["content"].as_str().unwrap().contains("<tool_call>"));
    assert!(body["messages"][4]["content"].as_str().unwrap().contains("\"name\":\"Read\""), "{}", body["messages"][4]);
}

/// The `# key: value` header and the raw text after `---`.
fn read_fixture(path: &std::path::Path) -> (BTreeMap<String, String>, String) {
    let text = std::fs::read_to_string(path).unwrap();
    let (head, raw) = text.split_once("\n---\n").unwrap_or_else(|| panic!("{} has no --- line", path.display()));
    let header = head
        .lines()
        .filter_map(|l| l.strip_prefix("# "))
        .filter_map(|l| l.split_once(": "))
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    (header, raw.to_string())
}

fn corpus(dir: &str) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(fixtures().join("toolcalls").join(dir)).unwrap().map(|e| e.unwrap().path()).collect();
    files.sort();
    assert!(!files.is_empty());
    files
}

#[test]
fn text_written_calls_in_every_corpus_dialect_are_recovered() {
    let tools = vec![
        ToolDef::new("Read", "", json!({"type": "object", "properties": {"file_path": {"type": "string"}}})),
        ToolDef::new("Edit", "", json!({"type": "object", "properties": {"file_path": {"type": "string"}, "old_string": {"type": "string"}, "new_string": {"type": "string"}}})),
        ToolDef::new("Bash", "", json!({"type": "object", "properties": {"command": {"type": "string"}}})),
        ToolDef::new("Grep", "", json!({"type": "object", "properties": {"pattern": {"type": "string"}}})),
        ToolDef::new("Glob", "", json!({"type": "object", "properties": {"pattern": {"type": "string"}}})),
    ];
    for path in corpus("text") {
        let (header, raw) = read_fixture(&path);
        let (_, calls) = crate::textcalls::extract(&raw, &tools).unwrap_or_else(|| panic!("{}: no call found", path.display()));
        let want: Value = serde_json::from_str(&header["args"]).unwrap();
        assert_eq!((calls[0].name.as_str(), &calls[0].input), (header["name"].as_str(), &want), "{}", path.display());
    }
}

#[test]
fn malformed_arguments_in_the_corpus_are_repaired_or_explained() {
    for path in corpus("args") {
        let (header, raw) = read_fixture(&path);
        let cut_off = header.get("cut_off").is_some_and(|v| v == "true");
        let mut value = super::tool_arguments(raw.trim(), cut_off, true);
        if let Some(contains) = header.get("error_contains") {
            let error = value.get(INCOMPLETE_ARGS_KEY).and_then(Value::as_str).unwrap_or_else(|| panic!("{}: expected an error, got {value}", path.display()));
            assert!(error.contains(contains.as_str()), "{}: {error}", path.display());
            assert!(error.contains("character"), "{}: the error says where: {error}", path.display());
            continue;
        }
        let marker = crate::models::repair::take_marker(&mut value);
        let want: Value = serde_json::from_str(&header["args"]).unwrap();
        assert_eq!(value, want, "{}", path.display());
        match header.get("repaired") {
            Some(kind) => assert!(marker.as_deref().unwrap_or("").split(',').any(|k| k == kind), "{}: {marker:?}", path.display()),
            None => assert_eq!(marker, None, "{}", path.display()),
        }
    }
}

/// OpenAI-style streams: reasoning in each field it can come in is kept
/// with its field, `reasoning_details` exactly as received, split argument
/// pieces join, usage and llama.cpp timings are read.
#[tokio::test]
async fn openai_streams_keep_reasoning_with_its_field() {
    let details = json!([{"type": "reasoning.text", "text": "step one", "index": 0, "format": "anthropic-claude-v1", "signature": "abc"}]);
    let mut with_details = OpenAiReply::tool("c1", "Read", r#"{"file_path": "a.rs"}"#);
    with_details.reasoning_details = Some(details.clone());
    let mut timed = OpenAiReply::text("fine").usage(1200, 40);
    timed.timings = Some(json!({"prompt_n": 1200, "prompt_ms": 400.0, "predicted_n": 40, "predicted_ms": 1000.0, "cache_n": 0}));
    let server = MockServer::start(vec![
        Reply::OpenAi(OpenAiReply::text("hi").reasoning("reasoning_content", "first thought")),
        Reply::OpenAi(OpenAiReply::text("hi").reasoning("reasoning", "second thought")),
        Reply::OpenAi(with_details),
        Reply::OpenAi(timed),
    ])
    .await;
    let client = ProviderClient::new(ProviderConfig {
        protocol: Protocol::Openai,
        base_url: server.url.clone(),
        auth: Some("none".into()),
        model: "m".into(),
        ..ProviderConfig::default()
    })
    .unwrap();
    let request = ChatRequest::new("m", "", vec![Message::user_text("go")], tools(), 256);
    let field_of = |r: &LlmResponse| {
        r.content.iter().find_map(|b| match b {
            Block::Thinking { field, thinking, raw, .. } => Some((field.clone(), thinking.clone(), raw.clone())),
            _ => None,
        })
    };
    let a = client.complete(&request).await.unwrap();
    assert_eq!(field_of(&a), Some((Some("reasoning_content".into()), "first thought".into(), None)));
    let b = client.complete(&request).await.unwrap();
    assert_eq!(field_of(&b).unwrap().0.as_deref(), Some("reasoning"));
    let c = client.complete(&request).await.unwrap();
    assert_eq!(field_of(&c), Some((Some("reasoning_details".into()), "step one".into(), Some(details.clone()))));
    assert!(matches!(&c.content[1], Block::ToolUse { input, .. } if input == &json!({"file_path": "a.rs"})));
    let d = client.complete(&request).await.unwrap();
    assert_eq!(d.usage.input_tokens, 1200);
    let timings = d.timings.unwrap();
    assert_eq!((timings.generation_tps, timings.prefill_tps, timings.from_server), (Some(40.0), Some(3000.0), true));
    // Replayed: each in the field it came in, the details array verbatim.
    let history = vec![Message::user_text("go"), Message::assistant_blocks(c.content.clone())];
    let render = shape::Render::from_profile(&client.profile("m"), &client.models, true);
    let mut fields = Vec::new();
    let sent = openai_messages_with(&history, &render, &mut fields);
    assert_eq!(sent[1]["reasoning_details"], details);
    assert_eq!(fields, vec!["message.reasoning_details".to_string()]);
}

/// A server that knows one type for each tool input gets that, once it said so.
#[tokio::test]
async fn a_server_with_one_type_per_input_gets_one() {
    let refusal = Reply::Status { code: 400, headers: vec![], body: "json: cannot unmarshal array into Go struct field .tools.function.parameters.properties.type of type string".into() };
    let server = MockServer::start(vec![refusal, Reply::OpenAi(OpenAiReply::text("ok"))]).await;
    let client = ProviderClient::new(ProviderConfig { protocol: Protocol::Openai, base_url: server.url.clone(), auth: Some("none".into()), model: "m".into(), ..ProviderConfig::default() }).unwrap();
    let mut tools = tools();
    tools.push(ToolDef::new("Look", "Look at one or several.", json!({"type": "object", "properties": {"at": {"type": ["array", "string"], "items": {"type": "string"}}, "n": {"type": ["null", "integer"]}}})));
    let request = ChatRequest::new("m", "", vec![Message::user_text("go")], tools, 256);
    assert_eq!(client.complete(&request).await.unwrap().text(), "ok");
    let bodies = server.bodies.lock().unwrap().clone();
    let look = |i: usize| bodies[i]["tools"].as_array().unwrap().iter().find(|t| t["function"]["name"] == "Look").unwrap()["function"]["parameters"]["properties"].clone();
    assert!(look(0)["at"]["type"].is_array());
    assert_eq!((look(1)["at"]["type"].as_str(), look(1)["n"]["type"].as_str()), (Some("string"), Some("integer")));
}

/// A field Meccha added that the server refuses is dropped and the request
/// sent again at once; later requests leave it out too.
#[tokio::test]
async fn a_refused_optional_field_is_dropped_and_remembered() {
    let refusal = Reply::Status {
        code: 400,
        headers: vec![],
        body: r#"{"error":{"message":"Unrecognized request argument supplied: parallel_tool_calls","type":"invalid_request_error"}}"#.into(),
    };
    let server = MockServer::start(vec![refusal, Reply::OpenAi(OpenAiReply::text("ok")), Reply::OpenAi(OpenAiReply::text("again"))]).await;
    let client = ProviderClient::new(ProviderConfig {
        protocol: Protocol::Openai,
        base_url: server.url.clone(),
        auth: Some("none".into()),
        model: "m".into(),
        ..ProviderConfig::default()
    })
    .unwrap();
    let request = ChatRequest::new("m", "", vec![Message::user_text("go")], tools(), 256);
    assert_eq!(client.complete(&request).await.unwrap().text(), "ok");
    assert_eq!(client.complete(&request).await.unwrap().text(), "again");
    let bodies = server.bodies.lock().unwrap().clone();
    assert_eq!(bodies.len(), 3);
    assert!(bodies[0].get("parallel_tool_calls").is_some());
    assert!(bodies[1].get("parallel_tool_calls").is_none() && bodies[2].get("parallel_tool_calls").is_none());
    assert!(bodies[1].get("stream_options").is_some(), "only the refused field goes");
    assert!(client.models.is_rejected("parallel_tool_calls"));
    assert_eq!(client.models.pending("m").unwrap().rejected_fields.into_iter().collect::<Vec<_>>(), vec!["parallel_tool_calls".to_string()]);
}

/// An overflow refusal comes back as an Overflow error with its numbers,
/// without retries.
#[tokio::test]
async fn an_overflow_refusal_is_reported_with_its_numbers() {
    let server = MockServer::start(vec![Reply::Status {
        code: 400,
        headers: vec![],
        body: r#"{"error":{"code":400,"message":"the request exceeds the available context size, try increasing it","type":"exceed_context_size_error","n_prompt_tokens":20512,"n_ctx":16384}}"#.into(),
    }])
    .await;
    let client = ProviderClient::new(ProviderConfig {
        protocol: Protocol::Openai,
        base_url: server.url.clone(),
        auth: Some("none".into()),
        model: "m".into(),
        ..ProviderConfig::default()
    })
    .unwrap();
    let request = ChatRequest::new("m", "", vec![Message::user_text("go")], tools(), 256);
    let err = client.complete(&request).await.unwrap_err();
    match err.downcast_ref::<ProviderError>() {
        Some(ProviderError::Overflow { limit, used, .. }) => assert_eq!((*limit, *used), (Some(16_384), Some(20_512))),
        other => panic!("{other:?}"),
    }
    assert_eq!(server.hits.load(std::sync::atomic::Ordering::SeqCst), 1);
}

/// A streamed call whose arguments are not valid JSON as sent is repaired
/// (and marked for the agent to count); a cut-off one is never closed.
#[tokio::test]
async fn streamed_arguments_with_common_slips_are_repaired() {
    let server = MockServer::start(vec![
        Reply::OpenAi(OpenAiReply::tool("c1", "Grep", r#"{"pattern": "\d+\.rs", }"#)),
        Reply::OpenAi(OpenAiReply { finish_reason: "length".into(), ..OpenAiReply::tool("c2", "Bash", r#"{"command": "echo hal"#) }),
    ])
    .await;
    let client = ProviderClient::new(ProviderConfig {
        protocol: Protocol::Openai,
        base_url: server.url.clone(),
        auth: Some("none".into()),
        model: "m".into(),
        ..ProviderConfig::default()
    })
    .unwrap();
    let request = ChatRequest::new("m", "", vec![Message::user_text("go")], tools(), 256);
    let repaired = client.complete(&request).await.unwrap();
    let Some(Block::ToolUse { input, .. }) = repaired.content.into_iter().find(|b| matches!(b, Block::ToolUse { .. })) else { panic!("no call") };
    let mut input = input;
    let kinds = crate::models::repair::take_marker(&mut input).unwrap();
    assert_eq!(input, json!({"pattern": "\\d+\\.rs"}));
    assert!(kinds.contains("escape") && kinds.contains("trailing_comma"), "{kinds}");
    let cut = client.complete(&request).await.unwrap();
    assert_eq!(cut.stop_reason, "max_tokens");
    let Some(Block::ToolUse { input, .. }) = cut.content.into_iter().find(|b| matches!(b, Block::ToolUse { .. })) else { panic!("no call") };
    assert!(input.get(INCOMPLETE_ARGS_KEY).is_some(), "{input}");
}
