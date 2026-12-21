//! Command-line interface definitions.

use crate::config::{PermissionMode, Protocol};
use crate::render::{InputFormat, OutputFormat};
use clap::{Args, Parser, Subcommand};
use std::path::PathBuf;

fn parse_protocol(value: &str) -> Result<Protocol, String> {
    value.parse::<Protocol>().map_err(|e| e.to_string())
}

fn parse_permission_mode(value: &str) -> Result<PermissionMode, String> {
    value.parse::<PermissionMode>().map_err(|e| e.to_string())
}

#[derive(Parser, Debug)]
#[command(
    name = "meccha",
    version,
    about = "Meccha — a local-first terminal coding agent",
    long_about = "Meccha is a local-first terminal coding agent with streaming tools, isolated subagents, hooks, MCP, skills, sessions, and provider-agnostic model access.",
    propagate_version = true,
    disable_help_subcommand = true
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<CliCommand>,

    /// Prompt to run. With no prompt, starts an interactive session (or reads piped stdin).
    #[arg(value_name = "PROMPT")]
    pub prompt: Vec<String>,

    /// Print mode: run non-interactively and exit.
    #[arg(short = 'p', long = "print")]
    pub print: bool,

    /// Output format for non-interactive runs.
    #[arg(long = "output-format", value_enum, default_value = "text")]
    pub output_format: OutputFormat,

    /// Input format for non-interactive runs.
    #[arg(long = "input-format", value_enum, default_value = "text")]
    pub input_format: InputFormat,

    /// Include streaming delta events in stream-json output.
    #[arg(long = "include-partial-messages")]
    pub include_partial: bool,

    /// Provider protocol: anthropic or openai.
    #[arg(global = true, long = "provider", visible_alias = "protocol", value_parser = parse_protocol)]
    pub protocol: Option<Protocol>,

    /// Provider API base URL (for example http://127.0.0.1:8731 or http://host:11434/v1).
    #[arg(global = true, long = "base-url")]
    pub base_url: Option<String>,

    /// Provider API key. Prefer --api-key-env or environment variables in shared shells.
    #[arg(global = true, long = "api-key", hide_env_values = true)]
    pub api_key: Option<String>,

    /// Model id.
    #[arg(global = true, long)]
    pub model: Option<String>,

    /// Small/fast model id for lightweight subagents.
    #[arg(global = true, long = "small-model")]
    pub small_model: Option<String>,

    /// Model to switch to if the primary model fails during a turn.
    #[arg(global = true, long = "fallback-model", visible_alias = "fallbackModel")]
    pub fallback_model: Option<String>,

    /// Maximum output tokens per model call.
    #[arg(global = true, long = "max-tokens")]
    pub max_tokens: Option<u32>,

    /// Permission mode: default, acceptEdits, plan, bypassPermissions, dontAsk.
    #[arg(global = true, long = "permission-mode", value_parser = parse_permission_mode)]
    pub permission_mode: Option<PermissionMode>,

    /// Skip all permission checks (dangerous; use only in trusted or isolated environments).
    #[arg(global = true, long = "dangerously-skip-permissions")]
    pub dangerously_skip_permissions: bool,

    /// Tools to allow without prompting (comma or space separated; repeatable). Example: "Bash(git *),Read".
    #[arg(global = true, long = "allowed-tools", visible_alias = "allowedTools", action = clap::ArgAction::Append)]
    pub allowed_tools: Vec<String>,

    /// Tools to deny (comma or space separated; repeatable).
    #[arg(global = true, long = "disallowed-tools", visible_alias = "disallowedTools", action = clap::ArgAction::Append)]
    pub disallowed_tools: Vec<String>,

    /// Restrict built-in tools to this list (comma or space separated).
    #[arg(global = true, long = "tools")]
    pub tools: Option<String>,

    /// Extra working directory that tools may access. Repeatable.
    #[arg(global = true, long = "add-dir", value_name = "DIR")]
    pub add_dirs: Vec<PathBuf>,

    /// Replace the default behavioral system prompt.
    #[arg(global = true, long = "system-prompt")]
    pub system_prompt: Option<String>,

    /// Append text to the system prompt.
    #[arg(global = true, long = "append-system-prompt")]
    pub append_system_prompt: Option<String>,

    /// Resume a session by id (pass without a value to resume the latest in this directory).
    #[arg(short = 'r', long = "resume", num_args = 0..=1, default_missing_value = "")]
    pub resume: Option<String>,

    /// Continue the most recent session in this directory.
    #[arg(short = 'c', long = "continue")]
    pub continue_session: bool,

    /// Fork the resumed session into a new session id.
    #[arg(long = "fork-session")]
    pub fork_session: bool,

    /// Use a specific session id when creating a session.
    #[arg(long = "session-id")]
    pub session_id: Option<String>,

    /// Human-readable session name.
    #[arg(short = 'n', long = "name")]
    pub name: Option<String>,

    /// Maximum model turns per user prompt.
    #[arg(long = "max-turns")]
    pub max_turns: Option<usize>,

    /// Stop the turn after this many total tokens (input + output + cache) across the session.
    #[arg(long = "max-total-tokens")]
    pub max_total_tokens: Option<u64>,

    /// Stop the turn when the estimated session cost reaches this USD amount (requires provider pricing).
    #[arg(long = "max-budget-usd")]
    pub max_budget_usd: Option<f64>,

    /// Require the final answer to be JSON matching this schema (inline JSON or path to a schema file).
    #[arg(long = "json-schema", visible_alias = "output-schema")]
    pub json_schema: Option<String>,

    /// Use a named agent definition for the main session.
    #[arg(long = "agent")]
    pub agent: Option<String>,

    /// Custom agent definitions as a JSON object or a path to a JSON file.
    #[arg(global = true, long = "agents")]
    pub agents: Option<String>,

    /// Extra MCP config file (mcpServers JSON). Repeatable.
    #[arg(global = true, long = "mcp-config")]
    pub mcp_configs: Vec<String>,

    /// Settings file path or inline JSON object, applied last.
    #[arg(global = true, long = "settings")]
    pub settings: Option<String>,

    /// Comma-separated setting sources to load: user,project,local (default all).
    #[arg(global = true, long = "setting-sources")]
    pub setting_sources: Option<String>,

    /// Plugin directory containing skills/, agents/, commands/ (repeatable).
    #[arg(global = true, long = "plugin-dir")]
    pub plugin_dirs: Vec<PathBuf>,

    /// Working directory (default: current directory).
    #[arg(global = true, long = "cwd")]
    pub cwd: Option<PathBuf>,

    /// Do not write session transcripts to disk.
    #[arg(long = "no-persist")]
    pub no_persist: bool,

    /// Enable automatic read-only review after multi-file edits (default on).
    #[arg(long = "auto-verify", conflicts_with = "no_auto_verify")]
    pub auto_verify: bool,

    /// Disable automatic review after multi-file edits.
    #[arg(long = "no-auto-verify")]
    pub no_auto_verify: bool,

    /// Minimal mode: skip settings, memory, skills, commands, plugins, and MCP auto-discovery.
    #[arg(global = true, long = "bare")]
    pub bare: bool,

    /// Show tool activity and extra diagnostics.
    #[arg(global = true, long = "verbose")]
    pub verbose: bool,

    /// Disable ANSI colors in interactive mode.
    #[arg(global = true, long = "no-color")]
    pub no_color: bool,
}

