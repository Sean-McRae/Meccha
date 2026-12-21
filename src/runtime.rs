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
    pub loaded: LoadedContext,
    pub system_prompt: String,
    pub permissions: Arc<PermissionEngine>,
    pub hooks: Arc<HookEngine>,
    pub mcp: Arc<McpManager>,
    pub agents: BTreeMap<String, AgentDef>,
    pub auto_verify: bool,
    pub verbose: bool,
    pub interactive: bool,
    pub max_turns: usize,
    pub max_total_tokens: Option<u64>,
    pub max_budget_usd: Option<f64>,
    pub app_config: AppConfigFile,
    pub session_start_context: Option<String>,
    pub add_dirs: Vec<PathBuf>,
    pub initial_permission_mode: crate::config::PermissionMode,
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

    pub fn skill(&self, name: &str) -> Option<&Skill> {
        self.loaded.skills.get(name)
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
