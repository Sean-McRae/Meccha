//! Reading a model's reply off the wire: framing (SSE or a whole JSON body),
//! the Anthropic and OpenAI event grammars, and when a reply counts as
//! complete. Pure state machines fed with bytes, so every chunking of the
//! same reply (split at any byte, one byte at a time, all at once) parses to
//! the same result, and tests can drive them without a network.

use super::steps::Written;
use super::{
    http_status_is_transient, merge_anthropic_usage, merge_llama_timings, merge_openai_usage, parse_anthropic_message,
    parse_openai_completion_with, tool_arguments, whole_arguments, Block, Delta, DeltaCallback, LlmResponse, ProviderError, STAY, Reasoning,
    Timings, Usage,
};
use anyhow::Result;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};

/// The longest single SSE line (one event's data) or whole JSON body kept in
/// memory. Far beyond any real delta; a server that streams without ever
/// ending a line is broken, and is not allowed to exhaust memory.
pub const MAX_LINE_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_BODY_BYTES: usize = 256 * 1024 * 1024;

/// Incremental SSE decoder. Collects `data:` lines until a blank line, then
/// emits the joined payload. Linear in the bytes fed, however they are
/// split: a line is scanned for its end once.
#[derive(Default, Debug)]
pub struct SseDecoder {
    pending: Vec<u8>,
    /// Bytes at the start of `pending` already known to hold no newline.
    scanned: usize,
    data_lines: Vec<String>,
    saw_data: bool,
    started: bool,
}

impl SseDecoder {
    pub fn push(&mut self, chunk: &[u8]) -> Vec<String> {
        self.try_push(chunk).unwrap_or_default()
    }

    /// `push`, failing when one line grows past [`MAX_LINE_BYTES`].
    pub fn try_push(&mut self, chunk: &[u8]) -> Result<Vec<String>, ProviderError> {
        let mut events = Vec::new();
        self.try_push_with(chunk, |payload| {
            events.push(payload.to_string());
            Ok(())
        })?;
        Ok(events)
    }

    /// `try_push`, delivering each complete payload as a borrowed str: lines
    /// are read as slices of the buffer (no String per line, no event Vec),
    /// and a payload of one `data:` line is handed over without a join copy.
    pub fn try_push_with<F>(&mut self, chunk: &[u8], mut on_event: F) -> Result<(), ProviderError>
    where
        F: FnMut(&str) -> Result<(), ProviderError>,
    {
        let mut pending = std::mem::take(&mut self.pending);
        pending.extend_from_slice(chunk);
        let mut start = 0usize;
        let mut search = self.scanned.min(pending.len());
        let mut failed = None;
        while let Some(off) = pending[search..].iter().position(|b| *b == b'\n') {
            let end = search + off;
            let mut line = &pending[start..end];
            if let Some(stripped) = line.strip_suffix(b"\r") {
                line = stripped;
            }
            if let Err(err) = self.line_bytes(line, &mut on_event) {
                failed = Some(err);
                break;
            }
            start = end + 1;
            search = start;
        }
        if failed.is_none() {
            pending.drain(..start);
            self.scanned = pending.len();
            self.pending = pending;
            if self.pending.len() > MAX_LINE_BYTES {
                return Err(ProviderError::Invalid(format!("the server sent a line over {} MiB without ending it", MAX_LINE_BYTES >> 20)));
            }
            return Ok(());
        }
        pending.drain(..start);
        self.pending = pending;
        Err(failed.expect("checked above"))
    }

    fn line_bytes<F>(&mut self, bytes: &[u8], on_event: &mut F) -> Result<(), ProviderError>
    where
        F: FnMut(&str) -> Result<(), ProviderError>,
    {
        let line = match std::str::from_utf8(bytes) {
            Ok(text) => std::borrow::Cow::Borrowed(text),
            Err(_) => std::borrow::Cow::Owned(String::from_utf8_lossy(bytes).into_owned()),
        };
        // A byte order mark may open the stream.
        let line: &str = if self.started { line.as_ref() } else { line.trim_start_matches('\u{feff}') };
        self.started = true;
        if line.is_empty() {
            self.saw_data = false;
            if !self.data_lines.is_empty() {
                // One data line is the whole payload: no join copy.
                if self.data_lines.len() == 1 {
                    if let Some(payload) = self.data_lines.pop() {
                        return on_event(&payload);
                    }
                }
                let payload = self.data_lines.join("\n");
                self.data_lines.clear();
                return on_event(&payload);
            }
            return Ok(());
        }
        if let Some(rest) = line.strip_prefix("data:") {
            self.saw_data = true;
            self.data_lines.push(rest.strip_prefix(' ').unwrap_or(rest).to_string());
        } else if line == "data" {
            // A field name alone is the field with an empty value.
            self.saw_data = true;
            self.data_lines.push(String::new());
        } else if line.starts_with(':') || line.starts_with("event:") || line.starts_with("id:") || line.starts_with("retry:") {
            // metadata
        } else if line.trim_start().starts_with('{') && !self.saw_data {
            // Tolerate servers that send raw JSON lines without SSE framing.
            return on_event(line);
        }
        Ok(())
    }

