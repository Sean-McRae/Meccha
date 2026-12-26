//! Request shaping from the resolved profile: sampling (or none, for
//! server defaults), the session's effort as a JSON merge patch, parallel
//! calls, stream usage, slot pinning, extra and dropped fields, and how
//! messages are rendered (reasoning replay, tool-call ids, alternation).
//! Every choice is a profile field; nothing here names a model or vendor.

use crate::config::Protocol;
use crate::models::{table::merge_patch, CallOptions, IdFormat, Lane, Registry, Replay, Resolved, SamplingMode};
use serde_json::{json, Value};

/// How messages are rendered for one request.
#[derive(Clone, Debug)]
pub struct Render {
    pub replay: Replay,
    pub replay_unsigned: bool,
    /// The OpenAI field for thinking that arrived without one.
    pub default_field: Option<String>,
    pub id_format: IdFormat,
    pub assistant_after_tool: Option<String>,
    pub merge_user_turns: bool,
    /// Tool calls and results as text (text tool-call mode).
    pub text_calls: bool,
    pub images: bool,
    /// How many tokens of the window images may take; none: only the newest few.
    pub image_tokens: usize,
    /// Signatures of thinking the server no longer takes back.
    pub stale_thinking: std::collections::BTreeSet<String>,
    /// Pictures the server refused.
    pub refused_images: std::collections::BTreeSet<u64>,
    /// Message-level fields the server refused (`reasoning_content`…).
    pub blocked_fields: Vec<String>,
}

impl Render {
    /// The rendering every server got before profiles: thinking replayed
    /// in full only to first-party APIs, ids and turns as stored.
    pub fn plain(replay_all: bool, images: bool) -> Render {
        Render {
            replay: if replay_all { Replay::All } else { Replay::CurrentLoop },
            replay_unsigned: false,
            default_field: None,
            id_format: IdFormat::Any,
            assistant_after_tool: None,
            merge_user_turns: false,
            text_calls: false,
            images,
            image_tokens: usize::MAX,
            stale_thinking: Default::default(),
            refused_images: Default::default(),
            blocked_fields: Vec::new(),
        }
    }

    pub fn from_profile(resolved: &Resolved, registry: &Registry, images: bool) -> Render {
        let p = &resolved.profile;
        let blocked = registry
            .rejected()
            .into_iter()
            .filter_map(|f| f.strip_prefix("message.").map(str::to_string))
            .collect();
        Render {
            replay: p.reasoning.replay,
            replay_unsigned: p.reasoning.replay_unsigned,
            default_field: p.reasoning.field.clone(),
            id_format: p.messages.id_format,
            assistant_after_tool: p.messages.assistant_after_tool.clone().filter(|t| !t.is_empty()),
            merge_user_turns: p.messages.merge_user_turns,
            text_calls: p.calls.mode == crate::models::CallMode::Text,
            images,
            image_tokens: if registry.is_rejected(super::MANY_IMAGES) { 0 } else { p.limits.window() / 4 },
            stale_thinking: registry.stale_thinking(),
            refused_images: registry.refused_pictures(),
            blocked_fields: blocked,
        }
    }

    pub fn id<'a>(&self, id: &'a str) -> std::borrow::Cow<'a, str> {
        crate::models::ids::map(id, self.id_format)
    }

    pub fn keeps_reasoning(&self, index: usize, loop_start: usize) -> bool {
        match self.replay {
            Replay::None => false,
            Replay::CurrentLoop => index >= loop_start,
            Replay::UntilCompaction | Replay::All => true,
        }
    }
}

