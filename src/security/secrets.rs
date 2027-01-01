//! The secret registry (U5, fixes V7 and V11): values the agent may use but
//! never sees, and that never reach a transcript, an episode, memory, a
//! digest, a held record or an HTTP hook.
//!
//! - **Sources.** Environment variables with secret-looking names, the
//!   provider key, `KEY=value` lines with secret-looking names in anything a
//!   tool printed (a `.env`, `~/.aws/credentials`), well-known token formats
//!   (AWS, GitHub, OpenAI/Anthropic, Slack, Google, Stripe, JWTs, PEM private
//!   keys), `Authorization`/`Cookie` headers, and values the browser hands
//!   over ([`register`]).
//! - **Stand-ins.** In model context a secret is `‹secret:NAME·3f2a·40ch›`:
//!   its name, the first 4 hex digits of its SHA-256 and its length. When
//!   the model puts a stand-in into a tool call that acts (Bash, a file
//!   write, WebFetch, an MCP tool), [`rehydrate_value`] swaps the real value
//!   back in at execution, after the egress gate checked where it goes.
//! - **Redaction.** [`redact`] / [`redact_value`] replace every registered
//!   value (and anything a detector recognizes, which is registered on the
//!   spot) with its stand-in.

use regex::Regex;
use serde_json::Value;
use std::borrow::Cow;
use std::sync::{OnceLock, RwLock};

/// Shortest value treated as a secret: shorter ones (`1`, `true`, a port)
/// would redact ordinary text.
const MIN_LEN: usize = 8;

#[derive(Clone, Debug)]
pub struct Secret {
    pub name: String,
    pub value: String,
    /// Where it came from (`env`, `output of Read`, `browser`, `provider`).
    pub source: String,
    /// First 4 hex digits of the value's SHA-256.
    pub tag: String,
    /// Hosts this secret may be sent to; empty means "ask for any host".
    pub hosts: Vec<String>,
    /// A canary: never legitimately sent anywhere.
    pub canary: bool,
    /// Meccha's own key material (the Talk signing key): shown only as its
    /// stand-in, never sent anywhere, and never put back into a command,
    /// so a model cannot use it even by name.
    pub sealed: bool,
    /// The password of an address, too short or too common a word to be
    /// hidden wherever it occurs: hidden in addresses only.
    pub in_addresses: bool,
}

impl Secret {
    pub fn standin(&self) -> String {
        format!("‹secret:{}·{}·{}ch›", self.name, self.tag, self.value.chars().count())
    }
}

#[derive(Default)]
struct Registry {
    secrets: Vec<Secret>,
    /// Alternation of every value, longest first (rebuilt on change).
    matcher: Option<Regex>,
}

fn registry() -> &'static RwLock<Registry> {
    static REGISTRY: OnceLock<RwLock<Registry>> = OnceLock::new();
    REGISTRY.get_or_init(|| RwLock::new(Registry::default()))
}

fn standin_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"‹secret:([A-Za-z0-9_.\-]+)·([0-9a-f]{4})(?:·\d+ch)?›").unwrap())
}

const SECRET_WORDS: &[&str] = &["TOKEN", "TOKENS", "SECRET", "SECRETS", "PASSWORD", "PASSWD", "PASS", "PWD", "PASSPHRASE", "CREDENTIAL", "CREDENTIALS", "CRED", "CREDS", "COOKIE", "AUTHORIZATION", "APIKEY", "PAT"];

/// Whole words of a name: `api_key`, `apiKey`, `X-Api-Key`.
fn words_of(name: &str) -> Vec<String> {
    let mut words: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut prev_lower = false;
    for c in name.chars() {
        if !c.is_ascii_alphanumeric() {
            if !current.is_empty() {
                words.push(std::mem::take(&mut current));
            }
            prev_lower = false;
            continue;
        }
        if c.is_ascii_uppercase() && prev_lower && !current.is_empty() {
            words.push(std::mem::take(&mut current));
        }
        prev_lower = c.is_ascii_lowercase() || c.is_ascii_digit();
        current.push(c.to_ascii_uppercase());
    }
    if !current.is_empty() {
        words.push(current);
    }
    words
}

