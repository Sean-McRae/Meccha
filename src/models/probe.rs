//! What the server says about itself, for free: the model list (window
//! fields in every common spelling), llama.cpp's `/props` (served context,
//! slots, template capabilities), Ollama's `/api/show` and `/api/ps`. No
//! model tokens are spent; the network side is `provider::probe`. Results
//! are cached briefly per (base URL, model) so startup stays instant.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;

/// How long a cached probe is trusted.
pub const PROBE_TTL_SECS: i64 = 600;
/// So long what a server said is kept at all.
const PROBE_KEPT_SECS: i64 = 30 * 86_400;

/// Raised when the probe asks something new, so an older cached answer is
/// asked again instead of trusted.
pub const PROBE_REV: u32 = 6;

/// How a server samples when a request does not say, in its own words.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Samples {
    pub temperature: f64,
    pub top_p: Option<f64>,
    pub top_k: Option<u32>,
    pub min_p: Option<f64>,
}

impl Samples {
    /// Always the likeliest word: the way into loops, and every retry is the
    /// same again.
    pub fn greedy(&self) -> bool {
        self.temperature <= 0.0 || self.top_p.is_some_and(|p| p <= 0.0) || self.top_k == Some(1)
    }

    /// What it changes in a profile's `sampling`. A greedy server that is left
    /// to itself would go on like that: it is told Meccha's own values.
    pub fn layer(&self) -> Value {
        if self.greedy() {
            return json!({"mode": "set"});
        }
        let mut out = json!({"temperature": self.temperature});
        for (key, value) in [("top_p", self.top_p.map(|v| json!(v))), ("top_k", self.top_k.map(|v| json!(v))), ("min_p", self.min_p.map(|v| json!(v)))] {
            if let Some(value) = value {
                out[key] = value;
            }
        }
        out
    }

