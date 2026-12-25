//! Ollama over its own address.
//!
//! Its OpenAI-compatible address cannot be told how much context a request
//! needs: it runs the model with a small default (2,048 or 4,096 tokens) and
//! silently drops the beginning of everything longer. An agent there never
//! sees its instructions, its tools or the question, and looks stupid for
//! it. The server's own address takes the size with each request, so Meccha
//! speaks that: the same request, said the server's way, and the reply
//! turned back into the stream the rest of the code reads.

use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::Mutex;

/// The address answered "not found": something in front of the server only
/// passes the compatible one on.
pub const NATIVE: &str = "ollama's own address";
/// Loading a model again for a little more room costs seconds, so room
/// grows in doublings from here.
const LEAST: usize = 8_192;

/// The largest size asked for so far, by server and model: a smaller request
/// in between must not make the server load the model anew.
static ASKED: Mutex<Option<HashMap<String, usize>>> = Mutex::new(None);

/// How much context to ask for: what this request needs and its answer, in
/// doublings, within `window`.
pub fn room(key: &str, need: usize, window: usize) -> usize {
    let mut asked = ASKED.lock().unwrap();
    let before = asked.get_or_insert_with(HashMap::new).entry(key.to_string()).or_insert(0);
    *before = need.max(LEAST).max(*before).next_power_of_two().min(window.max(2_048));
    *before
}

/// The window worth asking for on this machine: the trained length, within a
/// quarter of the memory that is free (`kv` bytes for each token), and within
/// 32,768 tokens where the memory cannot be known.
pub fn window(trained: usize, kv: Option<usize>, free: Option<usize>) -> usize {
    let fits = kv.zip(free).filter(|(kv, _)| *kv > 0).map_or(32_768, |(kv, free)| free / 4 / kv);
    trained.min(fits.max(LEAST))
}

/// Free memory of this machine in bytes, when the server runs on it.
pub fn free_memory(base_url: &str) -> Option<usize> {
    let host = reqwest::Url::parse(base_url).ok()?.host_str()?.to_string();
    if !matches!(host.as_str(), "localhost" | "127.0.0.1" | "[::1]") {
        return None;
    }
    let text = std::fs::read_to_string("/proc/meminfo").ok()?;
    let kb: usize = text.lines().find_map(|l| l.strip_prefix("MemAvailable:"))?.split_whitespace().next()?.parse().ok()?;
    Some(kb * 1024)
}

/// About how many tokens a request needs, its answer included. Pictures do
/// not count by the length of their data.
pub fn need(openai: &Value) -> usize {
    fn text(v: &Value) -> usize {
        match v {
            Value::String(s) if s.starts_with("data:") => 4_000,
            Value::String(s) => s.len(),
            Value::Array(a) => a.iter().map(text).sum(),
            Value::Object(o) => o.iter().map(|(k, v)| k.len() + 4 + text(v)).sum(),
            _ => 4,
        }
    }
    let answer = openai["max_tokens"].as_u64().or(openai["max_completion_tokens"].as_u64()).unwrap_or(4_096).min(4_096);
    (text(&openai["messages"]) + text(&openai["tools"])) * 10 / 35 + answer as usize
}

/// An OpenAI-style request as the server's own.
pub fn body(openai: &Value, num_ctx: usize) -> Value {
    let mut options = Map::new();
    options.insert("num_ctx".into(), json!(num_ctx));
    for (from, to) in [("max_tokens", "num_predict"), ("max_completion_tokens", "num_predict"), ("temperature", "temperature"), ("top_p", "top_p"), ("top_k", "top_k"), ("min_p", "min_p"), ("seed", "seed"), ("stop", "stop"), ("presence_penalty", "presence_penalty"), ("frequency_penalty", "frequency_penalty")] {
        if let Some(v) = openai.get(from).filter(|v| !v.is_null()) {
            options.insert(to.into(), v.clone());
        }
    }
    // An answer longer than the room only pushes the request out of it.
    if let Some(n) = options.get("num_predict").and_then(Value::as_u64).filter(|n| *n as usize > num_ctx / 2) {
        options.insert("num_predict".into(), json!(n.min(num_ctx as u64 / 2)));
    }
    let mut names: HashMap<&str, &str> = HashMap::new();
    let mut messages = Vec::new();
    for m in openai["messages"].as_array().into_iter().flatten() {
        for c in m["tool_calls"].as_array().into_iter().flatten() {
            names.extend(c["id"].as_str().zip(c["function"]["name"].as_str()));
        }
        let mut said = message(m);
        if let Some(name) = m["tool_call_id"].as_str().and_then(|id| names.get(id)) {
            said["tool_name"] = json!(name);
        }
        messages.push(said);
    }
    let mut out = json!({"model": openai["model"], "messages": messages, "stream": true, "options": options,
        // Too long is an error to act on, never a silent cut.
        "truncate": false, "shift": false});
    if let Some(tools) = openai.get("tools") {
        out["tools"] = tools.clone();
    }
    match openai["response_format"]["type"].as_str() {
        Some("json_object") => out["format"] = json!("json"),
        Some("json_schema") => out["format"] = openai["response_format"]["json_schema"]["schema"].clone(),
        _ => {}
    }
    out
}

