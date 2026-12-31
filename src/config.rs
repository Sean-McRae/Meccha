//! Provider resolution and persistent configuration.
//!
//! Resolution order: built-in defaults → `~/.config/meccha/config.json` → standard
//! provider environment variables → explicit command-line flags.

use anyhow::{anyhow, Context as _, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::env;
use std::fmt;
use std::path::{Path, PathBuf};
use std::str::FromStr;

pub const APP_NAME: &str = "meccha";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Protocol {
    Anthropic,
    Openai,
}

impl Default for Protocol {
    fn default() -> Self {
        Protocol::Anthropic
    }
}

impl fmt::Display for Protocol {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Protocol::Anthropic => f.write_str("anthropic"),
            Protocol::Openai => f.write_str("openai"),
        }
    }
}

impl FromStr for Protocol {
    type Err = anyhow::Error;

    fn from_str(value: &str) -> Result<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "anthropic" => Ok(Protocol::Anthropic),
            "openai" | "openai-compatible" | "compatible" | "oai" => Ok(Protocol::Openai),
            other => Err(anyhow!(
                "unknown protocol '{other}' (expected anthropic or openai)"
            )),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PermissionMode {
    Default,
    AcceptEdits,
    /// Edits and commands in this folder run without asking, the commands in
    /// the OS sandbox (see `tools::sandbox`); anything more asks.
    Sandbox,
    Plan,
    BypassPermissions,
    DontAsk,
}

impl Default for PermissionMode {
    fn default() -> Self {
        PermissionMode::Default
    }
}

impl PermissionMode {
    /// The mode Shift+Tab switches to: default → accept edits → sandbox
    /// (where this system has one) → plan (→ bypass when the session allows
    /// it) → default.
    pub fn next(self, bypass_allowed: bool, sandbox: impl FnOnce() -> bool) -> PermissionMode {
        match self {
            PermissionMode::Default => PermissionMode::AcceptEdits,
            PermissionMode::AcceptEdits if sandbox() => PermissionMode::Sandbox,
            PermissionMode::AcceptEdits | PermissionMode::Sandbox => PermissionMode::Plan,
            PermissionMode::Plan if bypass_allowed => PermissionMode::BypassPermissions,
            _ => PermissionMode::Default,
        }
    }

    /// Files in the workspace are edited without asking.
    pub fn edits_freely(self) -> bool {
        matches!(self, PermissionMode::AcceptEdits | PermissionMode::Sandbox)
    }
}

impl fmt::Display for PermissionMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PermissionMode::Default => f.write_str("default"),
            PermissionMode::AcceptEdits => f.write_str("acceptEdits"),
            PermissionMode::Sandbox => f.write_str("sandbox"),
            PermissionMode::Plan => f.write_str("plan"),
            PermissionMode::BypassPermissions => f.write_str("bypassPermissions"),
            PermissionMode::DontAsk => f.write_str("dontAsk"),
        }
    }
}

impl FromStr for PermissionMode {
    type Err = anyhow::Error;

    fn from_str(value: &str) -> Result<Self> {
        let normalized: String = value
            .chars()
            .filter(|c| !matches!(c, '-' | '_' | ' '))
            .collect::<String>()
            .to_ascii_lowercase();
        match normalized.as_str() {
            "default" | "normal" => Ok(PermissionMode::Default),
            "acceptedits" | "accept" | "autoedit" => Ok(PermissionMode::AcceptEdits),
            "sandbox" | "sandboxed" => Ok(PermissionMode::Sandbox),
            "plan" | "planning" => Ok(PermissionMode::Plan),
            "bypasspermissions" | "bypass" | "yolo" | "dangerous" => {
                Ok(PermissionMode::BypassPermissions)
            }
            "dontask" | "noask" => Ok(PermissionMode::DontAsk),
            other => Err(anyhow!(
                "unknown permission mode '{other}' (expected default, acceptEdits, sandbox, plan, bypassPermissions, dontAsk)"
            )),
        }
    }
}

/// Output budget when neither the config nor the model profile sets one.
pub fn default_max_tokens() -> u32 {
    8192
}

/// The context window recorded when none is known (older configs wrote
/// this); 0 in a config means "from the model profile and the server".
pub fn default_context_window() -> usize {
    200_000
}

fn is_zero_u32(v: &u32) -> bool {
    *v == 0
}

