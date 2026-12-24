//! Session start: probe the server (passive, cached), resolve the main
//! model's profile once, size the output budget, and choose the prompt and
//! tool tier by measuring the fixed prefix against the window. Everything
//! decided here stays fixed for the session, so the prefix the server
//! caches never changes under it.

use super::{tier, SessionPlan};
use crate::provider::{ProviderClient, ToolDef};
use std::sync::Arc;

/// What a session runs with.
pub struct SessionStart {
    pub plan: Arc<SessionPlan>,
    pub max_tokens: u32,
    /// The system prompt at the chosen tier (sections dropped, the tool
    /// note added).
    pub system_prompt: String,
    pub server_version: Option<String>,
}

/// Tools a tier leaves out (named, heavy, or not in its core), and only
/// when ToolSearch is there to load them.
pub fn deferred(tools: &[ToolDef], spec: &tier::TierSpec) -> Vec<String> {
    if !tools.iter().any(|t| t.name == "ToolSearch") {
        return Vec::new();
    }
    tools.iter().filter(|t| spec.defers(t)).map(|t| t.name.clone()).collect()
}

/// The prompt at a tier: sections dropped, the tool-call note appended.
pub fn tier_prompt(system_prompt: &str, spec: &tier::TierSpec, deferred: &[String], parallel: bool) -> String {
    let mut prompt = tier::apply_to_prompt(system_prompt, spec);
    let addendum = tier::addendum(deferred, parallel);
    if !addendum.is_empty() {
        prompt = prompt.trim_end().to_string();
        prompt.push('\n');
        prompt.push_str(&addendum);
    }
    prompt
}

/// The prefix tokens of a tier: prompt plus the tool schemas it sends.
pub fn measure(system_prompt: &str, tools: &[ToolDef], spec: &tier::TierSpec, parallel: bool, ratio: f64) -> usize {
    let deferred = deferred(tools, spec);
    let prompt = tier_prompt(system_prompt, spec, &deferred, parallel);
    let tool_tokens: usize = tools.iter().filter(|t| !deferred.contains(&t.name)).map(|t| tier::tool_tokens(&spec.shape(t.clone()))).sum();
    ((prompt.len().div_ceil(4) + tool_tokens) as f64 * ratio).ceil() as usize
}

/// The plan for `window`: the largest tier whose prefix fits the profile's
/// budget, the tools it defers, and the system prompt at that tier.
pub fn fit(resolved: std::sync::Arc<super::Resolved>, window: usize, ratio: f64, system_prompt: &str, tools: &[ToolDef]) -> (SessionPlan, String) {
    let parallel = resolved.profile.request.parallel_tool_calls != Some(false);
    let mut plan = SessionPlan::build(resolved, window, |spec| measure(system_prompt, tools, spec, parallel, ratio));
    plan.tier.deferred = deferred(tools, &plan.tier.spec);
    let prompt = tier_prompt(system_prompt, &plan.tier.spec, &plan.tier.deferred, parallel);
    (plan, prompt)
}

/// Probe the server for this session (cached for a few minutes; off with
/// `MECCHA_MODEL_PROBE=0`).
pub async fn probe(provider: &ProviderClient, model: &str) -> Option<String> {
    let report = provider.start_session(model, false).await?;
    report.server_version.clone()
}