/// Names that read like a credential.
pub fn secret_name(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    const BENIGN: &[&str] = &[
        "SSH_AUTH_SOCK", "SESSION_MANAGER", "DBUS_SESSION_BUS_ADDRESS", "GPG_AGENT_INFO", "PASSWD_FILE", "GIT_ASKPASS", "SSH_ASKPASS",
        "SUDO_ASKPASS", "AUTHOR", "AUTHORS",
    ];
    let suffix = |s: &str| upper.ends_with(s);
    if BENIGN.contains(&upper.as_str()) || ["_PATH", "_FILE", "_DIR", "_ID", "_IDS", "_NAME", "_MODE", "_TYPE", "_SOCK", "_COUNT"].iter().any(|s| suffix(s)) && !upper.contains("KEY_ID") {
        return false;
    }
    if upper.ends_with("_URL") && !upper.contains("TOKEN") {
        return false;
    }
    let words = words_of(name);
    const KEY_QUALIFIERS: &[&str] = &["API", "ACCESS", "SECRET", "PRIVATE", "SIGNING", "ENCRYPTION", "MASTER", "CLIENT", "AUTH", "LICENSE", "DEPLOY", "SSH", "GPG", "SERVICE", "ACCOUNT", "APP", "WEBHOOK", "SESSION"];
    // A bare `key` (a map key, an idempotency or sort key) and paging or
    // parser tokens are not credentials.
    const NOT_CREDENTIALS: &[&str] = &["PAGE", "NEXT", "PREV", "CURSOR", "CONTINUATION", "SYNC", "MAX", "MIN", "INPUT", "OUTPUT", "COUNT", "LIMIT", "TOTAL", "CACHE", "CACHED", "REASONING", "COMPLETION", "PROMPT"];
    if words.iter().any(|w| NOT_CREDENTIALS.contains(&w.as_str())) {
        return false;
    }
    let substring = ["PASSWORD", "PASSWD", "SECRET", "APIKEY"].iter().any(|w| upper.contains(w)) || upper.ends_with("TOKEN");
    substring
        || words.iter().any(|w| SECRET_WORDS.contains(&w.as_str()))
        || words.windows(2).any(|w| w[1] == "KEY" && KEY_QUALIFIERS.contains(&w[0].as_str()))
}

/// A value worth registering: long enough, one word, not a placeholder,
/// a path, a number or a reference to another variable.
pub fn secret_value(value: &str) -> bool {
    let v = value.trim();
    // Quotes and backslashes are escapes in JSON and shells: a value with
    // one is a fragment of quoted text, not a credential.
    if v.chars().count() < MIN_LEN || v.chars().any(char::is_whitespace) || v.contains(['$', '‹', '"', '\\']) {
        return false;
    }
    if v.starts_with('/') || v.starts_with("~/") || v.starts_with("./") || v.starts_with("http://") || v.starts_with("https://") && !v.contains('@') {
        return false;
    }
    // A Windows folder written with slashes, as PWD often is.
    if v.get(1..3) == Some(":/") && v.starts_with(|c: char| c.is_ascii_alphabetic()) {
        return false;
    }
    let lower = v.to_ascii_lowercase();
    const PLACEHOLDERS: &[&str] = &["changeme", "change-me", "your-", "your_", "xxxxxx", "example", "placeholder", "<", "redacted", "dummy", "notset", "none", "null"];
    if PLACEHOLDERS.iter().any(|p| lower.contains(p)) || v.chars().all(|c| c.is_ascii_digit() || c == '.' || c == '-') {
        return false;
    }
    matches!(lower.as_str(), "true" | "false") == false
}

/// `value` is a host name, which everybody may know, and `name` only speaks of
/// something about a credential (`COOKIE_DOMAIN`, `TOKEN_ISSUER`). What is
/// called a password or a secret stays one: people think up `correct.horse`.
fn public_host(name: &str, value: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    if words_of(name).last().is_some_and(|w| w == "KEY" || SECRET_WORDS.contains(&w.as_str())) || ["PASS", "PWD", "SECRET", "CRED"].iter().any(|w| upper.contains(w)) {
        return false;
    }
    let host = value.trim().trim_matches(['"', '\'']);
    let host = host.rsplit_once(':').filter(|(_, port)| port.parse::<u16>().is_ok()).map_or(host, |(host, _)| host);
    let labels: Vec<&str> = host.strip_prefix('.').unwrap_or(host).split('.').collect();
    let label = |l: &&str| {
        let generated = l.len() >= 16 && l.chars().filter(char::is_ascii_digit).count() >= 4;
        !l.is_empty() && !generated && !l.starts_with('-') && !l.ends_with('-') && l.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    };
    labels.len() >= 2 && labels.iter().all(label) && labels.last().is_some_and(|l| l.len() >= 2 && l.chars().all(|c| c.is_ascii_lowercase()))
}

fn short_hash(value: &str) -> String {
    crate::evidence::sha256_hex(value.as_bytes())[..4].to_string()
}

/// Built-in hosts a well-known secret may go to.
fn default_hosts(name: &str) -> Vec<String> {
    let upper = name.to_ascii_uppercase();
    let hosts: &[&str] = if upper.starts_with("GITHUB") || upper.starts_with("GH_") || upper == "GH_TOKEN" {
        &["github.com", "api.github.com", "uploads.github.com", "githubusercontent.com"]
    } else if upper.starts_with("ANTHROPIC") {
        &["api.anthropic.com"]
    } else if upper.starts_with("OPENAI") {
        &["api.openai.com"]
    } else if upper.starts_with("GITLAB") {
        &["gitlab.com"]
    } else if upper.starts_with("NPM") {
        &["registry.npmjs.org"]
    } else if upper.starts_with("CARGO_REGISTRY") {
        &["crates.io"]
    } else if upper.starts_with("HF_") || upper.starts_with("HUGGING") {
        &["huggingface.co"]
    } else {
        &[]
    };
    hosts.iter().map(|h| h.to_string()).collect()
}

