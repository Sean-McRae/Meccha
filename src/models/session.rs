//! Session start: probe the server (passive, cached), resolve the main
//! model's profile once, size the output budget, and choose the prompt and
//! tool tier by measuring the fixed prefix against the window. Everything
//! decided here stays fixed for the session, so the prefix the server
//! caches never changes under it.

use super::{tier, SessionPlan};
use crate::provider::{ProviderClient, ToolDef};
use crate::tools::registry::{self, Profile, ToolSettings};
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

/// The tools known at session start that the tier (under `profile`)
/// leaves to ToolSearch, and only when ToolSearch is there to load them:
/// the same rule [`registry::offered_defs`] applies to every request.
pub fn deferred(tools: &[ToolDef], profile: &Profile, spec: &tier::TierSpec) -> Vec<String> {
    if !tools.iter().any(|t| t.name == "ToolSearch") {
        return Vec::new();
    }
    let mcp = tools.iter().filter(|t| t.name.starts_with("mcp__")).count();
    tools.iter().filter(|t| profile.offered(&t.name) && profile.deferred(t, spec, mcp)).map(|t| t.name.clone()).collect()
}

/// The prompt at a tier: sections dropped, the tool-call note appended.
pub fn tier_prompt(system_prompt: &str, spec: &tier::TierSpec, parallel: bool) -> String {
    let mut prompt = tier::apply_to_prompt(system_prompt, spec);
    let addendum = tier::addendum(parallel);
    if !addendum.is_empty() {
        prompt = prompt.trim_end().to_string();
        prompt.push('\n');
        prompt.push_str(&addendum);
    }
    prompt
}

/// What a tier sends: the prompt plus the tool list exactly as the
/// registry builds it (shaped, with ToolSearch's catalog).
pub fn measure(system_prompt: &str, tools: &[ToolDef], profile: &Profile, spec: &tier::TierSpec, parallel: bool, ratio: f64) -> tier::Measure {
    let prompt = tier_prompt(system_prompt, spec, parallel);
    let can_search = tools.iter().any(|t| t.name == "ToolSearch");
    let sent = registry::offered_defs(tools.to_vec(), profile, spec, &Default::default(), false, can_search);
    let tool_tokens: usize = sent.iter().map(tier::tool_tokens).sum();
    let scale = |n: usize| (n as f64 * ratio).ceil() as usize;
    tier::Measure { prefix: scale(prompt.len().div_ceil(4) + tool_tokens), tools: scale(tool_tokens) }
}

/// The plan for `window`: the tier `profile` chose, else the largest whose
/// prefix and tools fit the profile's budgets; the tools it defers; and
/// the system prompt at that tier.
pub fn fit(resolved: Arc<super::Resolved>, window: usize, ratio: f64, system_prompt: &str, tools: &[ToolDef], profile: &Profile) -> (SessionPlan, String) {
    let parallel = resolved.profile.request.parallel_tool_calls != Some(false);
    let system_prompt = &crate::skill_list::fit(system_prompt, window);
    let mut plan = SessionPlan::build(resolved, window, profile.set.as_deref(), |spec| measure(system_prompt, tools, profile, spec, parallel, ratio));
    plan.tier.deferred = deferred(tools, profile, &plan.tier.spec);
    let prompt = tier_prompt(system_prompt, &plan.tier.spec, parallel);
    (plan, prompt)
}

/// Probe the server for this session (cached for a few minutes; off with
/// `MECCHA_MODEL_PROBE=0`).
pub async fn probe(provider: &ProviderClient, model: &str) -> Option<String> {
    let report = provider.start_session(model, false).await?;
    report.server_version.clone()
}

/// A session whose prompt is open while the server is still being asked about
/// itself: what its plan is made from once the answer is there, before the
/// first call.
#[derive(Clone)]
pub struct Opening {
    /// True when the server has answered, or will not.
    asked: tokio::sync::watch::Receiver<bool>,
    /// The output budget the command line sets.
    max_tokens: Option<u32>,
    /// Before a tier took anything out of it.
    system_prompt: String,
    tools: Vec<ToolDef>,
}

