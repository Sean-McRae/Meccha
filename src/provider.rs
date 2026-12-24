//! LLM provider client. Supports Anthropic-style and OpenAI-style chat APIs,
//! streaming SSE, tool calls, and model discovery. Provider-agnostic by design.

#[cfg(test)]
mod golden;
pub mod probe;
pub mod shape;
pub mod think;

use crate::config::{Protocol, ProviderConfig};
use crate::models::{CallOptions, Lane};
use anyhow::{anyhow, Context as _, Result};
use bytes::BytesMut;
use futures_util::StreamExt;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Usage {
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default)]
    pub cache_read_input_tokens: u64,
    #[serde(default)]
    pub cache_creation_input_tokens: u64,
}

impl Usage {
    pub fn add_assign(&mut self, other: &Usage) {
        self.input_tokens += other.input_tokens;
        self.output_tokens += other.output_tokens;
        self.cache_read_input_tokens += other.cache_read_input_tokens;
        self.cache_creation_input_tokens += other.cache_creation_input_tokens;
    }

    pub fn total(&self) -> u64 {
        self.input_tokens + self.output_tokens + self.cache_read_input_tokens + self.cache_creation_input_tokens
    }

    /// Estimated USD cost from configured per-million token prices.
    pub fn cost_usd(&self, pricing: &crate::config::ProviderPricing) -> f64 {
        (self.input_tokens as f64 * pricing.input_per_million
            + self.output_tokens as f64 * pricing.output_per_million
            + self.cache_read_input_tokens as f64 * pricing.cache_read_per_million
            + self.cache_creation_input_tokens as f64 * pricing.cache_creation_per_million)
            / 1_000_000.0
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Message {
    pub role: String,
    pub content: Vec<Block>,
}

impl Message {
    pub fn user_text(text: impl Into<String>) -> Self {
        Self {
            role: "user".to_string(),
            content: vec![Block::Text { text: text.into() }],
        }
    }

    pub fn assistant_text(text: impl Into<String>) -> Self {
        Self {
            role: "assistant".to_string(),
            content: vec![Block::Text { text: text.into() }],
        }
    }

    pub fn user_blocks(content: Vec<Block>) -> Self {
        Self {
            role: "user".to_string(),
            content,
        }
    }

    pub fn assistant_blocks(content: Vec<Block>) -> Self {
        Self {
            role: "assistant".to_string(),
            content,
        }
    }

    pub fn text(&self) -> String {
        self.content
            .iter()
            .filter_map(|b| match b {
                Block::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// What the person typed: the text without context blocks the harness
    /// attached after it (a later `Text` block that opens with a tag, such
    /// as the one-time `<environment>` snapshot).
    pub fn prompt_text(&self) -> String {
        self.content
            .iter()
            .filter_map(|b| match b {
                Block::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .enumerate()
            .filter(|(index, text)| *index == 0 || !text.trim_start().starts_with('<'))
            .map(|(_, text)| text)
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub fn has_tool_use(&self) -> bool {
        self.content.iter().any(|b| matches!(b, Block::ToolUse { .. }))
    }
}

/// Opens the per-request block of volatile harness state (date, mission
/// ledger, todos). It rides at the very end of the request and is never
/// stored in the history, so everything before it stays byte-identical
/// from one request to the next and the server's prompt cache keeps
/// matching.
pub const TURN_CONTEXT_OPEN: &str = "<turn_context>";
pub const TURN_CONTEXT_CLOSE: &str = "</turn_context>";

/// `messages` with `context` (already wrapped in the turn-context tags)
/// appended to the newest message, which is always the user's side when a
/// request is sent. The history itself is left untouched.
pub fn with_turn_context(messages: &[Message], context: &str) -> Vec<Message> {
    let mut out = messages.to_vec();
    if context.trim().is_empty() {
        return out;
    }
    match out.last_mut() {
        Some(last) if last.role == "user" => last.content.push(Block::Text { text: context.to_string() }),
        _ => {}
    }
    out
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum Block {
    #[serde(rename = "text")]
    Text { text: String },
    #[serde(rename = "thinking")]
    Thinking {
        thinking: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        signature: Option<String>,
        /// The response field it arrived in (`reasoning_content`,
        /// `reasoning`, `thinking`, `reasoning_details`, or `content` when
        /// written inline): it is replayed in that same field.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        field: Option<String>,
        /// The exact bytes to replay when they are not `thinking` itself:
        /// inline tags with their whitespace, a `reasoning_details` array.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        raw: Option<Value>,
    },
    #[serde(rename = "tool_use")]
    ToolUse {
        id: String,
        name: String,
        input: Value,
    },
    #[serde(rename = "tool_result")]
    ToolResult {
        tool_use_id: String,
        content: String,
        #[serde(default)]
        is_error: bool,
    },
    /// An image a tool showed the model (Read of a PNG), right after that
    /// tool's result. `source` names it when the pixels are not attached.
    #[serde(rename = "image")]
    Image {
        media_type: String,
        data: String,
        source: String,
        #[serde(default)]
        width: u32,
        #[serde(default)]
        height: u32,
    },
}

/// Only the most recent images are sent: each costs as much context as a
/// long file, and older views are superseded by newer ones. Earlier images
/// become a line of text naming them, so the model can Read one again.
pub const MAX_ATTACHED_IMAGES: usize = 3;

/// Whether each `Block::Image` in `messages`, in order, is sent with its
/// pixels: only the last [`MAX_ATTACHED_IMAGES`], and none when the server
/// does not take images.
fn attached_images(messages: &[Message], images: bool) -> Vec<bool> {
    let total = messages
        .iter()
        .flat_map(|m| &m.content)
        .filter(|b| matches!(b, Block::Image { .. }))
        .count();
    (0..total).map(|i| images && i + MAX_ATTACHED_IMAGES >= total).collect()
}

fn image_placeholder(source: &str, images: bool) -> String {
    if images {
        format!("[image {source} is no longer attached; Read it again to look at it]")
    } else {
        format!("[image {source} not shown: the model server does not accept images]")
    }
}

/// True when the request carries image pixels to the server.
fn sends_images(messages: &[Message]) -> bool {
    messages.iter().flat_map(|m| &m.content).any(|b| matches!(b, Block::Image { .. }))
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ToolDef {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
}

impl ToolDef {
    pub fn new(name: &str, description: &str, input_schema: Value) -> Self {
        Self {
            name: name.to_string(),
            description: description.to_string(),
            input_schema,
        }
    }
}

#[derive(Clone, Debug)]
pub struct ChatRequest {
    pub model: String,
    pub system: String,
    pub messages: Vec<Message>,
    pub tools: Vec<ToolDef>,
    pub max_tokens: u32,
    pub temperature: Option<f32>,
}

impl ChatRequest {
    pub fn new(model: &str, system: &str, messages: Vec<Message>, tools: Vec<ToolDef>, max_tokens: u32) -> Self {
        Self {
            model: model.to_string(),
            system: system.to_string(),
            messages,
            tools,
            max_tokens,
            temperature: None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct LlmResponse {
    pub content: Vec<Block>,
    pub stop_reason: String,
    pub usage: Usage,
    pub model: String,
    /// Measured speed of this reply (the server's own timings when it
    /// sends them, else the clock).
    pub timings: Option<Timings>,
}

/// Tokens a second for one reply.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Timings {
    pub generation_tps: Option<f64>,
    pub prefill_tps: Option<f64>,
    /// From the server (llama.cpp `timings`), not the clock.
    pub from_server: bool,
}

impl Timings {
    /// llama.cpp's `timings` object.
    pub fn from_llama(value: &Value) -> Option<Timings> {
        let t = value.get("timings")?;
        let rate = |per_second: &str, n: &str, ms: &str| {
            t.get(per_second).and_then(Value::as_f64).filter(|v| *v > 0.0).or_else(|| {
                let n = t.get(n).and_then(Value::as_f64)?;
                let ms = t.get(ms).and_then(Value::as_f64).filter(|v| *v > 0.0)?;
                Some(n * 1000.0 / ms)
            })
        };
        let timings = Timings {
            generation_tps: rate("predicted_per_second", "predicted_n", "predicted_ms"),
            prefill_tps: rate("prompt_per_second", "prompt_n", "prompt_ms"),
            from_server: true,
        };
        (timings.generation_tps.is_some() || timings.prefill_tps.is_some()).then_some(timings)
    }
}

impl LlmResponse {
    pub fn text(&self) -> String {
        self.content
            .iter()
            .filter_map(|b| match b {
                Block::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

#[derive(Clone, Debug)]
pub enum Delta {
    Text(String),
    Thinking(String),
    /// Characters of a tool call's arguments streamed so far in this piece
    /// (a long Write streams for minutes): progress, not content.
    ToolInput(usize),
}

pub type DeltaCallback<'a> = &'a (dyn Fn(Delta) + Send + Sync);

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ModelInfo {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owned_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output: Option<u32>,
}

#[derive(Clone, Debug)]
pub struct ModelList {
    pub models: Vec<ModelInfo>,
    pub server_version: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum ProviderError {
    #[error("HTTP {status}: {body}")]
    Http {
        status: u16,
        body: String,
        retryable: bool,
        /// From a `Retry-After` (or `retry-after-ms`) response header.
        retry_after: Option<Duration>,
    },
    #[error("network error: {0}")]
    Network(String),
    /// No connection could be made (refused, DNS, no route): the server was
    /// never reached, as opposed to a connection lost midway.
    #[error("network error: {0}")]
    Connect(String),
    #[error("invalid provider response: {0}")]
    Invalid(String),
    #[error("provider stream error: {0}")]
    Stream(String),
    /// The prompt does not fit the model's context window.
    #[error("the prompt does not fit the model's context window{}: {body}", window_text(*limit, *used))]
    Overflow { limit: Option<usize>, used: Option<usize>, body: String },
}

fn window_text(limit: Option<usize>, used: Option<usize>) -> String {
    match (limit, used) {
        (Some(l), Some(u)) => format!(" ({u} tokens > {l})"),
        (Some(l), None) => format!(" ({l} tokens)"),
        _ => String::new(),
    }
}

/// reqwest hides the root cause ("Connection refused", "dns error") behind
/// "error sending request"; append it so users can act on the message.
fn network_error_text(err: &reqwest::Error) -> String {
    let text = err.to_string();
    let mut root = None;
    let mut source = std::error::Error::source(err);
    while let Some(inner) = source {
        root = Some(inner.to_string());
        source = inner.source();
    }
    match root {
        Some(root) if !text.contains(&root) => format!("{text}: {root}"),
        _ => text,
    }
}

/// How a failed request is retried.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RetryClass {
    /// Outages, overload, dropped streams: retry with backoff for as long as
    /// the policy allows (unlimited by default).
    Transient,
    /// A bad sample (looping output, malformed tool JSON): a few fresh tries.
    Resample,
    /// Auth, missing model, malformed request: retrying cannot help.
    Fatal,
    /// The prompt is larger than the window: compact, then send again.
    Overflow,
}

impl ProviderError {
    pub fn retry_class(&self) -> RetryClass {
        match self {
            ProviderError::Http { retryable: true, .. } => RetryClass::Transient,
            ProviderError::Http { .. } => RetryClass::Fatal,
            ProviderError::Network(_) | ProviderError::Connect(_) | ProviderError::Stream(_) => RetryClass::Transient,
            ProviderError::Invalid(_) => RetryClass::Resample,
            ProviderError::Overflow { .. } => RetryClass::Overflow,
        }
    }

    fn retry_after(&self) -> Option<Duration> {
        match self {
            ProviderError::Http { retry_after, .. } => *retry_after,
            _ => None,
        }
    }

    /// Short, calm reason for the live status line.
    pub fn short_reason(&self) -> String {
        match self {
            ProviderError::Http { status: 429, .. } => "Rate limited".to_string(),
            ProviderError::Http { status: 529, .. } | ProviderError::Http { status: 503, .. } => {
                "Server overloaded".to_string()
            }
            ProviderError::Http { status, .. } if *status >= 500 => format!("Server error {status}"),
            ProviderError::Http { status, .. } => format!("HTTP {status}"),
            ProviderError::Network(text) => {
                let lower = text.to_ascii_lowercase();
                if lower.contains("timed out") || lower.contains("timeout") {
                    "Request timed out".to_string()
                } else if lower.contains("dns") || lower.contains("resolve") {
                    "Server unreachable (DNS)".to_string()
                } else {
                    "Connection lost".to_string()
                }
            }
            ProviderError::Connect(text) => {
                // `Can't reach 127.0.0.1:9 (connection refused)`.
                let friendly = crate::render::friendly_error(&format!("network error: {text}"));
                let lower = text.to_ascii_lowercase();
                if lower.contains("dns") || lower.contains("lookup") || lower.contains("resolve") {
                    match friendly.split_once(" (") {
                        Some((head, _)) => format!("{head} (DNS lookup failed)"),
                        None => format!("{friendly} (DNS lookup failed)"),
                    }
                } else {
                    friendly
                }
            }
            ProviderError::Stream(_) => "Connection lost".to_string(),
            ProviderError::Invalid(_) => "Malformed response".to_string(),
            ProviderError::Overflow { .. } => "Context window exceeded".to_string(),
        }
    }
}

/// Fail-fast guidance for errors that retrying cannot fix.
fn fatal_hint(status: u16) -> &'static str {
    match status {
        401 | 403 => " (check the API key and auth settings: `meccha doctor`)",
        404 => " (check the model name and base URL: `meccha doctor`)",
        413 => " (the request is too large for the server: lower context_window)",
        400 | 422 => " (the server rejected the request)",
        _ => "",
    }
}

/// Parse `Retry-After` (seconds or an HTTP date) or `retry-after-ms`.
fn parse_retry_after(headers: &HeaderMap) -> Option<Duration> {
    if let Some(ms) = headers
        .get("retry-after-ms")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<f64>().ok())
    {
        return Some(Duration::from_millis(ms.max(0.0) as u64));
    }
    let raw = headers.get(reqwest::header::RETRY_AFTER)?.to_str().ok()?.trim();
    if let Ok(secs) = raw.parse::<f64>() {
        return Some(Duration::from_millis((secs.max(0.0) * 1000.0) as u64));
    }
    let when = chrono::DateTime::parse_from_rfc2822(raw).ok()?;
    let delta = when.with_timezone(&chrono::Utc) - chrono::Utc::now();
    Some(Duration::from_millis(delta.num_milliseconds().max(0) as u64))
}

/// Retry behaviour for model requests.
#[derive(Clone, Copy, Debug)]
pub struct RetryPolicy {
    /// Transient retries before giving up; `None` retries until it works.
    pub max_retries: Option<u32>,
    pub base_delay: Duration,
    pub max_delay: Duration,
    /// Fresh samples after a looping or malformed response.
    pub max_resamples: u32,
    /// How long to keep trying a provider this process has never reached
    /// (every attempt failed to connect). Once it has answered, outages are
    /// retried for as long as `max_retries` allows.
    pub unreached_grace: Duration,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_retries: None,
            base_delay: Duration::from_secs(1),
            max_delay: Duration::from_secs(60),
            max_resamples: 2,
            unreached_grace: Duration::from_secs(300),
        }
    }
}

/// The longest a server-requested `Retry-After` is honoured in one wait.
const MAX_RETRY_AFTER: Duration = Duration::from_secs(15 * 60);

impl RetryPolicy {
    pub fn from_config(config: &ProviderConfig) -> Self {
        let env = std::env::var("MECCHA_MAX_RETRIES")
            .ok()
            .and_then(|v| v.trim().parse::<u32>().ok());
        let grace = std::env::var("MECCHA_CONNECT_GRACE")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .map(Duration::from_secs);
        Self {
            max_retries: env.or(config.max_retries),
            unreached_grace: grace.unwrap_or(Self::default().unreached_grace),
            ..Self::default()
        }
    }

    /// Exponential backoff with jitter (between half and the full step),
    /// capped at `max_delay`; a server's `Retry-After` wins when given.
    pub fn delay(&self, attempt: u32, retry_after: Option<Duration>) -> Duration {
        if let Some(after) = retry_after {
            return after.min(MAX_RETRY_AFTER);
        }
        let exp = attempt.saturating_sub(1).min(16);
        let step = self
            .base_delay
            .saturating_mul(1u32 << exp)
            .min(self.max_delay);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0);
        // Cheap jitter source: mix the clock with the attempt number.
        let mixed = (nanos as u64 ^ (attempt as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)) % 1000;
        let half = step / 2;
        half + half.mul_f64(mixed as f64 / 1000.0)
    }
}

/// Base URLs that have answered at least once in this process (any HTTP
/// response counts): failing to connect to one of them is an outage to wait
/// out, not a misconfiguration.
static REACHED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

fn mark_reached(base_url: &str) {
    let mut reached = REACHED.lock().unwrap();
    if !reached.iter().any(|u| u == base_url) {
        reached.push(base_url.to_string());
    }
}

fn was_reached(base_url: &str) -> bool {
    REACHED.lock().unwrap().iter().any(|u| u == base_url)
}

/// `5m`, `90s`: a whole duration for a give-up message.
fn whole_duration(d: Duration) -> String {
    let secs = d.as_secs();
    if secs >= 60 && secs % 60 == 0 {
        format!("{}m", secs / 60)
    } else {
        format!("{secs}s")
    }
}

/// A retry about to happen, for live status ("Connection lost · retrying in 30s").
#[derive(Clone, Debug)]
pub struct RetryStatus {
    /// 1-based number of this retry.
    pub attempt: u32,
    pub max_retries: Option<u32>,
    pub delay: Duration,
    /// Short reason, e.g. "Connection lost" or "Rate limited".
    pub reason: String,
    /// Full error text.
    pub error: String,
    pub status: Option<u16>,
    /// Text or thinking had already streamed and is being thrown away.
    pub discarded_partial: bool,
}

pub type RetryCallback<'a> = &'a (dyn Fn(RetryStatus) + Send + Sync);

/// Seconds without a single byte from the server before a request counts as
/// stalled and is retried. Generous: a local server can spend many minutes
/// processing a huge prompt before the first token. `MECCHA_STALL_TIMEOUT`
/// (seconds) overrides it.
const STALL_TIMEOUT_SECS: u64 = 1800;

fn stall_timeout() -> Duration {
    let secs = std::env::var("MECCHA_STALL_TIMEOUT")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|v| *v > 0)
        .unwrap_or(STALL_TIMEOUT_SECS);
    Duration::from_secs(secs)
}

pub struct ProviderClient {
    pub config: ProviderConfig,
    pub retry: RetryPolicy,
    client: Client,
    /// Model profiles for this endpoint and what this session learned
    /// about it (fields it refuses, including images: once refused they
    /// are sent as text naming them, so a text-only model keeps working
    /// after a tool showed it a picture). Shared by every copy.
    pub models: std::sync::Arc<crate::models::Registry>,
}

impl ProviderClient {
    pub fn new(config: ProviderConfig) -> Result<Self> {
        let client = Client::builder()
            .connect_timeout(Duration::from_secs(20))
            // No total timeout: a slow local model may stream one long reply
            // for many minutes. A server that goes silent mid-request (no
            // bytes at all, not even SSE pings or the first token) for this
            // long is treated as a dropped connection and retried.
            .read_timeout(stall_timeout())
            .user_agent(format!("meccha/{}", crate::config::VERSION))
            .build()
            .context("building HTTP client")?;
        let retry = RetryPolicy::from_config(&config);
        let models = std::sync::Arc::new(crate::models::Registry::new(&config));
        Ok(Self { config, retry, client, models })
    }

    pub fn endpoint(&self) -> String {
        self.config.endpoint()
    }

    /// The same client (shared connection pool, same retry policy), for a
    /// runtime that differs only in its working directory.
    pub fn duplicate(&self) -> ProviderClient {
        Self {
            config: self.config.clone(),
            retry: self.retry.clone(),
            client: self.client.clone(),
            models: self.models.clone(),
        }
    }

    fn headers(&self) -> Result<HeaderMap> {
        let mut headers = HeaderMap::new();
        headers.insert(
            HeaderName::from_static("content-type"),
            HeaderValue::from_static("application/json"),
        );
        headers.insert(
            HeaderName::from_static("accept"),
            HeaderValue::from_static("text/event-stream, application/json"),
        );
        let auth_style = self.config.auth.as_deref().unwrap_or(match self.config.protocol {
            Protocol::Anthropic => "x-api-key",
            Protocol::Openai => "bearer",
        });
        if let Some(key) = self.config.resolved_api_key() {
            if !auth_style.eq_ignore_ascii_case("none") {
                if auth_style.eq_ignore_ascii_case("bearer") {
                    headers.insert(
                        HeaderName::from_static("authorization"),
                        HeaderValue::from_str(&format!("Bearer {key}"))
                            .context("invalid API key header value")?,
                    );
                } else if auth_style.eq_ignore_ascii_case("x-api-key")
                    || auth_style.eq_ignore_ascii_case("apikey")
                {
                    headers.insert(
                        HeaderName::from_static("x-api-key"),
                        HeaderValue::from_str(&key).context("invalid API key header value")?,
                    );
                }
            }
        }
        if self.config.protocol == Protocol::Anthropic {
            headers.insert(
                HeaderName::from_static("anthropic-version"),
                HeaderValue::from_static("2023-06-01"),
            );
        }
        for (key, value) in &self.config.headers {
            if let (Ok(name), Ok(val)) = (
                HeaderName::from_bytes(key.as_bytes()),
                HeaderValue::from_str(value),
            ) {
                headers.insert(name, val);
            }
        }
        Ok(headers)
    }

    /// Stream a chat completion. If the server ignores `stream: true`, a
    /// regular JSON response is accepted as a fallback. Transient failures
    /// are retried per the configured `RetryPolicy`.
    pub async fn stream(
        &self,
        req: &ChatRequest,
        on_delta: DeltaCallback<'_>,
    ) -> Result<LlmResponse> {
        self.stream_with_retry(req, on_delta, &|_| {}).await
    }

    /// `stream`, reporting each retry (and its wait) through `on_retry`.
    /// Outages, 429/5xx and streams cut off mid-response retry with
    /// exponential backoff (jittered, capped at a minute, `Retry-After`
    /// honoured) until `max_retries`, unlimited by default; a partial reply
    /// is discarded and requested again from scratch. Looping or malformed
    /// output gets a couple of fresh samples. Auth/4xx errors fail at once.
    /// Dropping the future (Esc) cancels a wait immediately.
    pub async fn stream_with_retry(
        &self,
        req: &ChatRequest,
        on_delta: DeltaCallback<'_>,
        on_retry: RetryCallback<'_>,
    ) -> Result<LlmResponse> {
        self.stream_with_options(req, CallOptions::default(), on_delta, on_retry).await
    }

    /// The resolved profile for this request's model.
    pub fn profile(&self, model: &str) -> std::sync::Arc<crate::models::Resolved> {
        self.models.resolve(model)
    }

    /// `stream_with_retry` for a lane (slot pinning, the cache monitor,
    /// side-call effort). A field Meccha added on its own that the server
    /// refuses is dropped and the request sent again at once (and the
    /// ledger remembers it); a prompt larger than the window comes back as
    /// [`ProviderError::Overflow`] for the caller to compact.
    pub async fn stream_with_options(
        &self,
        req: &ChatRequest,
        opts: CallOptions,
        on_delta: DeltaCallback<'_>,
        on_retry: RetryCallback<'_>,
    ) -> Result<LlmResponse> {
        let policy = self.retry;
        let mut retries = 0u32;
        let mut resamples = 0u32;
        let mut refusals = 0u32;
        // When connecting first failed, while this provider has never answered.
        let mut unreached_since: Option<std::time::Instant> = None;
        let resolved = self.profile(&req.model);
        loop {
            let emitted = AtomicBool::new(false);
            let first_token: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
            let inline = std::sync::Mutex::new(think::InlineThink::new(&resolved.profile.reasoning.inline_tags));
            let wrapped = |delta: Delta| {
                emitted.store(true, Ordering::SeqCst);
                first_token.lock().unwrap().get_or_insert_with(std::time::Instant::now);
                match delta {
                    Delta::Text(text) => {
                        let parts = inline.lock().unwrap().push(&text);
                        for part in parts {
                            on_delta(part);
                        }
                    }
                    other => on_delta(other),
                }
            };
            let added: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
            let started = std::time::Instant::now();
            let result = match self.config.protocol {
                Protocol::Anthropic => self.stream_anthropic(req, opts, &added, &wrapped).await,
                Protocol::Openai => self.stream_openai(req, opts, &added, &wrapped).await,
            };
            for part in inline.lock().unwrap().finish() {
                on_delta(part);
            }
            let err = match result {
                Ok(response) => {
                    crate::daemon::breaker::record(&self.config.base_url, Ok(()));
                    let first = *first_token.lock().unwrap();
                    return Ok(self.finish_response(req, opts, &resolved, response, started, first));
                }
                Err(err) => err,
            };
            let Some(perr) = err.downcast_ref::<ProviderError>() else {
                return Err(err);
            };
            crate::daemon::breaker::record(&self.config.base_url, Err(perr));
            // The daemon parks agents on an outage instead of retrying.
            if crate::daemon::breaker::gate_open(&self.config.base_url) {
                return Err(err.context("the provider circuit is open (repeated outages)"));
            }
            // A server that does not take images rejects the whole request:
            // resend it with the images as text, and keep doing so.
            if matches!(perr, ProviderError::Http { status: 400 | 413 | 415 | 422, .. })
                && self.images_allowed()
                && sends_images(&req.messages)
            {
                self.models.reject("images", &req.model);
                continue;
            }
            if let ProviderError::Http { status, body, .. } = perr {
                if *status >= 400 && *status != 429 && *status != 401 && *status != 403 {
                    let errors = &resolved.profile.errors;
                    if let Some((limit, used)) = shape::overflow(body, &errors.overflow, &errors.overflow_numbers) {
                        self.models.observe(&req.model, |e| e.overflows += 1);
                        return Err(anyhow::Error::new(ProviderError::Overflow { limit, used, body: body.clone() }));
                    }
                }
                // A field Meccha added that this server does not take: drop
                // it for the rest of the session and send again.
                if matches!(status, 400 | 422) && refusals < 8 {
                    let candidates = added.lock().unwrap().clone();
                    if let Some(field) = shape::refused_field(body, &candidates) {
                        refusals += 1;
                        self.models.reject(&field, &req.model);
                        self.models.notice_once(
                            &format!("refused:{field}"),
                            format!("The server does not take `{field}`; it is left out from now on."),
                        );
                        continue;
                    }
                }
            }
            let class = perr.retry_class();
            if class == RetryClass::Overflow {
                return Err(err);
            }
            // A provider that has never answered in this process and still
            // cannot be connected to is most likely down or misconfigured:
            // keep trying for a bounded grace period, then say so. One that
            // answered before is in an outage, retried as long as allowed.
            if matches!(perr, ProviderError::Connect(_)) && !was_reached(&self.config.base_url) {
                let since = *unreached_since.get_or_insert_with(std::time::Instant::now);
                if since.elapsed() >= policy.unreached_grace {
                    return Err(err.context(format!(
                        "gave up after {} without ever reaching it",
                        whole_duration(policy.unreached_grace)
                    )));
                }
            } else {
                unreached_since = None;
            }
            let allowed = match class {
                RetryClass::Fatal | RetryClass::Overflow => false,
                RetryClass::Resample => resamples < policy.max_resamples,
                RetryClass::Transient => policy.max_retries.map(|max| retries < max).unwrap_or(true),
            };
            if !allowed {
                if let ProviderError::Http { status, .. } = perr {
                    if class == RetryClass::Fatal {
                        let hint = fatal_hint(*status);
                        return Err(err.context(format!("the provider refused the request{hint}")));
                    }
                }
                if retries > 0 {
                    return Err(err.context(format!("gave up after {retries} retries")));
                }
                return Err(err);
            }
            match class {
                RetryClass::Resample => {
                    resamples += 1;
                    self.models.observe(&req.model, |e| e.malformed += 1);
                }
                _ => retries += 1,
            }
            let attempt = retries + resamples;
            let delay = match class {
                RetryClass::Resample => Duration::from_millis(250),
                _ => policy.delay(retries, perr.retry_after()),
            };
            on_retry(RetryStatus {
                attempt,
                max_retries: policy.max_retries,
                delay,
                reason: perr.short_reason(),
                error: perr.to_string(),
                status: match perr {
                    ProviderError::Http { status, .. } => Some(*status),
                    _ => None,
                },
                discarded_partial: emitted.load(Ordering::SeqCst),
            });
            tokio::time::sleep(delay).await;
        }
    }

    /// After a reply: inline reasoning split off (raw bytes kept), the
    /// cache monitor fed, and the measured speed recorded.
    fn finish_response(
        &self,
        req: &ChatRequest,
        opts: CallOptions,
        resolved: &crate::models::Resolved,
        mut response: LlmResponse,
        started: std::time::Instant,
        first_token: Option<std::time::Instant>,
    ) -> LlmResponse {
        let tags = &resolved.profile.reasoning.inline_tags;
        if !tags.is_empty() {
            response.content = think::split_inline(std::mem::take(&mut response.content), tags);
        }
        if opts.lane == Lane::Main {
            self.models.cache_after(&req.model, response.usage.cache_read_input_tokens as usize);
        }
        if response.timings.is_none() {
            let end = std::time::Instant::now();
            let generation = first_token.and_then(|first| {
                let secs = end.duration_since(first).as_secs_f64();
                (response.usage.output_tokens >= 16 && secs >= 0.3).then(|| response.usage.output_tokens as f64 / secs)
            });
            let prefill = first_token.and_then(|first| {
                let secs = first.duration_since(started).as_secs_f64();
                (response.usage.input_tokens >= 256 && secs >= 0.05).then(|| response.usage.input_tokens as f64 / secs)
            });
            if generation.is_some() || prefill.is_some() {
                response.timings = Some(Timings { generation_tps: generation, prefill_tps: prefill, from_server: false });
            }
        }
        if let Some(t) = &response.timings {
            if matches!(opts.lane, Lane::Main | Lane::Agent) {
                let (g, p) = (t.generation_tps, t.prefill_tps);
                self.models.observe(&req.model, |e| e.record_rate(g, p));
            }
        }
        response
    }

    fn images_allowed(&self) -> bool {
        !self.models.is_rejected("images")
    }

    /// Just before a request goes out: the cache monitor learns its prefix
    /// (main lane only), and `MECCHA_DEBUG_REQUESTS` gets a copy.
    fn before_send(&self, model: &str, opts: CallOptions, body: &Value) {
        if opts.lane == Lane::Main {
            self.models.cache_before(model, shape::prefix_units(body));
        }
    }

    pub async fn complete(&self, req: &ChatRequest) -> Result<LlmResponse> {
        self.stream(req, &|_| {}).await
    }

    async fn send_stream_request(
        &self,
        url: &str,
        body: &Value,
    ) -> Result<reqwest::Response> {
        let headers = self.headers()?;
        let response = self
            .client
            .post(url)
            .headers(headers)
            .json(body)
            .send()
            .await
            .map_err(|e| {
                if e.is_connect() {
                    ProviderError::Connect(network_error_text(&e))
                } else {
                    ProviderError::Network(network_error_text(&e))
                }
            })?;
        mark_reached(&self.config.base_url);
        let status = response.status();
        if !status.is_success() {
            let code = status.as_u16();
            let retry_after = parse_retry_after(response.headers());
            let text = response.text().await.unwrap_or_default();
            let body: String = text.chars().take(4000).collect();
            return Err(ProviderError::Http {
                status: code,
                body,
                retryable: http_status_is_transient(code),
                retry_after,
            }
            .into());
        }
        Ok(response)
    }

    async fn stream_anthropic(
        &self,
        req: &ChatRequest,
        opts: CallOptions,
        added: &std::sync::Mutex<Vec<String>>,
        on_delta_cb: DeltaCallback<'_>,
    ) -> Result<LlmResponse> {
        let on_delta: DeltaCallback<'_> = on_delta_cb;
        let resolved = self.profile(&req.model);
        let render = shape::Render::from_profile(&resolved, &self.models, self.images_allowed());
        let mut message_fields = Vec::new();
        let messages = if self.config.prompt_cache() {
            anthropic_messages_with(&req.messages, &render, &mut message_fields)
        } else {
            anthropic_messages_with(&fold_turn_context(&req.messages), &render, &mut message_fields)
        };
        let mut body = json!({
            "model": req.model,
            "max_tokens": req.max_tokens,
            "stream": true,
            "messages": messages,
        });
        let (system, native_tools) = shape::system_and_tools(req, &render);
        if !system.trim().is_empty() {
            body["system"] = json!(system);
        }
        if native_tools {
            body["tools"] = Value::Array(
                req.tools
                    .iter()
                    .map(|t| {
                        json!({
                            "name": t.name,
                            "description": t.description,
                            "input_schema": t.input_schema,
                        })
                    })
                    .collect(),
            );
        }
        if self.config.prompt_cache() {
            add_cache_breakpoints(&mut body);
        }
        let effort = resolved.profile.effort.default;
        let mut fields = shape::shape_body(&mut body, Protocol::Anthropic, &resolved, &self.models, &req.model, opts, req.temperature, native_tools, effort).fields;
        fields.extend(message_fields);
        *added.lock().unwrap() = fields;
        self.before_send(&req.model, opts, &body);
        let repair = resolved.profile.calls.repair;
        let url = self.endpoint();
        let response = self.send_stream_request(&url, &body).await?;

        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();
        let mut stream = response.bytes_stream();
        let mut decoder = SseDecoder::default();
        let mut accumulated = BytesMut::new();

        #[derive(Debug)]
        enum Partial {
            Text(String),
            Thinking(String, Option<String>),
            ToolUse { id: String, name: String, initial: Value, args: String },
        }
        let mut blocks: BTreeMap<usize, Partial> = BTreeMap::new();
        let mut usage = Usage::default();
        // Set by the server's final event; empty at the end means the
        // stream was cut off.
        let mut stop_reason = String::new();
        let mut response_model = req.model.clone();
        let mut saw_stream_event = false;
        let mut saw_terminal = false;

        let process_event = |payload: &str,
                             blocks: &mut BTreeMap<usize, Partial>,
                             usage: &mut Usage,
                             stop_reason: &mut String,
                             response_model: &mut String|
         -> Result<()> {
            let value: Value = serde_json::from_str(payload)
                .map_err(|e| ProviderError::Invalid(format!("bad SSE JSON: {e}: {}", payload.chars().take(200).collect::<String>())))?;
            match value.get("type").and_then(|v| v.as_str()).unwrap_or("") {
                "message_start" => {
                    if let Some(message) = value.get("message") {
                        if let Some(model) = message.get("model").and_then(|v| v.as_str()) {
                            *response_model = model.to_string();
                        }
                        if let Some(u) = message.get("usage") {
                            merge_anthropic_usage(usage, u);
                        }
                    }
                }
                "content_block_start" => {
                    let index = value.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                    let block = value.get("content_block").cloned().unwrap_or(Value::Null);
                    match block.get("type").and_then(|v| v.as_str()).unwrap_or("") {
                        "text" => {
                            let text = block.get("text").and_then(|v| v.as_str()).unwrap_or("").to_string();
                            if !text.is_empty() {
                                on_delta(Delta::Text(text.clone()));
                            }
                            blocks.insert(index, Partial::Text(text));
                        }
                        "thinking" => {
                            let thinking = block
                                .get("thinking")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string();
                            if !thinking.is_empty() {
                                on_delta(Delta::Thinking(thinking.clone()));
                            }
                            blocks.insert(index, Partial::Thinking(thinking, None));
                        }
                        "tool_use" => {
                            let id = block
                                .get("id")
                                .and_then(|v| v.as_str())
                                .filter(|id| !id.is_empty())
                                .map(str::to_string)
                                .unwrap_or_else(crate::models::ids::mint);
                            let name = block
                                .get("name")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string();
                            let initial = block.get("input").cloned().unwrap_or_else(|| json!({}));
                            blocks.insert(
                                index,
                                Partial::ToolUse {
                                    id,
                                    name,
                                    initial,
                                    args: String::new(),
                                },
                            );
                        }
                        other => {
                            return Err(ProviderError::Invalid(format!(
                                "unsupported content block type '{other}'"
                            ))
                            .into());
                        }
                    }
                }
                "content_block_delta" => {
                    let index = value.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                    let delta = value.get("delta").cloned().unwrap_or(Value::Null);
                    match delta.get("type").and_then(|v| v.as_str()).unwrap_or("") {
                        "text_delta" => {
                            let text = delta.get("text").and_then(|v| v.as_str()).unwrap_or("").to_string();
                            if !text.is_empty() {
                                on_delta(Delta::Text(text.clone()));
                                match blocks.get_mut(&index) {
                                    Some(Partial::Text(existing)) => existing.push_str(&text),
                                    _ => {
                                        blocks.insert(index, Partial::Text(text));
                                    }
                                }
                            }
                        }
                        "thinking_delta" => {
                            let thinking = delta
                                .get("thinking")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string();
                            if !thinking.is_empty() {
                                on_delta(Delta::Thinking(thinking.clone()));
                                match blocks.get_mut(&index) {
                                    Some(Partial::Thinking(existing, _)) => existing.push_str(&thinking),
                                    _ => {
                                        blocks.insert(index, Partial::Thinking(thinking, None));
                                    }
                                }
                            }
                        }
                        "signature_delta" => {
                            if let Some(Partial::Thinking(_, signature)) = blocks.get_mut(&index) {
                                let part = delta.get("signature").and_then(|v| v.as_str()).unwrap_or("");
                                let entry = signature.get_or_insert_with(String::new);
                                entry.push_str(part);
                            }
                        }
                        "input_json_delta" => {
                            let part = delta
                                .get("partial_json")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string();
                            if let Some(Partial::ToolUse { args, .. }) = blocks.get_mut(&index) {
                                args.push_str(&part);
                            }
                            if !part.is_empty() {
                                on_delta(Delta::ToolInput(part.chars().count()));
                            }
                        }
                        _ => {}
                    }
                }
                "message_delta" => {
                    if let Some(reason) = value
                        .get("delta")
                        .and_then(|d| d.get("stop_reason"))
                        .and_then(|v| v.as_str())
                    {
                        *stop_reason = reason.to_string();
                    }
                    if let Some(u) = value.get("usage") {
                        merge_anthropic_usage(usage, u);
                    }
                }
                "error" => {
                    let message = value
                        .get("error")
                        .and_then(|e| e.get("message"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("unknown stream error")
                        .to_string();
                    return Err(ProviderError::Stream(message).into());
                }
                "content_block_stop" | "message_stop" | "ping" => {}
                _ => {}
            }
            Ok(())
        };

        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|e| ProviderError::Stream(e.to_string()))?;
            if content_type.contains("text/event-stream") || looks_like_sse(&chunk) {
                saw_stream_event = true;
                for payload in decoder.push(&chunk) {
                    if payload.trim().is_empty() || payload.trim() == "[DONE]" {
                        saw_terminal |= payload.trim() == "[DONE]";
                        continue;
                    }
                    saw_terminal |= payload.contains("\"message_stop\"");
                    process_event(
                        &payload,
                        &mut blocks,
                        &mut usage,
                        &mut stop_reason,
                        &mut response_model,
                    )?;
                }
            } else {
                accumulated.extend_from_slice(&chunk);
            }
        }
        for payload in decoder.finish() {
            saw_terminal |= payload.contains("\"message_stop\"") || payload.trim() == "[DONE]";
            if !payload.trim().is_empty() && payload.trim() != "[DONE]" {
                saw_stream_event = true;
                process_event(
                    &payload,
                    &mut blocks,
                    &mut usage,
                    &mut stop_reason,
                    &mut response_model,
                )?;
            }
        }


        if saw_stream_event && !saw_terminal && stop_reason.is_empty() {
            return Err(ProviderError::Stream(
                "the response stream ended before the reply was complete".to_string(),
            )
            .into());
        }
        if stop_reason.is_empty() {
            stop_reason = "end_turn".to_string();
        }
        if !saw_stream_event && !accumulated.is_empty() {
            // Non-streaming fallback.
            let value: Value = serde_json::from_slice(&accumulated)
                .map_err(|e| ProviderError::Invalid(format!("bad JSON response: {e}")))?;
            let parsed = parse_anthropic_message(&value)?;
            if let Some(model) = value.get("model").and_then(|v| v.as_str()) {
                response_model = model.to_string();
            }
            for block in &parsed.content {
                match block {
                    Block::Text { text } => on_delta(Delta::Text(text.clone())),
                    Block::Thinking { thinking, .. } => on_delta(Delta::Thinking(thinking.clone())),
                    _ => {}
                }
            }
            return Ok(LlmResponse {
                content: parsed.content,
                stop_reason: parsed.stop_reason,
                usage: parsed.usage,
                model: response_model,
                timings: None,
            });
        }

        let mut content = Vec::new();
        for (_, partial) in blocks {
            match partial {
                Partial::Text(text) => {
                    if !text.is_empty() {
                        content.push(Block::Text { text });
                    }
                }
                Partial::Thinking(thinking, signature) => {
                    content.push(Block::Thinking { thinking, signature, field: None, raw: None });
                }
                Partial::ToolUse {
                    id,
                    name,
                    initial,
                    args,
                } => {
                    let trimmed = args.trim();
                    let input = if trimmed.is_empty() {
                        initial
                    } else {
                        tool_arguments(trimmed, stop_reason == "max_tokens", repair)
                    };
                    content.push(Block::ToolUse { id, name, input });
                }
            }
        }

        Ok(LlmResponse {
            content,
            stop_reason,
            usage,
            model: response_model,
            timings: None,
        })
    }

    async fn stream_openai(
        &self,
        req: &ChatRequest,
        opts: CallOptions,
        added: &std::sync::Mutex<Vec<String>>,
        on_delta_cb: DeltaCallback<'_>,
    ) -> Result<LlmResponse> {
        let on_delta: DeltaCallback<'_> = on_delta_cb;
        let resolved = self.profile(&req.model);
        let render = shape::Render::from_profile(&resolved, &self.models, self.images_allowed());
        let (system, native_tools) = shape::system_and_tools(req, &render);
        let mut message_fields = Vec::new();
        let mut converted_messages: Vec<Value> = Vec::new();
        if !system.trim().is_empty() {
            converted_messages.push(json!({"role": "system", "content": system}));
        }
        converted_messages.extend(openai_messages_with(&fold_turn_context(&req.messages), &render, &mut message_fields));

        let mut body = json!({
            "model": req.model,
            "max_tokens": req.max_tokens,
            "stream": true,
            "messages": converted_messages,
        });
        if native_tools {
            body["tools"] = Value::Array(
                req.tools
                    .iter()
                    .map(|t| {
                        json!({
                            "type": "function",
                            "function": {
                                "name": t.name,
                                "description": t.description,
                                "parameters": t.input_schema,
                            }
                        })
                    })
                    .collect(),
            );
        }
        let effort = resolved.profile.effort.default;
        let mut fields = shape::shape_body(&mut body, Protocol::Openai, &resolved, &self.models, &req.model, opts, req.temperature, native_tools, effort).fields;
        fields.extend(message_fields);
        *added.lock().unwrap() = fields;
        self.before_send(&req.model, opts, &body);
        let repair = resolved.profile.calls.repair;

        let url = self.endpoint();
        let response = self.send_stream_request(&url, &body).await?;
        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();

        let mut stream = response.bytes_stream();
        let mut decoder = SseDecoder::default();
        let mut accumulated = BytesMut::new();
        let mut text = String::new();
        let mut thinking = Reasoning::default();
        let mut timings: Option<Timings> = None;
        let mut tool_calls: BTreeMap<usize, (String, String, String)> = BTreeMap::new();
        let mut usage = Usage::default();
        // Set by the server's final event; empty at the end means the
        // stream was cut off.
        let mut stop_reason = String::new();
        let mut response_model = req.model.clone();
        let mut saw_stream_event = false;
        let mut saw_terminal = false;

        let process_chunk = |payload: &str,
                                 text: &mut String,
                                 thinking: &mut Reasoning,
                                 timings: &mut Option<Timings>,
                                 tool_calls: &mut BTreeMap<usize, (String, String, String)>,
                                 usage: &mut Usage,
                                 stop_reason: &mut String,
                                 response_model: &mut String|
         -> Result<()> {
            if payload.trim() == "[DONE]" || payload.trim().is_empty() {
                return Ok(());
            }
            let value: Value = serde_json::from_str(payload).map_err(|e| {
                ProviderError::Invalid(format!(
                    "bad SSE JSON: {e}: {}",
                    payload.chars().take(200).collect::<String>()
                ))
            })?;
            if let Some(err) = value.get("error") {
                let message = err
                    .get("message")
                    .and_then(|v| v.as_str())
                    .unwrap_or("provider returned an error")
                    .to_string();
                return Err(ProviderError::Stream(message).into());
            }
            if let Some(model) = value.get("model").and_then(|v| v.as_str()) {
                if !model.is_empty() {
                    *response_model = model.to_string();
                }
            }
            if let Some(u) = value.get("usage").filter(|u| !u.is_null()) {
                merge_openai_usage(usage, u);
            }
            merge_llama_timings(usage, &value);
            if let Some(t) = Timings::from_llama(&value) {
                *timings = Some(t);
            }
            let Some(choice) = value.get("choices").and_then(|c| c.get(0)) else {
                return Ok(());
            };
            if let Some(reason) = choice.get("finish_reason").and_then(|v| v.as_str()) {
                *stop_reason = match reason {
                    "tool_calls" | "function_call" => "tool_use".to_string(),
                    "length" => "max_tokens".to_string(),
                    "stop" => "end_turn".to_string(),
                    other => other.to_string(),
                };
            }
            let Some(delta) = choice.get("delta").or_else(|| choice.get("message")) else {
                return Ok(());
            };
            if let Some(content) = delta.get("content") {
                match content {
                    Value::String(s) if !s.is_empty() => {
                        on_delta(Delta::Text(s.clone()));
                        text.push_str(s);
                    }
                    Value::Array(parts) => {
                        for part in parts {
                            if let Some(s) = part.get("text").and_then(|v| v.as_str()) {
                                if !s.is_empty() {
                                    on_delta(Delta::Text(s.to_string()));
                                    text.push_str(s);
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            for shown in thinking.absorb(delta) {
                on_delta(Delta::Thinking(shown));
            }
            if let Some(calls) = delta.get("tool_calls").and_then(|v| v.as_array()) {
                for (pos, call) in calls.iter().enumerate() {
                    let index = call
                        .get("index")
                        .and_then(|v| v.as_u64())
                        .map(|v| v as usize)
                        .unwrap_or(pos);
                    let entry = tool_calls
                        .entry(index)
                        .or_insert_with(|| (String::new(), String::new(), String::new()));
                    if let Some(id) = call.get("id").and_then(|v| v.as_str()) {
                        if !id.is_empty() {
                            entry.0 = id.to_string();
                        }
                    }
                    if let Some(function) = call.get("function") {
                        if let Some(name) = function.get("name").and_then(|v| v.as_str()) {
                            if !name.is_empty() {
                                entry.1.push_str(name);
                            }
                        }
                        if let Some(args) = function.get("arguments") {
                            let before = entry.2.len();
                            match args {
                                Value::String(s) => entry.2.push_str(s),
                                other if !other.is_null() => entry.2.push_str(&other.to_string()),
                                _ => {}
                            }
                            if entry.2.len() > before {
                                on_delta(Delta::ToolInput(entry.2[before..].chars().count()));
                            }
                        }
                    }
                }
            }
            Ok(())
        };

        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|e| ProviderError::Stream(e.to_string()))?;
            if content_type.contains("text/event-stream") || looks_like_sse(&chunk) {
                saw_stream_event = true;
                for payload in decoder.push(&chunk) {
                    saw_terminal |= payload.trim() == "[DONE]";
                    process_chunk(
                        &payload,
                        &mut text,
                        &mut thinking,
                        &mut timings,
                        &mut tool_calls,
                        &mut usage,
                        &mut stop_reason,
                        &mut response_model,
                    )?;
                }
            } else {
                accumulated.extend_from_slice(&chunk);
            }
        }
        for payload in decoder.finish() {
            saw_stream_event = true;
            saw_terminal |= payload.trim() == "[DONE]";
            process_chunk(
                &payload,
                &mut text,
                &mut thinking,
                &mut timings,
                &mut tool_calls,
                &mut usage,
                &mut stop_reason,
                &mut response_model,
            )?;
        }


        if saw_stream_event && !saw_terminal && stop_reason.is_empty() {
            return Err(ProviderError::Stream(
                "the response stream ended before the reply was complete".to_string(),
            )
            .into());
        }
        if stop_reason.is_empty() {
            stop_reason = "end_turn".to_string();
        }
        if !saw_stream_event && !accumulated.is_empty() {
            let value: Value = serde_json::from_slice(&accumulated)
                .map_err(|e| ProviderError::Invalid(format!("bad JSON response: {e}")))?;
            if let Some(model) = value.get("model").and_then(|v| v.as_str()) {
                response_model = model.to_string();
            }
            let mut parsed = parse_openai_completion_with(&value, repair)?;
            parsed.timings = Timings::from_llama(&value);
            for block in &parsed.content {
                match block {
                    Block::Text { text } => on_delta(Delta::Text(text.clone())),
                    Block::Thinking { thinking, .. } => on_delta(Delta::Thinking(thinking.clone())),
                    _ => {}
                }
            }
            return Ok(LlmResponse {
                content: parsed.content,
                stop_reason: parsed.stop_reason,
                usage: parsed.usage,
                model: response_model,
                timings: parsed.timings,
            });
        }

        let mut content = Vec::new();
        content.extend(thinking.into_blocks());
        if !text.is_empty() {
            content.push(Block::Text { text });
        }
        // A reply the output limit ended keeps saying so: its last call's
        // arguments are incomplete, and must be neither closed nor run.
        let cut_off = stop_reason == "max_tokens";
        if !tool_calls.is_empty() && !cut_off {
            stop_reason = "tool_use".to_string();
        }
        for (_, (id, name, args)) in tool_calls {
            let id = if id.is_empty() { crate::models::ids::mint() } else { id };
            let trimmed = args.trim();
            let input = if trimmed.is_empty() {
                json!({})
            } else {
                tool_arguments(trimmed, cut_off, repair)
            };
            content.push(Block::ToolUse { id, name, input });
        }
        Ok(LlmResponse {
            content,
            stop_reason,
            usage,
            model: response_model,
            timings,
        })
    }

    pub async fn list_models(&self) -> Result<ModelList> {
        let url = self.config.models_endpoint();
        let headers = self.headers()?;
        let response = self
            .client
            .get(&url)
            .headers(headers)
            .send()
            .await
            .map_err(|e| ProviderError::Network(network_error_text(&e)))?;
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(ProviderError::Http {
                status: status.as_u16(),
                body: text.chars().take(2000).collect(),
                retryable: false,
                retry_after: None,
            }
            .into());
        }
        let value: Value = serde_json::from_str(&text)
            .map_err(|e| anyhow!("model list was not JSON: {e}"))?;
        let server_version = value
            .get("arcane_version")
            .or_else(|| value.get("server_version"))
            .or_else(|| value.get("version"))
            .and_then(|v| v.as_str())
            .map(str::to_string);
        let mut models = Vec::new();
        if let Some(items) = value.get("data").and_then(|v| v.as_array()) {
            for item in items {
                let Some(id) = item
                    .get("id")
                    .or_else(|| item.get("name"))
                    .and_then(|v| v.as_str())
                else {
                    continue;
                };
                let context_window = item
                    .get("context_window")
                    .or_else(|| item.get("context_length"))
                    .or_else(|| item.get("max_context_length"))
                    .and_then(|v| v.as_u64())
                    .map(|v| v as usize);
                let max_output = item
                    .get("max_output_tokens")
                    .or_else(|| item.get("max_output"))
                    .and_then(|v| v.as_u64())
                    .map(|v| v as u32);
                models.push(ModelInfo {
                    id: id.to_string(),
                    owned_by: item
                        .get("owned_by")
                        .and_then(|v| v.as_str())
                        .map(str::to_string),
                    context_window,
                    max_output,
                });
            }
        }
        Ok(ModelList {
            models,
            server_version,
        })
    }
}

/// Statuses that mean "try again later": timeouts, conflicts, too-early,
/// rate limits, any server-side error (incl. 529 overloaded).
fn http_status_is_transient(code: u16) -> bool {
    matches!(code, 408 | 409 | 425 | 429) || code >= 500
}

fn looks_like_sse(chunk: &[u8]) -> bool {
    let text = String::from_utf8_lossy(chunk);
    let trimmed = text.trim_start();
    trimmed.starts_with("event:") || trimmed.starts_with("data:") || trimmed.starts_with(':')
}

fn merge_anthropic_usage(target: &mut Usage, value: &Value) {
    if let Some(v) = value.get("input_tokens").and_then(|v| v.as_u64()) {
        // message_start includes input; message_delta may repeat it. Keep max.
        target.input_tokens = target.input_tokens.max(v);
    }
    if let Some(v) = value.get("output_tokens").and_then(|v| v.as_u64()) {
        target.output_tokens = target.output_tokens.max(v);
    }
    if let Some(v) = value.get("cache_read_input_tokens").and_then(|v| v.as_u64()) {
        target.cache_read_input_tokens = target.cache_read_input_tokens.max(v);
    }
    if let Some(v) = value.get("cache_creation_input_tokens").and_then(|v| v.as_u64()) {
        target.cache_creation_input_tokens = target.cache_creation_input_tokens.max(v);
    }
}

/// Prompt-cache breakpoints on an Anthropic request body: the last tool,
/// the system prompt, and the newest message's last block before the
/// per-request turn context. The stable prefix (tools, system, history) is
/// then cached once and read back on every later request. Three of the
/// four breakpoints a request may carry.
fn add_cache_breakpoints(body: &mut Value) {
    let mark = json!({"type": "ephemeral"});
    if let Some(last) = body.get_mut("tools").and_then(|t| t.as_array_mut()).and_then(|t| t.last_mut()) {
        last["cache_control"] = mark.clone();
    }
    if let Some(system) = body.get("system").and_then(|s| s.as_str()).map(str::to_string) {
        body["system"] = json!([{"type": "text", "text": system, "cache_control": mark.clone()}]);
    }
    let Some(last) = body.get_mut("messages").and_then(|m| m.as_array_mut()).and_then(|m| m.last_mut()) else {
        return;
    };
    let Some(blocks) = last.get_mut("content").and_then(|c| c.as_array_mut()) else {
        return;
    };
    let target = blocks.iter_mut().rev().find(|b| {
        let kind = b.get("type").and_then(|t| t.as_str()).unwrap_or("");
        let context = b.get("text").and_then(|t| t.as_str()).map(|t| t.starts_with(TURN_CONTEXT_OPEN)).unwrap_or(false);
        // Thinking blocks cannot carry a breakpoint.
        !context && !matches!(kind, "thinking" | "redacted_thinking")
    });
    if let Some(block) = target {
        block["cache_control"] = mark;
    }
}

/// OpenAI-style usage, stored the Anthropic way: `input_tokens` excludes
/// the prompt tokens served from the cache, which are counted separately
/// (OpenAI's `prompt_tokens` includes them, so summing would count them
/// twice). Cache hits come from `prompt_tokens_details.cached_tokens`, or
/// from llama.cpp's `timings.cache_n` where only that is reported.
fn merge_openai_usage(target: &mut Usage, value: &Value) {
    let cached = value
        .get("prompt_tokens_details")
        .and_then(|d| d.get("cached_tokens"))
        .and_then(|v| v.as_u64());
    if let Some(v) = value.get("prompt_tokens").and_then(|v| v.as_u64()) {
        let uncached = v.saturating_sub(cached.unwrap_or(0));
        target.input_tokens = target.input_tokens.max(uncached);
    }
    if let Some(v) = value.get("completion_tokens").and_then(|v| v.as_u64()) {
        target.output_tokens = target.output_tokens.max(v);
    }
    if let Some(v) = cached {
        target.cache_read_input_tokens = target.cache_read_input_tokens.max(v);
    }
}

/// llama.cpp's final-chunk `timings` (`prompt_n` evaluated, `cache_n`
/// reused from the cache), used when the usage object has no cache detail.
fn merge_llama_timings(target: &mut Usage, value: &Value) {
    let Some(timings) = value.get("timings") else { return };
    let (Some(cache_n), Some(prompt_n)) = (
        timings.get("cache_n").and_then(|v| v.as_u64()),
        timings.get("prompt_n").and_then(|v| v.as_u64()),
    ) else {
        return;
    };
    if target.cache_read_input_tokens == 0 && cache_n > 0 {
        target.cache_read_input_tokens = cache_n;
        target.input_tokens = prompt_n;
    }
}

fn parse_anthropic_message(value: &Value) -> Result<LlmResponse> {
    let parsed: Value = serde_json::from_value(value.clone())?;
    let mut content = Vec::new();
    if let Some(blocks) = parsed.get("content").and_then(|v| v.as_array()) {
        for block in blocks {
            match block.get("type").and_then(|v| v.as_str()).unwrap_or("") {
                "text" => {
                    let text = block.get("text").and_then(|v| v.as_str()).unwrap_or("").to_string();
                    if !text.is_empty() {
                        content.push(Block::Text { text });
                    }
                }
                "thinking" => {
                    let thinking = block
                        .get("thinking")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let signature = block.get("signature").and_then(|v| v.as_str()).map(str::to_string);
                    if !thinking.is_empty() {
                        content.push(Block::Thinking { thinking, signature, field: None, raw: None });
                    }
                }
                "tool_use" => {
                    let id = block.get("id").and_then(|v| v.as_str()).filter(|id| !id.is_empty()).map(str::to_string).unwrap_or_else(crate::models::ids::mint);
                    let name = block.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string();
                    let input = block.get("input").cloned().unwrap_or_else(|| json!({}));
                    content.push(Block::ToolUse { id, name, input });
                }
                _ => {}
            }
        }
    }
    let stop_reason = parsed
        .get("stop_reason")
        .and_then(|v| v.as_str())
        .unwrap_or("end_turn")
        .to_string();
    let usage = parsed
        .get("usage")
        .map(|u| {
            let mut usage = Usage::default();
            merge_anthropic_usage(&mut usage, u);
            usage
        })
        .unwrap_or_default();
    Ok(LlmResponse {
        content,
        stop_reason,
        usage,
        model: String::new(),
        timings: None,
    })
}

#[cfg(test)]
fn parse_openai_completion(value: &Value) -> Result<LlmResponse> {
    parse_openai_completion_with(value, true)
}

fn parse_openai_completion_with(value: &Value, repair: bool) -> Result<LlmResponse> {
    let Some(choice) = value.get("choices").and_then(|c| c.get(0)) else {
        return Err(ProviderError::Invalid("response has no choices".to_string()).into());
    };
    let message = choice.get("message").cloned().unwrap_or(Value::Null);
    let mut content = Vec::new();
    let mut reasoning = Reasoning::default();
    reasoning.absorb(&message);
    content.extend(reasoning.into_blocks());
    let cut_off = choice.get("finish_reason").and_then(|v| v.as_str()) == Some("length");
    if let Some(text) = message.get("content").and_then(|v| v.as_str()) {
        if !text.is_empty() {
            content.push(Block::Text {
                text: text.to_string(),
            });
        }
    }
    if let Some(calls) = message.get("tool_calls").and_then(|v| v.as_array()) {
        for (i, call) in calls.iter().enumerate() {
            let _ = i;
            let id = call
                .get("id")
                .and_then(|v| v.as_str())
                .filter(|id| !id.is_empty())
                .map(str::to_string)
                .unwrap_or_else(crate::models::ids::mint);
            let function = call.get("function").cloned().unwrap_or(Value::Null);
            let name = function
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let raw_args = function.get("arguments").cloned().unwrap_or_else(|| json!({}));
            let input = match raw_args {
                Value::String(s) if s.trim().is_empty() => json!({}),
                Value::String(s) => tool_arguments(s.trim(), cut_off, repair),
                other => other,
            };
            content.push(Block::ToolUse { id, name, input });
        }
    }
    let stop_reason = match choice.get("finish_reason").and_then(|v| v.as_str()).unwrap_or("stop") {
        "tool_calls" | "function_call" => "tool_use",
        "length" => "max_tokens",
        "stop" => "end_turn",
        other => other,
    }
    .to_string();
    let mut usage = value
        .get("usage")
        .map(|u| {
            let mut usage = Usage::default();
            merge_openai_usage(&mut usage, u);
            usage
        })
        .unwrap_or_default();
    merge_llama_timings(&mut usage, value);
    Ok(LlmResponse {
        content,
        stop_reason,
        usage,
        model: String::new(),
        timings: None,
    })
}

/// Key marking a tool call whose arguments did not parse (most often cut off
/// by the output limit). The agent never runs such a call; it tells the
/// model what happened instead. Resampling would not help: the same long
/// reply would be cut off again.
pub const INCOMPLETE_ARGS_KEY: &str = "__meccha_incomplete_arguments";

/// A tool call's arguments: parsed as sent; else repaired from the common
/// slips (invalid escapes, fences, trailing commas…, marked so the agent
/// can count them); else, never run, a precise account of where the JSON
/// broke under [`INCOMPLETE_ARGS_KEY`] (or of the cut-off, when the output
/// limit ended it).
fn tool_arguments(raw: &str, cut_off: bool, repair: bool) -> Value {
    crate::models::repair::parse_arguments(raw, cut_off, repair, INCOMPLETE_ARGS_KEY)
}

/// Reasoning deltas of an OpenAI-style reply, by the field they came in:
/// a text field (`reasoning_content`, `reasoning`, `thinking`) and the
/// structured `reasoning_details` array, kept exactly as received.
#[derive(Default)]
struct Reasoning {
    text: String,
    field: Option<String>,
    details: Vec<Value>,
}

const REASONING_FIELDS: [&str; 3] = ["reasoning_content", "reasoning", "thinking"];

impl Reasoning {
    /// Take a delta (or a whole message); returns the text to show.
    fn absorb(&mut self, delta: &Value) -> Vec<String> {
        let mut shown = Vec::new();
        // One text field per reply: servers that send two (OpenRouter's
        // `reasoning` beside `reasoning_details`) repeat the same text.
        let field = self.field.clone().filter(|f| delta.get(f).and_then(Value::as_str).is_some()).or_else(|| {
            REASONING_FIELDS.iter().find(|f| delta.get(**f).and_then(Value::as_str).is_some_and(|s| !s.is_empty())).map(|f| f.to_string())
        });
        if let Some(field) = field {
            let part = delta.get(&field).and_then(Value::as_str).unwrap_or("");
            if !part.is_empty() {
                shown.push(part.to_string());
                self.text.push_str(part);
                self.field.get_or_insert(field);
            }
        }
        if let Some(details) = delta.get("reasoning_details").and_then(Value::as_array) {
            for detail in details {
                if self.field.is_none() {
                    if let Some(t) = detail.get("text").or_else(|| detail.get("summary")).and_then(Value::as_str) {
                        if !t.is_empty() {
                            shown.push(t.to_string());
                        }
                    }
                }
                self.details.push(detail.clone());
            }
        }
        shown
    }

    fn into_blocks(self) -> Vec<Block> {
        if !self.details.is_empty() {
            let thinking = if self.text.is_empty() {
                self.details.iter().filter_map(|d| d.get("text").or_else(|| d.get("summary")).and_then(Value::as_str)).collect::<Vec<_>>().join("")
            } else {
                self.text
            };
            return vec![Block::Thinking {
                thinking,
                signature: None,
                field: Some("reasoning_details".to_string()),
                raw: Some(Value::Array(merge_details(self.details))),
            }];
        }
        if self.text.is_empty() {
            return Vec::new();
        }
        vec![Block::Thinking { thinking: self.text, signature: None, field: self.field, raw: None }]
    }
}

/// Streamed `reasoning_details` arrive as fragments of the same entries
/// (by `index`): join their text fields so the replay is the whole entry.
fn merge_details(details: Vec<Value>) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    for detail in details {
        let index = detail.get("index").cloned();
        let same = index.is_some() && out.last().is_some_and(|last| last.get("index") == index.as_ref() && last.get("type") == detail.get("type"));
        if !same {
            out.push(detail);
            continue;
        }
        let last = out.last_mut().unwrap();
        if let (Some(last), Some(next)) = (last.as_object_mut(), detail.as_object()) {
            for (key, value) in next {
                match (last.get_mut(key), value) {
                    (Some(Value::String(a)), Value::String(b)) if key != "type" && key != "format" && key != "id" => a.push_str(b),
                    (None, v) => {
                        last.insert(key.clone(), v.clone());
                    }
                    (Some(slot), v) if slot.is_null() => *slot = v.clone(),
                    _ => {}
                }
            }
        }
    }
    out
}

fn is_turn_context(block: &Block) -> bool {
    matches!(block, Block::Text { text } if text.starts_with(TURN_CONTEXT_OPEN))
}

/// The turn context moved into the newest tool result when the newest
/// message carries tool results. Servers render messages through chat
/// templates, and many treat any user text after tool results as a new
/// user query: they would drop the reasoning of the tool loop in progress,
/// which the model needs and which the server's cache already holds, so
/// every request would re-read the loop. Inside the tool result it is not
/// a new query. (With explicit cache breakpoints it stays a separate block,
/// so the breakpoint can sit just before it.)
fn fold_turn_context(messages: &[Message]) -> std::borrow::Cow<'_, [Message]> {
    let Some(last) = messages.last() else { return std::borrow::Cow::Borrowed(messages) };
    let has_results = last.content.iter().any(|b| matches!(b, Block::ToolResult { .. }));
    let Some(at) = last.content.iter().position(is_turn_context).filter(|_| has_results) else {
        return std::borrow::Cow::Borrowed(messages);
    };
    let mut out = messages.to_vec();
    let last = out.last_mut().unwrap();
    let Block::Text { text: context } = last.content.remove(at) else { unreachable!() };
    if let Some(Block::ToolResult { content, .. }) = last.content.iter_mut().rev().find(|b| matches!(b, Block::ToolResult { .. })) {
        content.push_str("\n\n");
        content.push_str(&context);
    }
    std::borrow::Cow::Owned(out)
}

/// Index of the first message of the current tool loop: just after the last
/// user message that is a real prompt (not only tool results).
fn current_tool_loop_start(messages: &[Message]) -> usize {
    messages
        .iter()
        // A tool's image is tool output, not a new request from the user;
        // nor is the harness's turn context.
        .rposition(|m| {
            m.role == "user"
                && m.content.iter().any(|b| !matches!(b, Block::ToolResult { .. } | Block::Image { .. }) && !is_turn_context(b))
        })
        .map_or(0, |i| i + 1)
}

/// Messages in Anthropic form. Thinking is replayed in full to Anthropic's
/// own API, which uses it (and checks it). Other servers get only the
/// thinking of the current tool loop, as open models' chat templates expect:
/// they paste replayed thinking into the context as plain text, so a long
/// history of old reasoning crowds the window and invites imitation.
#[cfg(test)]
fn anthropic_messages(messages: &[Message], replay_all_thinking: bool, images: bool) -> Vec<Value> {
    anthropic_messages_with(messages, &shape::Render::plain(replay_all_thinking, images), &mut Vec::new())
}

/// The names of the tools called in `messages`, by call id (text-mode
/// results name the tool they answer).
fn call_names(messages: &[Message]) -> HashMap<&str, &str> {
    messages
        .iter()
        .flat_map(|m| &m.content)
        .filter_map(|b| match b {
            Block::ToolUse { id, name, .. } => Some((id.as_str(), name.as_str())),
            _ => None,
        })
        .collect()
}

/// [`anthropic_messages`] as the profile renders it: the replay policy,
/// unsigned and inline reasoning, tool-call ids, text-mode calls.
fn anthropic_messages_with(messages: &[Message], render: &shape::Render, _fields: &mut Vec<String>) -> Vec<Value> {
    let loop_start = current_tool_loop_start(messages);
    let mut attach = attached_images(messages, render.images).into_iter();
    let names = if render.text_calls { call_names(messages) } else { HashMap::new() };
    let mut out = Vec::new();
    for (index, message) in messages.iter().enumerate() {
        let keep_thinking = render.keeps_reasoning(index, loop_start);
        let mut content: Vec<Value> = Vec::new();
        // Inline reasoning goes back as the text it came in, joined to the
        // text after it.
        let mut inline = String::new();
        let flush = |inline: &mut String, content: &mut Vec<Value>| {
            if !inline.is_empty() {
                content.push(json!({"type": "text", "text": std::mem::take(inline)}));
            }
        };
        for block in &message.content {
            match block {
                Block::Text { text } => {
                    if !inline.is_empty() {
                        content.push(json!({"type": "text", "text": std::mem::take(&mut inline) + text}));
                    } else if message.role == "assistant" || !text.is_empty() {
                        content.push(json!({"type": "text", "text": text}));
                    }
                }
                Block::Thinking { field: Some(field), raw: Some(Value::String(raw)), .. } if field == think::INLINE_FIELD => {
                    inline.push_str(raw);
                }
                Block::Thinking { signature: Some(sig), thinking, .. } if keep_thinking => {
                    flush(&mut inline, &mut content);
                    content.push(json!({"type": "thinking", "thinking": thinking, "signature": sig}));
                }
                Block::Thinking { signature: None, thinking, .. } if keep_thinking && render.replay_unsigned => {
                    flush(&mut inline, &mut content);
                    content.push(json!({"type": "thinking", "thinking": thinking}));
                }
                Block::Thinking { .. } => {}
                Block::ToolUse { id, name, input } => {
                    flush(&mut inline, &mut content);
                    if render.text_calls {
                        content.push(json!({"type": "text", "text": crate::models::textmode::call_text(name, input)}));
                    } else {
                        content.push(json!({"type": "tool_use", "id": render.id(id), "name": name, "input": input}));
                    }
                }
                Block::ToolResult {
                    tool_use_id,
                    content: result,
                    is_error,
                } => {
                    if render.text_calls {
                        let name = names.get(tool_use_id.as_str()).copied();
                        content.push(json!({"type": "text", "text": crate::models::textmode::result_text(name, result, *is_error)}));
                        continue;
                    }
                    content.push(json!({
                        "type": "tool_result",
                        "tool_use_id": render.id(tool_use_id),
                        "content": result,
                        "is_error": is_error,
                    }));
                }
                Block::Image { media_type, data, source, .. } => {
                    let part = if attach.next().unwrap_or(false) {
                        json!({"type": "image", "source": {"type": "base64", "media_type": media_type, "data": data}})
                    } else {
                        json!({"type": "text", "text": image_placeholder(source, render.images)})
                    };
                    // An image shown by a tool goes inside that tool's
                    // result, where every Anthropic-style server takes it.
                    match content.last_mut() {
                        Some(last) if last["type"] == "tool_result" => {
                            if let Value::String(text) = last["content"].take() {
                                last["content"] = json!([{"type": "text", "text": text}]);
                            }
                            if let Some(parts) = last["content"].as_array_mut() {
                                parts.push(part);
                            }
                        }
                        _ => content.push(part),
                    }
                }
            }
        }
        flush(&mut inline, &mut content);
        if content.is_empty() {
            continue;
        }
        out.push(json!({"role": message.role, "content": content}));
    }
    out
}

#[cfg(test)]
fn openai_messages(messages: &[Message], images: bool) -> Vec<Value> {
    openai_messages_with(messages, &shape::Render { replay: crate::models::Replay::None, ..shape::Render::plain(false, images) }, &mut Vec::new())
}

/// Messages in OpenAI form, as the profile renders them. Reasoning goes
/// back in the field it arrived in (`reasoning_details` as the exact array
/// received, inline reasoning as the content bytes it came in), so the
/// server's chat template sees what it produced and its cache matches.
/// `fields` collects the message-level fields added (`message.<name>`), so
/// a server that refuses one can be retried without it.
fn openai_messages_with(messages: &[Message], render: &shape::Render, fields: &mut Vec<String>) -> Vec<Value> {
    let loop_start = current_tool_loop_start(messages);
    let mut attach = attached_images(messages, render.images).into_iter();
    let names = if render.text_calls { call_names(messages) } else { HashMap::new() };
    let mut out = Vec::new();
    for (index, message) in messages.iter().enumerate() {
        if message.role == "assistant" {
            let mut tool_calls = Vec::new();
            let mut call_texts: Vec<String> = Vec::new();
            let mut reasoning: Vec<(String, Value)> = Vec::new();
            let keep = render.keeps_reasoning(index, loop_start);
            for block in &message.content {
                match block {
                    Block::Thinking { field, raw, thinking, .. } if keep => {
                        let field = field.clone().or_else(|| render.default_field.clone()).unwrap_or_else(|| "reasoning_content".to_string());
                        if field == think::INLINE_FIELD || render.blocked_fields.contains(&field) {
                            continue;
                        }
                        let value = match (field.as_str(), raw) {
                            ("reasoning_details", Some(raw)) => raw.clone(),
                            ("reasoning_details", None) => continue,
                            _ => json!(thinking),
                        };
                        match reasoning.iter_mut().find(|(f, _)| *f == field) {
                            Some((_, Value::String(existing))) => existing.push_str(value.as_str().unwrap_or("")),
                            Some((_, Value::Array(existing))) => existing.extend(value.as_array().cloned().unwrap_or_default()),
                            Some(_) => {}
                            None => reasoning.push((field, value)),
                        }
                    }
                    Block::ToolUse { id, name, input } => {
                        if render.text_calls {
                            call_texts.push(crate::models::textmode::call_text(name, input));
                            continue;
                        }
                        tool_calls.push(json!({
                            "id": render.id(id),
                            "type": "function",
                            "function": {
                                "name": name,
                                "arguments": serde_json::to_string(input).unwrap_or_else(|_| "{}".to_string()),
                            }
                        }));
                    }
                    _ => {}
                }
            }
            let mut text = think::replay_content(&message.content);
            for call in call_texts {
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str(&call);
            }
            let mut rendered = if !tool_calls.is_empty() {
                json!({
                    "role": "assistant",
                    "content": if text.is_empty() { Value::Null } else { json!(text) },
                    "tool_calls": tool_calls,
                })
            } else if !text.is_empty() {
                json!({"role": "assistant", "content": text})
            } else if !reasoning.is_empty() {
                json!({"role": "assistant", "content": ""})
            } else {
                continue;
            };
            for (field, value) in reasoning {
                let key = format!("message.{field}");
                if !fields.contains(&key) {
                    fields.push(key);
                }
                rendered[field.as_str()] = value;
            }
            out.push(rendered);
        } else {
            let mut text_parts = Vec::new();
            let mut tool_results = Vec::new();
            // Tool messages carry only text: a tool's image follows the
            // results as a user message.
            let mut image_parts: Vec<Value> = Vec::new();
            for block in &message.content {
                match block {
                    Block::Text { text } => {
                        if !text.is_empty() {
                            text_parts.push(text.clone());
                        }
                    }
                    Block::ToolResult {
                        tool_use_id,
                        content,
                        is_error,
                    } => {
                        if render.text_calls {
                            let name = names.get(tool_use_id.as_str()).copied();
                            text_parts.push(crate::models::textmode::result_text(name, content, *is_error));
                            continue;
                        }
                        let content = if *is_error {
                            format!("ERROR: {content}")
                        } else {
                            content.clone()
                        };
                        tool_results.push(json!({
                            "role": "tool",
                            "tool_call_id": render.id(tool_use_id),
                            "content": content,
                        }));
                    }
                    Block::Image { media_type, data, source, .. } => {
                        if attach.next().unwrap_or(false) {
                            image_parts.push(json!({"type": "text", "text": format!("Image {source}:")}));
                            image_parts.push(json!({
                                "type": "image_url",
                                "image_url": {"url": format!("data:{media_type};base64,{data}")},
                            }));
                        } else {
                            image_parts.push(json!({"type": "text", "text": image_placeholder(source, render.images)}));
                        }
                    }
                    _ => {}
                }
            }
            out.extend(tool_results);
            if !image_parts.is_empty() {
                out.push(json!({"role": "user", "content": image_parts}));
            }
            if !text_parts.is_empty() {
                out.push(json!({"role": "user", "content": text_parts.join("\n\n")}));
            }
        }
    }
    shape::normalize_turns(out, render)
}

/// Incremental SSE decoder. Collects `data:` lines until a blank line, then
/// emits the joined payload.
#[derive(Default, Debug)]
pub struct SseDecoder {
    pending: Vec<u8>,
    data_lines: Vec<String>,
    saw_data: bool,
}

impl SseDecoder {
    pub fn push(&mut self, chunk: &[u8]) -> Vec<String> {
        self.pending.extend_from_slice(chunk);
        let mut events = Vec::new();
        while let Some(pos) = self.pending.iter().position(|b| *b == b'\n') {
            let line_bytes: Vec<u8> = self.pending.drain(..=pos).collect();
            let line = String::from_utf8_lossy(&line_bytes)
                .trim_end_matches('\n')
                .trim_end_matches('\r')
                .to_string();
            if line.is_empty() {
                if !self.data_lines.is_empty() {
                    events.push(self.data_lines.join("\n"));
                    self.data_lines.clear();
                }
                self.saw_data = false;
                continue;
            }
            if let Some(rest) = line.strip_prefix("data:") {
                self.saw_data = true;
                self.data_lines.push(rest.strip_prefix(' ').unwrap_or(rest).to_string());
            } else if line.starts_with(':') || line.starts_with("event:") || line.starts_with("id:") || line.starts_with("retry:") {
                // metadata
            } else if line.trim_start().starts_with('{') && !self.saw_data {
                // Tolerate servers that send raw JSON lines without SSE framing.
                events.push(line);
            }
        }
        events
    }

    pub fn finish(&mut self) -> Vec<String> {
        let mut events = Vec::new();
        if !self.pending.is_empty() {
            let line = String::from_utf8_lossy(&self.pending).trim().to_string();
            self.pending.clear();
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

pub fn content_blocks_to_json(content: &[Block]) -> Vec<Value> {
    content
        .iter()
        .map(|block| serde_json::to_value(block).unwrap_or(Value::Null))
        .collect()
}

/// Extract a simple JSON object from a tool input, giving friendly errors.
pub fn input_object(input: &Value) -> Result<Map<String, Value>> {
    input
        .as_object()
        .cloned()
        .ok_or_else(|| anyhow!("tool input must be a JSON object"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock_server::{MockServer, Reply};
    use std::sync::Mutex as StdMutex;

    fn mock_client(url: &str) -> ProviderClient {
        let mut client = ProviderClient::new(ProviderConfig {
            protocol: Protocol::Anthropic,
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

    fn req() -> ChatRequest {
        ChatRequest::new("mock", "", vec![Message::user_text("hi")], vec![], 100)
    }

    async fn run(client: &ProviderClient) -> (Result<LlmResponse>, Vec<RetryStatus>, String) {
        let retries = StdMutex::new(Vec::new());
        let streamed = StdMutex::new(String::new());
        let result = client
            .stream_with_retry(
                &req(),
                &|d| {
                    if let Delta::Text(t) = d {
                        streamed.lock().unwrap().push_str(&t);
                    }
                },
                &|r| retries.lock().unwrap().push(r),
            )
            .await;
        (result, retries.into_inner().unwrap(), streamed.into_inner().unwrap())
    }

    fn status(code: u16, headers: Vec<(&str, &str)>) -> Reply {
        Reply::Status {
            code,
            headers: headers.into_iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
            body: "{\"error\":{\"message\":\"nope\"}}".into(),
        }
    }

    #[test]
    fn sampling_is_never_left_to_a_possibly_greedy_server_default() {
        let local = ProviderConfig { base_url: "http://10.0.0.5:8000".into(), ..ProviderConfig::default() };
        assert_eq!(local.sampling(), (Some(crate::config::DEFAULT_TEMPERATURE), Some(crate::config::DEFAULT_TOP_P)));
        let tuned = ProviderConfig { temperature: Some(0.3), ..local.clone() };
        assert_eq!(tuned.sampling().0, Some(0.3));
        let hosted = ProviderConfig { base_url: "https://api.anthropic.com".into(), ..ProviderConfig::default() };
        assert_eq!(hosted.sampling(), (None, None));
        assert!(ProviderConfig { base_url: "https://api.openai.com/v1".into(), ..ProviderConfig::default() }.is_first_party());
        assert!(!ProviderConfig { base_url: "https://api.anthropic.com.evil.example".into(), ..ProviderConfig::default() }.is_first_party());
    }

    #[test]
    fn only_the_current_tool_loop_replays_thinking_to_other_servers() {
        let think = |t: &str| Block::Thinking { thinking: t.into(), signature: Some("sig".into()), field: None, raw: None };
        let messages = vec![
            Message::user_text("first task"),
            Message::assistant_blocks(vec![think("old reasoning"), Block::Text { text: "done".into() }]),
            Message::user_text("second task"),
            Message::assistant_blocks(vec![
                think("current reasoning"),
                Block::ToolUse { id: "t1".into(), name: "Bash".into(), input: json!({"command": "ls"}) },
            ]),
            Message::user_blocks(vec![Block::ToolResult { tool_use_id: "t1".into(), content: "a".into(), is_error: false }]),
        ];
        let rendered = serde_json::to_string(&anthropic_messages(&messages, false, true)).unwrap();
        assert!(!rendered.contains("old reasoning") && rendered.contains("current reasoning"), "{rendered}");
        let all = serde_json::to_string(&anthropic_messages(&messages, true, true)).unwrap();
        assert!(all.contains("old reasoning") && all.contains("current reasoning"));
    }

    #[tokio::test]
    async fn transient_failures_retry_until_the_server_answers() {
        let server = MockServer::start(vec![
            Reply::Hangup,
            status(503, vec![]),
            status(529, vec![]),
            Reply::Hangup,
            status(500, vec![]),
            Reply::Text("back".into()),
        ])
        .await;
        let (result, retries, _) = run(&mock_client(&server.url)).await;
        assert_eq!(result.unwrap().text(), "back");
        assert_eq!(retries.len(), 5);
        assert_eq!(retries.iter().map(|r| r.attempt).collect::<Vec<_>>(), vec![1, 2, 3, 4, 5]);
        assert_eq!(retries[1].reason, "Server overloaded");
        assert!(retries.iter().all(|r| r.delay <= Duration::from_millis(40)));
    }

    #[tokio::test]
    async fn a_stream_cut_off_midway_is_discarded_and_retried() {
        let server = MockServer::start(vec![
            Reply::DropMidStream("half an ans".into()),
            Reply::Text("whole answer".into()),
        ])
        .await;
        let (result, retries, streamed) = run(&mock_client(&server.url)).await;
        let response = result.unwrap();
        assert_eq!(response.text(), "whole answer");
        assert_eq!(response.stop_reason, "end_turn");
        assert_eq!(retries.len(), 1);
        assert!(retries[0].discarded_partial);
        assert_eq!(retries[0].reason, "Connection lost");
        // The renderer saw the partial text, then the retry, then the reply.
        assert_eq!(streamed, "half an answhole answer");
    }

    #[tokio::test]
    async fn rate_limits_honour_retry_after() {
        let server = MockServer::start(vec![
            status(429, vec![("retry-after", "1")]),
            Reply::Text("ok".into()),
        ])
        .await;
        let started = std::time::Instant::now();
        let (result, retries, _) = run(&mock_client(&server.url)).await;
        assert_eq!(result.unwrap().text(), "ok");
        assert_eq!(retries[0].reason, "Rate limited");
        assert_eq!(retries[0].delay, Duration::from_secs(1));
        assert!(started.elapsed() >= Duration::from_millis(950));
    }

    #[tokio::test]
    async fn auth_and_request_errors_fail_fast_with_a_hint() {
        for (code, hint) in [(401, "API key"), (404, "model name"), (400, "rejected")] {
            let server = MockServer::start(vec![status(code, vec![]), Reply::Text("never".into())]).await;
            let (result, retries, _) = run(&mock_client(&server.url)).await;
            let err = format!("{:#}", result.unwrap_err());
            assert!(retries.is_empty(), "{code} must not retry");
            assert!(err.contains(hint), "{err}");
            assert!(err.contains(&format!("HTTP {code}")), "{err}");
            assert_eq!(server.hits.load(Ordering::SeqCst), 1);
        }
    }

    #[tokio::test]
    async fn a_retry_cap_gives_up_with_a_clear_error() {
        let server = MockServer::start(vec![Reply::Hangup]).await;
        let mut client = mock_client(&server.url);
        client.retry.max_retries = Some(3);
        let (result, retries, _) = run(&client).await;
        assert_eq!(retries.len(), 3);
        assert!(format!("{:#}", result.unwrap_err()).contains("gave up after 3 retries"));
        assert_eq!(server.hits.load(Ordering::SeqCst), 4);
    }

    #[tokio::test]
    async fn a_dead_port_retries_then_recovers_when_a_server_comes_back() {
        // Reserve a port, close it so connections are refused, then start
        // a server on it after a few failed attempts. No other test may bind
        // a port meanwhile: the OS could hand it this one.
        let _ports = crate::mock_server::PORT_LOCK.write().await;
        let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = probe.local_addr().unwrap();
        drop(probe);
        let client = mock_client(&format!("http://{addr}"));
        // Revive only after the client has really retried twice, so the test
        // does not depend on how fast a loaded machine schedules the retries.
        let attempts = std::sync::Arc::new(tokio::sync::Notify::new());
        let seen = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let revive_signal = attempts.clone();
        let revive = tokio::spawn(async move {
            revive_signal.notified().await;
            let listener = tokio::net::TcpListener::bind(addr).await.unwrap();
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 65536];
            let _ = tokio::io::AsyncReadExt::read(&mut stream, &mut buf).await;
            let body = "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{}}\n\nevent: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"alive\"}}\n\nevent: message_stop\ndata: {\"type\":\"message_stop\"}\n\n";
            let out = format!("HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n{body}");
            tokio::io::AsyncWriteExt::write_all(&mut stream, out.as_bytes()).await.unwrap();
        });
        let retries = StdMutex::new(Vec::new());
        let result = client
            .stream_with_retry(&req(), &|_| {}, &|r| {
                retries.lock().unwrap().push(r);
                if seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1 == 2 {
                    attempts.notify_one();
                }
            })
            .await;
        let retries = retries.into_inner().unwrap();
        revive.await.unwrap();
        assert_eq!(result.unwrap().text(), "alive");
        assert!(retries.len() >= 2, "{}", retries.len());
        // Refused from the start: the server was never reached, not lost.
        let host = addr.to_string();
        assert!(
            retries.iter().all(|r| r.reason == format!("Can't reach {host} (connection refused)")),
            "{:?}",
            retries[0]
        );
    }

    #[tokio::test]
    async fn a_provider_never_reached_gives_up_after_the_grace_period() {
        let _ports = crate::mock_server::PORT_LOCK.write().await;
        let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = probe.local_addr().unwrap();
        drop(probe);
        let mut client = mock_client(&format!("http://{addr}"));
        client.retry.unreached_grace = Duration::from_millis(150);
        let (result, retries, _) = run(&client).await;
        assert!(!retries.is_empty());
        let err = format!("{:#}", result.unwrap_err());
        assert!(err.contains("without ever reaching it"), "{err}");
        assert!(
            crate::render::friendly_error(&err).starts_with(&format!("Can't reach {addr} (connection refused) · gave up")),
            "{}",
            crate::render::friendly_error(&err)
        );
    }

    #[tokio::test]
    async fn a_provider_that_answered_before_keeps_retrying_an_outage() {
        // It answered once (an error status counts), then went away: the
        // grace period no longer applies.
        let _ports = crate::mock_server::PORT_LOCK.write().await;
        let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = probe.local_addr().unwrap();
        drop(probe);
        mark_reached(&format!("http://{addr}"));
        let mut client = mock_client(&format!("http://{addr}"));
        client.retry.unreached_grace = Duration::from_millis(1);
        client.retry.max_retries = Some(6);
        let (result, retries, _) = run(&client).await;
        assert_eq!(retries.len(), 6);
        assert!(format!("{:#}", result.unwrap_err()).contains("gave up after 6 retries"));
    }

    #[test]
    fn backoff_grows_exponentially_with_jitter_and_caps_at_a_minute() {
        let policy = RetryPolicy::default();
        for attempt in 1..40 {
            let d = policy.delay(attempt, None);
            let step = Duration::from_secs(1u64 << (attempt - 1).min(6)).min(Duration::from_secs(60));
            assert!(d >= step / 2 && d <= step, "attempt {attempt}: {d:?}");
        }
        assert_eq!(policy.delay(3, Some(Duration::from_secs(7))), Duration::from_secs(7));
        assert_eq!(policy.delay(3, Some(Duration::from_secs(99_999))), MAX_RETRY_AFTER);
        let mut headers = HeaderMap::new();
        headers.insert("retry-after", HeaderValue::from_static("12"));
        assert_eq!(parse_retry_after(&headers), Some(Duration::from_secs(12)));
        headers.insert("retry-after-ms", HeaderValue::from_static("250"));
        assert_eq!(parse_retry_after(&headers), Some(Duration::from_millis(250)));
    }


    #[test]
    fn sse_decoder_handles_split_chunks_and_crlf() {
        let mut decoder = SseDecoder::default();
        let mut events = Vec::new();
        events.extend(decoder.push(b"event: message\r\ndata: {\"a\":"));
        events.extend(decoder.push(b"1}\r\n\r\ndata: [DONE]\n\n"));
        assert_eq!(events, vec!["{\"a\":1}".to_string(), "[DONE]".to_string()]);
    }

    #[test]
    fn anthropic_tool_result_conversion() {
        let messages = vec![Message::user_blocks(vec![
            Block::ToolResult {
                tool_use_id: "toolu_1".to_string(),
                content: "ok".to_string(),
                is_error: false,
            },
            Block::Text {
                text: "continue".to_string(),
            },
        ])];
        let converted = anthropic_messages(&messages, true, true);
        let content = converted[0]["content"].as_array().unwrap();
        assert_eq!(content[0]["type"], "tool_result");
        assert_eq!(content[1]["type"], "text");
    }

    fn image(source: &str) -> Block {
        Block::Image { media_type: "image/png".into(), data: "AAAA".into(), source: source.into(), width: 8, height: 8 }
    }

    fn read_with_image(id: &str, source: &str) -> Vec<Message> {
        vec![
            Message::assistant_blocks(vec![Block::ToolUse { id: id.into(), name: "Read".into(), input: json!({"file_path": source}) }]),
            Message::user_blocks(vec![
                Block::ToolResult { tool_use_id: id.into(), content: format!("{source}: PNG image"), is_error: false },
                image(source),
            ]),
        ]
    }

    #[test]
    fn a_tools_image_rides_in_its_result_and_only_recent_images_are_sent() {
        let messages: Vec<Message> =
            (0..MAX_ATTACHED_IMAGES + 1).flat_map(|i| read_with_image(&format!("t{i}"), &format!("r{i}.png"))).collect();
        let converted = anthropic_messages(&messages, false, true);
        let oldest = &converted[1]["content"][0];
        assert_eq!(oldest["type"], "tool_result");
        assert_eq!(oldest["content"][0]["text"], "r0.png: PNG image");
        assert!(oldest["content"][1]["text"].as_str().unwrap().contains("r0.png is no longer attached"), "{oldest}");
        let newest = &converted[converted.len() - 1]["content"][0];
        assert_eq!(newest["content"][1]["type"], "image");
        assert_eq!(newest["content"][1]["source"]["data"], "AAAA");
        assert_eq!(converted.len(), messages.len());

        let openai = openai_messages(&messages, true);
        let last = openai.last().unwrap();
        assert_eq!(last["role"], "user");
        assert_eq!(last["content"][1]["image_url"]["url"], "data:image/png;base64,AAAA");
        assert_eq!(openai[openai.len() - 2]["role"], "tool");

        // A server without vision gets text naming the images instead.
        let text_only = serde_json::to_string(&anthropic_messages(&messages, false, false)).unwrap();
        assert!(!text_only.contains("AAAA") && text_only.contains("does not accept images"), "{text_only}");
        assert!(!serde_json::to_string(&openai_messages(&messages, false)).unwrap().contains("image_url"));
    }

    #[test]
    fn a_tools_image_does_not_end_the_tool_loop_so_its_thinking_is_still_replayed() {
        let mut messages = vec![
            Message::user_text("render a tower"),
            Message::assistant_blocks(vec![
                Block::Thinking { thinking: "plan the render".into(), signature: Some("s".into()), field: None, raw: None },
                Block::ToolUse { id: "t0".into(), name: "Bash".into(), input: json!({"command": "blender -b"}) },
            ]),
            Message::user_blocks(vec![Block::ToolResult { tool_use_id: "t0".into(), content: "done".into(), is_error: false }]),
        ];
        messages.extend(read_with_image("t1", "render.png"));
        let sent = serde_json::to_string(&anthropic_messages(&messages, false, true)).unwrap();
        assert!(sent.contains("plan the render"), "{sent}");
    }

    #[tokio::test]
    async fn a_server_refusing_images_gets_them_as_text_from_then_on() {
        let server = MockServer::start(vec![
            status(400, vec![]),
            Reply::Text("seen".into()),
            Reply::Text("again".into()),
        ])
        .await;
        let client = mock_client(&server.url);
        let mut request = req();
        request.messages = read_with_image("t1", "shot.png");
        let first = client.complete(&request).await.unwrap();
        assert_eq!(first.text(), "seen");
        assert!(client.complete(&request).await.is_ok());
        let bodies: Vec<String> = server.bodies.lock().unwrap().iter().map(|b| b.to_string()).collect();
        assert!(bodies[0].contains("AAAA"));
        assert!(!bodies[1].contains("AAAA") && bodies[1].contains("does not accept images"));
        assert!(!bodies[2].contains("AAAA"));
    }

    #[tokio::test]
    async fn a_streaming_tool_call_reports_its_progress() {
        let content = "x".repeat(500);
        let server = MockServer::start(vec![Reply::Tool { name: "Write".into(), input: json!({"file_path": "a.txt", "content": content}) }]).await;
        let progress = StdMutex::new(0usize);
        let response = mock_client(&server.url)
            .stream(&req(), &|d| {
                if let Delta::ToolInput(chars) = d {
                    *progress.lock().unwrap() += chars;
                }
            })
            .await
            .unwrap();
        assert!(response.content.iter().any(|b| matches!(b, Block::ToolUse { .. })));
        assert!(*progress.lock().unwrap() > 500, "{}", progress.lock().unwrap());
    }

    #[test]
    fn openai_tool_result_becomes_tool_role() {
        let messages = vec![
            Message::assistant_blocks(vec![Block::ToolUse {
                id: "call_1".to_string(),
                name: "Read".to_string(),
                input: json!({"file_path": "a.txt"}),
            }]),
            Message::user_blocks(vec![Block::ToolResult {
                tool_use_id: "call_1".to_string(),
                content: "hello".to_string(),
                is_error: false,
            }]),
        ];
        let converted = openai_messages(&messages, true);
        assert_eq!(converted[0]["role"], "assistant");
        assert_eq!(converted[0]["tool_calls"][0]["function"]["name"], "Read");
        assert_eq!(converted[1]["role"], "tool");
        assert_eq!(converted[1]["tool_call_id"], "call_1");
    }

    #[test]
    fn parses_non_stream_anthropic_and_openai() {
        let a = parse_anthropic_message(&json!({
            "content": [{"type": "text", "text": "hi"}],
            "stop_reason": "end_turn",
            "usage": {"input_tokens": 3, "output_tokens": 1}
        }))
        .unwrap();
        assert_eq!(a.text(), "hi");
        assert_eq!(a.usage.input_tokens, 3);

        let o = parse_openai_completion(&json!({
            "choices": [{"message": {"content": "yo"}, "finish_reason": "stop"}],
            "usage": {"prompt_tokens": 4, "completion_tokens": 2}
        }))
        .unwrap();
        assert_eq!(o.text(), "yo");
        assert_eq!(o.usage.output_tokens, 2);
    }

    #[test]
    fn cached_prompt_tokens_are_reported_once_whatever_the_protocol() {
        // OpenAI's prompt_tokens includes the cached part; stored Anthropic-style.
        let mut usage = Usage::default();
        merge_openai_usage(&mut usage, &json!({"prompt_tokens": 1000, "completion_tokens": 5, "prompt_tokens_details": {"cached_tokens": 900}}));
        assert_eq!((usage.input_tokens, usage.cache_read_input_tokens, usage.total()), (100, 900, 1005));
        // llama.cpp reports reuse in its timings instead.
        let mut llama = Usage::default();
        let chunk = json!({"usage": {"prompt_tokens": 1000, "completion_tokens": 5}, "timings": {"prompt_n": 40, "cache_n": 960}});
        merge_openai_usage(&mut llama, &chunk["usage"]);
        merge_llama_timings(&mut llama, &chunk);
        assert_eq!((llama.input_tokens, llama.cache_read_input_tokens), (40, 960));
        let mut anthropic = Usage::default();
        merge_anthropic_usage(&mut anthropic, &json!({"input_tokens": 12, "cache_read_input_tokens": 3000, "cache_creation_input_tokens": 40}));
        assert_eq!((anthropic.input_tokens, anthropic.cache_read_input_tokens, anthropic.cache_creation_input_tokens), (12, 3000, 40));
    }

    #[test]
    fn the_turn_context_rides_on_the_newest_message_only() {
        let history = vec![
            Message::user_text("task"),
            Message::assistant_blocks(vec![Block::ToolUse { id: "t".into(), name: "Bash".into(), input: json!({}) }]),
            Message::user_blocks(vec![Block::ToolResult { tool_use_id: "t".into(), content: "ok".into(), is_error: false }]),
        ];
        let sent = with_turn_context(&history, "<turn_context>\nstate\n</turn_context>");
        assert_eq!(serde_json::to_string(&sent[..2]).unwrap(), serde_json::to_string(&history[..2]).unwrap());
        assert_eq!(sent[2].content.len(), 2);
        assert!(matches!(&sent[2].content[1], Block::Text { text } if text.starts_with(TURN_CONTEXT_OPEN)));
        assert_eq!(history[2].content.len(), 1, "the history is never changed");
        // Servers without breakpoints get it inside the newest tool result,
        // so templates do not see a new user query and keep the loop's thinking.
        let folded = fold_turn_context(&sent);
        assert_eq!(folded[2].content.len(), 1);
        assert!(matches!(&folded[2].content[0], Block::ToolResult { content, .. } if content == "ok\n\n<turn_context>\nstate\n</turn_context>"));
        assert_eq!(current_tool_loop_start(&sent), 1, "the turn context is not a new prompt");
        let openai = openai_messages(&folded, true);
        assert_eq!(openai.last().unwrap()["role"], "tool");
        // A plain prompt keeps it as its own block.
        let prompt_only = with_turn_context(&history[..1], "<turn_context>\nx\n</turn_context>");
        assert_eq!(fold_turn_context(&prompt_only)[0].content.len(), 2);
        // The person's prompt is the first block; harness blocks after it are not.
        let prompt = Message::user_blocks(vec![
            Block::Text { text: "fix it".into() },
            Block::Text { text: "<environment>\nx\n</environment>".into() },
        ]);
        assert_eq!(prompt.prompt_text(), "fix it");
        assert_eq!(Message::user_text("<steer>\nnow\n</steer>").prompt_text(), "<steer>\nnow\n</steer>");
    }

    #[tokio::test]
    async fn cache_breakpoints_mark_the_stable_prefix_when_enabled() {
        let server = MockServer::start(vec![Reply::Text("ok".into())]).await;
        let messages = with_turn_context(
            &[Message::user_text("first"), Message::assistant_text("a"), Message::user_text("second")],
            "<turn_context>\nDate\n</turn_context>",
        );
        let tools = vec![
            ToolDef::new("Read", "read", json!({"type": "object"})),
            ToolDef::new("Bash", "run", json!({"type": "object"})),
        ];
        let request = ChatRequest::new("mock", "You are Meccha.", messages, tools, 100);
        // Off by default for servers other than Anthropic's own.
        let plain = mock_client(&server.url);
        assert!(!plain.config.prompt_cache());
        plain.complete(&request).await.unwrap();
        let mut cached = mock_client(&server.url);
        cached.config.prompt_cache = Some(true);
        cached.complete(&request).await.unwrap();
        let bodies = server.bodies.lock().unwrap().clone();
        assert!(!bodies[0].to_string().contains("cache_control"), "{}", bodies[0]);
        let body = &bodies[1];
        assert_eq!(body["system"], json!([{"type": "text", "text": "You are Meccha.", "cache_control": {"type": "ephemeral"}}]));
        assert!(body["tools"][0].get("cache_control").is_none());
        assert_eq!(body["tools"][1]["cache_control"], json!({"type": "ephemeral"}));
        let last = body["messages"].as_array().unwrap().last().unwrap()["content"].as_array().unwrap().clone();
        assert_eq!(last[0]["cache_control"], json!({"type": "ephemeral"}), "on the prompt, before the turn context");
        assert!(last[1].get("cache_control").is_none());
        assert_eq!(body.to_string().matches("cache_control").count(), 3);
        assert!(ProviderConfig { base_url: "https://api.anthropic.com".into(), ..ProviderConfig::default() }.prompt_cache());
    }
}