    pub fn finish(&mut self) -> Vec<String> {
        let mut events = Vec::new();
        if !self.pending.is_empty() {
            let line = String::from_utf8_lossy(&self.pending).trim().to_string();
            self.pending.clear();
            self.scanned = 0;
            if let Some(rest) = line.strip_prefix("data:") {
                self.data_lines.push(rest.strip_prefix(' ').unwrap_or(rest).to_string());
            } else if line.starts_with('{') {
                events.push(line);
            }
        }
        if !self.data_lines.is_empty() {
            events.push(self.data_lines.join("\n"));
            self.data_lines.clear();
        }
        events
    }
}

/// An error a server reported inside a 200 response (an SSE `error` event,
/// or an `error` object). Most are passing trouble (overloaded, an internal
/// error) and are retried; some say the request itself is wrong (too long
/// for the context, malformed, unauthorized, unknown model), and retrying
/// those would repeat the same refusal forever, so they carry the status
/// they stand for and fail like that HTTP status would.
pub fn stream_error(error: &Value) -> ProviderError {
    let message = error
        .get("message")
        .and_then(Value::as_str)
        .or_else(|| error.as_str())
        .unwrap_or("the provider reported an error");
    let message = super::unkept::told(message);
    let words = |key: &str| error.get(key).and_then(Value::as_str).unwrap_or("").to_ascii_lowercase();
    let (kind, code_text) = (words("type"), words("code"));
    let numeric = error
        .get("code")
        .and_then(|c| c.as_u64().or_else(|| c.as_str().and_then(|s| s.trim().parse().ok())))
        .or_else(|| error.get("status").and_then(Value::as_u64))
        .filter(|c| (400..600).contains(c))
        .map(|c| c as u16);
    let named = [kind.as_str(), code_text.as_str()].iter().find_map(|word| {
        let w = word.replace(['_', '-', ' '], "");
        if w.is_empty() {
            None
        } else if w.contains("contextlength") || w.contains("invalidrequest") || w.contains("badrequest") {
            Some(400)
        } else if w.contains("authentication") || w.contains("invalidapikey") || w.contains("unauthorized") {
            Some(401)
        } else if w.contains("permission") || w.contains("forbidden") {
            Some(403)
        } else if w.contains("notfound") {
            Some(404)
        } else if w.contains("requesttoolarge") {
            Some(413)
        } else if w.contains("ratelimit") {
            Some(429)
        } else if w.contains("overloaded") {
            Some(529)
        } else {
            None
        }
    });
    match numeric.or(named) {
        Some(status) => ProviderError::Http { status, body: message, retryable: http_status_is_transient(status), retry_after: None },
        None => ProviderError::Stream(message),
    }
}

fn bad_json(payload: &str, err: serde_json::Error) -> ProviderError {
    ProviderError::Invalid(format!("bad SSE JSON: {err}: {}", payload.chars().take(200).collect::<String>()))
}

/// One protocol's grammar for a reply.
pub trait ReplyGrammar {
    /// One SSE payload (or JSON line). Returns whether it was progress (not
    /// a keep-alive).
    fn event(&mut self, payload: &str, on_delta: DeltaCallback<'_>) -> Result<bool>;
    /// The reply said it is finished (a terminal event or a stop reason).
    fn complete(&self) -> bool;
    /// The protocol's last event arrived; nothing follows it. A stop reason
    /// is not enough: usage comes after it.
    fn ended(&self) -> bool;
    /// A whole JSON reply (the server ignored `stream: true`).
    fn whole(&mut self, value: &Value, on_delta: DeltaCallback<'_>) -> Result<LlmResponse>;
    /// The streamed reply, assembled.
    fn into_response(self) -> LlmResponse;
    /// What there is of a reply that broke off, as if the output limit had
    /// ended it.
    fn broken_off(self) -> LlmResponse;
}

/// How a body is framed: decided once, from the Content-Type or the first
/// bytes, never per chunk (a later chunk can begin anywhere, even inside a
/// `data:` line).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Framing {
    Undecided,
    Sse,
    Json,
}

const SSE_FIELDS: [&str; 5] = ["data:", "event:", "id:", "retry:", ":"];

/// Bytes in, one reply out.
pub struct ReplyReader<G> {
    grammar: G,
    framing: Framing,
    decoder: SseDecoder,
    body: Vec<u8>,
    saw_event: bool,
}

impl<G: ReplyGrammar> ReplyReader<G> {
    pub fn new(grammar: G, content_type: &str) -> Self {
        let framing = if content_type.to_ascii_lowercase().contains("text/event-stream") { Framing::Sse } else { Framing::Undecided };
        Self { grammar, framing, decoder: SseDecoder::default(), body: Vec::new(), saw_event: false }
    }