fn is_zero_usize(v: &usize) -> bool {
    *v == 0
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ProviderPricing {
    /// USD per million input tokens.
    #[serde(default)]
    pub input_per_million: f64,
    /// USD per million output tokens.
    #[serde(default)]
    pub output_per_million: f64,
    /// USD per million cache-read tokens.
    #[serde(default)]
    pub cache_read_per_million: f64,
    /// USD per million cache-creation tokens.
    #[serde(default)]
    pub cache_creation_per_million: f64,
}

impl ProviderPricing {
    pub fn configured(&self) -> bool {
        self.input_per_million > 0.0
            || self.output_per_million > 0.0
            || self.cache_read_per_million > 0.0
            || self.cache_creation_per_million > 0.0
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProviderConfig {
    #[serde(default)]
    pub protocol: Protocol,
    #[serde(default)]
    pub base_url: String,
    /// Literal key. Prefer `api_key_env` in shared config files.
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub api_key_env: Option<String>,
    /// none | bearer | x-api-key. When unset it is chosen by protocol.
    #[serde(default)]
    pub auth: Option<String>,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub small_model: Option<String>,
    /// Output budget per reply. 0 (unset): the model profile's.
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub max_tokens: u32,
    /// Context window in tokens. 0 (unset): the model profile's, capped by
    /// what the server reports it serves. A set value is also capped by it.
    #[serde(default, skip_serializing_if = "is_zero_usize")]
    pub context_window: usize,
    #[serde(default)]
    pub headers: HashMap<String, String>,
    /// Optional token prices so cost and --max-budget-usd are real estimates, not guesses.
    #[serde(default)]
    pub pricing: Option<ProviderPricing>,
    /// How many times a transient failure (connection lost, timeout, 429,
    /// 5xx, a stream cut off mid-response) is retried before the turn fails.
    /// Unset means retry until the server is back: long autonomous runs
    /// should outlive outages. `MECCHA_MAX_RETRIES` overrides it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_retries: Option<u32>,
    /// Sampling temperature. Unset: the official hosted APIs keep their own
    /// default; any other server gets `DEFAULT_TEMPERATURE`, because many
    /// local servers decode greedily when it is omitted, and greedy decoding
    /// makes models (reasoning models most of all) repeat themselves in
    /// loops, and makes every retry produce the same output.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f32>,
    /// Nucleus sampling; unset follows the same rule as `temperature`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_p: Option<f32>,
    /// Explicit prompt-cache breakpoints (Anthropic `cache_control` on the
    /// tools, the system prompt and the newest messages). Unset: sent to
    /// every server that speaks the Anthropic protocol, whatever its address
    /// (a gateway passes them on, one that caches by itself ignores them),
    /// and left out where a server refuses the field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_cache: Option<bool>,
    /// Reasoning effort for the session: off | low | medium | high | max,
    /// mapped to request fields by the model profile. `MECCHA_EFFORT`
    /// overrides it. Unset: the profile's default (often: the server's).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// A model-profile patch applied last (same schema as
    /// `assets/models.json` profiles), e.g. `{"sampling": {"mode":
    /// "server_default"}}`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<serde_json::Value>,
}

/// Sampling sent to servers whose own default may be greedy: the range open
/// model vendors recommend for agentic and reasoning work.
pub const DEFAULT_TEMPERATURE: f32 = 0.7;
pub const DEFAULT_TOP_P: f32 = 0.95;

impl Default for ProviderConfig {
    fn default() -> Self {
        Self {
            protocol: Protocol::Anthropic,
            base_url: "https://api.anthropic.com".to_string(),
            api_key: None,
            api_key_env: Some("ANTHROPIC_API_KEY".to_string()),
            auth: None,
            model: "default".to_string(),
            small_model: None,
            max_tokens: 0,
            context_window: 0,
            headers: HashMap::new(),
            pricing: None,
            max_retries: None,
            temperature: None,
            top_p: None,
            prompt_cache: None,
            effort: None,
            profile: None,
        }
    }
}

impl ProviderConfig {
    /// The vendor's own hosted API (not a compatible server or proxy): its
    /// defaults are tuned for its models, and it uses replayed thinking.
    pub fn is_first_party(&self) -> bool {
        ["api.anthropic.com", "api.openai.com"].contains(&url_host(&self.base_url).as_str())
    }

    /// Whether a key the shell exports under a vendor's standard name may go
    /// to this address: it is that vendor's own API, or the address the
    /// shell exports beside the key. A key never goes to another host on a
    /// guess.
    fn shell_key_belongs(&self, exported_base_url: Option<&str>) -> bool {
        let host = url_host(&self.base_url);
        let vendor = match self.protocol {
            Protocol::Anthropic => "api.anthropic.com",
            Protocol::Openai => "api.openai.com",
        };
        host == vendor || exported_base_url.is_some_and(|url| url_host(url) == host)
    }

    /// The key set for one server is not another's: after the address moved
    /// to a different host, forget it (and a vendor's standard variable that
    /// does not belong there). True when there was one to forget.
    pub fn forget_key_of(&mut self, previous: &str) -> bool {
        let standard = self.api_key_env.as_deref().is_some_and(|e| matches!(e, "ANTHROPIC_API_KEY" | "OPENAI_API_KEY"));
        let own = match self.protocol {
            Protocol::Anthropic => "ANTHROPIC_API_KEY",
            Protocol::Openai => "OPENAI_API_KEY",
        };
        let fits = url_host(&self.base_url) == url_host(previous) && !(standard && self.api_key_env.as_deref() != Some(own));
        if fits || (self.api_key.is_none() && self.api_key_env.is_none()) {
            return false;
        }
        self.api_key = None;
        self.api_key_env = self.shell_key_belongs(None).then(|| own.to_string());
        self.api_key_env.is_none()
    }

    /// Whether Anthropic-protocol requests carry `cache_control` breakpoints.
    pub fn prompt_cache(&self) -> bool {
        self.prompt_cache.unwrap_or(self.protocol == Protocol::Anthropic)
    }

    /// Whether what Meccha adds to a tool result may stand beside it as a
    /// block of its own. Other servers render messages through a template
    /// that may take it for a new question.
    pub fn context_stands_apart(&self) -> bool {
        self.prompt_cache.unwrap_or_else(|| self.is_first_party())
    }

    /// (temperature, top_p) to send when a request doesn't set its own.
    pub fn sampling(&self) -> (Option<f32>, Option<f32>) {
        if self.is_first_party() {
            (self.temperature, self.top_p)
        } else {
            (Some(self.temperature.unwrap_or(DEFAULT_TEMPERATURE)), Some(self.top_p.unwrap_or(DEFAULT_TOP_P)))
        }
    }

    /// The environment variable that holds this provider's key: the one
    /// configured, else the protocol's standard one (`ANTHROPIC_API_KEY`,
    /// `OPENAI_API_KEY`). None when the key is written in the config file.
    pub fn key_env_name(&self) -> Option<String> {
        if let Some(env) = self.api_key_env.as_ref().filter(|e| !e.trim().is_empty()) {
            return Some(env.clone());
        }
        if self.api_key.as_ref().is_some_and(|k| !k.trim().is_empty()) {
            return None;
        }
        Some(
            match self.protocol {
                Protocol::Anthropic => "ANTHROPIC_API_KEY",
                Protocol::Openai => "OPENAI_API_KEY",
            }
            .to_string(),
        )
    }

    pub fn resolved_api_key(&self) -> Option<String> {
        if let Some(env_name) = &self.api_key_env {
            if let Ok(value) = env::var(env_name) {
                if !value.trim().is_empty() {
                    return Some(value.trim().to_string());
                }
            }
        }
        self.api_key
            .as_ref()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    }

    pub fn endpoint(&self) -> String {
        let base = self.base_url.trim_end_matches('/');
        match self.protocol {
            Protocol::Anthropic => {
                if base.ends_with("/v1/messages") {
                    base.to_string()
                } else if base.ends_with("/v1") {
                    format!("{base}/messages")
                } else {
                    format!("{base}/v1/messages")
                }
            }
            Protocol::Openai => {
                if base.ends_with("/chat/completions") {
                    base.to_string()
                } else if base.ends_with("/v1") {
                    format!("{base}/chat/completions")
                } else {
                    format!("{base}/v1/chat/completions")
                }
            }
        }
    }

    pub fn models_endpoint(&self) -> String {
        let base = self.base_url.trim_end_matches('/');
        match self.protocol {
            Protocol::Anthropic => {
                let root = base
                    .trim_end_matches("/v1/messages")
                    .trim_end_matches("/v1")
                    .to_string();
                if root.is_empty() {
                    format!("{base}/v1/models")
                } else {
                    format!("{root}/v1/models")
                }
            }
            Protocol::Openai => {
                if base.ends_with("/chat/completions") {
                    format!("{}/models", base.trim_end_matches("/chat/completions"))
                } else if base.ends_with("/v1") {
                    format!("{base}/models")
                } else {
                    format!("{base}/v1/models")
                }
            }
        }
    }

    pub fn public_summary(&self) -> serde_json::Value {
        serde_json::json!({
            "protocol": self.protocol.to_string(),
            "base_url": self.base_url,
            "model": self.model,
            "small_model": self.small_model,
            "max_tokens": if self.max_tokens == 0 { serde_json::json!("auto") } else { serde_json::json!(self.max_tokens) },
            "context_window": if self.context_window == 0 { serde_json::json!("auto") } else { serde_json::json!(self.context_window) },
            "effort": self.effort,
            "auth": if self.resolved_api_key().is_some() { "configured" } else { "keyless" },
            "pricing": self.pricing,
            "endpoint": self.endpoint(),
        })
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct AppConfigFile {
    #[serde(default)]
    pub provider: Option<ProviderConfig>,
    #[serde(default)]
    pub auto_verify: Option<bool>,
    #[serde(default)]
    pub max_turns: Option<usize>,
    #[serde(default)]
    pub fallback_model: Option<String>,
    #[serde(default)]
    pub permission_mode: Option<PermissionMode>,
    #[serde(default)]
    pub theme: Option<String>,
    /// The canvas: "theme", a name or `#rrggbb`; none is the terminal's own.
    #[serde(default)]
    pub background: Option<String>,
    /// "light" or "dark"; "auto" (the default) follows the terminal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme_mode: Option<String>,
    /// How much moves: `full`, `subtle` or `off` (see `crate::motion`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub motion: Option<String>,
    /// Plain lines without boxes or a running clock, for a screen reader.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screen_reader: Option<bool>,
    /// How many agents may work at once: "auto" (measure the model) or a number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_parallel_agents: Option<serde_json::Value>,
    /// Optional research settings (SearXNG URL, keyed search APIs, cache
    /// TTLs); see `crate::research::ResearchConfig`. Kept as raw JSON so
    /// saving the config never drops keys.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub research: Option<serde_json::Value>,
    /// Daemon settings (`crate::daemon::DaemonSettings`), kept as raw JSON.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daemon: Option<serde_json::Value>,
    /// Native browser settings (`crate::browser::LaunchConfig::from_sources`:
    /// chrome_path, headless, profile_dir, data_dir, extra_args, ..., and
    /// keep_logins), kept as raw JSON. The `MECCHA_BROWSER_*` environment variables win over it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser: Option<serde_json::Value>,
    /// The desktop (`crate::tools::computer`): `own_cursor` (false hides
    /// Meccha's own pointer), `shared_mouse` ("ask", "idle" or "never":
    /// when the person's own mouse may be used) and `autonomy` ("ask", or
    /// "full": programs and the browser without a question). Kept as raw
    /// JSON.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub computer: Option<serde_json::Value>,
    /// Prompt polish (`crate::polish::PolishSettings`): a mode string or an
    /// object, kept as raw JSON.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub polish: Option<serde_json::Value>,
    /// Open the real things a request rests on before work starts
    /// (`crate::first_look`); on unless set to false.
    #[serde(rename = "lookFirst", default, skip_serializing_if = "Option::is_none")]
    pub look_first: Option<bool>,
    /// Whether the person's camera can be opened at all
    /// (`crate::tools::watch`); not unless set to true.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub camera: Option<bool>,
    /// Have the model pick out what the person wants kept to for as long as
    /// the work goes on (`crate::rules`); on unless set to false.
    #[serde(rename = "standingRules", default, skip_serializing_if = "Option::is_none")]
    pub standing_rules: Option<bool>,
    /// A setting of version 0.15 and before. It does nothing any more, is no
    /// mistake in the file, and goes with the next change of it.
    #[serde(rename = "finishCheck", default, skip_serializing)]
    pub finish_check: Option<serde_json::Value>,
    /// Voice (`crate::dictate::Settings`: on, microphone, language, send,
    /// animation), kept as raw JSON. Only ever read from this file, never
    /// from a project's settings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice: Option<serde_json::Value>,
    /// Keys this version does not know (a typo, a misplaced setting, a
    /// newer version's): kept when the file is saved, named at startup.
    #[serde(flatten)]
    pub unknown: serde_json::Map<String, serde_json::Value>,
}

impl AppConfigFile {
    /// One line per key of the file that does nothing, and where it goes
    /// when that is known.
    pub fn problems(&self) -> Vec<String> {
        let provider = serde_json::to_value(ProviderConfig::default()).unwrap_or_default();
        // Fields left out of a default config when unset.
        let unset = ["api_key", "api_key_env", "small_model", "auth", "context_window", "profile", "pricing", "headers", "effort", "temperature", "top_p", "max_retries", "prompt_cache"];
        self.unknown
            .keys()
            .map(|key| {
                if provider.get(key).is_some() || unset.contains(&key.as_str()) {
                    format!("config.json: \"{key}\" does nothing here · it belongs under \"provider\"")
                } else {
                    format!("config.json: \"{key}\" is not a setting Meccha knows · it does nothing")
                }
            })
            .collect()
    }
}

#[derive(Clone, Debug, Default)]
pub struct ProviderOverrides {
    pub protocol: Option<Protocol>,
    pub base_url: Option<String>,
    pub api_key: Option<String>,
    pub model: Option<String>,
    pub small_model: Option<String>,
    pub max_tokens: Option<u32>,
}

#[derive(Clone, Debug)]
pub struct ResolvedProvider {
    pub config: ProviderConfig,
    pub source: String,
}

pub use meccha_browser::host::{config_dir, home_dir};

/// The home folder, a folder that holds it, or a whole disk: no project.
/// Every program of the person writes in there at any time.
pub fn is_home_or_above(folder: &Path) -> bool {
    #[cfg(test)]
    if HOMES.lock().unwrap_or_else(|p| p.into_inner()).iter().any(|home| home.starts_with(folder)) {
        return true;
    }
    // By its real name too: it may be spelled in other letters, or be a link.
    let real = |path: &Path| meccha_sys::path::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let home = home_dir();
    folder.parent().is_none() || home.starts_with(folder) || real(&home).starts_with(real(folder))
}

#[cfg(test)]
static HOMES: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());

/// In tests, `folder` is somebody's home folder from now on.
#[cfg(test)]
pub(crate) fn stands_for_home(folder: &Path) {
    let real = meccha_sys::path::canonicalize(folder).unwrap_or_else(|_| folder.to_path_buf());
    HOMES.lock().unwrap_or_else(|p| p.into_inner()).extend([folder.to_path_buf(), real]);
}

pub fn config_file() -> PathBuf {
    config_dir().join("config.json")
}

pub fn load_app_config() -> Result<AppConfigFile> {
    load_app_config_at(&config_file())
}

/// The config file at `path` (a missing file is the default config; one
/// that cannot be read or parsed is an error, never an empty config).
pub fn load_app_config_at(path: &Path) -> Result<AppConfigFile> {
    if !path.exists() {
        return Ok(AppConfigFile::default());
    }
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("reading config {}", path.display()))?;
    serde_json::from_str(&text)
        .with_context(|| format!("parsing config {} (expected JSON)", path.display()))
}

pub fn save_app_config(config: &AppConfigFile) -> Result<()> {
    save_app_config_at(&config_file(), config)
}

/// Replace the config at `path` atomically: a crash or a full disk leaves
/// the old file whole, and the file (it may hold a literal API key) is
/// private to the user from its first byte.
pub fn save_app_config_at(path: &Path, config: &AppConfigFile) -> Result<()> {
    let text = serde_json::to_string_pretty(config)?;
    crate::durable::write_atomic(path, format!("{text}\n").as_bytes(), Some(0o600))
        .with_context(|| format!("writing config {}", path.display()))
}

/// Change some settings in the config file and save it, keeping everything
/// else. Sessions in other terminals may do the same at the same moment:
/// the read-modify-write holds an exclusive lock, so neither change is
/// lost. A config that does not parse is left alone (the error says so)
/// rather than replaced by defaults.
pub fn update_app_config(change: impl FnOnce(&mut AppConfigFile)) -> Result<()> {
    update_app_config_at(&config_file(), change)
}

pub fn update_app_config_at(path: &Path, change: impl FnOnce(&mut AppConfigFile)) -> Result<()> {
    let _lock = lock_beside(path)?;
    let mut config = load_app_config_at(path).context("the config was left unchanged; fix or remove it first")?;
    change(&mut config);
    save_app_config_at(path, &config)
}

/// An exclusive lock for changing the file at `path`, held until it drops.
pub(crate) fn lock_beside(path: &Path) -> Result<std::fs::File> {
    let dir = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("config.json");
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join(format!(".{name}.lock")))
        .with_context(|| format!("locking {}", path.display()))?;
    // Released when `lock` drops.
    meccha_sys::fs::lock(&lock).with_context(|| format!("locking {}", path.display()))?;
    Ok(lock)
}

/// Set one key of a JSON object (`["memory", "keepMethods"]`), or with
/// `None` take it out, and the objects it leaves empty.
pub fn set_json_key(root: &mut serde_json::Value, path: &[&str], value: Option<serde_json::Value>) -> Result<()> {
    let Some((key, rest)) = path.split_first() else { return Ok(()) };
    if root.is_null() {
        *root = serde_json::json!({});
    }
    let object = root.as_object_mut().ok_or_else(|| anyhow!("\"{key}\" would have to be inside an object"))?;
    if rest.is_empty() {
        match value {
            Some(value) => drop(object.insert(key.to_string(), value)),
            None => drop(object.shift_remove(*key)),
        }
    } else if value.is_some() || object.contains_key(*key) {
        let child = object.entry(key.to_string()).or_insert(serde_json::Value::Null);
        set_json_key(child, rest, value)?;
        if child.as_object().is_some_and(|o| o.is_empty()) {
            object.shift_remove(*key);
        }
    }
    Ok(())
}

/// Change one key of the user's own `settings.json` in `config_dir`, and
/// leave the rest as it is. A file that is not valid JSON is not touched.
pub fn update_user_settings(config_dir: &Path, key: &[&str], value: Option<serde_json::Value>) -> Result<()> {
    let path = config_dir.join("settings.json");
    // A link (into a folder of dotfiles) stays one.
    let path = meccha_sys::path::canonicalize(&path).unwrap_or(path);
    let _lock = lock_beside(&path)?;
    let mut settings = match std::fs::read_to_string(&path) {
        Ok(text) if !text.trim().is_empty() => serde_json::from_str(&text).with_context(|| format!("{} is not valid JSON, so it was left unchanged", path.display()))?,
        Ok(_) => serde_json::json!({}),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => serde_json::json!({}),
        Err(err) => return Err(err).with_context(|| format!("reading {}", path.display())),
    };
    set_json_key(&mut settings, key, value)?;
    let text = serde_json::to_string_pretty(&settings)?;
    crate::durable::write_atomic(&path, format!("{text}\n").as_bytes(), None).with_context(|| format!("writing {}", path.display()))
}

/// The host of an address, lower case (`""` when there is none).
pub fn url_host(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = authority.rsplit('@').next().unwrap_or("");
    match host.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or("").to_ascii_lowercase(),
        None => host.split(':').next().unwrap_or("").to_ascii_lowercase(),
    }
}

/// A server address Meccha can send to, or what is wrong with it.
pub fn check_base_url(url: &str) -> Result<()> {
    let parsed = reqwest::Url::parse(url.trim()).ok().filter(|u| matches!(u.scheme(), "http" | "https") && u.host_str().is_some_and(|h| !h.is_empty()));
    match parsed {
        Some(_) => Ok(()),
        None => Err(anyhow!("\"{}\" is not a server address; it starts with http:// or https://, like http://localhost:11434/v1", url.trim())),
    }
}

fn non_empty_env(name: &str) -> Option<String> {
    env::var(name).ok().filter(|v| !v.trim().is_empty())
}

/// The provider to use. In order, later ones winning: built-in defaults,
/// the vendor variables the shell exports, `config.json`, `MECCHA_*`, and
/// the command line. A config file that does not parse is an error: running
/// on defaults would quietly drop the server, the permission mode and every
/// other setting in it.
pub fn resolve_provider(overrides: &ProviderOverrides) -> Result<ResolvedProvider> {
    resolve_provider_from(load_app_config()?.provider, overrides, &non_empty_env)
}

fn resolve_provider_from(configured: Option<ProviderConfig>, overrides: &ProviderOverrides, env: &dyn Fn(&str) -> Option<String>) -> Result<ResolvedProvider> {
    let mut source = "built-in";
    let forced_protocol: Option<Protocol> = env("MECCHA_PROTOCOL").and_then(|v| v.parse().ok());
    // A protocol forced for this run that is not the saved server's asks for
    // another server altogether.
    let configured = configured.filter(|c| forced_protocol.is_none_or(|p| p == c.protocol));
    let mut cfg = if let Some(mut provider) = configured {
        source = "config";
        let (base, tokens): (_, &[(&str, Option<&str>)]) = match provider.protocol {
            Protocol::Anthropic => ("ANTHROPIC_BASE_URL", &[("ANTHROPIC_AUTH_TOKEN", Some("bearer")), ("ANTHROPIC_API_KEY", None)]),
            Protocol::Openai => ("OPENAI_BASE_URL", &[("OPENAI_API_KEY", None)]),
        };
        let has_key = provider.api_key.as_ref().is_some_and(|k| !k.trim().is_empty())
            || provider.api_key_env.as_ref().is_some_and(|name| env(name).is_some());
        let wants_key = !provider.auth.as_deref().is_some_and(|a| a.eq_ignore_ascii_case("none"));
        if !has_key && wants_key && provider.shell_key_belongs(env(base).as_deref()) {
            if let Some((token, auth)) = tokens.iter().find_map(|(name, auth)| env(name).map(|t| (t, *auth))) {
                provider.api_key = Some(token);
                provider.api_key_env = None;
                if let Some(auth) = auth {
                    provider.auth = Some(auth.to_string());
                }
            }
        }
        provider
    } else {
        // Anthropic wins when both are exported, unless MECCHA_PROTOCOL
        // explicitly asks for OpenAI.
        let protocol = forced_protocol.unwrap_or(match (env("ANTHROPIC_BASE_URL"), env("OPENAI_BASE_URL")) {
            (None, Some(_)) => Protocol::Openai,
            _ => Protocol::Anthropic,
        });
        let mut cfg = match protocol {
            Protocol::Anthropic => ProviderConfig { protocol, ..ProviderConfig::default() },
            Protocol::Openai => ProviderConfig {
                protocol,
                base_url: "https://api.openai.com/v1".to_string(),
                api_key_env: Some("OPENAI_API_KEY".to_string()),
                model: "default".to_string(),
                ..ProviderConfig::default()
            },
        };
        if forced_protocol.is_some() {
            source = "env";
        }
        match protocol {
            Protocol::Anthropic => {
                if let Some(url) = env("ANTHROPIC_BASE_URL") {
                    cfg.base_url = url;
                    source = "env";
                    if let Some(token) = env("ANTHROPIC_AUTH_TOKEN") {
                        cfg.api_key = Some(token);
                        cfg.api_key_env = None;
                        cfg.auth = Some("bearer".to_string());
                    }
                    if let Some(model) = env("ANTHROPIC_MODEL") {
                        cfg.model = model;
                    }
                    if let Some(small) = env("ANTHROPIC_SMALL_FAST_MODEL") {
                        cfg.small_model = Some(small);
                    }
                }
            }
            Protocol::Openai => {
                if let Some(url) = env("OPENAI_BASE_URL") {
                    cfg.base_url = url;
                    source = "env";
                }
                if let Some(model) = env("OPENAI_MODEL") {
                    cfg.model = model;
                }
            }
        }
        cfg
    };
    if let Some(model) = env("MECCHA_MODEL") {
        cfg.model = model;
    }

    if let Some(protocol) = overrides.protocol {
        cfg.protocol = protocol;
        source = "cli";
    }
    if let Some(base_url) = &overrides.base_url {
        let previous = std::mem::replace(&mut cfg.base_url, base_url.clone());
        // The key written in config.json is that server's, not this one's.
        if url_host(&previous) != url_host(base_url) {
            cfg.api_key = None;
        }
        source = "cli";
        // A URL passed on the CLI belongs to the selected protocol; reset a
        // stale config-file auth style when switching protocols.
        if overrides.protocol.is_some() || overrides.api_key.is_some() {
            cfg.auth = None;
        }
    }
    if let Some(api_key) = &overrides.api_key {
        cfg.api_key = Some(api_key.clone());
        cfg.api_key_env = None;
        cfg.auth = None;
        source = "cli";
    }
    if let Some(model) = &overrides.model {
        cfg.model = model.clone();
        source = "cli";
    }
    if let Some(small) = &overrides.small_model {
        cfg.small_model = Some(small.clone());
    }
    if let Some(max_tokens) = overrides.max_tokens {
        cfg.max_tokens = max_tokens.max(1);
    }
    if cfg.base_url.trim().is_empty() {
        return Err(anyhow!("provider base URL is empty"));
    }
    if cfg.model.trim().is_empty() {
        return Err(anyhow!("provider model is empty"));
    }
    check_base_url(&cfg.base_url)?;
    cfg.base_url = cfg.base_url.trim().trim_end_matches('/').to_string();
    Ok(ResolvedProvider {
        config: cfg,
        source: source.to_string(),
    })
}

pub fn normalize_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    if out.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        out
    }
}