/// Alternation fixes on rendered OpenAI-style messages: an assistant
/// message between tool results and a user message, and consecutive user
/// messages merged. Deterministic, so the same history renders the same.
pub fn normalize_turns(messages: Vec<Value>, render: &Render) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::with_capacity(messages.len());
    for message in messages {
        let role = message.get("role").and_then(Value::as_str).unwrap_or("").to_string();
        if role == "user" {
            if let Some(text) = &render.assistant_after_tool {
                if out.last().and_then(|m| m.get("role")).and_then(Value::as_str) == Some("tool") {
                    out.push(json!({"role": "assistant", "content": text}));
                }
            }
            if render.merge_user_turns {
                if let Some(last) = out.last_mut().filter(|m| m.get("role").and_then(Value::as_str) == Some("user")) {
                    merge_user(last, &message);
                    continue;
                }
            }
        }
        out.push(message);
    }
    out
}

fn as_parts(content: &Value) -> Vec<Value> {
    match content {
        Value::String(s) => vec![json!({"type": "text", "text": s})],
        Value::Array(parts) => parts.clone(),
        _ => Vec::new(),
    }
}

fn merge_user(into: &mut Value, next: &Value) {
    let both_text = into["content"].is_string() && next["content"].is_string();
    if both_text {
        let joined = format!("{}\n\n{}", into["content"].as_str().unwrap_or(""), next["content"].as_str().unwrap_or(""));
        into["content"] = json!(joined);
    } else {
        let mut parts = as_parts(&into["content"]);
        parts.extend(as_parts(&next["content"]));
        into["content"] = Value::Array(parts);
    }
}

/// The system prompt and whether tools go natively: in text tool-call mode
/// the catalog joins the system prompt and no tools are sent.
pub fn system_and_tools(req: &crate::provider::ChatRequest, render: &Render) -> (String, bool) {
    if render.text_calls && !req.tools.is_empty() {
        let catalog = crate::models::textmode::catalog(&req.tools);
        let catalog = catalog.trim_start();
        let system = if req.system.trim().is_empty() { catalog.to_string() } else { format!("{}\n\n{catalog}", req.system.trim_end()) };
        return (system, false);
    }
    (req.system.clone(), !req.tools.is_empty())
}

/// The prefix of a request body in units the cache monitor compares:
/// system and tools first, then each message, as (hash, chars). A picture
/// counts by its size in pixels, not by the length of its base64 text.
pub fn prefix_units(body: &Value) -> Vec<(u64, usize)> {
    let hash = |text: &str| {
        use std::hash::{Hash as _, Hasher as _};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        text.hash(&mut hasher);
        hasher.finish()
    };
    let unit = |v: &Value| {
        let text = unmarked(v);
        let (written, cost) = pictures(v);
        (hash(&text), text.len() - written + cost)
    };
    let mut head = String::new();
    head.push_str(&body.get("system").map(unmarked).unwrap_or_default());
    head.push_str(&body.get("tools").map(unmarked).unwrap_or_default());
    let mut units = vec![(hash(&head), head.len())];
    if let Some(messages) = body.get("messages").and_then(Value::as_array) {
        units.extend(messages.iter().map(unit));
    }
    units
}

/// `v` as text without its cache marks: they move on with every request and
/// change nothing of what the server has read.
fn unmarked(v: &Value) -> String {
    const MARK: &str = r#""cache_control":{"type":"ephemeral"}"#;
    let text = serde_json::to_string(v).unwrap_or_default();
    if !text.contains(MARK) {
        return text;
    }
    text.replace(&format!("{MARK},"), "").replace(&format!(",{MARK}"), "")
}

/// The characters of base64 text in `v`, and what those pictures cost in the
/// prompt as the equivalent characters.
fn pictures(v: &Value) -> (usize, usize) {
    let data = match v.get("type").and_then(Value::as_str) {
        Some("image") => v["source"]["data"].as_str(),
        Some("image_url") => v["image_url"]["url"].as_str().filter(|url| url.starts_with("data:")).and_then(|url| url.split_once(',')).map(|(_, data)| data),
        _ => None,
    };
    if let Some(data) = data {
        let (width, height) = crate::tools::picture::info(data).map_or((1024, 1024), |(_, width, height)| (width, height));
        return (data.len(), crate::tools::picture::tokens(width, height) * 4);
    }
    let add = |sum: (usize, usize), v: &Value| {
        let (written, cost) = pictures(v);
        (sum.0 + written, sum.1 + cost)
    };
    match v {
        Value::Array(parts) => parts.iter().fold((0, 0), add),
        Value::Object(map) => map.values().fold((0, 0), add),
        _ => (0, 0),
    }
}