    /// Feed the next bytes. Returns whether they made progress: a complete
    /// event that was not a keep-alive (SSE), or more of a JSON body.
    pub fn feed(&mut self, chunk: &[u8], on_delta: DeltaCallback<'_>) -> Result<bool> {
        if self.framing == Framing::Undecided {
            self.body.extend_from_slice(chunk);
            let text = String::from_utf8_lossy(&self.body);
            let lead = text.trim_start_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
            if lead.is_empty() || SSE_FIELDS.iter().any(|f| f.len() > lead.len() && f.starts_with(lead)) {
                if self.body.len() > MAX_LINE_BYTES {
                    return Err(ProviderError::Invalid("the server sent only whitespace".to_string()).into());
                }
                return Ok(false);
            }
            self.framing = if SSE_FIELDS.iter().any(|f| lead.starts_with(f)) { Framing::Sse } else { Framing::Json };
            let buffered = std::mem::take(&mut self.body);
            return self.feed(&buffered, on_delta);
        }
        match self.framing {
            Framing::Sse => {
                let mut progress = false;
                let mut failed: Option<anyhow::Error> = None;
                let Self { grammar, decoder, saw_event, .. } = self;
                decoder.try_push_with(chunk, |payload| {
                    if failed.is_some() || payload.trim().is_empty() {
                        return Ok(());
                    }
                    *saw_event = true;
                    match grammar.event(payload, on_delta) {
                        Ok(made) => progress |= made,
                        Err(err) => failed = Some(err),
                    }
                    Ok(())
                })?;
                if let Some(err) = failed {
                    return Err(err);
                }
                Ok(progress)
            }
            _ => {
                self.body.extend_from_slice(chunk);
                if self.body.len() > MAX_BODY_BYTES {
                    return Err(ProviderError::Invalid(format!("the reply is over {} MiB", MAX_BODY_BYTES >> 20)).into());
                }
                Ok(!chunk.is_empty())
            }
        }
    }

    fn event(&mut self, payload: &str, on_delta: DeltaCallback<'_>) -> Result<bool> {
        if payload.trim().is_empty() {
            return Ok(false);
        }
        self.saw_event = true;
        self.grammar.event(payload, on_delta)
    }

    /// The whole reply is here, whether or not the server ends the body.
    pub fn ended(&self) -> bool {
        self.framing == Framing::Sse && self.grammar.ended()
    }

    /// The body ended: the reply, or why there is none.
    /// The reply said that it is finished, whatever became of the line.
    pub fn complete(&self) -> bool {
        self.framing == Framing::Sse && self.grammar.complete()
    }

    /// The end of the stream: what is left over counts too, and the reply
    /// has to be whole.
    pub fn close(&mut self, on_delta: DeltaCallback<'_>) -> Result<()> {
        if self.framing != Framing::Sse {
            return Ok(());
        }
        // What is left was never terminated: a payload that does not
        // parse was cut by the connection ending, not malformed.
        for payload in self.decoder.finish() {
            if let Err(err) = self.event(&payload, on_delta) {
                if matches!(err.downcast_ref::<ProviderError>(), Some(ProviderError::Invalid(_))) {
                    return Err(ProviderError::Stream("the response stream ended in the middle of an event".to_string()).into());
                }
                return Err(err);
            }
        }
        if !self.grammar.complete() {
            return Err(ProviderError::Stream("the response stream ended before the reply was complete".to_string()).into());
        }
        Ok(())
    }

    /// What had arrived when the line broke.
    pub fn broken_off(self) -> Option<LlmResponse> {
        self.saw_event.then(|| self.grammar.broken_off())
    }

