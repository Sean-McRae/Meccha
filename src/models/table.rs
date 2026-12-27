//! The profile table: the built-in `assets/models.json` plus the user's
//! `<config dir>/profiles/*.json`, and the matching rules (globs on
//! normalized model ids, server detection from hosts and probe answers,
//! chat-template markers). All of it is data; this file only reads fields.

use serde::Deserialize;
use serde_json::Value;
use std::path::Path;
use std::sync::OnceLock;

pub const BUILTIN: &str = include_str!("../../assets/models.json");

#[derive(Clone, Debug, Default, Deserialize)]
pub struct Table {
    #[serde(default)]
    pub version: u32,
    #[serde(default)]
    pub defaults: Value,
    #[serde(default)]
    pub tiers: Vec<super::tier::TierSpec>,
    #[serde(default)]
    pub servers: Vec<Entry>,
    #[serde(default)]
    pub models: Vec<Entry>,
}

/// One table entry: what it matches and the partial profile it applies.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct Entry {
    #[serde(default)]
    pub name: String,
    /// Globs (`*`, `?`) on normalized model ids.
    #[serde(default, rename = "match")]
    pub patterns: Vec<String>,
    /// Chat-template substrings (from the server's `/props`).
    #[serde(default)]
    pub template: Vec<String>,
    /// Server entries: how the server is recognized.
    #[serde(default)]
    pub detect: Detect,
    /// Model entries: only on these server kinds (empty: any).
    #[serde(default)]
    pub servers: Vec<String>,
    /// Server entries: extra passive probes to run (`props`,
    /// `ollama_show`, `ollama_ps`).
    #[serde(default)]
    pub probe: Vec<String>,
    /// The partial profile (a JSON merge patch).
    #[serde(default)]
    pub profile: Value,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct Detect {
    /// Host globs of the base URL.
    #[serde(default)]
    pub hosts: Vec<String>,
    /// Ports of the base URL.
    #[serde(default)]
    pub ports: Vec<u16>,
    /// `owned_by` values in the model list.
    #[serde(default)]
    pub owned_by: Vec<String>,
    /// Keys present on model-list items (`meta`, `max_model_len`).
    #[serde(default)]
    pub fields: Vec<String>,
    /// The server answered `/props`.
    #[serde(default)]
    pub props: bool,
    /// `anthropic` or `openai`: entries for one protocol only.
    #[serde(default)]
    pub protocol: Option<String>,
}

/// What a server entry is matched against.
#[derive(Clone, Debug, Default)]
pub struct ServerFacts {
    pub protocol: String,
    pub host: String,
    pub port: Option<u16>,
    pub owned_by: Vec<String>,
    pub fields: Vec<String>,
    pub props: bool,
}

impl Detect {
    /// Told by no sign of its own: at most every server of one protocol,
    /// which says how to speak to it and not what it is.
    pub fn is_empty(&self) -> bool {
        self.hosts.is_empty() && self.ports.is_empty() && self.owned_by.is_empty() && self.fields.is_empty() && !self.props
    }

    /// Any one signal is enough; a protocol restriction must also hold.
    pub fn matches(&self, facts: &ServerFacts) -> bool {
        if let Some(protocol) = &self.protocol {
            if !protocol.eq_ignore_ascii_case(&facts.protocol) {
                return false;
            }
            if self.is_empty() {
                return true;
            }
        }
        self.hosts.iter().any(|h| glob_match(&h.to_ascii_lowercase(), &facts.host))
            || facts.port.is_some_and(|p| self.ports.contains(&p))
            || self.owned_by.iter().any(|o| facts.owned_by.iter().any(|seen| seen.eq_ignore_ascii_case(o)))
            || self.fields.iter().any(|f| facts.fields.iter().any(|seen| seen == f))
            || (self.props && facts.props)
    }
}

impl Table {
    pub fn parse(text: &str) -> anyhow::Result<Table> {
        Ok(serde_json::from_str(text)?)
    }

    pub fn tier(&self, name: &str) -> Option<&super::tier::TierSpec> {
        self.tiers.iter().find(|t| t.name.eq_ignore_ascii_case(name))
    }