/// What the shaping added on its own (not the user): the fields a refusal
/// may name and the retry may drop.
#[derive(Clone, Debug, Default)]
pub struct Added {
    pub fields: Vec<String>,
}

impl Added {
    fn push(&mut self, field: &str) {
        if !self.fields.iter().any(|f| f == field) {
            self.fields.push(field.to_string());
        }
    }
}

/// Shape a request body (already holding model, messages, tools and
/// max_tokens) from the profile.
#[allow(clippy::too_many_arguments)]
pub fn shape_body(
    body: &mut Value,
    protocol: Protocol,
    resolved: &Resolved,
    registry: &Registry,
    model: &str,
    opts: CallOptions,
    request_temperature: Option<f32>,
    has_tools: bool,
    session_effort: Option<crate::models::Effort>,
) -> Added {
    let p = &resolved.profile;
    let mut added = Added::default();
    // Sampling: the profile's values, or (server default) only what the
    // user configured.
    let set = p.sampling.mode == SamplingMode::Set;
    let mut sampling: Vec<(&str, Value, bool)> = Vec::new();
    let mut put = |key: &'static str, path: &str, value: Option<Value>| {
        if let Some(value) = value {
            let user = resolved.user_set(path);
            if set || user {
                sampling.push((key, value, user));
            }
        }
    };
    put("temperature", "sampling.temperature", p.sampling.temperature.map(|v| json!(v)));
    put("top_p", "sampling.top_p", p.sampling.top_p.map(|v| json!(v)));
    put("top_k", "sampling.top_k", p.sampling.top_k.map(|v| json!(v)));
    put("min_p", "sampling.min_p", p.sampling.min_p.map(|v| json!(v)));
    put("presence_penalty", "sampling.presence_penalty", p.sampling.presence_penalty.map(|v| json!(v)));
    if let Some(t) = request_temperature {
        let t = format!("{t}").parse::<f64>().unwrap_or(t as f64);
        sampling.retain(|(k, _, _)| *k != "temperature");
        sampling.push(("temperature", json!(t), true));
    }
    if p.sampling.exclusive_temperature_top_p && sampling.iter().any(|(k, _, _)| *k == "temperature") {
        // Keep the one the user chose; temperature when both or neither.
        let top_p_user = sampling.iter().any(|(k, _, u)| *k == "top_p" && *u);
        let temp_user = sampling.iter().any(|(k, _, u)| *k == "temperature" && *u);
        let drop = if top_p_user && !temp_user { "temperature" } else { "top_p" };
        sampling.retain(|(k, _, _)| *k != drop);
    }
    for (key, value, user) in sampling {
        body[key] = value;
        if !user {
            added.push(key);
        }
    }
    // Effort: one session constant, mapped by the profile. A side call
    // with its own prefix runs at the profile's side-call effort.
    let effort = match opts.lane {
        Lane::Side => opts.effort.or(p.effort.side_calls).or(session_effort),
        _ => opts.effort.or(session_effort),
    };
    let patch = effort.and_then(|e| {
        let refused = registry.refused(model, resolved);
        if opts.no_thought && protocol == Protocol::Anthropic && !refused.contains(ALWAYS_THINKS) {
            return Some(json!({"thinking": {"type": "disabled"}}));
        }
        let patch = p.effort.patch(e)?;
        Some(if protocol == Protocol::Anthropic { thinking_words(patch, e, &refused) } else { patch.clone() })
    });
    if let Some(patch) = &patch {
        merge_patch(body, patch);
        // Thinking may not have more room than the whole reply.
        let room = body["max_tokens"].as_u64().unwrap_or(u64::MAX);
        if body["thinking"]["budget_tokens"].as_u64().is_some_and(|b| b >= room) {
            body.as_object_mut().map(|m| m.remove("thinking"));
        }
        for key in patch.as_object().map(|m| m.keys().cloned().collect::<Vec<_>>()).unwrap_or_default() {
            if !resolved.user_set(&format!("effort.levels.{}", effort.map(|e| e.as_str()).unwrap_or(""))) {
                added.push(&key);
            }
        }
        // So that a refusal is remembered of the form that was sent.
        if protocol == Protocol::Anthropic {
            forms_of(body).into_iter().for_each(|form| added.push(form));
        }
    }
    match protocol {
        Protocol::Openai => {
            if has_tools {
                if let Some(parallel) = p.request.parallel_tool_calls {
                    body["parallel_tool_calls"] = json!(parallel);
                    added.push("parallel_tool_calls");
                }
            }
            if p.request.stream_usage {
                body["stream_options"] = json!({"include_usage": true});
                added.push("stream_options");
            }
            let field = p.request.max_tokens_field.trim();
            if !field.is_empty() && field != "max_tokens" {
                if let Some(v) = body.as_object_mut().and_then(|m| m.remove("max_tokens")) {
                    body[field] = v;
                }
            }
        }
        Protocol::Anthropic => {
            if has_tools && p.request.parallel_tool_calls == Some(false) && p.request.tool_choice.is_none() {
                body["tool_choice"] = json!({"type": "auto", "disable_parallel_tool_use": true});
                added.push("tool_choice");
            }
        }
    }
    if has_tools {
        if let Some(choice) = &p.request.tool_choice {
            body["tool_choice"] = choice.clone();
        }
    }
    if let Some(slot) = registry.slot_for(model, opts.lane) {
        body["id_slot"] = json!(slot);
        added.push("id_slot");
    }
    if !p.request.extra_body.is_empty() {
        let extra = Value::Object(p.request.extra_body.clone());
        merge_patch(body, &extra);
        for key in p.request.extra_body.keys() {
            if !resolved.user_set(&format!("request.extra_body.{key}")) {
                added.push(key);
            }
        }
    }
    // Fields the profile drops, and ones this server refused this session.
    let protected = ["model", "messages", "stream", "system", "tools", "max_tokens", "max_completion_tokens"];
    let mut drop: Vec<String> = p.request.drop_fields.clone();
    drop.extend(registry.rejected().into_iter().filter(|f| !f.contains('.') && f != "images"));
    // How much to think has its own memory, by model: refused in one way, it
    // is said in the other.
    if protocol == Protocol::Anthropic && patch.is_some() && !resolved.user_set("request.drop_fields") {
        drop.retain(|f| !THINKING_FIELDS.contains(&f.as_str()));
    }
    if let Some(map) = body.as_object_mut() {
        for field in drop {
            if !protected.contains(&field.as_str()) {
                map.remove(&field);
            }
        }
    }
    added
}