    pub fn finish(mut self, on_delta: DeltaCallback<'_>) -> Result<LlmResponse> {
        match self.framing {
            Framing::Undecided if self.body.iter().all(|b| b.is_ascii_whitespace()) => {
                // Nothing at all is a lost connection, not a model that chose
                // to say nothing.
                Err(ProviderError::Stream("the server closed the connection without a reply".to_string()).into())
            }
            Framing::Undecided | Framing::Json => self.finish_json(on_delta),
            Framing::Sse => {
                self.close(on_delta)?;
                Ok(self.grammar.into_response())
            }
        }
    }

    fn finish_json(mut self, on_delta: DeltaCallback<'_>) -> Result<LlmResponse> {
        let body = std::mem::take(&mut self.body);
        match serde_json::from_slice::<Value>(&body) {
            Ok(value) => {
                if let Some(error) = value.get("error").filter(|e| !e.is_null()) {
                    return Err(stream_error(error).into());
                }
                self.grammar.whole(&value, on_delta)
            }
            Err(err) => {
                // Newline-delimited JSON events (no SSE framing at all).
                let text = String::from_utf8_lossy(&body);
                let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
                if lines.len() > 1 && lines.iter().all(|l| serde_json::from_str::<serde::de::IgnoredAny>(l).is_ok()) {
                    for line in lines {
                        self.event(line, on_delta)?;
                    }
                    if !self.grammar.complete() {
                        return Err(ProviderError::Stream("the response stream ended before the reply was complete".to_string()).into());
                    }
                    return Ok(self.grammar.into_response());
                }
                if err.is_eof() {
                    // Valid so far, then it stopped: the connection ended.
                    return Err(ProviderError::Stream(format!("the reply ended midway ({err})")).into());
                }
                // Not a model server's answer at all: say what came instead.
                let start: String = text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(120).collect();
                let lower = start.to_ascii_lowercase();
                let what = if lower.starts_with("<!doctype") || lower.starts_with("<html") {
                    "the server answered with a web page, not a model reply; check the base URL (many servers need /v1 at the end)".to_string()
                } else {
                    format!("the server's answer is not JSON ({err}); it starts: {start}")
                };
                Err(ProviderError::Invalid(what).into())
            }
        }
    }
}

// ── Anthropic ──────────────────────────────────────────────────────────────

#[derive(Debug)]
enum Partial {
    Text(String),
    Thinking(String, Option<String>),
    ToolUse { id: String, name: String, initial: Value, args: String },
    /// A block type this client does not use (server tools, redacted
    /// thinking, future kinds): its deltas are skipped, the rest of the
    /// reply is kept.
    Skipped,
}

pub struct AnthropicReply {
    blocks: BTreeMap<usize, Partial>,
    usage: Usage,
    stop_reason: String,
    model: String,
    terminal: bool,
    /// Repair arguments with the common slips (the profile's `calls.repair`).
    repair: bool,
    writing: HashMap<usize, Written>,
    /// A call that waits for the end is among them: what follows waits too,
    /// and is told without all that was before it.
    stays: bool,
}

impl AnthropicReply {
    pub fn new(model: &str, repair: bool) -> Self {
        Self { stays: false, writing: HashMap::new(), blocks: BTreeMap::new(), usage: Usage::default(), stop_reason: String::new(), model: model.to_string(), terminal: false, repair }
    }

    /// The reply up to and with the call at `index`, when that one is whole.
    fn called(&mut self, index: usize) -> Option<Vec<Block>> {
        let Some(Partial::ToolUse { args, name, .. }) = self.blocks.get(&index) else { return None };
        let input = whole_arguments(args).filter(|_| !name.is_empty())?;
        let stays = STAY.contains(&name.as_str());
        let so_far = self.up_to(index, input);
        self.stays |= stays;
        Some(so_far)
    }

    /// The reply up to and with the call at `index`, which has this input.
    fn up_to(&self, index: usize, input: Value) -> Vec<Block> {
        let mut content: Vec<Block> =
            self.blocks
                .range(if self.stays { index } else { 0 }..=index)
                .filter_map(|(_, partial)| match partial {
                    Partial::Text(text) if !text.is_empty() => Some(Block::Text { text: text.clone() }),
                    Partial::Text(_) | Partial::Skipped => None,
                    Partial::Thinking(thinking, signature) => Some(Block::Thinking { thinking: thinking.clone(), signature: signature.clone(), field: None, raw: None }),
                    Partial::ToolUse { id, name, initial, args } => Some(Block::ToolUse { id: id.clone(), name: name.clone(), input: whole_arguments(args).unwrap_or_else(|| initial.clone()) }),
                })
                .collect();
        if let Some(Block::ToolUse { input: last, .. }) = content.last_mut() {
            *last = input;
        }
        content
    }
}

fn index_of(value: &Value) -> usize {
    value.get("index").and_then(Value::as_u64).unwrap_or(0) as usize
}

fn str_at<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or("")
}