/// Ask the server about itself in the background; false when what it said a
/// short while ago is used.
pub fn ask(provider: &ProviderClient, model: &str) -> Option<tokio::sync::watch::Receiver<bool>> {
    let mode = std::env::var("MECCHA_MODEL_PROBE").unwrap_or_default();
    let (done, asked) = tokio::sync::watch::channel(false);
    let (provider, model) = (provider.duplicate(), model.to_string());
    if !mode.eq_ignore_ascii_case("refresh") {
        if let Some(mut report) = provider.remembered(&model) {
            provider.ask_again(&model, &report);
            provider.come_near();
            report.server_kind = provider.models.kind_for(Some(&report));
            provider.models.set_probe(report);
            return None;
        }
    }
    tokio::spawn(async move {
        provider.start_session(&model, false).await;
        let _ = done.send(true);
    });
    Some(asked)
}

impl Opening {
    pub fn new(asked: tokio::sync::watch::Receiver<bool>, max_tokens: Option<u32>, system_prompt: String, tools: Vec<ToolDef>) -> Opening {
        Opening { asked, max_tokens, system_prompt, tools }
    }

    /// Resolves when nothing more is to be waited for.
    pub fn answered(&self) -> impl std::future::Future<Output = ()> + Send + 'static {
        let mut asked = self.asked.clone();
        async move {
            let _ = asked.wait_for(|done| *done).await;
        }
    }

    pub fn is_answered(&self) -> bool {
        *self.asked.borrow()
    }

    pub fn plan(&self, provider: &ProviderClient, model: &str, tools: &ToolSettings) -> SessionStart {
        let budget = self.max_tokens.or(Some(provider.config.max_tokens)).filter(|m| *m > 0);
        plan(provider, model, budget, &self.system_prompt, &self.tools, tools)
    }
}

