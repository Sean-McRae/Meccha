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

    fn sent(tools: &[ToolDef], plan: &SessionPlan) -> Vec<ToolDef> {
        registry::offered_defs(tools.to_vec(), &none().resolve("m"), &plan.tier.spec, &Default::default(), false, true)
    }

    /// Whatever the window: the same words and the same tools, all of them.
    #[test]
    fn every_window_gets_the_whole_prompt_and_every_tool() {
        for window in [200_000, 1_000_000] {
            let start = plan(&client(window), "m", None, &prompt(), &tools(), &none());
            assert_eq!(start.plan.tier.name(), "core");
            assert!(start.system_prompt.contains("# Durable memory") && start.system_prompt.contains("make them in the same reply"));
            assert_eq!(start.plan.window, window);
            assert!(start.plan.defers("NotebookEdit") && !start.plan.defers("Read") && !start.plan.defers("WebFetch"));
            let names: Vec<String> = sent(&tools(), &start.plan).into_iter().map(|d| d.name).collect();
            assert_eq!(names, tools().into_iter().map(|d| d.name).collect::<Vec<_>>());
        }
        // The output budget follows the profile, within half the window.
        assert!(plan(&client(40_000), "m", None, &prompt(), &tools(), &none()).max_tokens as usize <= 20_000);
        assert_eq!(plan(&client(40_000), "m", Some(1234), &prompt(), &tools(), &none()).max_tokens, 1234);
        // A set the user chose wins.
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
    fn a_heavy_tool_nobody_knew_costs_one_line_until_it_is_used() {
        let mut tools = crate::tools::builtin_tool_defs();
        tools.extend(heavy_tools());
        let plan = fit(client(200_000).models.resolve("m"), 200_000, 1.0, "You are a test agent.", &tools, &none().resolve("m")).0;
        let list = sent(&tools, &plan);
        let cost: Vec<(usize, &str)> = list.iter().map(|d| (tier::tool_tokens(d), d.name.as_str())).collect();
        eprintln!("{} tools, {} tokens: {cost:?}", list.len(), plan.tier.tool_tokens);
        assert_eq!(list.len(), tools.len(), "every tool stands there");
        for core in ["Read", "Write", "Edit", "Bash", "WebSearch", "WebFetch", "ToolSearch", "Browser"] {
            assert!(!plan.tier.defers(core), "{core}");
        }
        for one_line in ["HeavyBrowser", "CodeRun", "Terminal", "Agent", "Skill"] {
            let (tokens, _) = cost.iter().find(|(_, n)| *n == one_line).unwrap();
            assert!(plan.tier.defers(one_line) && *tokens < 200, "{one_line}: {tokens}");
        }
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