impl ReplyGrammar for AnthropicReply {
    fn event(&mut self, payload: &str, on_delta: DeltaCallback<'_>) -> Result<bool> {
        if payload.trim() == "[DONE]" {
            self.terminal = true;
            return Ok(true);
        }
        let value: Value = serde_json::from_str(payload).map_err(|e| bad_json(payload, e))?;
        match str_at(&value, "type") {
            "message_start" => {
                if let Some(message) = value.get("message") {
                    if let Some(model) = message.get("model").and_then(Value::as_str).filter(|m| !m.is_empty()) {
                        self.model = model.to_string();
                    }
                    if let Some(u) = message.get("usage") {
                        merge_anthropic_usage(&mut self.usage, u);
                    }
                }
            }
            "content_block_start" => {
                let index = index_of(&value);
                let block = value.get("content_block").unwrap_or(&Value::Null);
                let partial = match str_at(block, "type") {
                    "text" => {
                        let text = str_at(block, "text").to_string();
                        if !text.is_empty() {
                            on_delta(Delta::Text(text.clone()));
                        }
                        Partial::Text(text)
                    }
                    "thinking" => {
                        let thinking = str_at(block, "thinking").to_string();
                        if !thinking.is_empty() {
                            on_delta(Delta::Thinking(thinking.clone()));
                        }
                        Partial::Thinking(thinking, block.get("signature").and_then(Value::as_str).map(str::to_string))
                    }
                    "tool_use" => Partial::ToolUse {
                        // Ids unique across the whole conversation: a
                        // server that leaves them empty must not make every
                        // turn's first call the same id.
                        id: block.get("id").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string).unwrap_or_else(crate::models::ids::mint),
                        name: str_at(block, "name").to_string(),
                        initial: block.get("input").cloned().filter(Value::is_object).unwrap_or_else(|| json!({})),
                        args: String::new(),
                    },
                    other => {
                        log::debug!("skipping a content block of type '{other}'");
                        Partial::Skipped
                    }
                };
                self.blocks.insert(index, partial);
            }
            "content_block_delta" => {
                let index = index_of(&value);
                let delta = value.get("delta").unwrap_or(&Value::Null);
                if matches!(self.blocks.get(&index), Some(Partial::Skipped)) {
                    return Ok(true);
                }
                match str_at(delta, "type") {
                    "text_delta" => {
                        let text = str_at(delta, "text");
                        if !text.is_empty() {
                            on_delta(Delta::Text(text.to_string()));
                            match self.blocks.get_mut(&index) {
                                Some(Partial::Text(existing)) => existing.push_str(text),
                                _ => {
                                    self.blocks.insert(index, Partial::Text(text.to_string()));
                                }
                            }
                        }
                    }
                    "thinking_delta" => {
                        let thinking = str_at(delta, "thinking");
                        if !thinking.is_empty() {
                            on_delta(Delta::Thinking(thinking.to_string()));
                            match self.blocks.get_mut(&index) {
                                Some(Partial::Thinking(existing, _)) => existing.push_str(thinking),
                                _ => {
                                    self.blocks.insert(index, Partial::Thinking(thinking.to_string(), None));
                                }
                            }
                        }
                    }
                    "signature_delta" => {
                        if let Some(Partial::Thinking(_, signature)) = self.blocks.get_mut(&index) {
                            signature.get_or_insert_with(String::new).push_str(str_at(delta, "signature"));
                        }
                    }
                    "input_json_delta" => {
                        let part = str_at(delta, "partial_json");
                        let mut more = None;
                        if let Some(Partial::ToolUse { args, name, .. }) = self.blocks.get_mut(&index) {
                            args.push_str(part);
                            more = self.writing.entry(index).or_default().more(name, args);
                            on_delta(Delta::Arguments(name.clone(), part.to_string()));
                        }
                        if !part.is_empty() {
                            on_delta(Delta::ToolInput(part.chars().count()));
                        }
                        if let Some(input) = more {
                            on_delta(Delta::Writing(self.up_to(index, input)));
                        }
                    }
                    _ => {}
                }
            }
            "content_block_stop" => {
                if let Some(so_far) = self.called(index_of(&value)) {
                    on_delta(Delta::Call(so_far));
                }
            }
            "message_delta" => {
                if let Some(reason) = value.get("delta").and_then(|d| d.get("stop_reason")).and_then(Value::as_str) {
                    self.stop_reason = reason.to_string();
                }
                if let Some(u) = value.get("usage") {
                    merge_anthropic_usage(&mut self.usage, u);
                }
            }
            "message_stop" => self.terminal = true,
            "error" => return Err(stream_error(value.get("error").unwrap_or(&Value::Null)).into()),
            // An error object without the event type (proxies, gateways).
            "" if value.get("error").is_some_and(|e| !e.is_null()) => return Err(stream_error(&value["error"]).into()),
            "ping" => return Ok(false),
            _ => {}
        }
        Ok(true)
    }

    fn complete(&self) -> bool {
        self.terminal || !self.stop_reason.is_empty()
    }

    fn ended(&self) -> bool {
        self.terminal
    }

    fn whole(&mut self, value: &Value, on_delta: DeltaCallback<'_>) -> Result<LlmResponse> {
        let mut parsed = parse_anthropic_message(value)?;
        parsed.model = value.get("model").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| self.model.clone());
        for block in &parsed.content {
            match block {
                Block::Text { text } => on_delta(Delta::Text(text.clone())),
                Block::Thinking { thinking, .. } => on_delta(Delta::Thinking(thinking.clone())),
                _ => {}
            }
        }
        Ok(parsed)
    }

    fn broken_off(mut self) -> LlmResponse {
        self.stop_reason = "max_tokens".to_string();
        self.into_response()
    }

    fn into_response(mut self) -> LlmResponse {
        let mut content = Vec::new();
        for (index, partial) in self.blocks {
            match partial {
                Partial::Text(text) if !text.is_empty() => content.push(Block::Text { text }),
                Partial::Text(_) | Partial::Skipped => {}
                Partial::Thinking(thinking, signature) => content.push(Block::Thinking { thinking, signature, field: None, raw: None }),
                Partial::ToolUse { id, name, initial, args } => {
                    let trimmed = args.trim();
                    let input = if trimmed.is_empty() { initial } else { tool_arguments(trimmed, self.stop_reason == "max_tokens", self.repair) };
                    let input = self.writing.remove(&index).unwrap_or_default().or(input);
                    content.push(Block::ToolUse { id, name, input });
                }
            }
        }
        let stop_reason = if self.stop_reason.is_empty() { "end_turn".to_string() } else { self.stop_reason };
        LlmResponse { content, stop_reason, usage: self.usage, model: self.model, timings: None }
    }
}

