//! Provider readiness: one place that decides whether the configured provider
//! can work, and what to tell the user when it cannot. Shared by the welcome
//! box, `/doctor`, and `meccha doctor`.

use crate::config::ProviderConfig;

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

    /// The empty composer's placeholder. Sending a prompt opens `/provider`
    /// first, so either way works.
    pub fn placeholder(&self) -> String {
        match self {
            ProviderProblem::NotConfigured => {
                "Type /provider to connect a model, or ask anything to start".to_string()
            }
            ProviderProblem::MissingKey { .. } => {
                "Type /provider to add an API key, or ask anything to start".to_string()
            }
        }
    }

    /// A shorter placeholder for narrow terminals.
    pub fn placeholder_short(&self) -> String {
        match self {
            ProviderProblem::NotConfigured => "/provider to connect a model".to_string(),
            ProviderProblem::MissingKey { .. } => "/provider to add an API key".to_string(),
        }
    }

    /// The next step inside Meccha (welcome box, `/doctor`).
    pub fn repl_step(&self) -> String {
        match self {
            ProviderProblem::NotConfigured => "/provider to connect one".to_string(),
            ProviderProblem::MissingKey { env: Some(env) } => format!("/provider to add one, or {} {env}", if cfg!(windows) { "set" } else { "export" }),
            ProviderProblem::MissingKey { env: None } => "/provider to add one".to_string(),
        }
    }

    /// The next step, as a short command line.
    pub fn next_step(&self) -> String {
        match self {
            ProviderProblem::NotConfigured => {
                format!("{} ANTHROPIC_API_KEY, or run meccha config set-provider", if cfg!(windows) { "set" } else { "export" })
            }
            ProviderProblem::MissingKey { env: Some(env) } if cfg!(windows) => format!("$env:{env} = \"…\""),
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
/// self-hosted servers (of either protocol) often run keyless, so a missing
/// key is only known to be a problem for the built-in default or a hosted
/// API; anywhere else the server's own answer (401/403) says so.
pub fn provider_problem(cfg: &ProviderConfig, source: &str) -> Option<ProviderProblem> {
    if cfg.resolved_api_key().is_some() || !auth_required(cfg) {
        return None;
    }
    if source == "built-in" {
        return Some(ProviderProblem::NotConfigured);
    }
    if is_hosted_api(&cfg.base_url) {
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

/// Hint under a failed provider check inside Meccha (`/doctor`, `/model`).
pub fn repl_provider_hint(message: &str) -> String {
    let m = message.to_ascii_lowercase();
    if m.contains("401") || m.contains("403") || m.contains("auth") || m.contains("api key") || m.contains("api-key") {
        return "Check the API key · /provider to change it".to_string();
    }
    if m.contains("http 404") || m.contains("not found") {
        return "Check the server address (OpenAI-compatible ones usually end in /v1) · /provider to change it".to_string();
    }
    "Start the server, or /provider to use another".to_string()
}

/// Hint under a failed provider check, naming the variable the configured
/// provider reads its key from.
pub fn provider_hint(message: &str, source: &str, cfg: &ProviderConfig) -> String {
    let env = cfg.key_env_name();
    if source == "built-in" {
        let env = env.unwrap_or_else(|| "ANTHROPIC_API_KEY".to_string());
        return format!("No provider is configured. Export {env}, or set one with:\nmeccha config set-provider --base-url <URL> --model <MODEL>");
    }
    let m = message.to_ascii_lowercase();
    if m.contains("401") || m.contains("403") || m.contains("auth") || m.contains("api key") || m.contains("api-key") {
        let have_key = cfg.resolved_api_key().is_some();
        return match (env, have_key) {
            (Some(env), true) => format!("The provider rejected the key in {env}. Check it, or use another with:\nmeccha config set-provider --api-key-env <VAR>"),
            (Some(env), false) => format!("Export {env}=…, or set the key's variable with:\nmeccha config set-provider --api-key-env <VAR>"),
            (None, _) => "The provider rejected the key in the config file. Check it, or change it with:\nmeccha config set-provider --api-key-env <VAR>".to_string(),
        };
    }
    if m.contains("http 404") {
        return "Check the base URL; OpenAI-compatible servers usually end in /v1".to_string();
    }
    "Start the server, or point Meccha elsewhere with:\nmeccha config set-provider --base-url <URL>".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Protocol;

    fn cfg() -> ProviderConfig {
        ProviderConfig {
            api_key_env: Some("MECCHA_TEST_UNSET_KEY_VAR".into()),
            ..ProviderConfig::default()
        }
    }

    #[test]
    fn key_hints_name_the_providers_variable() {
        let openai = ProviderConfig {
            protocol: Protocol::Openai,
            base_url: "https://api.openai.com/v1".into(),
            api_key_env: None,
            ..ProviderConfig::default()
        };
        let hint = provider_hint("HTTP 401: Incorrect API key", "config", &openai);
        assert!(hint.starts_with("Export OPENAI_API_KEY=…"), "{hint}");
        assert!(!hint.contains("ANTHROPIC"), "{hint}");
        let custom = ProviderConfig { api_key_env: Some("MY_GATEWAY_KEY".into()), ..openai.clone() };
        assert!(provider_hint("HTTP 401", "config", &custom).contains("MY_GATEWAY_KEY"));
        let inline = ProviderConfig { api_key: Some("sk-x".into()), ..openai };
        assert!(provider_hint("HTTP 401", "config", &inline).contains("rejected the key in the config file"));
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
        assert_eq!(provider_problem(&c, "config"), None, "a keyless proxy may be fine");
        c.base_url = "https://api.anthropic.com".into();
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