    /// The server entry with this name.
    pub fn server(&self, name: &str) -> Option<&Entry> {
        self.servers.iter().find(|e| e.name == name)
    }
}

/// The built-in table, parsed once.
pub fn builtin() -> &'static Table {
    static TABLE: OnceLock<Table> = OnceLock::new();
    TABLE.get_or_init(|| Table::parse(BUILTIN).expect("assets/models.json is valid"))
}

/// User entries from `<config dir>/profiles/*.json`, by file name. A file
/// holds one entry, a list of entries, or `{"servers": […], "models": […]}`.
/// Files that do not parse are reported, never fatal.
pub fn load_user_entries(dir: &Path) -> (Vec<(String, Entry, bool)>, Vec<String>) {
    let mut out = Vec::new();
    let mut warnings = Vec::new();
    let Ok(read) = std::fs::read_dir(dir) else { return (out, warnings) };
    let mut files: Vec<_> = read
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .collect();
    files.sort();
    for path in files {
        let label = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        let parsed = std::fs::read_to_string(&path)
            .map_err(|e| e.to_string())
            .and_then(|text| serde_json::from_str::<Value>(&text).map_err(|e| e.to_string()));
        let value = match parsed {
            Ok(value) => value,
            Err(err) => {
                warnings.push(format!("model profile {label} ignored: {err}"));
                continue;
            }
        };
        let mut push = |value: &Value, server: bool| match serde_json::from_value::<Entry>(value.clone()) {
            Ok(entry) => out.push((label.clone(), entry, server)),
            Err(err) => warnings.push(format!("model profile {label} ignored: {err}")),
        };
        match &value {
            Value::Array(items) => items.iter().for_each(|v| push(v, false)),
            Value::Object(map) if map.contains_key("models") || map.contains_key("servers") => {
                for v in map.get("servers").and_then(Value::as_array).into_iter().flatten() {
                    push(v, true);
                }
                for v in map.get("models").and_then(Value::as_array).into_iter().flatten() {
                    push(v, false);
                }
            }
            Value::Object(_) => push(&value, false),
            _ => warnings.push(format!("model profile {label} ignored: expected an object or a list")),
        }
    }
    (out, warnings)
}

/// A model id as table globs see it: lowercase, the basename of a path,
/// without an `org/` prefix, an Ollama `:tag`, a `.gguf` extension or a
/// quantization suffix (`-Q4_K_M`, `.fp8`, `-awq`…).
pub fn normalize_id(raw: &str) -> String {
    let mut id = raw.trim().to_ascii_lowercase();
    if let Some(base) = id.rsplit(['/', '\\']).next() {
        id = base.to_string();
    }
    if let Some((head, _)) = id.split_once(':') {
        if !head.is_empty() {
            id = head.to_string();
        }
    }
    for ext in [".gguf", ".bin", ".safetensors"] {
        if let Some(stripped) = id.strip_suffix(ext) {
            id = stripped.to_string();
        }
    }
    // `-00001-of-00003` shards.
    if let Some(at) = id.find("-of-") {
        if let Some(start) = id[..at].rfind('-') {
            if id[start + 1..at].chars().all(|c| c.is_ascii_digit()) {
                id.truncate(start);
            }
        }
    }
    loop {
        // Quant names hold underscores (`q4_k_m`, `iq2_xxs`): split on
        // dashes and dots only.
        let Some(at) = id.rfind(['-', '.']) else { break };
        let tail = &id[at + 1..];
        if at > 0 && is_quant_suffix(tail) {
            id.truncate(at);
        } else {
            break;
        }
    }
    id
}

fn is_quant_suffix(tail: &str) -> bool {
    let quant = |t: &str| {
        let t = t.strip_prefix('i').unwrap_or(t);
        t.starts_with('q') && t[1..].chars().next().is_some_and(|c| c.is_ascii_digit())
    };
    quant(tail)
        || ["f16", "f32", "bf16", "fp16", "fp8", "fp4", "awq", "gptq", "int4", "int8", "w4a16", "w8a8", "mlx", "gguf", "exl2", "nvfp4", "mxfp4"]
            .contains(&tail)
        || (tail.ends_with("bit") && tail[..tail.len() - 3].chars().all(|c| c.is_ascii_digit()) && tail.len() > 3)
}