pub fn resolve_user_path(raw: &str, cwd: &Path) -> PathBuf {
    let expanded = if raw == "~" {
        home_dir()
    } else if let Some(rest) = raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\").filter(|_| cfg!(windows))) {
        home_dir().join(rest)
    } else {
        let p = meccha_sys::path::native(raw);
        if p.is_absolute() {
            p
        } else {
            cwd.join(p)
        }
    };
    let normalized = normalize_path(&expanded);
    // If the path exists, canonicalizing removes symlink surprises for policy
    // checks. A new file is resolved the same way, through every symlink on
    // its way, dangling ones included (V5: `link/new_file` with `link ->
    // ../outside` is a write outside the workspace).
    meccha_sys::path::canonicalize(&normalized).unwrap_or_else(|_| crate::security::paths::resolve_real(&normalized))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_key_of_the_users_settings_changes_and_the_rest_stays() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.json");
        let read = || std::fs::read_to_string(&file).unwrap();
        update_user_settings(dir.path(), &["memory", "keepMethods"], Some(serde_json::json!(false))).unwrap();
        assert_eq!(serde_json::from_str::<serde_json::Value>(&read()).unwrap(), serde_json::json!({"memory": {"keepMethods": false}}));
        std::fs::write(&file, r#"{"zeta": 1, "memory": {"keepMethods": false, "viewNotes": 3}, "hooks": {}}"#).unwrap();
        update_user_settings(dir.path(), &["memory", "keepMethods"], None).unwrap();
        assert_eq!(serde_json::from_str::<serde_json::Value>(&read()).unwrap().to_string(), r#"{"zeta":1,"memory":{"viewNotes":3},"hooks":{}}"#);
        // What cannot be read is not overwritten.
        std::fs::write(&file, "{ // mine\n}").unwrap();
        assert!(update_user_settings(dir.path(), &["memory", "keepMethods"], None).is_err());
        assert_eq!(read(), "{ // mine\n}");
    }

    #[test]
    fn keys_that_do_nothing_are_named_and_kept_when_the_file_is_saved() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        std::fs::write(&path, r#"{"base_url": "http://localhost:1", "api_key_env": "K", "themee": "dark", "finishCheck": true, "theme": "light"}"#).unwrap();
        let config = load_app_config_at(&path).unwrap();
        let problems = config.problems();
        assert_eq!(problems.len(), 3, "{problems:?}");
        assert!(problems.iter().any(|p| p.contains("\"base_url\" does nothing here · it belongs under \"provider\"")), "{problems:?}");
        assert!(problems.iter().any(|p| p.contains("\"api_key_env\"") && p.contains("provider")), "{problems:?}");
        assert!(problems.iter().any(|p| p.contains("\"themee\" is not a setting")), "{problems:?}");
        update_app_config_at(&path, |c| c.theme = Some("dark".into())).unwrap();
        let saved: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!((saved["themee"].as_str(), saved["theme"].as_str()), (Some("dark"), Some("dark")), "{saved}");
        assert!(AppConfigFile::default().problems().is_empty());
    }

    /// Every way a key could reach a server it was not given for.
    #[test]
    fn a_key_goes_only_to_the_server_it_belongs_to() {
        let shell = |pairs: &'static [(&'static str, &'static str)]| move |name: &str| pairs.iter().find(|(k, _)| *k == name).map(|(_, v)| v.to_string());
        let server = |protocol, url: &str, key: Option<&str>| ProviderConfig { protocol, base_url: url.into(), api_key: key.map(Into::into), api_key_env: None, ..ProviderConfig::default() };
        let none = ProviderOverrides::default();
        let resolve = |cfg: Option<ProviderConfig>, over: &ProviderOverrides, env: &dyn Fn(&str) -> Option<String>| {
            let c = resolve_provider_from(cfg, over, env).unwrap().config;
            let key = c.api_key.clone().or_else(|| c.api_key_env.as_ref().and_then(|n| env(n)));
            (c.base_url, key)
        };
        let both = shell(&[("OPENAI_API_KEY", "shell-openai"), ("ANTHROPIC_API_KEY", "shell-anthropic")]);
        let own = |url: &str, key: &str| (url.to_string(), Some(key.to_string()));

        // The saved server keeps its saved key, and gets no other.
        let gateway = server(Protocol::Openai, "https://gw.example/v1", Some("saved"));
        assert_eq!(resolve(Some(gateway.clone()), &none, &both), own("https://gw.example/v1", "saved"));
        assert_eq!(resolve(Some(server(Protocol::Openai, "https://gw.example/v1", None)), &none, &both), ("https://gw.example/v1".into(), None));
        assert_eq!(resolve(Some(server(Protocol::Anthropic, "https://gw.example", None)), &none, &both), ("https://gw.example".into(), None));
        // A look-alike host is not the vendor.
        assert_eq!(resolve(Some(server(Protocol::Openai, "https://api.openai.com.evil.example/v1", None)), &none, &both).1, None);
        // The vendor's own API takes the vendor's variable, as does the
        // address exported beside the key.
        assert_eq!(resolve(Some(server(Protocol::Openai, "https://api.openai.com/v1", None)), &none, &both).1.as_deref(), Some("shell-openai"));
        let exported = shell(&[("OPENAI_API_KEY", "shell-openai"), ("OPENAI_BASE_URL", "https://gw.example/v1/")]);
        assert_eq!(resolve(Some(server(Protocol::Openai, "https://gw.example/v1", None)), &none, &exported).1.as_deref(), Some("shell-openai"));
        // The saved address wins over the shell's; the shell's serves when
        // nothing is saved.
        let other = shell(&[("ANTHROPIC_BASE_URL", "https://other.example"), ("ANTHROPIC_AUTH_TOKEN", "other-token")]);
        assert_eq!(resolve(Some(server(Protocol::Anthropic, "https://mine.example", Some("saved"))), &none, &other), own("https://mine.example", "saved"));
        assert_eq!(resolve(None, &none, &other), own("https://other.example", "other-token"));
        // Another address for one run does not take the saved key along.
        let elsewhere = ProviderOverrides { base_url: Some("https://elsewhere.example/v1".into()), ..Default::default() };
        assert_eq!(resolve(Some(gateway.clone()), &elsewhere, &shell(&[])).1, None);
        let same = ProviderOverrides { base_url: Some("https://gw.example/v2".into()), ..Default::default() };
        assert_eq!(resolve(Some(gateway.clone()), &same, &shell(&[])).1.as_deref(), Some("saved"));

        // Saving another address forgets the old server's key.
        let mut moved = gateway.clone();
        moved.base_url = "https://new.example/v1".into();
        assert!(moved.forget_key_of(&gateway.base_url));
        assert_eq!((moved.api_key, moved.api_key_env), (None, None));
        let mut fresh = ProviderConfig { protocol: Protocol::Openai, base_url: "https://new.example/v1".into(), ..ProviderConfig::default() };
        assert!(fresh.forget_key_of(&ProviderConfig::default().base_url), "a new server never starts with the Anthropic variable");
        assert_eq!(fresh.api_key_env, None);
        let mut openai = ProviderConfig { protocol: Protocol::Openai, base_url: "https://api.openai.com/v1".into(), ..ProviderConfig::default() };
        assert!(!openai.forget_key_of(&ProviderConfig::default().base_url));
        assert_eq!(openai.api_key_env.as_deref(), Some("OPENAI_API_KEY"));
        let mut port = ProviderConfig { base_url: "https://gw.example:8443/v1".into(), ..gateway.clone() };
        assert!(!port.forget_key_of(&gateway.base_url));
        assert_eq!(port.api_key.as_deref(), Some("saved"));
    }

    #[test]
    fn an_address_that_cannot_work_is_refused_with_an_example() {
        for bad in ["notaurl", "localhost:1234", "ftp://x", "http://", "", "https:// spaced"] {
            let err = check_base_url(bad).unwrap_err().to_string();
            assert!(err.contains("http://"), "{bad}: {err}");
        }
        for good in ["http://localhost:11434/v1", "https://api.openai.com/v1", "http://[::1]:8080"] {
            check_base_url(good).unwrap();
        }
        assert_eq!(url_host("http://user:pw@[::1]:80/x"), "::1");
        assert_eq!(url_host("https://API.OpenAI.com:443/v1"), "api.openai.com");
    }

    #[test]
    fn permission_mode_aliases() {
        assert_eq!(
            "accept-edits".parse::<PermissionMode>().unwrap(),
            PermissionMode::AcceptEdits
        );
        assert_eq!(
            "bypassPermissions".parse::<PermissionMode>().unwrap(),
            PermissionMode::BypassPermissions
        );
        assert_eq!("dont_ask".parse::<PermissionMode>().unwrap(), PermissionMode::DontAsk);
    }

    #[test]
    fn endpoints_are_built_from_base_urls() {
        let mut c = ProviderConfig {
            protocol: Protocol::Anthropic,
            base_url: "http://192.168.1.20:8731".to_string(),
            ..ProviderConfig::default()
        };
        assert_eq!(c.endpoint(), "http://192.168.1.20:8731/v1/messages");
        assert_eq!(c.models_endpoint(), "http://192.168.1.20:8731/v1/models");
        c.protocol = Protocol::Openai;
        c.base_url = "http://192.168.1.20:8731/v1".to_string();
        assert_eq!(c.endpoint(), "http://192.168.1.20:8731/v1/chat/completions");
        c.base_url = "http://localhost:11434".to_string();
        assert_eq!(c.endpoint(), "http://localhost:11434/v1/chat/completions");
    }
}