/// Fix the session's plan. `explicit_max_tokens` is the CLI's or the
/// config's output budget, when set; otherwise the profile's.
pub fn plan(provider: &ProviderClient, model: &str, explicit_max_tokens: Option<u32>, system_prompt: &str, tools: &[ToolDef], tool_settings: &ToolSettings) -> SessionStart {
    let resolved = provider.models.resolve(model);
    let window = provider.models.window(model);
    let ratio = provider.models.token_ratio(model);
    let profile = registry::profile_for(tool_settings, &provider.models, model);
    let (plan, system_prompt) = fit(resolved.clone(), window, ratio, system_prompt, tools, &profile);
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

    fn none() -> ToolSettings {
        ToolSettings::default()
    }

    fn search_description(tools: &[ToolDef], plan: &SessionPlan) -> String {
        let sent = registry::offered_defs(tools.to_vec(), &none().resolve("m"), &plan.tier.spec, &Default::default(), false, true);
        sent.into_iter().find(|d| d.name == "ToolSearch").map(|d| d.description).unwrap_or_default()
    }

    #[test]
    fn a_large_window_keeps_the_whole_prefix() {
        let start = plan(&client(1_000_000), "m", None, &prompt(), &tools(), &none());
        assert_eq!(start.plan.tier.name(), "wide", "the largest tier a window picks");
        assert!(start.system_prompt.contains("# Durable memory"));
        assert!(start.system_prompt.contains("make them in the same reply"));
        assert_eq!(start.plan.window, 1_000_000);
        // Only what is rarely used waits in ToolSearch.
        assert!(start.plan.defers("NotebookEdit") && start.plan.defers("TaskCreate"));
        assert!(["Read", "Bash", "WebFetch", "Agent"].iter().all(|n| !start.plan.defers(n)), "{:?}", start.plan.tier.deferred);
    }

    #[test]
    fn a_small_window_gets_a_leaner_prefix_with_tools_on_demand() {
        let start = plan(&client(40_000), "m", None, &prompt(), &tools(), &none());
        assert_eq!(start.plan.tier.name(), "lean");
        assert!(!start.system_prompt.contains("# Durable memory"));
        assert!(start.system_prompt.contains("# How to work") && start.system_prompt.contains("# Environment"));
        // The lean core stays; the rest waits in ToolSearch's catalog.
        assert!(start.plan.defers("NotebookEdit") && start.plan.defers("TaskCreate"), "{:?}", start.plan.tier.deferred);
        assert!(!start.plan.defers("Read") && !start.plan.defers("WebFetch") && !start.plan.defers("Agent"));
        let catalog = search_description(&tools(), &start.plan);
        assert!(catalog.contains("NotebookEdit — NotebookEdit does a thing.") && !catalog.contains("Read —"), "{catalog}");
        let measured = &start.plan.tier.measured;
        assert!(measured[1].1 >= measured[2].1 && measured[2].1 > measured[4].1 && measured[4].1 > measured[5].1, "{measured:?}");
        // The output budget follows the profile, within half the window.
        assert!(start.max_tokens as usize <= 20_000);
        assert_eq!(plan(&client(40_000), "m", Some(1234), &prompt(), &tools(), &none()).max_tokens, 1234);
        // A set the user chose wins over the window.
        let chosen: ToolSettings = serde_json::from_value(json!({"defaultSet": "full"})).unwrap();
        let forced = plan(&client(40_000), "m", None, &prompt(), &tools(), &chosen);
        assert!(forced.plan.tier.forced && forced.plan.tier.name() == "full");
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
            ToolDef::new("HeavyBrowser", &format!("Drive a real browser. {}", "Explains an action. ".repeat(150)), json!({"type": "object", "properties": actions})),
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
        let fit_at = |window: usize| fit(client(window).models.resolve("m"), window, 1.0, "You are a test agent.", &tools, &none().resolve("m")).0;
        let plan = fit_at(8_000);
        let tier = &plan.tier;
        assert_eq!(tier.name(), "minimal");
        assert_eq!(tier.budget_tokens, 1_440, "18% of the window");
        assert!(tier.prefix_tokens <= tier.budget_tokens, "{} tokens at {}: {:?}", tier.prefix_tokens, tier.name(), tier.measured);
        for heavy in ["HeavyBrowser", "CodeRun", "Browser", "WebFetch", "Terminal", "Monitor"] {
            assert!(tier.defers(heavy), "{heavy}: {:?}", tier.deferred);
        }
        for core in ["Read", "Write", "Edit", "Bash", "Glob", "Grep", "ToolSearch"] {
            assert!(!tier.defers(core), "{core} stays");
        }
        let catalog = search_description(&tools, &plan);
        assert!(catalog.contains("HeavyBrowser") && catalog.contains("Terminal"), "{catalog}");
        // A wide window sends everything but the extension tools; a
        // middling one leaves the heavy ones to ToolSearch by size alone.
        let wide = fit_at(400_000);
        assert_eq!(wide.tier.name(), "wide");
        assert!(!wide.tier.defers("HeavyBrowser") && !wide.tier.defers("Browser") && !wide.tier.defers("Terminal") && wide.tier.defers("Monitor"), "{:?}", wide.tier.deferred);
        let middle = fit_at(48_000);
        assert!(middle.tier.defers("HeavyBrowser") && middle.tier.defers("Browser") && !middle.tier.defers("Read"), "{}: {:?}", middle.tier.name(), middle.tier.deferred);
        assert!(middle.tier.prefix_tokens <= middle.tier.budget_tokens, "{:?}", middle.tier.measured);
        assert!(middle.tier.tool_tokens <= middle.tier.tool_budget_tokens, "{} tool tokens", middle.tier.tool_tokens);
    }

    #[test]
    fn nothing_is_deferred_without_toolsearch() {
        let mut tools = tools();
        tools.retain(|t| t.name != "ToolSearch");
        let start = plan(&client(40_000), "m", None, &prompt(), &tools, &none());
        assert!(deferred(&tools, &none().resolve("m"), &start.plan.tier.spec).is_empty());
        assert!(start.plan.tier.deferred.is_empty());
    }
}
