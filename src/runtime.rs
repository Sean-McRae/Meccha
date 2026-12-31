//! Shared runtime state used by the agent loop and tools.

use crate::config::{AppConfigFile, ProviderConfig, ResolvedProvider};
use crate::context::{AgentDef, LoadedContext, Skill};
use crate::hooks::HookEngine;
use crate::mcp::McpManager;
use crate::permissions::PermissionEngine;
use crate::provider::ProviderClient;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

pub struct Runtime {
    pub provider: ProviderClient,
    pub provider_source: String,
    pub server_version: Option<String>,
    pub model: String,
    pub small_model: Option<String>,
    pub fallback_model: Option<String>,
    pub max_tokens: u32,
    pub context_window: usize,
    pub cwd: PathBuf,
    pub config_dir: PathBuf,
    /// What the start found; what there is now is `now()`.
    pub loaded: LoadedContext,
    pub abilities: Arc<crate::abilities::Abilities>,
    pub system_prompt: String,
    pub permissions: Arc<PermissionEngine>,
    pub hooks: Arc<HookEngine>,
    pub mcp: Arc<McpManager>,
    pub agents: BTreeMap<String, AgentDef>,
    pub auto_verify: bool,
    pub verbose: bool,
    pub interactive: bool,
    /// Nobody is watching: a headless run or a daemon mission. Questions are
    /// not answered and approvals cannot be given (the missions layer reads
    /// this for question deadlines; the `Wait` tool is offered only here).
    pub unattended: bool,
    pub max_turns: usize,
    pub max_total_tokens: Option<u64>,
    pub max_budget_usd: Option<f64>,
    pub app_config: AppConfigFile,
    pub session_start_context: Option<String>,
    pub add_dirs: Vec<PathBuf>,
    pub initial_permission_mode: crate::config::PermissionMode,
    /// The model adaptivity fixed at session start: profile, tier, window,
    /// effort (see `crate::models`).
    pub plan: Arc<crate::models::SessionPlan>,
}

impl Runtime {
    pub fn model_for(&self, requested: Option<&str>) -> String {
        match requested {
            Some("small") | Some("fast") => self
                .small_model
                .clone()
                .unwrap_or_else(|| self.model.clone()),
            Some("inherit") | Some("default") | None => self.model.clone(),
            Some(other) if !other.trim().is_empty() => other.to_string(),
            _ => self.model.clone(),
        }
    }

    /// The context window now: the session's, lowered by what an overflow
    /// or a silently truncated prompt showed the server really holds.
    pub fn window(&self) -> usize {
        self.window_for(&self.model)
    }

    /// The window of the model in use now, which `/model` or a fallback may
    /// have changed since the session started.
    pub fn window_for(&self, model: &str) -> usize {
        let models = &self.provider.models;
        if model != self.model || models.asked_again(model) {
            return models.window(model);
        }
        match models.learned_window(model) {
            Some(learned) => self.context_window.min(learned).max(1_024),
            // A fallback guess grows when the server proves a larger prompt,
            // never above an explicit smaller session window.
            None => self.context_window.max(models.proven_capacity(model).unwrap_or(0)).max(1_024),
        }
    }

    /// Characters one result may take when the model asked for that much: a
    /// tenth of the window, however large it is.
    pub fn asked_output_limit(&self) -> usize {
        self.inline_output_limit().max(self.window().saturating_mul(4) / 10)
    }

    /// How much tool output goes into the conversation inline: a share of
    /// the window, smaller on a slow model (each token costs it time).
    pub fn inline_output_limit(&self) -> usize {
        let limit = crate::compaction::inline_output_limit(self.window());
        ((limit as f64) * self.plan.inline_output_factor.clamp(0.1, 1.0)) as usize
    }

    /// This runtime planned for the window its server states, once asked.
    pub fn at_probed_window(mut self) -> Runtime {
        self.context_window = self.provider.models.window(&self.model);
        self
    }

    /// This runtime as `start` plans it.
    pub fn planned(&self, start: crate::models::session::SessionStart) -> Runtime {
        Runtime {
            server_version: start.server_version,
            max_tokens: start.max_tokens,
            context_window: start.plan.window,
            system_prompt: start.system_prompt,
            plan: start.plan,
            ..self.with_cwd(self.cwd.clone(), Vec::new())
        }
    }