/// A tool's inputs with one type each: text where that is one of them (it
/// can carry the others), else the first that is not null.
pub fn one_type(schema: &Value) -> Value {
    match schema {
        Value::Object(o) => Value::Object(o.iter().map(|(k, v)| match v {
            Value::Array(types) if k == "type" => {
                let one = types.iter().find(|t| *t == "string").or_else(|| types.iter().find(|t| *t != "null")).or(types.first());
                (k.clone(), one.cloned().unwrap_or(Value::from("string")))
            }
            v => (k.clone(), one_type(v)),
        }).collect()),
        Value::Array(a) => Value::Array(a.iter().map(one_type).collect()),
        v => v.clone(),
    }
}

/// The fields that say how much to think, on the Anthropic protocol.
pub const THINKING_FIELDS: [&str; 2] = ["thinking", "output_config"];
/// Remembered of a model whose server does not let it answer without thought.
pub const ALWAYS_THINKS: &str = "no thought";
/// The forms of the wish to think so much, as they are remembered of a model
/// whose server refused them.
pub const FORMS: [&str; 3] = [EFFORT, TOKENS, ADAPTIVE];
const EFFORT: &str = "an effort";
const TOKENS: &str = "a number of tokens";
const ADAPTIVE: &str = "adaptive thinking";