    /// From what a server says of itself or of a model, wherever it nests it.
    /// Without a temperature nothing is said, and one value that cannot be
    /// makes all of them worthless.
    fn of(node: &Value) -> Option<Samples> {
        fn number(v: &Value) -> Option<f64> {
            let n = v.as_f64().or_else(|| v.as_str()?.trim().parse().ok())?;
            // Written as 0.8 and kept in half the digits, it comes back as
            // 0.800000011920929.
            format!("{}", n as f32).parse().ok()
        }
        fn walk(node: &Value, depth: usize) -> Option<&serde_json::Map<String, Value>> {
            let map = node.as_object()?;
            if map.get("temperature").and_then(number).is_some() {
                return Some(map);
            }
            if depth == 0 { None } else { map.values().find_map(|v| walk(v, depth - 1)) }
        }
        let map = walk(node, 3)?;
        let get = |key: &str| map.get(key).and_then(number);
        let (temperature, top_p, top_k, min_p) = (get("temperature")?, get("top_p"), get("top_k"), get("min_p"));
        // Below nothing is how some say "greedy", and "all" for `top_k`.
        let share = |v: &Option<f64>| v.is_none_or(|v| (0.0..=1.0).contains(&v));
        let sound = (-1.0..=2.0).contains(&temperature) && share(&top_p) && share(&min_p) && top_k.is_none_or(|k| k.fract() == 0.0 && (-1.0..=1e6).contains(&k));
        sound.then_some(Samples { temperature, top_p, top_k: top_k.map(|k| k.max(0.0) as u32), min_p })
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ProbedModel {
    pub id: String,
    /// The window the server enforces for this model, when it says.
    pub served_window: Option<usize>,
    /// The model's trained length (an upper bound only).
    pub trained_window: Option<usize>,
    /// Bytes of memory each token of context takes, from the model's shape.
    pub token_bytes: Option<usize>,
    pub max_output: Option<u32>,
    /// OpenRouter-style `supported_parameters`.
    pub supported_parameters: Vec<String>,
    /// Ollama-style `capabilities` (tools, thinking, vision…).
    pub capabilities: Vec<String>,
    /// Ways to say how much to think that the server says this model does
    /// not take (`provider::shape`): never sent, so never refused.
    pub refuses: Vec<String>,
    /// The list says what the model can do in Anthropic's own form.
    pub states: bool,
    pub samples: Option<Samples>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Props {
    /// Context per slot (`default_generation_settings.n_ctx`).
    pub n_ctx: Option<usize>,
    pub total_slots: Option<usize>,
    pub model_path: Option<String>,
    /// FNV-1a of the chat template, for the ledger key.
    pub template_hash: Option<String>,
    /// The template itself (capped), for table template markers.
    pub chat_template: Option<String>,
    /// `chat_template_caps` as the server reports them.
    pub caps: BTreeMap<String, Value>,
    pub build_info: Option<String>,
    pub modalities: BTreeMap<String, Value>,
    pub samples: Option<Samples>,
}

impl Props {
    pub fn cap(&self, name: &str) -> Option<bool> {
        self.caps.get(name).and_then(Value::as_bool)
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ProbeReport {
    pub base_url: String,
    pub model: String,
    /// Unix seconds.
    pub fetched_at: i64,
    /// The model list answered.
    pub listed: bool,
    pub server_kind: Option<String>,
    pub server_version: Option<String>,
    pub owned_by: Vec<String>,
    /// Keys seen on model-list items.
    pub item_fields: Vec<String>,
    pub models: Vec<ProbedModel>,
    pub props: Option<Props>,
    /// Ollama's loaded context for this model (`/api/ps`).
    pub ollama_loaded_ctx: Option<usize>,
    /// The window the server states for itself outside the model list (its
    /// health or status answer), when it serves one model.
    pub server_window: Option<usize>,
    /// Which version of the questions this answers (see [`PROBE_REV`]).
    pub rev: u32,
    /// What did not answer, for `doctor --model`.
    pub notes: Vec<String>,
    pub elapsed_ms: u64,
    /// Something had no answer in the time there was: a busy server, which
    /// may say more when it is asked again.
    #[serde(skip)]
    pub late: bool,
}

fn as_usize(v: &Value) -> Option<usize> {
    v.as_u64().map(|n| n as usize).or_else(|| v.as_str().and_then(|s| s.trim().parse().ok())).filter(|n| *n > 0)
}

/// The first of `paths` (dotted) present on `item` as a positive number.
fn first_number(item: &Value, paths: &[&str]) -> Option<usize> {
    paths.iter().find_map(|path| {
        let mut node = item;
        for part in path.split('.') {
            node = node.get(part)?;
        }
        as_usize(node)
    })
}

/// Keys that name a model's context window, wherever a server nests them.
fn is_window_key(key: &str) -> bool {
    let k = key.trim_start_matches('_').to_ascii_lowercase().replace(['-', ' '], "_");
    matches!(
        k.as_str(),
        "context_window"
            | "context_length"
            | "max_context_length"
            | "max_input_tokens"
            | "max_context"
            | "context_limit"
            | "n_ctx"
            | "ctx_size"
            | "context_size"
            | "num_ctx"
            | "max_model_len"
            | "max_seq_len"
            | "max_seq_length"
            | "seq_length"
    )
}

/// Find a window-like number at any nesting depth (up to 3). Exclusion of
/// trained windows and output limits keeps it to what the server enforces.
fn named_window(item: &Value) -> Option<usize> {
    fn walk(node: &Value, depth: usize) -> Option<usize> {
        if depth > 3 {
            return None;
        }
        match node {
            Value::Object(map) => {
                for (key, value) in map {
                    if is_window_key(key) {
                        if let Some(n) = as_usize(value).filter(|n| *n >= 1024) {
                            return Some(n);
                        }
                    }
                }
                map.values().find_map(|v| walk(v, depth + 1))
            }
            Value::Array(items) => items.iter().find_map(|v| walk(v, depth + 1)),
            _ => None,
        }
    }
    walk(item, 0)
}

/// Fields that carry the window a server enforces, most direct first.
/// vLLM's `max_model_len` is its launch ceiling, checked last.
const SERVED_WINDOW_FIELDS: &[&str] = &[
    "meta.n_ctx",
    "context_window",
    "context_length",
    "max_context_length",
    "max_input_tokens",
    "recipe_options.ctx_size",
    "max_context",
    "context_limit",
    "details.context_window",
    "limit.context",
    "top_provider.context_length",
    "max_model_len",
];
/// What a server's description of itself (not of one model) may call it.
const SERVER_WINDOW_FIELDS: &[&str] = &["n_ctx", "ctx_size", "context_size", "num_ctx", "max_ctx", "context"];
const TRAINED_WINDOW_FIELDS: &[&str] = &["meta.n_ctx_train", "n_ctx_train"];
const MAX_OUTPUT_FIELDS: &[&str] = &[
    "max_output_tokens",
    "max_output",
    "max_tokens",
    "max_completion_tokens",
    "top_provider.max_completion_tokens",
    "limit.output",
];

/// What the server calls its own version: `server_version` or `version`, or
/// a field named after the server (`<name>_version`); never the API's.
pub fn server_version(body: &Value) -> Option<String> {
    let named = |k: &str| body.get(k).and_then(Value::as_str);
    named("server_version")
        .or_else(|| named("version"))
        .or_else(|| {
            let fields = body.as_object()?;
            fields.iter().find(|(k, _)| k.ends_with("_version") && !k.contains("api")).and_then(|(_, v)| v.as_str())
        })
        .map(str::to_string)
}

/// The model list: one entry per model, plus the server's self-description.
pub fn parse_model_list(body: &Value, report: &mut ProbeReport) {
    report.server_version = server_version(body);
    let items = body
        .get("data")
        .or_else(|| body.get("models"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    for item in &items {
        let Some(id) = ["id", "name", "model"].iter().find_map(|k| item.get(*k).and_then(Value::as_str)) else {
            continue;
        };
        if let Some(owner) = item.get("owned_by").and_then(Value::as_str) {
            if !report.owned_by.iter().any(|o| o == owner) {
                report.owned_by.push(owner.to_string());
            }
        }
        if let Some(map) = item.as_object() {
            for key in map.keys() {
                if !report.item_fields.contains(key) {
                    report.item_fields.push(key.clone());
                }
            }
        }
        let strings = |key: &str| -> Vec<String> {
            item.get(key)
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
                .unwrap_or_default()
        };
        report.models.push(ProbedModel {
            token_bytes: None,
            id: id.to_string(),
            served_window: first_number(item, SERVED_WINDOW_FIELDS).or_else(|| named_window(item)),
            trained_window: first_number(item, TRAINED_WINDOW_FIELDS),
            max_output: first_number(item, MAX_OUTPUT_FIELDS).map(|n| n.min(u32::MAX as usize) as u32),
            supported_parameters: strings("supported_parameters"),
            capabilities: strings("capabilities"),
            refuses: crate::provider::shape::stated_refusals(&item["capabilities"]),
            states: item["capabilities"]["thinking"].is_object(),
            samples: Samples::of(item),
        });
    }
    report.item_fields.sort();
}

pub fn fnv1a(text: &str) -> String {
    format!("{:016x}", fnv1a_u64(text.as_bytes()))
}

pub fn fnv1a_u64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

/// FNV-1a fed incrementally: the same hash as [`fnv1a_u64`] over the
/// concatenated bytes, without building the bytes in memory first.
#[derive(Clone, Copy)]
pub struct Fnv1a {
    hash: u64,
}

impl Fnv1a {
    pub fn new() -> Self {
        Self { hash: 0xcbf2_9ce4_8422_2325 }
    }

    pub fn update(&mut self, bytes: &[u8]) {
        let mut hash = self.hash;
        for byte in bytes {
            hash ^= *byte as u64;
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
        self.hash = hash;
    }

    pub fn finish(&self) -> u64 {
        self.hash
    }
}

impl Default for Fnv1a {
    fn default() -> Self {
        Self::new()
    }
}

impl std::io::Write for Fnv1a {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.update(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// llama.cpp's `/props`.
pub fn parse_props(body: &Value) -> Option<Props> {
    let settings = body.get("default_generation_settings");
    let n_ctx = settings.and_then(|s| s.get("n_ctx")).and_then(as_usize).or_else(|| body.get("n_ctx").and_then(as_usize));
    let total_slots = body.get("total_slots").and_then(as_usize);
    if n_ctx.is_none() && total_slots.is_none() && body.get("chat_template").is_none() {
        return None;
    }
    let template = body.get("chat_template").and_then(Value::as_str).filter(|t| !t.is_empty());
    let object = |key: &str| -> BTreeMap<String, Value> {
        body.get(key).and_then(Value::as_object).map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect()).unwrap_or_default()
    };
    Some(Props {
        n_ctx,
        total_slots,
        model_path: body.get("model_path").and_then(Value::as_str).map(str::to_string),
        template_hash: template.map(fnv1a),
        chat_template: template.map(|t| t.chars().take(65_536).collect()),
        caps: object("chat_template_caps"),
        build_info: body.get("build_info").and_then(Value::as_str).map(str::to_string),
        modalities: object("modalities"),
        samples: settings.and_then(Samples::of),
    })
}

/// Ollama's `/api/show`: the trained length (`<arch>.context_length`), a
/// `num_ctx` set in the Modelfile, and the capability list.
pub fn parse_ollama_show(body: &Value, model: &mut ProbedModel) {
    if let Some(info) = body.get("model_info").and_then(Value::as_object) {
        if let Some(len) = info.iter().find(|(k, _)| k.ends_with(".context_length")).and_then(|(_, v)| as_usize(v)) {
            model.trained_window = Some(len);
        }
        let of = |end: &str| info.iter().find(|(k, _)| k.ends_with(end)).and_then(|(_, v)| as_usize(v));
        if let (Some(layers), Some(width), Some(heads)) = (of(".block_count"), of(".embedding_length"), of(".attention.head_count").filter(|h| *h > 0)) {
            // A key and a value of two bytes each, in every layer.
            model.token_bytes = Some(layers * of(".attention.head_count_kv").unwrap_or(heads) * (width / heads) * 4);
        }
    }
    if let Some(params) = body.get("parameters").and_then(Value::as_str) {
        let named = params.lines().filter_map(|line| line.trim().split_once(char::is_whitespace)).map(|(k, v)| (k.to_string(), json!(v.trim())));
        model.samples = Samples::of(&Value::Object(named.collect()));
        for line in params.lines() {
            let mut parts = line.split_whitespace();
            if parts.next() == Some("num_ctx") {
                if let Some(n) = parts.next().and_then(|v| v.parse::<usize>().ok()) {
                    model.served_window = Some(n);
                }
            }
        }
    }
    if let Some(caps) = body.get("capabilities").and_then(Value::as_array) {
        model.capabilities = caps.iter().filter_map(|v| v.as_str().map(str::to_string)).collect();
    }
}

/// A health or status answer: the window the server runs with, when it says
/// one. Smaller numbers are counts or flags, not windows.
pub fn parse_server_window(body: &Value) -> Option<usize> {
    first_number(body, SERVED_WINDOW_FIELDS).or_else(|| first_number(body, SERVER_WINDOW_FIELDS)).filter(|n| *n >= 1024)
}

/// Ollama's `/api/ps`: the context a loaded model actually runs with.
pub fn parse_ollama_ps(body: &Value, model: &str) -> Option<usize> {
    let want = super::table::normalize_id(model);
    body.get("models")?.as_array()?.iter().find_map(|m| {
        let name = m.get("name").or_else(|| m.get("model")).and_then(Value::as_str)?;
        (name == model || super::table::normalize_id(name) == want).then(|| m.get("context_length").and_then(as_usize)).flatten()
    })
}

impl ProbeReport {
    /// This model's entry: the exact id, else its normalized form, else
    /// the only model listed (llama.cpp ids are often file paths).
    pub fn model_entry(&self, model: &str) -> Option<&ProbedModel> {
        let want = super::table::normalize_id(model);
        self.models
            .iter()
            .find(|m| m.id == model)
            .or_else(|| self.models.iter().find(|m| super::table::normalize_id(&m.id) == want))
            .or_else(|| (self.models.len() == 1).then(|| &self.models[0]))
    }

    /// Ids the table may match for `model`: the configured id, the served
    /// id and llama.cpp's model path.
    pub fn candidate_ids(&self, model: &str) -> Vec<String> {
        let mut ids = vec![super::table::normalize_id(model)];
        if let Some(entry) = self.model_entry(model) {
            ids.push(super::table::normalize_id(&entry.id));
        }
        if let Some(path) = self.props.as_ref().and_then(|p| p.model_path.as_deref()) {
            ids.push(super::table::normalize_id(path));
        }
        ids.dedup();
        ids
    }

    /// It may be the window that had no answer in time.
    pub fn owes_window(&self, model: &str) -> bool {
        self.late && self.served_window(model).is_none()
    }

    /// The window the server says it serves `model` with. What was loaded
    /// for the model that was asked about says nothing about another one.
    pub fn served_window(&self, model: &str) -> Option<usize> {
        let same = self.model.is_empty() || super::table::normalize_id(&self.model) == super::table::normalize_id(model);
        // Loaded with that much now; asked for with each request otherwise.
        self.ollama_loaded_ctx
            .filter(|_| same && self.model_entry(model).is_none_or(|e| e.served_window.is_none()))
            .or(self.props.as_ref().and_then(|p| p.n_ctx))
            .or(self.model_entry(model).and_then(|e| e.served_window))
            .or(self.server_window.filter(|_| {
                self.models.len() <= 1
                    || self.models.iter().any(|m| m.id == model || super::table::normalize_id(&m.id) == super::table::normalize_id(model))
            }))
    }

    /// How the server says it samples `model` when it is not told. What runs
    /// there now counts before the list; what was asked about one model says
    /// nothing about another.
    pub fn samples(&self, model: &str) -> Option<Samples> {
        let same = self.model.is_empty() || super::table::normalize_id(&self.model) == super::table::normalize_id(model);
        let runs = self.props.as_ref().filter(|_| same).and_then(|p| p.samples);
        runs.or_else(|| self.model_entry(model)?.samples)
    }

    /// The probe's layer for `model`: served and trained windows, the
    /// output maximum, and template capabilities.
    pub fn layer(&self, model: &str) -> Value {
        let mut limits = serde_json::Map::new();
        let entry = self.model_entry(model);
        let served = self.served_window(model);
        if let Some(served) = served {
            limits.insert("served_window".into(), json!(served));
        }
        if let Some(trained) = entry.and_then(|e| e.trained_window) {
            limits.insert("trained_window".into(), json!(trained));
        }
        if let Some(max) = entry.and_then(|e| e.max_output) {
            limits.insert("max_output".into(), json!(max));
        }
        let mut layer = json!({});
        if !limits.is_empty() {
            layer["limits"] = Value::Object(limits);
        }
        if let Some(props) = &self.props {
            if props.cap("supports_parallel_tool_calls") == Some(false) {
                layer["request"] = json!({"parallel_tool_calls": false});
            }
            if props.cap("supports_preserve_reasoning") == Some(true) {
                layer["reasoning"] = json!({"replay": "all"});
            }
        }
        if let Some(entry) = entry {
            // A server that lists its parameters and leaves one out does
            // not take it.
            if !entry.supported_parameters.is_empty() && !entry.supported_parameters.iter().any(|p| p == "parallel_tool_calls") {
                if entry.supported_parameters.iter().any(|p| p == "tools") {
                    layer["request"] = json!({"parallel_tool_calls": null});
                }
            }
        }
        layer
    }

    pub fn is_fresh(&self, now: i64) -> bool {
        self.is_kept(now) && now - self.fetched_at < PROBE_TTL_SECS
    }

    fn is_kept(&self, now: i64) -> bool {
        self.rev == PROBE_REV && now - self.fetched_at < PROBE_KEPT_SECS && now >= self.fetched_at
    }
}

pub fn cache_path() -> PathBuf {
    super::state_dir().join("probe.json")
}

pub fn cache_key(base_url: &str, model: &str) -> String {
    format!("{}|{}", base_url.trim_end_matches('/'), model)
}

pub fn load_cached(base_url: &str, model: &str, now: i64) -> Option<ProbeReport> {
    let text = std::fs::read_to_string(cache_path()).ok()?;
    let map: BTreeMap<String, ProbeReport> = serde_json::from_str(&text).ok()?;
    map.get(&cache_key(base_url, model)).filter(|r| r.is_kept(now)).cloned()
}

pub fn save_cached(report: &ProbeReport) {
    let path = cache_path();
    let mut map: BTreeMap<String, ProbeReport> =
        std::fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    let now = report.fetched_at;
    map.retain(|_, r| r.is_kept(now));
    map.insert(cache_key(&report.base_url, &report.model), report.clone());
    super::write_atomic(&path, &serde_json::to_string_pretty(&map).unwrap_or_default());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(body: Value) -> ProbeReport {
        let mut report = ProbeReport::default();
        parse_model_list(&body, &mut report);
        report
    }

    #[test]
    fn each_dialect_of_model_list_yields_its_window() {
        // llama.cpp direct: the id is a path, meta carries the served context.
        let llama = report(json!({"object": "list", "data": [{"id": "/models/Qwen3-8B-Q4_K_M.gguf", "object": "model", "owned_by": "llamacpp", "meta": {"n_ctx": 16384, "n_ctx_train": 40960, "n_vocab": 151936}}]}));
        let entry = llama.model_entry("qwen3-8b").unwrap();
        assert_eq!((entry.served_window, entry.trained_window), (Some(16_384), Some(40_960)));
        assert_eq!(llama.owned_by, vec!["llamacpp"]);
        assert!(llama.item_fields.contains(&"meta".to_string()));
        assert_eq!(llama.layer("anything")["limits"]["served_window"], 16_384, "a single listed model is the one served");
        // llama.cpp router mode.
        let router = report(json!({"data": [{"id": "qwen3-coder", "context_length": 65536}, {"id": "gemma", "context_length": 8192}]}));
        assert_eq!(router.model_entry("qwen3-coder").unwrap().served_window, Some(65_536));
        assert!(router.model_entry("missing").is_none());
        // vLLM.
        let vllm = report(json!({"data": [{"id": "Qwen/Qwen3-32B", "owned_by": "vllm", "max_model_len": 32768}]}));
        assert_eq!(vllm.model_entry("Qwen/Qwen3-32B").unwrap().served_window, Some(32_768));
        // Anthropic models API.
        let anthropic = report(json!({"data": [{"type": "model", "id": "claude-sonnet-4-5", "display_name": "Claude", "max_input_tokens": 200000, "max_tokens": 64000}]}));
        let claude = anthropic.model_entry("claude-sonnet-4-5").unwrap();
        assert_eq!((claude.served_window, claude.max_output), (Some(200_000), Some(64_000)));
        // OpenRouter.
        let openrouter = report(json!({"data": [{"id": "qwen/qwen3-coder", "context_length": 262144, "top_provider": {"max_completion_tokens": 65536}, "supported_parameters": ["tools", "temperature"]}]}));
        let coder = openrouter.model_entry("qwen/qwen3-coder").unwrap();
        assert_eq!((coder.served_window, coder.max_output), (Some(262_144), Some(65_536)));
        assert_eq!(openrouter.layer("qwen/qwen3-coder")["request"]["parallel_tool_calls"], Value::Null);
        // A self-describing server, empty list.
        let empty = report(json!({"engine_version": "1.2.3", "data": []}));
        assert_eq!(empty.server_version.as_deref(), Some("1.2.3"));
        assert!(empty.models.is_empty() && empty.layer("my-model") == json!({}));
    }

    #[test]
    fn llama_props_and_ollama_answers() {
        let props = parse_props(&json!({
            "default_generation_settings": {"n_ctx": 8192, "params": {"temperature": 0.800000011920929, "top_k": 40, "top_p": 0.949999988079071, "min_p": 0.05000000074505806}},
            "total_slots": 4,
            "model_path": "/m/gpt-oss-20b-mxfp4.gguf",
            "chat_template": "{{ '<|start|>' }}<|channel|>analysis",
            "chat_template_caps": {"supports_tool_calls": true, "supports_parallel_tool_calls": false, "supports_preserve_reasoning": true},
            "build_info": "b6000-abc"
        }))
        .unwrap();
        assert_eq!((props.n_ctx, props.total_slots), (Some(8192), Some(4)));
        assert_eq!(props.cap("supports_parallel_tool_calls"), Some(false));
        assert_eq!(props.samples, Some(Samples { temperature: 0.8, top_p: Some(0.95), top_k: Some(40), min_p: Some(0.05) }));
        let mut report = report(json!({"data": [{"id": "gpt-oss-20b", "owned_by": "llamacpp", "meta": {"n_ctx_train": 131072}}]}));
        report.props = Some(props);
        let layer = report.layer("gpt-oss-20b");
        assert_eq!(layer["limits"]["served_window"], 8192, "the slot's context, not the trained length");
        assert_eq!(layer["limits"]["trained_window"], 131_072);
        assert_eq!(layer["request"]["parallel_tool_calls"], false);
        assert_eq!(layer["reasoning"]["replay"], "all");
        assert!(report.candidate_ids("gpt-oss-20b").contains(&"gpt-oss-20b".to_string()));

        let mut model = ProbedModel { id: "qwen3:8b".into(), ..Default::default() };
        parse_ollama_show(
            &json!({"model_info": {"qwen3.context_length": 40960}, "parameters": "num_ctx 12288\ntemperature 0.6", "capabilities": ["completion", "tools", "thinking"]}),
            &mut model,
        );
        assert_eq!((model.served_window, model.trained_window), (Some(12_288), Some(40_960)));
        assert_eq!(model.capabilities, vec!["completion", "tools", "thinking"]);
        assert_eq!(model.samples, Some(Samples { temperature: 0.6, ..Default::default() }));
        assert_eq!(parse_ollama_ps(&json!({"models": [{"name": "qwen3:8b", "context_length": 4096}]}), "qwen3:8b"), Some(4096));
    }
}