    /// A copy of this runtime talking to another provider (`/provider`).
    /// Everything else (context, hooks, MCP, permissions) is shared; running
    /// subagents keep the runtime they started with.
    pub fn with_provider(&self, config: ProviderConfig, source: &str) -> anyhow::Result<Runtime> {
        let provider = ProviderClient::new(config.clone())?;
        // No probe here (this is synchronous): the profile from the table
        // and the config; the tier stays the session's.
        let resolved = provider.models.resolve(&config.model);
        let window = provider.models.window(&config.model);
        let max_tokens = if config.max_tokens > 0 { config.max_tokens } else { resolved.profile.limits.output_budget() };
        let plan = crate::models::SessionPlan {
            profile: resolved.clone(),
            window,
            effort: resolved.profile.effort.default,
            ..(*self.plan).clone()
        };
        Ok(Runtime {
            provider,
            provider_source: source.to_string(),
            server_version: None,
            model: config.model.clone(),
            small_model: config.small_model.clone(),
            fallback_model: self.fallback_model.clone(),
            max_tokens: max_tokens.max(1),
            context_window: window,
            cwd: self.cwd.clone(),
            config_dir: self.config_dir.clone(),
            loaded: self.loaded.clone(),
            abilities: self.abilities.clone(),
            system_prompt: self.system_prompt.clone(),
            permissions: self.permissions.clone(),
            hooks: self.hooks.clone(),
            mcp: self.mcp.clone(),
            agents: self.agents.clone(),
            auto_verify: self.auto_verify,
            verbose: self.verbose,
            interactive: self.interactive,
            unattended: self.unattended,
            max_turns: self.max_turns,
            max_total_tokens: self.max_total_tokens,
            max_budget_usd: self.max_budget_usd,
            app_config: self.app_config.clone(),
            session_start_context: self.session_start_context.clone(),
            add_dirs: self.add_dirs.clone(),
            initial_permission_mode: self.initial_permission_mode,
            plan: Arc::new(plan),
        })
    }

    /// A copy of this runtime working in `cwd` (an organization worker's
    /// worktree) with `extra_agents` added to the agent definitions.
    pub fn with_cwd(&self, cwd: PathBuf, extra_agents: Vec<AgentDef>) -> Runtime {
        let mut agents = self.agents.clone();
        for def in extra_agents {
            agents.entry(def.name.clone()).or_insert(def);
        }
        Runtime {
            provider: self.provider.duplicate(),
            provider_source: self.provider_source.clone(),
            server_version: self.server_version.clone(),
            model: self.model.clone(),
            small_model: self.small_model.clone(),
            fallback_model: self.fallback_model.clone(),
            max_tokens: self.max_tokens,
            context_window: self.context_window,
            cwd,
            config_dir: self.config_dir.clone(),
            loaded: self.loaded.clone(),
            abilities: self.abilities.clone(),
            system_prompt: self.system_prompt.clone(),
            permissions: self.permissions.clone(),
            hooks: self.hooks.clone(),
            mcp: self.mcp.clone(),
            agents,
            auto_verify: self.auto_verify,
            verbose: self.verbose,
            interactive: self.interactive,
            unattended: self.unattended,
            max_turns: self.max_turns,
            max_total_tokens: self.max_total_tokens,
            max_budget_usd: self.max_budget_usd,
            app_config: self.app_config.clone(),
            session_start_context: self.session_start_context.clone(),
            add_dirs: self.add_dirs.clone(),
            initial_permission_mode: self.initial_permission_mode,
            plan: self.plan.clone(),
        }
    }

    /// The skill `name` means: its own name, `plugin:skill`, a part of a
    /// name that fits only one.
    pub fn find_skill(&self, name: &str) -> Option<Skill> {
        match crate::skill_names::find(self, name) {
            crate::skill_names::Hit::Skill(skill) => Some(*skill),
            _ => None,
        }
    }

    pub fn provider_summary(&self, config: &ProviderConfig) -> serde_json::Value {
        let mut summary = config.public_summary();
        summary["source"] = serde_json::json!(self.provider_source);
        if let Some(version) = &self.server_version {
            summary["server_version"] = serde_json::json!(version);
        }
        summary
    }
}

pub fn resolved_provider_summary(resolved: &ResolvedProvider) -> serde_json::Value {
    let mut summary = resolved.config.public_summary();
    summary["source"] = serde_json::json!(resolved.source);
    summary
}