/// `*` matches any run, `?` one character; case-sensitive (callers
/// lowercase both sides).
pub fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star, mut mark) = (None, 0usize);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = ti;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// How specific the best matching pattern is (its literal characters), or
/// None when no pattern or template marker matches.
pub fn model_specificity(entry: &Entry, ids: &[String], template: Option<&str>) -> Option<usize> {
    let by_id = entry
        .patterns
        .iter()
        .filter(|p| ids.iter().any(|id| glob_match(&p.to_ascii_lowercase(), id)))
        .map(|p| p.chars().filter(|c| *c != '*' && *c != '?').count())
        .max();
    let by_template = template.and_then(|t| entry.template.iter().filter(|m| !m.is_empty() && t.contains(m.as_str())).map(|m| m.len()).max());
    match (by_id, by_template) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (a, b) => a.or(b),
    }
}

/// The host and port of a base URL.
pub fn host_port(base_url: &str) -> (String, Option<u16>) {
    let rest = base_url.split_once("://").map(|(_, r)| r).unwrap_or(base_url);
    let authority = rest.split('/').next().unwrap_or("");
    let authority = authority.rsplit('@').next().unwrap_or(authority);
    if let Some(v6) = authority.strip_prefix('[') {
        let (host, after) = v6.split_once(']').unwrap_or((v6, ""));
        return (host.to_ascii_lowercase(), after.strip_prefix(':').and_then(|p| p.parse().ok()));
    }
    match authority.rsplit_once(':') {
        Some((host, port)) if port.chars().all(|c| c.is_ascii_digit()) && !port.is_empty() => {
            (host.to_ascii_lowercase(), port.parse().ok())
        }
        _ => (authority.to_ascii_lowercase(), None),
    }
}

/// RFC 7386 JSON merge patch: objects merge key by key, `null` deletes,
/// anything else replaces.
pub fn merge_patch(target: &mut Value, patch: &Value) {
    let Value::Object(patch_map) = patch else {
        *target = patch.clone();
        return;
    };
    if !target.is_object() {
        *target = Value::Object(Default::default());
    }
    let map = target.as_object_mut().expect("object");
    for (key, value) in patch_map {
        if value.is_null() {
            map.remove(key);
        } else if value.is_object() {
            let slot = map.entry(key.clone()).or_insert(Value::Null);
            merge_patch(slot, value);
        } else {
            map.insert(key.clone(), value.clone());
        }
    }
}

