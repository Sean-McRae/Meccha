//! Provider readiness: one place that decides whether the configured provider
//! can work, and what to tell the user when it cannot. Shared by the welcome
//! box, `/doctor`, and `meccha doctor`.

use crate::config::{ProviderConfig, Protocol};

/// Why the configured provider cannot be used as-is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProviderProblem {
    /// Nothing configured: built-in defaults and no API key.
    NotConfigured,
    /// A hosted API that needs a key, but none is set.
    MissingKey { env: Option<String> },
}

impl ProviderProblem {
    /// One line for the welcome box and doctor: what is wrong.
    pub fn summary(&self) -> String {
        match self {
            ProviderProblem::NotConfigured => "No provider configured".to_string(),
            ProviderProblem::MissingKey { env: Some(env) } => format!("No API key · {env} is not set"),
            ProviderProblem::MissingKey { env: None } => "No API key configured".to_string(),
        }
    }

    /// The empty composer's placeholder: what to do before the first prompt.
    pub fn placeholder(&self) -> String {
        match self {
            ProviderProblem::NotConfigured => {
                "Set ANTHROPIC_API_KEY or run meccha config set-provider to start".to_string()
            }
            ProviderProblem::MissingKey { env: Some(env) } => format!("Set {env} to start"),
            ProviderProblem::MissingKey { env: None } => {
                "Run meccha config set-provider --api-key-env <VAR> to start".to_string()
            }
        }
    }

    /// A shorter placeholder for narrow terminals.
    pub fn placeholder_short(&self) -> String {
        match self {
            ProviderProblem::NotConfigured => "Set ANTHROPIC_API_KEY to start".to_string(),
            ProviderProblem::MissingKey { env: Some(env) } => format!("Set {env} to start"),
            ProviderProblem::MissingKey { env: None } => "Set an API key to start".to_string(),
        }
    }

    /// The next step, as a short command line.
    pub fn next_step(&self) -> String {
        match self {
            ProviderProblem::NotConfigured => {
                "export ANTHROPIC_API_KEY, or run meccha config set-provider".to_string()
            }
            ProviderProblem::MissingKey { env: Some(env) } => format!("export {env}=…"),
            ProviderProblem::MissingKey { env: None } => {
                "meccha config set-provider --api-key-env <VAR>".to_string()
            }
        }
    }
}

/// True when the provider sends an auth header (auth is not `none`).
pub fn auth_required(cfg: &ProviderConfig) -> bool {
    !cfg.auth.as_deref().map(|a| a.eq_ignore_ascii_case("none")).unwrap_or(false)
}

/// Hosted APIs that always reject unauthenticated requests.
fn is_hosted_api(base_url: &str) -> bool {
    let url = base_url.to_ascii_lowercase();
    url.contains("api.anthropic.com") || url.contains("api.openai.com")
}

/// The problem that would make the first request fail, if any. Local and
/// self-hosted servers often run keyless, so a missing key is only a problem
/// for the built-in default, the Anthropic protocol, or a hosted API.
pub fn provider_problem(cfg: &ProviderConfig, source: &str) -> Option<ProviderProblem> {
    if cfg.resolved_api_key().is_some() || !auth_required(cfg) {
        return None;
    }
    if source == "built-in" {
        return Some(ProviderProblem::NotConfigured);
    }
    if cfg.protocol == Protocol::Anthropic || is_hosted_api(&cfg.base_url) {
        return Some(ProviderProblem::MissingKey { env: cfg.api_key_env.clone() });
    }
    None
}

/// `auth` value for doctor rows: (ok, text).
pub fn auth_status(cfg: &ProviderConfig, source: &str) -> (bool, String) {
    if cfg.resolved_api_key().is_some() {
        return (true, "API key set".to_string());
    }
    if !auth_required(cfg) {
        return (true, "none (keyless server)".to_string());
    }
    match provider_problem(cfg, source) {
        Some(_) => (false, "no API key".to_string()),
        None => (true, "no key · server may not need one".to_string()),
    }
}

/// The model id to show, or `None` for the placeholder `default`, which is
/// not a real model id.
pub fn shown_model(model: &str) -> Option<&str> {
    let model = model.trim();
    (!model.is_empty() && model != "default").then_some(model)
}

/// Hint under a failed provider check.
pub fn provider_hint(message: &str, source: &str) -> String {
    if source == "built-in" {
        return "No provider is configured. Export ANTHROPIC_API_KEY, or set one with:\nmeccha config set-provider --base-url <URL> --model <MODEL>".to_string();
    }
    let m = message.to_ascii_lowercase();
    if m.contains("401") || m.contains("403") || m.contains("auth") || m.contains("api key") || m.contains("api-key") {
        return "Set an API key with:\nmeccha config set-provider --api-key-env <VAR>".to_string();
    }
    if m.contains("http 404") {
        return "Check the base URL; OpenAI-compatible servers usually end in /v1".to_string();
    }
    "Start the server, or point Meccha elsewhere with:\nmeccha config set-provider --base-url <URL>".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> ProviderConfig {
        ProviderConfig {
            api_key_env: Some("MECCHA_TEST_UNSET_KEY_VAR".into()),
            ..ProviderConfig::default()
        }
    }

    #[test]
    fn built_in_without_key_is_not_configured() {
        assert_eq!(provider_problem(&cfg(), "built-in"), Some(ProviderProblem::NotConfigured));
        let (ok, text) = auth_status(&cfg(), "built-in");
        assert!(!ok);
        assert_eq!(text, "no API key");
    }

    #[test]
    fn keyless_servers_are_fine() {
        let mut c = cfg();
        c.auth = Some("none".into());
        assert_eq!(provider_problem(&c, "config"), None);
        assert!(auth_status(&c, "config").0);
        let mut c = cfg();
        c.protocol = Protocol::Openai;
        c.base_url = "http://localhost:11434/v1".into();
        assert_eq!(provider_problem(&c, "config"), None);
    }

    #[test]
    fn anthropic_without_key_is_missing_key() {
        let mut c = cfg();
        c.base_url = "http://proxy:8080".into();
        assert!(matches!(provider_problem(&c, "config"), Some(ProviderProblem::MissingKey { .. })));
        c.api_key = Some("sk".into());
        assert_eq!(provider_problem(&c, "config"), None);
    }

    #[test]
    fn default_model_is_hidden() {
        assert_eq!(shown_model("default"), None);
        assert_eq!(shown_model("claude-x"), Some("claude-x"));
    }
}