/// The forms a request says it in: one, or an effort beside another.
fn forms_of(says: &Value) -> Vec<&'static str> {
    let kind = match says["thinking"]["type"].as_str() {
        Some("enabled") => Some(TOKENS),
        Some("adaptive") => Some(ADAPTIVE),
        Some("disabled") => Some(ALWAYS_THINKS),
        _ => None,
    };
    kind.into_iter().chain(says.get("output_config").map(|_| EFFORT)).collect()
}

/// Which of the forms that were sent a refusal is about.
pub fn refused_form(error_body: &str, sent: &[String]) -> Option<&'static str> {
    let mut forms = [ALWAYS_THINKS, TOKENS, ADAPTIVE, EFFORT].into_iter().filter(|f| sent.iter().any(|s| s == f));
    let first = forms.next()?;
    // Only the effort is named: then it is not what stands beside it.
    Some(if error_body.contains("thinking") { first } else { forms.next().unwrap_or(first) })
}

/// What a model list says about them (`capabilities` of an entry).
pub fn stated_refusals(capabilities: &Value) -> Vec<String> {
    [(EFFORT, "/effort/supported"), (TOKENS, "/thinking/types/enabled/supported"), (ADAPTIVE, "/thinking/types/adaptive/supported"), (ALWAYS_THINKS, "/thinking/types/disabled/supported")]
        .iter().filter(|(_, at)| capabilities.pointer(at) == Some(&Value::Bool(false))).map(|(form, _)| form.to_string()).collect()
}

/// How much to think can be said in several forms, and which of them a
/// server takes changes from model to model. `patch` is the profile's; where
/// that is refused the same wish is said in the first form that is not, and
/// with none left the model decides itself.
fn thinking_words(patch: &Value, effort: crate::models::Effort, refused: &std::collections::BTreeSet<String>) -> Value {
    use crate::models::Effort;
    if !forms_of(patch).iter().any(|own| refused.contains(*own)) {
        return patch.clone();
    }
    let mut other = patch.clone();
    if let Some(map) = other.as_object_mut() {
        map.retain(|k, _| !THINKING_FIELDS.contains(&k.as_str()));
    }
    let word = if effort == Effort::Off { Effort::Low } else { effort };
    let tokens = match effort {
        Effort::Off | Effort::Low => 1_024,
        Effort::Medium => 4_096,
        Effort::High => 16_384,
        Effort::Max => 32_768,
    };
    match [EFFORT, TOKENS].into_iter().find(|form| !refused.contains(*form)) {
        Some(EFFORT) => other["output_config"] = json!({"effort": word.as_str()}),
        Some(_) => other["thinking"] = json!({"type": "enabled", "budget_tokens": tokens}),
        None => {}
    }
    other
}

/// The refusal of what says how much to think: servers name the field, or
/// only the effort in it.
pub fn refused_thinking(error_body: &str, added: &[String]) -> bool {
    let ours = |f: &str| added.iter().any(|a| a == f);
    let named: Vec<String> = THINKING_FIELDS.iter().filter(|f| ours(f)).map(|f| f.to_string()).collect();
    refused_field(error_body, &named).is_some() || (ours("output_config") && refused_field(error_body, &["effort".to_string()]).is_some())
}

/// The field a refusal names, among those Meccha added on its own: the
/// longest one the error body mentions as a whole word.
pub fn refused_field(error_body: &str, candidates: &[String]) -> Option<String> {
    let lower = error_body.to_ascii_lowercase();
    let mentions = |field: &str| {
        let f = field.to_ascii_lowercase();
        lower.match_indices(&f).any(|(at, _)| {
            let before = lower[..at].chars().next_back();
            let after = lower[at + f.len()..].chars().next();
            let boundary = |c: Option<char>| c.is_none_or(|c| !(c.is_ascii_alphanumeric() || c == '_'));
            boundary(before) && boundary(after)
        })
    };
    let mut hits: Vec<&String> = candidates.iter().filter(|f| mentions(f.rsplit('.').next().unwrap_or(f))).collect();
    hits.sort_by_key(|f| std::cmp::Reverse(f.len()));
    hits.first().map(|f| f.to_string())
}