#[derive(Subcommand, Debug)]
pub enum CliCommand {
    /// Browse, inspect, and export saved sessions.
    Sessions {
        #[command(subcommand)]
        action: SessionsAction,
    },
    /// Check provider, model, tool-call, MCP, and context configuration.
    Doctor {
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
        /// Also run live chat and tool-call checks.
        #[arg(long)]
        full: bool,
    },
    /// Show or update persistent Meccha configuration.
    Config {
        #[command(subcommand)]
        action: ConfigAction,
    },
    /// Inspect configured MCP servers and their tools.
    Mcp {
        #[command(subcommand)]
        action: McpAction,
    },
    /// List available skills.
    Skills {
        #[arg(long)]
        json: bool,
    },
    /// List available subagents.
    Agents {
        #[arg(long)]
        json: bool,
    },
    /// Create a starter MECCHA.md in the current directory.
    Init,
    /// Self-evolution: record a lesson or turn a session into a reusable skill.
    Evolve(EvolveArgs),
    /// Rebuild and reinstall the Meccha binary from the local source tree.
    Update {
        /// Meccha source directory (default: the directory this binary was built from).
        #[arg(long)]
        source: Option<PathBuf>,
    },
    /// Show version and build information.
    Version,
}

#[derive(Subcommand, Debug)]
pub enum SessionsAction {
    /// List saved sessions.
    List {
        #[arg(long)]
        json: bool,
        /// Include sessions from all working directories.
        #[arg(long)]
        all: bool,
    },
    /// Show one session as Markdown, or as JSON.
    Show {
        id: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Export a session to a Markdown file.
    Export {
        id: Option<String>,
        #[arg(short = 'o', long = "output")]
        output: Option<PathBuf>,
    },
}

#[derive(Subcommand, Debug)]
pub enum ConfigAction {
    /// Show the resolved provider and persistent config.
    Show {
        #[arg(long)]
        json: bool,
    },
    /// Print the persistent config file path.
    Path,
    /// Set provider fields in the persistent config file.
    SetProvider(SetProviderArgs),
}

#[derive(Args, Debug)]
pub struct SetProviderArgs {
    /// Protocol: anthropic or openai.
    #[arg(global = true, long, value_parser = parse_protocol)]
    pub protocol: Option<Protocol>,
    /// API base URL.
    #[arg(global = true, long = "base-url")]
    pub base_url: Option<String>,
    /// Model id.
    #[arg(global = true, long)]
    pub model: Option<String>,
    /// Small/fast model id.
    #[arg(global = true, long = "small-model")]
    pub small_model: Option<String>,
    /// Environment variable that holds the API key.
    #[arg(long = "api-key-env")]
    pub api_key_env: Option<String>,
    /// Literal API key (prefer an environment variable for shared configs).
    #[arg(global = true, long = "api-key", hide_env_values = true)]
    pub api_key: Option<String>,
    /// Auth style: none, bearer, or x-api-key.
    #[arg(long)]
    pub auth: Option<String>,
    /// Maximum output tokens per model call.
    #[arg(global = true, long = "max-tokens")]
    pub max_tokens: Option<u32>,
    /// Context window in tokens.
    #[arg(long = "context-window")]
    pub context_window: Option<usize>,
}

#[derive(Subcommand, Debug)]
pub enum McpAction {
    /// Connect to configured MCP servers and list them.
    List {
        #[arg(long)]
        json: bool,
    },
}

#[derive(Args, Debug)]
pub struct EvolveArgs {
    /// Record a durable lesson (loaded into memory in future sessions).
    #[arg(long)]
    pub lesson: Option<String>,
    /// Session id to learn from (default: latest in this directory).
    #[arg(long = "from-session")]
    pub from_session: Option<String>,
    /// Skill name to use.
    #[arg(long)]
    pub name: Option<String>,
    /// Save the generated skill under .meccha/skills/<name>/SKILL.md.
    #[arg(long)]
    pub apply: bool,
}