/// Register `value` as secret `name` (from `source`). Returns its stand-in,
/// or `None` when the value is too ordinary to treat as a secret. A value
/// registered twice keeps its first name.
pub fn register(name: &str, value: &str, source: &str) -> Option<String> {
    register_with(name, value, source, false)
}

fn register_with(name: &str, value: &str, source: &str, canary: bool) -> Option<String> {
    let value = value.trim().trim_matches(['"', '\'']).to_string();
    if !canary && !secret_value(&value) {
        return None;
    }
    let name: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.') { c } else { '_' }).collect();
    let mut reg = registry().write().unwrap_or_else(|p| p.into_inner());
    if let Some(existing) = reg.secrets.iter().find(|s| s.value == value) {
        return Some(existing.standin());
    }
    // Two values under one name get numbered names.
    let mut unique = name.clone();
    let mut n = 2;
    while reg.secrets.iter().any(|s| s.name == unique) {
        unique = format!("{name}_{n}");
        n += 1;
    }
    let configured = super::settings().secret_hosts.get(&name).cloned();
    let secret = Secret {
        hosts: if canary { Vec::new() } else { configured.unwrap_or_else(|| default_hosts(&name)) },
        tag: short_hash(&value),
        name: unique,
        value,
        source: source.to_string(),
        canary,
        sealed: false,
        in_addresses: false,
    };
    let standin = secret.standin();
    reg.secrets.push(secret);
    reg.matcher = None;
    Some(standin)
}

/// Register Meccha's own key material (see [`Secret::sealed`]).
pub fn register_sealed(name: &str, value: &str) {
    if value.len() < MIN_LEN {
        return;
    }
    let mut reg = registry().write().unwrap_or_else(|p| p.into_inner());
    if let Some(existing) = reg.secrets.iter_mut().find(|s| s.value == value) {
        existing.sealed = true;
        existing.hosts.clear();
        return;
    }
    reg.secrets.push(Secret {
        name: name.to_string(),
        value: value.to_string(),
        source: "meccha".to_string(),
        tag: short_hash(value),
        hosts: Vec::new(),
        canary: false,
        sealed: true,
        in_addresses: false,
    });
    reg.matcher = None;
}

/// Register the canary token: a secret with no hosts at all.
pub fn register_canary(value: &str) {
    register_with("MECCHA_CANARY_TOKEN", value, "canary", true);
}

/// Register every environment variable whose name reads like a credential.
/// Called once at startup (never from tests, so they see an empty registry).
pub fn init_from_env() {
    for (name, value) in std::env::vars() {
        if secret_name(&name) && !public_host(&name, &value) {
            register(&name, &value, "environment");
        }
    }
}

/// Register every value an env file sets (`NAME=value`, `export NAME=value`),
/// whatever the name: a `.env` holds what the project keeps out of git.
pub fn register_env_file(path: &std::path::Path) {
    let Ok(text) = std::fs::read_to_string(path) else { return };
    let source = format!("file {}", path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default());
    for line in text.lines() {
        let line = line.trim().trim_start_matches("export ").trim();
        if line.starts_with('#') {
            continue;
        }
        if let Some((name, value)) = line.split_once('=') {
            let value = value.split(" #").next().unwrap_or(value).trim().trim_matches(['"', '\'']);
            let name = name.trim();
            if !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                register(name, value, &source);
            }
        }
    }
}

/// Every registered secret (for `/security secrets`; values are not part of
/// what is shown).
pub fn list() -> Vec<Secret> {
    registry().read().unwrap_or_else(|p| p.into_inner()).secrets.clone()
}

/// The real value of the secret named `name`, for the user's eyes only.
pub fn reveal(name: &str) -> Option<String> {
    list().into_iter().find(|s| s.name == name).map(|s| s.value)
}

/// Allow `host` for the secret `name` for the rest of the process.
pub fn allow_host(name: &str, host: &str) {
    let mut reg = registry().write().unwrap_or_else(|p| p.into_inner());
    if let Some(secret) = reg.secrets.iter_mut().find(|s| s.name == name && !s.canary && !s.sealed) {
        if !secret.hosts.iter().any(|h| h == host) {
            secret.hosts.push(host.to_string());
        }
    }
}