/// A prompt-overflow refusal: the window and the prompt size when given.
/// Any `detect` pattern matching means overflow; `numbers` patterns only
/// read the figures (alone they could be any error's details).
pub fn overflow(error_body: &str, detect: &[String], numbers: &[String]) -> Option<(Option<usize>, Option<usize>)> {
    let mut hit = false;
    let mut limit = None;
    let mut used = None;
    for (pattern, detects) in detect.iter().map(|p| (p, true)).chain(numbers.iter().map(|p| (p, false))) {
        let Ok(re) = regex::Regex::new(pattern) else { continue };
        if let Some(caps) = re.captures(error_body) {
            hit |= detects;
            if let Some(m) = caps.name("limit") {
                limit = limit.or_else(|| m.as_str().parse().ok());
            }
            if let Some(m) = caps.name("used") {
                used = used.or_else(|| m.as_str().parse().ok());
            }
        }
    }
    hit.then_some((limit, used))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ProviderConfig;

    fn list(key: &str) -> Vec<String> {
        crate::models::table::builtin().defaults["errors"][key]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_string())
            .collect()
    }

    fn overflow_of(body: &str) -> Option<(Option<usize>, Option<usize>)> {
        overflow(body, &list("overflow"), &list("overflow_numbers"))
    }

    #[test]
    fn overflow_errors_of_every_dialect_carry_their_numbers() {
        let cases = [
            (r#"{"error":{"code":400,"message":"the request exceeds the available context size, try increasing it","type":"exceed_context_size_error","n_prompt_tokens":20512,"n_ctx":16384}}"#, Some(16_384), Some(20_512)),
            (r#"{"error":{"message":"This model's maximum context length is 8192 tokens. However, your messages resulted in 9001 tokens.","code":"context_length_exceeded"}}"#, Some(8_192), Some(9_001)),
            (r#"{"object":"error","message":"This model's maximum context length is 4096 tokens. However, you requested 5000 tokens (1000 in the messages, 4000 in the completion).","code":400}"#, Some(4_096), Some(5_000)),
            (r#"{"type":"error","error":{"type":"invalid_request_error","message":"prompt is too long: 210000 tokens > 200000 maximum"}}"#, Some(200_000), Some(210_000)),
            ("Input is too long for requested model.", None, None),
        ];
        for (body, limit, used) in cases {
            assert_eq!(overflow_of(body), Some((limit, used)), "{body}");
        }
        for body in [r#"{"error":"Unrecognized request argument supplied: parallel_tool_calls"}"#, r#"{"n_ctx": 4096, "error": "bad grammar"}"#] {
            assert_eq!(overflow_of(body), None, "{body}");
        }
    }

    #[test]
    fn a_refusal_names_one_of_the_fields_meccha_added() {
        let added = vec!["parallel_tool_calls".to_string(), "stream_options".to_string(), "top_k".to_string(), "message.reasoning_content".to_string()];
        assert_eq!(refused_field("Unrecognized request argument supplied: parallel_tool_calls", &added).as_deref(), Some("parallel_tool_calls"));
        assert_eq!(refused_field(r#"{"detail":[{"loc":["body","stream_options"],"msg":"extra fields not permitted"}]}"#, &added).as_deref(), Some("stream_options"));
        assert_eq!(refused_field("messages.3.reasoning_content: Extra inputs are not permitted", &added).as_deref(), Some("message.reasoning_content"));
        assert_eq!(refused_field("top_kx is weird", &added), None);
        assert_eq!(refused_field("model not found", &added), None);
    }

    #[test]
    fn sampling_follows_the_profile_mode() {
        let config = ProviderConfig { base_url: "https://api.anthropic.com".into(), ..ProviderConfig::default() };
        let reg = Registry::with_user(&config, vec![], vec![]);
        let resolved = reg.build("claude-sonnet-4-5", None, None);
        let mut body = json!({});
        shape_body(&mut body, Protocol::Anthropic, &resolved, &reg, "claude-sonnet-4-5", CallOptions::default(), None, true, None);
        assert!(body.get("temperature").is_none() && body.get("top_p").is_none(), "{body}");
        // Configured values are still sent; only one of the exclusive pair.
        let config = ProviderConfig { temperature: Some(0.2), top_p: Some(0.9), ..config };
        let reg = Registry::with_user(&config, vec![], vec![]);
        let resolved = reg.build("claude-sonnet-4-5", None, None);
        let mut body = json!({});
        shape_body(&mut body, Protocol::Anthropic, &resolved, &reg, "claude-sonnet-4-5", CallOptions::default(), None, true, None);
        assert_eq!(body, json!({"temperature": 0.2}));
    }

    #[test]
    fn a_refused_way_to_say_how_much_to_think_leaves_the_other() {
        use crate::models::{ledger::LedgerEntry, Effort};
        let body = |url: &str, refused: &[&str], effort| {
            let reg = Registry::with_user(&ProviderConfig { base_url: url.into(), protocol: Protocol::Anthropic, ..ProviderConfig::default() }, vec![], vec![]);
            // As an earlier session wrote it down.
            let ledger = LedgerEntry { rejected_fields: refused.iter().map(|f| f.to_string()).collect(), ..Default::default() };
            let resolved = reg.build("m", None, Some(&ledger));
            let mut body = json!({"max_tokens": 32_000});
            shape_body(&mut body, Protocol::Anthropic, &resolved, &reg, "m", CallOptions { lane: Lane::Main, effort: Some(effort), ..CallOptions::default() }, None, false, None);
            body.as_object_mut().unwrap().retain(|k, _| THINKING_FIELDS.contains(&k.as_str()));
            body
        };
        let (house, first) = ("http://10.0.0.9:8731", "https://api.anthropic.com");
        assert_eq!(body(house, &[TOKENS], Effort::Medium), json!({"output_config": {"effort": "medium"}}));
        assert_eq!(body(house, &[TOKENS], Effort::Off), json!({"output_config": {"effort": "low"}}));
        assert_eq!(body(house, &[EFFORT], Effort::Low), json!({"thinking": {"type": "enabled", "budget_tokens": 1024}}), "what it does not use may be refused");
        assert_eq!(body(first, &[ADAPTIVE], Effort::Low), json!({"output_config": {"effort": "low"}}));
        assert_eq!(body(first, &[ADAPTIVE, EFFORT], Effort::Low), json!({"thinking": {"type": "enabled", "budget_tokens": 1024}}));
        assert_eq!(body(first, &[EFFORT], Effort::High), json!({"thinking": {"type": "enabled", "budget_tokens": 16384}}));
        assert_eq!(body(house, &[TOKENS, EFFORT], Effort::Low), json!({}));
        assert!(refused_thinking("This model does not support the effort parameter.", &["output_config".into()]));
        let both = [EFFORT.to_string(), ADAPTIVE.to_string()];
        assert_eq!([refused_form("This model does not support the effort parameter.", &both), refused_form("adaptive thinking is not supported", &both), refused_form("output_config: no", &both[..1])], [Some(EFFORT), Some(ADAPTIVE), Some(EFFORT)]);
        assert!(!refused_thinking("max_tokens is too large", &["output_config".into(), "thinking".into()]));
    }

    /// On a slow machine at home the model has the same room to think, for
    /// the first answer and for a step after a result.
    #[test]
    fn a_slow_server_has_the_same_room_to_think() {
        use crate::models::ledger::LedgerEntry;
        for (url, protocol) in [("http://10.0.0.9:8731", Protocol::Anthropic), ("http://10.0.0.9:8731", Protocol::Openai), ("https://api.anthropic.com", Protocol::Anthropic)] {
            let bodies = |pace: f64| {
                let config = ProviderConfig { base_url: url.into(), protocol, ..ProviderConfig::default() };
                let reg = Registry::with_user(&config, vec![], vec![]);
                let ledger = LedgerEntry { generation_tps: Some(pace), rate_samples: 40, ..Default::default() };
                let resolved = reg.build("m", None, Some(&ledger));
                let effort = &resolved.profile.effort;
                let bodies = [false, true].map(|after_a_result| {
                    let mut body = json!({"max_tokens": 32_000});
                    let opts = CallOptions { lane: Lane::Main, effort: effort.step(after_a_result), ..CallOptions::default() };
                    shape_body(&mut body, protocol, &resolved, &reg, "m", opts, None, true, effort.default);
                    body
                });
                (resolved.profile.speed.is_slow(), bodies)
            };
            let ((slow, at_11), (fast, at_100)) = (bodies(11.0), bodies(100.0));
            assert!(slow && !fast);
            assert_eq!(at_11, at_100, "{url} {protocol:?}");
        }
    }

    #[test]
    fn a_side_call_thinks_briefly_on_any_server_of_the_protocol() {
        let side = |url: &str, protocol: Protocol, max_tokens: u64, effort| {
            let reg = Registry::with_user(&ProviderConfig { base_url: url.into(), protocol, ..ProviderConfig::default() }, vec![], vec![]);
            let resolved = reg.build("m", None, None);
            let mut body = json!({"max_tokens": max_tokens});
            shape_body(&mut body, protocol, &resolved, &reg, "m", CallOptions { lane: Lane::Side, effort, ..CallOptions::default() }, None, false, None);
            body
        };
        use crate::models::Effort;
        let house = "http://10.0.0.9:8731";
        assert_eq!(side(house, Protocol::Anthropic, 4_000, Some(Effort::Low))["thinking"], json!({"type": "enabled", "budget_tokens": 1024}));
        assert!(side(house, Protocol::Anthropic, 1_000, Some(Effort::Low)).get("thinking").is_none(), "less room than the thinking would take");
        assert!(side(house, Protocol::Anthropic, 4_000, Some(Effort::High)).get("thinking").is_none(), "only where little is asked for");
        assert!(side(house, Protocol::Openai, 4_000, Some(Effort::Low)).get("thinking").is_none());
        assert_eq!(side("https://api.anthropic.com", Protocol::Anthropic, 4_000, Some(Effort::Low))["thinking"], json!({"type": "adaptive"}));
        assert!(side("https://api.anthropic.com", Protocol::Anthropic, 4_000, None).get("thinking").is_none());
        // A step after a result; a first answer and a chosen effort are left alone.
        let effort = |url: &str, chosen: Option<&str>| {
            let config = ProviderConfig { base_url: url.into(), effort: chosen.map(str::to_string), ..ProviderConfig::default() };
            Registry::with_user(&config, vec![], vec![]).build("m", None, None).profile.effort
        };
        assert_eq!(effort(house, None).step(true), Some(Effort::Medium));
        assert_eq!((effort(house, None).step(false), effort(house, Some("high")).step(true), effort("https://api.anthropic.com", None).step(true)), (None, None, None));
    }

    #[test]
    fn turns_alternate_when_the_profile_says_so() {
        let render = Render { assistant_after_tool: Some("Done.".into()), merge_user_turns: true, ..Render::plain(false, true) };
        let messages = vec![
            json!({"role": "assistant", "content": null, "tool_calls": []}),
            json!({"role": "tool", "tool_call_id": "a", "content": "ok"}),
            json!({"role": "user", "content": "next"}),
            json!({"role": "user", "content": "and more"}),
        ];
        let out = normalize_turns(messages, &render);
        assert_eq!(out[2], json!({"role": "assistant", "content": "Done."}));
        assert_eq!(out[3], json!({"role": "user", "content": "next\n\nand more"}));
        assert_eq!(out.len(), 4);
    }
}