fn message(m: &Value) -> Value {
    let mut out = json!({"role": m["role"], "content": ""});
    let mut images = Vec::new();
    match &m["content"] {
        Value::String(s) => out["content"] = json!(s),
        Value::Array(parts) => {
            let text: Vec<&str> = parts.iter().filter_map(|p| p["text"].as_str()).collect();
            out["content"] = json!(text.join("\n"));
            images.extend(parts.iter().filter_map(|p| p["image_url"]["url"].as_str()?.split_once("base64,").map(|(_, data)| json!(data))));
        }
        _ => {}
    }
    if !images.is_empty() {
        out["images"] = Value::Array(images);
    }
    if let Some(calls) = m["tool_calls"].as_array() {
        out["tool_calls"] = calls.iter().map(|c| {
            let arguments = c["function"]["arguments"].as_str().and_then(|a| serde_json::from_str::<Value>(a).ok()).filter(Value::is_object).unwrap_or_else(|| json!({}));
            json!({"function": {"name": c["function"]["name"], "arguments": arguments}})
        }).collect();
    }
    out
}

/// The server's reply (one JSON object a line) as the stream of events the
/// OpenAI grammar reads.
#[derive(Default)]
pub struct Lines {
    rest: Vec<u8>,
    calls: usize,
}

impl Lines {
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<u8> {
        self.rest.extend_from_slice(bytes);
        let mut out = String::new();
        while let Some(end) = self.rest.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.rest.drain(..=end).collect();
            out.push_str(&self.line(&line));
        }
        out.into_bytes()
    }

    /// What came without a line end.
    pub fn finish(&mut self) -> Vec<u8> {
        let line = std::mem::take(&mut self.rest);
        self.line(&line).into_bytes()
    }

    fn line(&mut self, line: &[u8]) -> String {
        let Ok(v) = serde_json::from_slice::<Value>(line) else { return String::new() };
        if v.get("error").is_some() {
            return format!("data: {}\n\n", json!({"error": {"message": v["error"]}}));
        }
        let mut delta = json!({"content": v["message"]["content"].as_str().unwrap_or("")});
        if let Some(t) = v["message"]["thinking"].as_str().filter(|t| !t.is_empty()) {
            delta["reasoning_content"] = json!(t);
        }
        if let Some(calls) = v["message"]["tool_calls"].as_array().filter(|c| !c.is_empty()) {
            delta["tool_calls"] = calls.iter().map(|c| {
                self.calls += 1;
                json!({"index": self.calls - 1, "id": format!("call_{}", uuid::Uuid::new_v4().simple()), "type": "function",
                    "function": {"name": c["function"]["name"], "arguments": c["function"]["arguments"].to_string()}})
            }).collect();
        }
        let mut out = format!("data: {}\n\n", json!({"model": v["model"], "choices": [{"index": 0, "delta": delta}]}));
        if v["done"] == true {
            let why = match v["done_reason"].as_str() {
                Some("length") => "length",
                _ if self.calls > 0 => "tool_calls",
                _ => "stop",
            };
            let n = |k: &str| v[k].as_u64().unwrap_or(0);
            let (read, wrote) = (n("prompt_eval_count"), n("eval_count"));
            out.push_str(&format!("data: {}\n\ndata: [DONE]\n\n", json!({"choices": [{"index": 0, "delta": {}, "finish_reason": why}], "usage": {"prompt_tokens": read, "completion_tokens": wrote, "total_tokens": read + wrote}})));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn room_grows_with_the_request_and_never_shrinks() {
        assert_eq!(room("t/a", 3_000, 40_000), 8_192);
        assert_eq!(room("t/a", 9_000, 40_000), 16_384);
        assert_eq!(room("t/a", 100, 40_000), 16_384, "a small request does not load the model anew");
        assert_eq!(room("t/a", 90_000, 40_000), 40_000);
        assert_eq!(window(131_072, Some(131_072), Some(16 << 30)), 32_768);
        assert_eq!(window(131_072, Some(131_072), Some(1 << 30)), 8_192);
        assert_eq!(window(4_096, None, None), 4_096);
    }

    #[test]
    fn a_request_and_its_reply_are_said_the_servers_way() {
        let sent = body(&json!({"model": "m", "max_tokens": 99_999, "temperature": 0.5, "messages": [
            {"role": "user", "content": [{"type": "text", "text": "look"}, {"type": "image_url", "image_url": {"url": "data:image/png;base64,QUJD"}}]},
            {"role": "assistant", "content": null, "tool_calls": [{"id": "1", "type": "function", "function": {"name": "Read", "arguments": "{\"file_path\":\"a\"}"}}]},
            {"role": "tool", "tool_call_id": "1", "content": "text of a"}]}), 8_192);
        assert_eq!(sent["options"], json!({"num_ctx": 8192, "num_predict": 4096, "temperature": 0.5}));
        assert_eq!(sent["messages"][0], json!({"role": "user", "content": "look", "images": ["QUJD"]}));
        assert_eq!(sent["messages"][1]["tool_calls"][0]["function"]["arguments"]["file_path"], "a");
        assert_eq!(sent["messages"][2], json!({"role": "tool", "content": "text of a", "tool_name": "Read"}));
        let mut lines = Lines::default();
        let mut got = lines.feed(b"{\"message\":{\"content\":\"Hel");
        got.extend(lines.feed(b"lo\"},\"done\":false}\n{\"message\":{\"content\":\"\",\"tool_calls\":[{\"function\":{\"name\":\"Read\",\"arguments\":{\"file_path\":\"a\"}}}]},\"done\":true,\"done_reason\":\"stop\",\"prompt_eval_count\":7,\"eval_count\":2}"));
        got.extend(lines.finish());
        let text = String::from_utf8(got).unwrap();
        assert!(text.contains("\"content\":\"Hello\"") && text.contains("\"finish_reason\":\"tool_calls\"") && text.contains("\"prompt_tokens\":7"), "{text}");
        assert!(text.contains(r#""arguments":"{\"file_path\":\"a\"}""#) && text.ends_with("data: [DONE]\n\n"), "{text}");
    }
}