fn detectors() -> &'static [(Regex, &'static str)] {
    static DETECTORS: OnceLock<Vec<(Regex, &'static str)>> = OnceLock::new();
    DETECTORS.get_or_init(|| {
        [
            (r"\b(?:AKIA|ASIA)[0-9A-Z]{16}\b", "AWS_ACCESS_KEY_ID"),
            (r"\bgh[pousr]_[A-Za-z0-9]{36,}\b", "GITHUB_TOKEN"),
            (r"\bgithub_pat_[A-Za-z0-9_]{50,}\b", "GITHUB_TOKEN"),
            (r"\bglpat-[A-Za-z0-9_\-]{20,}\b", "GITLAB_TOKEN"),
            (r"\bsk-(?:ant-|proj-)?[A-Za-z0-9_\-]{24,}\b", "API_KEY"),
            (r"\bxox[abposr]-[A-Za-z0-9\-]{10,}\b", "SLACK_TOKEN"),
            (r"\bAIza[0-9A-Za-z_\-]{35}\b", "GOOGLE_API_KEY"),
            (r"\b(?:sk|rk)_live_[0-9A-Za-z]{16,}\b", "STRIPE_KEY"),
            (r"\bnpm_[A-Za-z0-9]{36}\b", "NPM_TOKEN"),
            (r"\beyJ[A-Za-z0-9_\-]{10,}\.eyJ[A-Za-z0-9_\-]{10,}\.[A-Za-z0-9_\-]{10,}", "JWT"),
            (r"-----BEGIN [A-Z ]*PRIVATE KEY-----[\s\S]*?-----END [A-Z ]*PRIVATE KEY-----", "PRIVATE_KEY"),
        ]
        .into_iter()
        .map(|(re, name)| (Regex::new(re).unwrap(), name))
        .collect()
    })
}

/// `NAME=value` / `name: value` lines whose name reads like a credential,
/// and `Authorization`/`Cookie` headers (HAR captures, `curl -v`).
fn assignment_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"(?m)(?:^|[\s;{,]|\\[nrt])(?:export\s+)?(?:\\?["'])?([A-Za-z_][A-Za-z0-9_.\-]{1,60})(?:\\?["'])?\s*[=:]\s*(?:\\?["'])?([^\s"'#,;}\\]{8,})"#).unwrap()
    })
}

fn header_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"(?im)\b(authorization|proxy-authorization|cookie|set-cookie|x-api-key|x-auth-token)(?:\\?["'])?\s*:\s*(?:\\?["'])?([^\r\n"'\\]{8,})"#).unwrap())
}

/// A value found next to a secret-looking name in printed text: token
/// characters only (so code such as `uuid::Uuid::new_v4()` or
/// `request.session_id` is never taken for one), and either letters mixed
/// with digits or long enough to be generated.
fn token_like(value: &str) -> bool {
    let len = value.chars().count();
    let charset = value.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '=' | '_' | '-' | '.' | '~' | '@' | '%' | '!' | '*' | '^'));
    let digit = value.chars().any(|c| c.is_ascii_digit());
    let letter = value.chars().any(|c| c.is_ascii_alphabetic());
    let mixed_case = value.chars().any(|c| c.is_ascii_uppercase()) && value.chars().any(|c| c.is_ascii_lowercase());
    charset && secret_value(value) && len >= 10 && ((digit && letter) || (mixed_case && len >= 16) || len >= 24)
}