// ── OpenAI-compatible ──────────────────────────────────────────────────────

#[derive(Default, Debug)]
struct CallPart {
    id: String,
    name: String,
    args: String,
    end: ObjectEnd,
    /// It was whole and has been handed over: nothing changes it any more.
    told: bool,
    /// Its id is Meccha's: the server had not said one by then.
    minted: bool,
}

/// Finds the end of a JSON object that comes in pieces, reading each piece
/// once.
#[derive(Default, Debug)]
struct ObjectEnd {
    depth: usize,
    text: bool,
    escaped: bool,
}

impl ObjectEnd {
    /// Whether the object ends in `piece`.
    fn within(&mut self, piece: &str) -> bool {
        let mut ended = false;
        for byte in piece.bytes() {
            match byte {
                _ if self.escaped => self.escaped = false,
                b'\\' if self.text => self.escaped = true,
                b'"' => self.text = !self.text,
                _ if self.text => {}
                b'{' | b'[' => self.depth += 1,
                b'}' | b']' => {
                    self.depth = self.depth.saturating_sub(1);
                    ended |= self.depth == 0;
                }
                _ => {}
            }
        }
        ended && self.depth == 0
    }
}

pub struct OpenAiReply {
    text: String,
    /// Reasoning in whichever field the server uses, kept so it can be
    /// replayed in that field.
    thinking: Reasoning,
    /// llama.cpp's own speed measurements, when it sends them.
    timings: Option<Timings>,
    repair: bool,
    calls: BTreeMap<usize, CallPart>,
    /// The call a wire index currently stands for: servers that give every
    /// call index 0 (or none) start a new call with a new id.
    alias: HashMap<usize, usize>,
    writing: HashMap<usize, Written>,
    /// As in [`AnthropicReply`].
    stays: bool,
    usage: Usage,
    stop_reason: String,
    model: String,
    terminal: bool,
}