/// Every leaf path a patch sets (`sampling.temperature`), and whether it
/// deletes it (null).
pub fn patch_leaves(patch: &Value, prefix: &str, out: &mut Vec<(String, bool)>) {
    let Value::Object(map) = patch else {
        if !prefix.is_empty() {
            out.push((prefix.to_string(), patch.is_null()));
        }
        return;
    };
    for (key, value) in map {
        let path = if prefix.is_empty() { key.clone() } else { format!("{prefix}.{key}") };
        match value {
            Value::Object(inner) if !inner.is_empty() => patch_leaves(value, &path, out),
            _ => out.push((path, value.is_null())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn ids_are_normalized_before_matching() {
        for (raw, want) in [
            ("/models/Qwen3-30B-A3B-Q4_K_M.gguf", "qwen3-30b-a3b"),
            ("qwen3:30b-a3b", "qwen3"),
            ("Qwen/Qwen3-Coder-30B-A3B-Instruct-FP8", "qwen3-coder-30b-a3b-instruct"),
            ("unsloth/GLM-4.6-UD-IQ2_XXS-00001-of-00003.gguf", "glm-4.6-ud"),
            ("openai/gpt-oss-120b", "gpt-oss-120b"),
            ("deepseek-ai/DeepSeek-V3.1", "deepseek-v3.1"),
            ("claude-sonnet-4-5", "claude-sonnet-4-5"),
            ("Llama-3.3-70B-Instruct.Q8_0", "llama-3.3-70b-instruct"),
            ("my-model", "my-model"),
        ] {
            assert_eq!(normalize_id(raw), want, "{raw}");
        }
    }

    #[test]
    fn globs_and_hosts() {
        assert!(glob_match("qwen3*", "qwen3-30b-a3b"));
        assert!(glob_match("*claude*", "us.anthropic.claude-sonnet"));
        assert!(!glob_match("qwen3*", "qwen2.5-coder"));
        assert!(glob_match("q?en", "qwen"));
        assert_eq!(host_port("http://192.168.1.20:8731/v1"), ("192.168.1.20".to_string(), Some(8731)));
        assert_eq!(host_port("https://api.anthropic.com"), ("api.anthropic.com".to_string(), None));
        assert_eq!(host_port("http://[::1]:11434"), ("::1".to_string(), Some(11434)));
    }

    #[test]
    fn merge_patch_follows_rfc_7386() {
        let mut target = json!({"a": {"b": 1, "c": 2}, "d": [1]});
        merge_patch(&mut target, &json!({"a": {"b": null, "e": 3}, "d": [2, 3]}));
        assert_eq!(target, json!({"a": {"c": 2, "e": 3}, "d": [2, 3]}));
        let mut leaves = Vec::new();
        patch_leaves(&json!({"a": {"b": null, "e": 3}}), "", &mut leaves);
        assert_eq!(leaves, vec![("a.b".to_string(), true), ("a.e".to_string(), false)]);
    }

    #[test]
    fn every_builtin_entry_parses_and_matches_a_sample_id() {
        let table = builtin();
        assert_eq!(table.version, 1);
        let samples = [
            "qwen3-32b", "qwen3-coder-30b-a3b-instruct", "deepseek-v3.1", "kimi-k2-instruct", "kimi-k2-thinking",
            "glm-4.6", "minimax-m2", "gpt-oss-120b", "claude-sonnet-4-5", "devstral-small-2512",
        ];
        for entry in &table.models {
            assert!(!entry.name.is_empty());
            assert!(entry.profile.is_object(), "{}", entry.name);
            let ids: Vec<String> = samples.iter().map(|s| s.to_string()).collect();
            assert!(model_specificity(entry, &ids, None).is_some(), "no sample id matches {}", entry.name);
            let mut base = table.defaults.clone();
            merge_patch(&mut base, &entry.profile);
            serde_json::from_value::<super::super::profile::ModelProfile>(base).unwrap_or_else(|e| panic!("{}: {e}", entry.name));
        }
        for entry in &table.servers {
            let mut base = table.defaults.clone();
            merge_patch(&mut base, &entry.profile);
            serde_json::from_value::<super::super::profile::ModelProfile>(base).unwrap_or_else(|e| panic!("{}: {e}", entry.name));
        }
        assert!(table.tier("lean").is_some() && table.tier("standard").is_some() && table.tier("full").is_some());
        // Every section a tier drops or condenses is one the prompt builder
        // writes (a renamed heading would silently stop matching).
        let builder = include_str!("../context.rs");
        for tier in &table.tiers {
            for heading in tier.drop_sections.iter().chain(&tier.condense_sections) {
                assert!(builder.contains(&format!("# {heading}")), "tier {}: no section `# {heading}`", tier.name);
            }
        }
    }

    #[test]
    fn the_defaults_name_every_profile_field() {
        // A field missing from `defaults` would silently fall back to a
        // zero value; the table must spell out every universal default.
        let defaults = &builtin().defaults;
        let full = serde_json::to_value(super::super::profile::ModelProfile::default()).unwrap();
        let mut paths = Vec::new();
        patch_leaves(&full, "", &mut paths);
        for (path, _) in paths {
            let top = path.split('.').next().unwrap();
            if ["matched", "server"].contains(&top) || path.starts_with("tools.") {
                continue;
            }
            let mut node = defaults;
            for part in path.split('.') {
                node = node.get(part).unwrap_or_else(|| panic!("defaults lack {path}"));
            }
        }
    }
}