/// Fix the session's plan. `explicit_max_tokens` is the CLI's or the
/// config's output budget, when set; otherwise the profile's.
pub fn plan(provider: &ProviderClient, model: &str, explicit_max_tokens: Option<u32>, system_prompt: &str, tools: &[ToolDef]) -> SessionStart {
    let resolved = provider.models.resolve(model);
    let window = provider.models.window(model);
    let ratio = provider.models.token_ratio(model);
    let (plan, system_prompt) = fit(resolved.clone(), window, ratio, system_prompt, tools);
    let max_tokens = explicit_max_tokens.filter(|m| *m > 0).unwrap_or_else(|| resolved.profile.limits.output_budget()).max(1);
    let server_version = provider.models.probe_report().and_then(|p| p.server_version.clone());
    SessionStart { plan: Arc::new(plan), max_tokens, system_prompt, server_version }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Protocol, ProviderConfig};
    use serde_json::json;

    fn tools() -> Vec<ToolDef> {
        let schema = json!({"type": "object", "properties": {"x": {"type": "string", "description": "a long parameter description ".repeat(20)}}});
        ["Read", "Bash", "ToolSearch", "NotebookEdit", "TaskCreate", "WebFetch", "Agent"]
            .iter()
            .map(|n| ToolDef::new(n, &format!("{n} does a thing. Then a long explanation follows {}", "and more ".repeat(200)), schema.clone()))
            .collect()
    }

    fn prompt() -> String {
        format!("You are Meccha.\n\n# How to work\nWork well.\n\n# Durable memory\n{}\n\n# Environment\ncwd", "remember things ".repeat(2000))
    }

    fn client(window: usize) -> ProviderClient {
        ProviderClient::new(ProviderConfig {
            protocol: Protocol::Openai,
            base_url: "http://10.0.0.9:8080".into(),
            auth: Some("none".into()),
            context_window: window,
            ..ProviderConfig::default()
        })
        .unwrap()
    }

    #[test]
    fn a_large_window_keeps_the_full_prefix() {
        let start = plan(&client(1_000_000), "m", None, &prompt(), &tools());
        assert_eq!(start.plan.tier.name(), "full");
        assert!(start.system_prompt.contains("# Durable memory"));
        assert!(start.system_prompt.contains("make them in the same reply"));
        assert_eq!(start.plan.window, 1_000_000);
    }

    #[test]
    fn a_small_window_gets_a_leaner_prefix_with_tools_on_demand() {
        let start = plan(&client(40_000), "m", None, &prompt(), &tools());
        assert_eq!(start.plan.tier.name(), "lean");
        assert!(!start.system_prompt.contains("# Durable memory"));
        assert!(start.system_prompt.contains("# How to work") && start.system_prompt.contains("# Environment"));
        assert!(start.system_prompt.contains("These tools load on demand: NotebookEdit, TaskCreate, WebFetch, Agent."), "{}", start.system_prompt);
        assert!(start.plan.defers("WebFetch") && !start.plan.defers("Read"));
        let measured = &start.plan.tier.measured;
        assert!(measured[0].1 > measured[1].1 && measured[1].1 > measured[2].1, "{measured:?}");
        // The output budget follows the profile, within half the window.
        assert!(start.max_tokens as usize <= 20_000);
        assert_eq!(plan(&client(40_000), "m", Some(1234), &prompt(), &tools()).max_tokens, 1234);
    }

    /// Shaped like tools other modules add (a browser with many actions, a
    /// code runner); the table has never heard their names.
    fn heavy_tools() -> Vec<ToolDef> {
        let actions: serde_json::Map<String, serde_json::Value> = (0..24)
            .map(|i| {
                let action = json!({"type": "object", "description": "what this action does and when to use it ".repeat(6), "properties": {"selector": {"type": "string", "description": "a CSS selector or a ref from the last snapshot"}}});
                (format!("action_{i}"), action)
            })
            .collect();
        vec![
            ToolDef::new("Browser", &format!("Drive a real browser. {}", "Explains an action. ".repeat(150)), json!({"type": "object", "properties": actions})),
            ToolDef::new(
                "CodeRun",
                &format!("Run code in a sandbox. {}", "More detail. ".repeat(100)),
                json!({"type": "object", "properties": {"language": {"type": "string", "enum": ["python", "js", "rust"]}, "code": {"type": "string", "description": "the code ".repeat(30)}}}),
            ),
        ]
    }

    #[test]
    fn an_8k_window_keeps_the_prefix_under_its_budget_with_every_tool_registered() {
        let mut tools = crate::tools::builtin_tool_defs();
        tools.extend(heavy_tools());
        let (plan, prompt) = fit(client(8_000).models.resolve("m"), 8_000, 1.0, "You are a test agent.", &tools);
        let tier = &plan.tier;
        assert_eq!(tier.budget_tokens, 1_200, "15% of the window");
        assert!(tier.prefix_tokens <= tier.budget_tokens, "{} tokens at {}: {:?}", tier.prefix_tokens, tier.name(), tier.measured);
        assert!(tier.defers("Browser") && tier.defers("CodeRun") && tier.defers("WebFetch"), "{:?}", tier.deferred);
        for core in ["Read", "Write", "Edit", "Bash", "Glob", "Grep", "ToolSearch"] {
            assert!(!tier.defers(core), "{core} stays");
        }
        assert!(prompt.contains("Browser") && prompt.contains("select:Name"), "{prompt}");
        // A wide window sends everything; a middling one leaves the heavy
        // ones to ToolSearch by size alone.
        let (wide, _) = fit(client(400_000).models.resolve("m"), 400_000, 1.0, "You are a test agent.", &tools);
        assert_eq!(wide.tier.name(), "full");
        assert!(wide.tier.deferred.is_empty());
        let (middle, _) = fit(client(48_000).models.resolve("m"), 48_000, 1.0, "You are a test agent.", &tools);
        assert!(middle.tier.defers("Browser") && !middle.tier.defers("Read"), "{}: {:?}", middle.tier.name(), middle.tier.deferred);
        assert!(middle.tier.prefix_tokens <= middle.tier.budget_tokens, "{:?}", middle.tier.measured);
    }

    #[test]
    fn nothing_is_deferred_without_toolsearch() {
        let mut tools = tools();
        tools.retain(|t| t.name != "ToolSearch");
        let start = plan(&client(40_000), "m", None, &prompt(), &tools);
        assert!(!start.system_prompt.contains("load on demand"));
        assert!(deferred(&tools, &start.plan.tier.spec).is_empty());
    }
}