impl OpenAiReply {
    pub fn new(model: &str, repair: bool) -> Self {
        Self {
            text: String::new(),
            thinking: Reasoning::default(),
            timings: None,
            repair,
            calls: BTreeMap::new(),
            alias: HashMap::new(),
            writing: HashMap::new(),
            stays: false,
            usage: Usage::default(),
            stop_reason: String::new(),
            model: model.to_string(),
            terminal: false,
        }
    }

    fn call_delta(&mut self, pos: usize, call: &Value, on_delta: DeltaCallback<'_>) {
        let wire = call.get("index").and_then(Value::as_u64).map(|v| v as usize).unwrap_or(pos);
        let id = str_at(call, "id");
        let nothing = Value::Null;
        let function = call.get("function").unwrap_or(&nothing);
        let name = str_at(function, "name");
        let more = match function.get("arguments") {
            Some(Value::String(s)) => s.trim().to_string(),
            Some(Value::Null) | None => String::new(),
            Some(other) => other.to_string(),
        };
        let mut key = self.alias.get(&wire).copied().unwrap_or(wire);
        // A different id at an index already in use is a new call; one that
        // comes alone after a call without any is that call's.
        let late = |c: &CallPart| c.minted && name.is_empty() && more.is_empty();
        if !id.is_empty() && self.calls.get(&key).is_some_and(|c| !c.id.is_empty() && c.id != id && !late(c)) {
            key = self.calls.keys().next_back().map_or(0, |k| k + 1).max(wire);
            self.alias.insert(wire, key);
        }
        // After its end a call is only said again, or the next one begins:
        // some servers tell calls apart by neither index nor id.
        let mut same = String::new();
        if let Some(whole) = self.calls.get(&key).filter(|c| c.told) {
            let another = if more.is_empty() { !name.is_empty() && name != whole.name } else { more.starts_with('{') && more != whole.args.trim() };
            if !id.is_empty() || !another {
                return;
            }
            same = whole.name.clone();
            key = self.calls.keys().next_back().map_or(0, |k| k + 1).max(wire);
            self.alias.insert(wire, key);
        }
        let entry = self.calls.entry(key).or_default();
        if entry.name.is_empty() && name.is_empty() {
            entry.name = same;
        }
        if !id.is_empty() {
            entry.id = id.to_string();
        }
        // Names arrive whole in the first piece; some servers repeat them
        // in every piece, or send them cumulatively.
        if !name.is_empty() && name != entry.name {
            if name.starts_with(entry.name.as_str()) {
                entry.name = name.to_string();
            } else {
                entry.name.push_str(name);
            }
        }
        let before = entry.args.len();
        match function.get("arguments") {
            Some(Value::String(s)) => entry.args.push_str(s),
            Some(Value::Null) | None => {}
            Some(other) => entry.args.push_str(&other.to_string()),
        }
        if entry.args.len() > before {
            on_delta(Delta::Arguments(entry.name.clone(), entry.args[before..].to_string()));
            on_delta(Delta::ToolInput(entry.args[before..].chars().count()));
        }
        let CallPart { end, args, .. } = entry;
        if end.within(&args[before..]) && !entry.name.is_empty() && whole_arguments(&entry.args).is_some() {
            entry.told = true;
            let stays = STAY.contains(&entry.name.as_str());
            let so_far = self.called(key);
            self.stays |= stays;
            on_delta(Delta::Call(so_far));
        } else if let Some(input) = self.writing.entry(key).or_default().more(&entry.name, &entry.args) {
            let mut so_far = self.called(key);
            if let Some(Block::ToolUse { input: last, .. }) = so_far.last_mut() {
                *last = input;
            }
            on_delta(Delta::Writing(so_far));
        }
    }

    /// The reply up to and with the call `key`.
    fn called(&mut self, key: usize) -> Vec<Block> {
        let mut content = if self.stays { Vec::new() } else { self.thinking.clone().into_blocks() };
        if !self.text.is_empty() && !self.stays {
            content.push(Block::Text { text: self.text.clone() });
        }
        for (_, call) in self.calls.range_mut(if self.stays { key } else { 0 }..=key).filter(|(_, c)| !c.name.is_empty() || !c.args.trim().is_empty()) {
            // It keeps the id it is known by from here on.
            if call.id.is_empty() {
                call.id = crate::models::ids::mint();
                call.minted = true;
            }
            content.push(Block::ToolUse { id: call.id.clone(), name: call.name.clone(), input: whole_arguments(&call.args).unwrap_or_else(|| json!({})) });
        }
        content
    }
}