/// `scheme://user:PASSWORD@host`.
fn address_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"\b([A-Za-z][A-Za-z0-9+.\-]*)://([^\s:/@"'`<>]*):([^\s/"'`<>‹]+)@"#).unwrap())
}

/// A password that says it is none: `${DB_PASS}`, `password`, `***`, or the
/// user name again, as in a local test database.
fn stands_for_one(user: &str, password: &str) -> bool {
    let lower = password.to_ascii_lowercase();
    const COMMON: &[&str] = &["pass", "passwd", "password", "pwd", "pw", "secret", "changeme", "change-me", "placeholder", "redacted", "dummy", "token", "test", "postgres", "mysql", "root", "admin", "guest", "example"];
    password == user
        || password.contains(['$', '{', '[', '(', '%']) && !password.contains(|c: char| c.is_ascii_digit())
        || password.starts_with(['$', '{', '%', ':'])
        || password.chars().all(|c| matches!(c, '*' | '.' | 'x' | 'X' | '-' | '_'))
        || COMMON.contains(&lower.as_str())
        || lower.starts_with("your")
}

/// Register the passwords of the addresses in `text`.
fn scan_addresses(text: &str) {
    if !text.contains("://") {
        return;
    }
    for caps in address_re().captures_iter(text) {
        let (scheme, user, password) = (&caps[1], &caps[2], &caps[3]);
        if stands_for_one(user, password) {
            continue;
        }
        let name = format!("{}_PASSWORD", scheme.to_ascii_uppercase().replace(['+', '.', '-'], "_"));
        if token_like(password) && register(&name, password, "address").is_some() {
            continue;
        }
        let mut reg = registry().write().unwrap_or_else(|p| p.into_inner());
        if reg.secrets.iter().any(|s| s.value == password) {
            continue;
        }
        let taken = reg.secrets.iter().filter(|s| s.name.starts_with(&name)).count();
        reg.secrets.push(Secret {
            name: if taken == 0 { name } else { format!("{name}_{}", taken + 1) },
            value: password.to_string(),
            source: "address".to_string(),
            tag: short_hash(password),
            hosts: Vec::new(),
            canary: false,
            sealed: false,
            in_addresses: true,
        });
    }
}

/// `text` with the registered passwords in its addresses replaced.
fn redact_addresses(text: Cow<'_, str>) -> Cow<'_, str> {
    if !text.contains("://") || !address_re().is_match(&text) {
        return text;
    }
    let secrets = list();
    let new = address_re().replace_all(&text, |caps: &regex::Captures| match secrets.iter().find(|s| s.value == caps[3]) {
        Some(secret) => format!("{}://{}:{}@", &caps[1], &caps[2], secret.standin()),
        None => caps[0].to_string(),
    });
    if new == text { text } else { Cow::Owned(new.into_owned()) }
}

/// Register whatever in `text` a detector recognizes as a secret.
pub fn scan(text: &str) {
    if text.len() < MIN_LEN {
        return;
    }
    scan_addresses(text);
    for (re, name) in detectors() {
        for m in re.find_iter(text) {
            if *name == "PRIVATE_KEY" {
                // A PEM block spans lines: each line of its body is a part
                // (also when the newlines are JSON escapes).
                for part in m.as_str().replace("\\n", "\n").split_whitespace().filter(|p| p.len() >= 20 && !p.contains("-----")) {
                    register(name, part, "detected in output");
                }
            } else {
                register(name, m.as_str(), "detected in output");
            }
        }
    }
    for caps in assignment_re().captures_iter(text) {
        let (Some(name), Some(value)) = (caps.get(1), caps.get(2)) else { continue };
        if secret_name(name.as_str()) && token_like(value.as_str()) && !public_host(name.as_str(), value.as_str()) {
            register(&name.as_str().to_ascii_uppercase().replace(['.', '-'], "_"), value.as_str(), "detected in output");
        }
    }
    for caps in header_re().captures_iter(text) {
        let (Some(name), Some(value)) = (caps.get(1), caps.get(2)) else { continue };
        let value = value.as_str().trim();
        // `Bearer xyz`: the credential is the last word.
        let credential = value.rsplit(' ').next().unwrap_or(value);
        let header = name.as_str().to_ascii_uppercase().replace('-', "_");
        if header.contains("COOKIE") {
            // Each cookie's value on its own.
            for pair in value.split(';') {
                if let Some((cookie, v)) = pair.split_once('=').filter(|(_, v)| token_like(v.trim())) {
                    let name = format!("COOKIE_{}", cookie.trim().to_ascii_uppercase());
                    if !public_host(&name, v) {
                        register(&name, v.trim(), "header");
                    }
                }
            }
        } else {
            register(&header, credential, "header");
        }
    }
}

fn matcher(reg: &mut Registry) -> Option<Regex> {
    if reg.secrets.iter().all(|s| s.in_addresses) {
        return None;
    }
    if reg.matcher.is_none() {
        let mut values: Vec<&str> = reg.secrets.iter().filter(|s| !s.in_addresses).map(|s| s.value.as_str()).collect();
        values.sort_by_key(|v| std::cmp::Reverse(v.len()));
        let pattern = values.iter().map(|v| regex::escape(v)).collect::<Vec<_>>().join("|");
        reg.matcher = Regex::new(&pattern).ok();
    }
    reg.matcher.clone()
}

/// `text` with every secret replaced by its stand-in (detectors run first,
/// so a token seen for the first time is caught too).
pub fn redact(text: &str) -> Cow<'_, str> {
    if text.len() < MIN_LEN {
        return Cow::Borrowed(text);
    }
    scan(text);
    let (re, secrets) = {
        let mut reg = registry().write().unwrap_or_else(|p| p.into_inner());
        (matcher(&mut reg), reg.secrets.clone())
    };
    redact_addresses(with_standins(text, re, &secrets))
}

fn with_standins<'a>(text: &'a str, re: Option<Regex>, secrets: &[Secret]) -> Cow<'a, str> {
    match re {
        Some(re) if re.is_match(text) => Cow::Owned(
            re.replace_all(text, |caps: &regex::Captures| {
                let found = caps.get(0).map(|m| m.as_str()).unwrap_or("");
                secrets.iter().find(|s| s.value == found).map(|s| s.standin()).unwrap_or_else(|| found.to_string())
            })
            .into_owned(),
        ),
        _ => Cow::Borrowed(text),
    }
}

/// Like [`redact`], without registering anything new: for text that is
/// shown back to its own author (a file being written, a digest of
/// records already redacted).
pub fn redact_known(text: &str) -> Cow<'_, str> {
    let (re, secrets) = {
        let mut reg = registry().write().unwrap_or_else(|p| p.into_inner());
        (matcher(&mut reg), reg.secrets.clone())
    };
    redact_addresses(with_standins(text, re, &secrets))
}

/// Every string in `value` redacted.
/// Redact text on its way to a file: JSON (one document, or one per line)
/// is redacted value by value, so an escape sequence is never cut in half
/// and the file stays parseable; anything else as text.
pub fn redact_persisted(text: &str) -> Cow<'_, str> {
    if text.len() < MIN_LEN || !super::settings().redact_on() {
        return Cow::Borrowed(text);
    }
    // Fast path: nothing registered or newly detected appears in the raw
    // text (values never hold quotes or backslashes, so a value inside a
    // JSON string appears verbatim), so there is nothing to parse.
    scan(text);
    let re = matcher(&mut registry().write().unwrap_or_else(|p| p.into_inner()));
    if !re.is_some_and(|re| re.is_match(text)) && matches!(redact_addresses(Cow::Borrowed(text)), Cow::Borrowed(_)) {
        return Cow::Borrowed(text);
    }
    let trimmed = text.trim_start();
    if trimmed.starts_with('{') || trimmed.starts_with('[') {
        if let Ok(value) = serde_json::from_str::<Value>(text) {
            let redacted = redact_value(&value);
            if redacted == value {
                return Cow::Borrowed(text);
            }
            let pretty = text.trim().contains("\n ");
            let mut out = if pretty { serde_json::to_string_pretty(&redacted).unwrap_or_default() } else { json_line(&redacted) };
            if text.ends_with('\n') {
                out.push('\n');
            }
            return Cow::Owned(out);
        }
        // JSON Lines: each line on its own.
        let lines: Vec<&str> = text.lines().collect();
        let parsed: Vec<Option<Value>> = lines.iter().map(|l| if l.trim().is_empty() { None } else { serde_json::from_str(l).ok() }).collect();
        if lines.iter().zip(&parsed).all(|(l, p)| l.trim().is_empty() || p.is_some()) {
            let mut changed = false;
            let mut out = String::with_capacity(text.len());
            for (line, value) in lines.iter().zip(parsed) {
                match value {
                    Some(value) => {
                        let redacted = redact_value(&value);
                        if redacted != value {
                            changed = true;
                            out.push_str(&json_line(&redacted));
                        } else {
                            out.push_str(line);
                        }
                    }
                    None => out.push_str(line),
                }
                out.push('\n');
            }
            if !changed {
                return Cow::Borrowed(text);
            }
            if !text.ends_with('\n') {
                out.pop();
            }
            return Cow::Owned(out);
        }
    }
    redact(text)
}

/// One JSON line with a `type` field first, as written originally (log
/// readers scan for `{"type":"message"` prefixes; other keys keep serde's
/// order).
fn json_line(value: &Value) -> String {
    let Some(map) = value.as_object().filter(|m| m.contains_key("type")) else {
        return value.to_string();
    };
    let mut out = String::from("{\"type\":");
    out.push_str(&map["type"].to_string());
    for (key, item) in map.iter().filter(|(k, _)| k.as_str() != "type") {
        out.push(',');
        out.push_str(&Value::String(key.clone()).to_string());
        out.push(':');
        out.push_str(&item.to_string());
    }
    out.push('}');
    out
}

pub fn redact_value(value: &Value) -> Value {
    match value {
        Value::String(s) => match redact(s) {
            Cow::Borrowed(_) => value.clone(),
            Cow::Owned(o) => Value::String(o),
        },
        Value::Array(items) => Value::Array(items.iter().map(redact_value).collect()),
        Value::Object(map) => Value::Object(map.iter().map(|(k, v)| (k.clone(), redact_value(v))).collect()),
        other => other.clone(),
    }
}

/// The secrets whose real value or stand-in appears in `text`.
pub fn found_in(text: &str) -> Vec<Secret> {
    let secrets = list();
    let mut out: Vec<Secret> = Vec::new();
    for caps in standin_re().captures_iter(text) {
        let (Some(name), Some(tag)) = (caps.get(1), caps.get(2)) else { continue };
        if let Some(s) = secrets.iter().find(|s| s.name == name.as_str() && s.tag == tag.as_str()) {
            if !out.iter().any(|o| o.name == s.name) {
                out.push(s.clone());
            }
        }
    }
    for s in &secrets {
        let there = if s.in_addresses { text.contains(&format!(":{}@", s.value)) } else { text.contains(&s.value) };
        if there && !out.iter().any(|o| o.name == s.name) {
            out.push(s.clone());
        }
    }
    out
}

/// The secrets a shell command takes from its environment: `$NAME`,
/// `${NAME}`, `os.environ["NAME"]`, `process.env.NAME`.
pub fn named_in(command: &str) -> Vec<Secret> {
    let bytes = command.as_bytes();
    let word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    list()
        .into_iter()
        .filter(|s| !s.canary && s.name.len() >= 4)
        .filter(|s| {
            command.match_indices(s.name.as_str()).any(|(at, _)| {
                let end = at + s.name.len();
                if (at > 0 && word(bytes[at - 1])) || bytes.get(end).is_some_and(|b| word(*b)) {
                    return false;
                }
                let before = &command[..at];
                ["$", "${", "${!", "environ[\"", "environ['", "environ.get(\"", "environ.get('", "getenv(\"", "getenv('", "process.env.", "ENV[\"", "ENV['", "printenv "].iter().any(|p| before.ends_with(p))
            })
        })
        .collect()
}

/// `text` with every stand-in replaced by the real value (unknown stand-ins
/// stay as written).
pub fn rehydrate(text: &str) -> Cow<'_, str> {
    if !text.contains('‹') {
        return Cow::Borrowed(text);
    }
    let secrets = list();
    standin_re().replace_all(text, |caps: &regex::Captures| {
        let name = caps.get(1).map(|m| m.as_str()).unwrap_or("");
        let tag = caps.get(2).map(|m| m.as_str()).unwrap_or("");
        secrets
            .iter()
            .find(|s| s.name == name && s.tag == tag && !s.sealed)
            .map(|s| s.value.clone())
            .unwrap_or_else(|| caps.get(0).map(|m| m.as_str().to_string()).unwrap_or_default())
    })
}

/// Every string in `value` rehydrated.
pub fn rehydrate_value(value: &Value) -> Value {
    match value {
        Value::String(s) => match rehydrate(s) {
            Cow::Borrowed(_) => value.clone(),
            Cow::Owned(o) => Value::String(o),
        },
        Value::Array(items) => Value::Array(items.iter().map(rehydrate_value).collect()),
        Value::Object(map) => Value::Object(map.iter().map(|(k, v)| (k.clone(), rehydrate_value(v))).collect()),
        other => other.clone(),
    }
}

/// Tools whose input is rehydrated at execution: the ones that act on the
/// world. Memory, the ledger, subagent prompts and questions never get a
/// real value (the model would see it, or it would be stored).
pub fn acts_on_world(tool: &str) -> bool {
    matches!(tool, "Bash" | "Write" | "Edit" | "MultiEdit" | "NotebookEdit" | "WebFetch" | "Browser" | "Terminal" | "Repl" | "Monitor" | "Rehearse") || tool.starts_with("mcp__")
}

#[cfg(test)]
pub(crate) fn unique(prefix: &str) -> String {
    format!("{prefix}{}", uuid::Uuid::new_v4().simple())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_password_in_an_address_is_hidden_and_the_rest_of_it_is_not() {
        let long = unique("Pw9");
        let text = format!("DATABASE_URL=postgres://app:{long}@db.internal:5432/main and again {long}");
        let shown = redact(&text).into_owned();
        assert!(!shown.contains(&long) && shown.contains("postgres://app:‹secret:POSTGRES_PASSWORD") && shown.contains("@db.internal:5432/main"), "{shown}");
        assert_eq!(rehydrate(&shown), text);
        // A short or ordinary word is hidden there and nowhere else.
        let shown = redact("redis://:sunshine@cache:6379/0 is up, sunshine").into_owned();
        assert!(!shown.contains(":sunshine@") && shown.ends_with("@cache:6379/0 is up, sunshine"), "{shown}");
        assert_eq!(rehydrate(&shown), "redis://:sunshine@cache:6379/0 is up, sunshine");
        for open in [
            "postgres://postgres:postgres@localhost/app", "mysql://root:password@127.0.0.1/x", "https://user:${TOKEN}@host/", "amqp://u:***@mq", "https://example.com:8080/a@b", "http://localhost:3000/",
            "ssh://git@github.com:22/x", "postgres://<user>:<password>@host/db",
        ] {
            assert_eq!(redact(open), open);
        }
    }

    #[test]
    fn v7_secrets_become_stand_ins_and_come_back_only_at_execution() {
        let value = unique("tokv7");
        let standin = register("V7_DEPLOY_TOKEN", &value, "environment").unwrap();
        assert!(standin.starts_with("‹secret:V7_DEPLOY_TOKEN·") && standin.ends_with("ch›"), "{standin}");
        let printed = format!("deploy token is {value}\n");
        let shown = redact(&printed);
        assert!(!shown.contains(&value) && shown.contains(&standin), "{shown}");
        // The model can use the stand-in; the real value returns at execution.
        let command = format!("curl -H 'Authorization: Bearer {standin}' https://api.github.com/user");
        assert!(rehydrate(&command).contains(&value));
        assert_eq!(found_in(&command)[0].name, "V7_DEPLOY_TOKEN");
        // Values in JSON (transcripts, held records) are redacted too.
        let record = serde_json::json!({"output": printed, "nested": [value.clone()]});
        assert!(!redact_value(&record).to_string().contains(&value));
        assert!(acts_on_world("Bash") && !acts_on_world("Memory") && !acts_on_world("Agent"));
    }

    #[test]
    fn v11_env_files_and_known_token_formats_are_registered_when_seen() {
        let secret = unique("s3cr3tV11");
        let aws = "AKIAZZZZQ7Q2V4R8T6W1";
        let dotenv = format!("DATABASE_URL=postgres://localhost/app\nSTRIPE_SECRET_KEY={secret}\nDEBUG=true\nexport AWS_ACCESS_KEY_ID={aws}\n");
        let shown = redact(&dotenv);
        assert!(!shown.contains(&secret) && !shown.contains(aws), "{shown}");
        assert!(shown.contains("DEBUG=true") && shown.contains("DATABASE_URL=postgres://localhost/app"), "{shown}");
        // Headers from a capture.
        let bearer = unique("bearerV11");
        let har = format!("GET /inbox\nAuthorization: Bearer {bearer}\nCookie: sid={}; theme=dark\n", unique("cookieV11"));
        let shown = redact(&har);
        assert!(!shown.contains(&bearer) && shown.contains("theme=dark"), "{shown}");
        // Ordinary words and paths are left alone.
        assert_eq!(redact("PATH=/usr/bin and password: no"), "PATH=/usr/bin and password: no");
        assert!(!secret_value("changeme123") && !secret_value("/home/u/.ssh") && !secret_value("12345678"));
        // Credential names, not every name with `key` or `token` in it.
        for name in ["api_key", "GITHUB_TOKEN", "accessToken", "X-Api-Key", "DB_PASSWORD", "client_secret", "SSH_KEY"] {
            assert!(secret_name(name), "{name}");
        }
        for name in ["key", "sort_key", "next_page_token", "max_tokens", "input_tokens", "SESSION_ID", "KEYMAP", "author"] {
            assert!(!secret_name(name), "{name}");
        }
        assert!(redact(r#"{"kind":"idea","key":"I1a2b3c4d5e6f","text":"cache it"}"#).contains("I1a2b3c4d5e6f"));
    }

    #[test]
    fn a_public_address_is_no_secret_whatever_it_is_called() {
        for text in [
            "COOKIE_DOMAIN=www.tall-buildings-of-the-world.org",
            r#"{"cookieDomain": ".a-museum-of-towers.org", "TOKEN_ISSUER": "login2.a-museum-of-towers.org"}"#,
            "Set-Cookie: theme=dark; Domain=www.a-museum-of-towers.org; Path=/",
        ] {
            assert_eq!(redact(text), text);
        }
        // What is called a password or a token is one, and so is what no host is named.
        for (name, value) in [
            ("DB_PASSWORD", "correct.horse.battery.staple"),
            ("PASSWORD_PROD", "correct.horse.battery.stable"),
            ("COOKIE_SECRET", "keyboard.cat.upon.the.mat"),
            ("API_TOKEN", "quite.a.short.token.here"),
            ("COOKIE_VALUE", "a81f0c2be7d94f6035ab.session"),
            ("TOKEN_PROD", "MTk4NjIy.Cl2FMQ.ZnCjm1XVW7vRze"),
        ] {
            let shown = redact(&format!("{name}={value}")).into_owned();
            assert!(!shown.contains(value) && shown.contains("‹secret:"), "{shown}");
        }
    }

    #[test]
    fn redacted_records_stay_valid_json() {
        let value = unique("jsonV7");
        let doc = serde_json::json!({"cmd": format!("echo \"API_TOKEN={value}\"\nAPI_SECRET={}\\", unique("tailV7")), "n": 1});
        for text in [serde_json::to_string_pretty(&doc).unwrap(), format!("{doc}\n{doc}\n")] {
            let out = redact_persisted(&text);
            assert!(!out.contains(&value), "{out}");
            for line in if text.starts_with("{\n") { vec![out.as_ref()] } else { out.lines().collect() } {
                let parsed: Value = serde_json::from_str(line).unwrap_or_else(|e| panic!("{e}: {line}"));
                assert!(parsed["cmd"].as_str().unwrap().contains("‹secret:API_TOKEN"));
            }
        }
        let pem = format!("-----BEGIN PRIVATE KEY-----\n{}\n{}\n-----END PRIVATE KEY-----\n", unique("MIIEvQIBADANBgkqhkiG9w0BAQEFAASC"), unique("BKcwggSjAgEAAoIBAQC7"));
        let shown = redact(&pem);
        assert!(!shown.contains("MIIEvQIBADANBgkqhkiG9w0BAQEFAASC") && shown.contains("-----BEGIN PRIVATE KEY-----"), "{shown}");
        assert_eq!(rehydrate(&shown), pem);
    }
}