impl ReplyGrammar for OpenAiReply {
    fn event(&mut self, payload: &str, on_delta: DeltaCallback<'_>) -> Result<bool> {
        if payload.trim() == "[DONE]" {
            self.terminal = true;
            return Ok(true);
        }
        let value: Value = serde_json::from_str(payload).map_err(|e| bad_json(payload, e))?;
        if let Some(err) = value.get("error").filter(|e| !e.is_null()) {
            return Err(stream_error(err).into());
        }
        if let Some(model) = value.get("model").and_then(Value::as_str).filter(|m| !m.is_empty()) {
            self.model = model.to_string();
        }
        if let Some(u) = value.get("usage").filter(|u| !u.is_null()) {
            merge_openai_usage(&mut self.usage, u);
        }
        merge_llama_timings(&mut self.usage, &value);
        if let Some(t) = Timings::from_llama(&value) {
            self.timings = Some(t);
        }
        if let Some((read, of)) = value.get("prompt_progress").and_then(|p| Some((p["processed"].as_u64()?, p["total"].as_u64()?))) {
            on_delta(Delta::Reading(read.min(of), of));
        }
        let Some(choice) = value.get("choices").and_then(|c| c.get(0)) else {
            return Ok(true);
        };
        if let Some(reason) = choice.get("finish_reason").and_then(Value::as_str) {
            self.stop_reason = match reason {
                "tool_calls" | "function_call" => "tool_use".to_string(),
                "length" => "max_tokens".to_string(),
                "stop" => "end_turn".to_string(),
                other => other.to_string(),
            };
        }
        let Some(delta) = choice.get("delta").or_else(|| choice.get("message")) else {
            return Ok(true);
        };
        match delta.get("content") {
            Some(Value::String(s)) if !s.is_empty() => {
                on_delta(Delta::Text(s.clone()));
                self.text.push_str(s);
            }
            Some(Value::Array(parts)) => {
                for s in parts.iter().filter_map(|p| p.get("text").and_then(Value::as_str)).filter(|s| !s.is_empty()) {
                    on_delta(Delta::Text(s.to_string()));
                    self.text.push_str(s);
                }
            }
            _ => {}
        }
        for shown in self.thinking.absorb(delta) {
            on_delta(Delta::Thinking(shown));
        }
        if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
            for (pos, call) in calls.iter().enumerate() {
                self.call_delta(pos, call, on_delta);
            }
        }
        Ok(true)
    }

    fn complete(&self) -> bool {
        self.terminal || !self.stop_reason.is_empty()
    }

    fn ended(&self) -> bool {
        self.terminal
    }

    fn whole(&mut self, value: &Value, on_delta: DeltaCallback<'_>) -> Result<LlmResponse> {
        let mut parsed = parse_openai_completion_with(value, self.repair)?;
        parsed.timings = Timings::from_llama(value);
        parsed.model = value.get("model").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| self.model.clone());
        for block in &parsed.content {
            match block {
                Block::Text { text } => on_delta(Delta::Text(text.clone())),
                Block::Thinking { thinking, .. } => on_delta(Delta::Thinking(thinking.clone())),
                _ => {}
            }
        }
        Ok(parsed)
    }

    fn broken_off(mut self) -> LlmResponse {
        self.stop_reason = "max_tokens".to_string();
        self.into_response()
    }

    fn into_response(self) -> LlmResponse {
        let mut content = self.thinking.into_blocks();
        if !self.text.is_empty() {
            content.push(Block::Text { text: self.text });
        }
        let mut stop_reason = if self.stop_reason.is_empty() { "end_turn".to_string() } else { self.stop_reason };
        // A piece with neither a name nor arguments is no call at all.
        let calls: Vec<(usize, CallPart)> =
            self.calls.into_iter().filter(|(_, c)| !c.name.is_empty() || !c.args.trim().is_empty()).collect();
        let mut writing = self.writing;
        // Calls cut off by the output limit keep `max_tokens`, so the agent
        // knows the last one is incomplete.
        let cut_off = stop_reason == "max_tokens";
        if !calls.is_empty() && !cut_off {
            stop_reason = "tool_use".to_string();
        }
        for (key, call) in calls {
            let id = if call.id.is_empty() { crate::models::ids::mint() } else { call.id };
            let trimmed = call.args.trim();
            let input = if trimmed.is_empty() { json!({}) } else { tool_arguments(trimmed, cut_off, self.repair) };
            let input = writing.remove(&key).unwrap_or_default().or(input);
            content.push(Block::ToolUse { id, name: call.name, input });
        }
        LlmResponse { content, stop_reason, usage: self.usage, model: self.model, timings: self.timings }
    }
}
