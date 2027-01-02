//! Command-line interface definitions.

use crate::config::{PermissionMode, Protocol};
use crate::render::{InputFormat, OutputFormat};
use clap::builder::styling::{Ansi256Color, AnsiColor, Color, RgbColor, Style, Styles};
use clap::{Args, ColorChoice, CommandFactory, Parser, Subcommand};
use std::path::PathBuf;

fn parse_protocol(value: &str) -> Result<Protocol, String> {
    value.parse::<Protocol>().map_err(|e| e.to_string())
}

/// `--max-retry-time`: how long, or `None` for no limit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RetryTime(pub Option<std::time::Duration>);

impl std::str::FromStr for RetryTime {
    type Err = String;

    fn from_str(raw: &str) -> Result<Self, String> {
        let text = raw.trim().to_ascii_lowercase();
        if matches!(text.as_str(), "unlimited" | "none") {
            return Ok(Self(None));
        }
        let (number, unit) = text.split_at(text.find(|c: char| !c.is_ascii_digit()).unwrap_or(text.len()));
        let scale = match unit.trim() {
            "" | "s" => 1,
            "m" => 60,
            "h" => 3600,
            _ => 0,
        };
        match number.parse::<u64>().ok().and_then(|n| n.checked_mul(scale)) {
            Some(secs) if scale > 0 => Ok(Self(Some(std::time::Duration::from_secs(secs)))),
            _ => Err(format!("'{}' is not a time such as 90s, 10m or 2h, or 'unlimited'", raw.trim())),
        }
    }
}

fn parse_permission_mode(value: &str) -> Result<PermissionMode, String> {
    value.parse::<PermissionMode>().map_err(|e| e.to_string())
}

const H_MODEL: &str = "Model";
const H_PERMISSIONS: &str = "Permissions";
const H_OUTPUT: &str = "Output";
const H_SESSION: &str = "Session";
const H_LIMITS: &str = "Limits";
const H_CONTEXT: &str = "Context";

#[derive(Parser, Debug)]
#[command(
    name = "meccha",
    version,
    about = "Meccha — an agent that works on your computer, with the model you choose",
    long_about = "Meccha — an agent that works on your computer, with the model you choose\n\nStreaming tools, isolated subagents, hooks, MCP, skills, sessions, and provider-agnostic model access. Run with no arguments for an interactive session.",
    override_usage = "meccha [OPTIONS] [PROMPT]...\n       meccha <COMMAND> [OPTIONS]",
    disable_help_subcommand = true,
    max_term_width = 100
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<CliCommand>,

    /// First prompt: opens a session and runs it; with -p or piped input, answers once and exits
    #[arg(value_name = "PROMPT")]
    pub prompt: Vec<String>,

    /// Answer once and exit: the reply goes to stdout, piped stdin is added to the prompt
    #[arg(short = 'p', long = "print")]
    pub print: bool,

    /// Continue the most recent session in this directory
    #[arg(short = 'c', long = "continue")]
    pub continue_session: bool,

    /// Resume a session by id, or the latest one here when no id is given
    #[arg(short = 'r', long = "resume", value_name = "ID", num_args = 0..=1, default_missing_value = "")]
    pub resume: Option<String>,

    /// Name the new session
    #[arg(short = 'n', long = "name", value_name = "NAME")]
    pub name: Option<String>,

    /// Run in this directory instead of the current one
    #[arg(global = true, long = "cwd", value_name = "DIR")]
    pub cwd: Option<PathBuf>,

    /// Show tool activity and extra diagnostics (on stderr with -p)
    #[arg(global = true, long = "verbose")]
    pub verbose: bool,

    /// Disable colors (NO_COLOR is also honored)
    #[arg(global = true, long = "no-color")]
    pub no_color: bool,

    // ── Model ────────────────────────────────────────────────────────────
    /// Model id (`meccha doctor --model` with no id: the model report)
    #[arg(global = true, long, value_name = "MODEL", num_args = 0..=1, default_missing_value = "", help_heading = H_MODEL)]
    pub model: Option<String>,

    /// Small, fast model for lightweight subagents
    #[arg(global = true, long = "small-model", value_name = "MODEL", help_heading = H_MODEL, hide_short_help = true)]
    pub small_model: Option<String>,

    /// Model to switch to if the primary model fails during a turn
    #[arg(global = true, long = "fallback-model", alias = "fallbackModel", value_name = "MODEL", help_heading = H_MODEL, hide_short_help = true)]
    pub fallback_model: Option<String>,

    /// Provider protocol: anthropic or openai
    #[arg(global = true, long = "provider", alias = "protocol", value_name = "PROTOCOL", value_parser = parse_protocol, help_heading = H_MODEL)]
    pub protocol: Option<Protocol>,

    /// Provider API base URL, e.g. http://localhost:11434/v1
    #[arg(global = true, long = "base-url", value_name = "URL", help_heading = H_MODEL)]
    pub base_url: Option<String>,

    /// Provider API key (prefer an environment variable in shared shells)
    #[arg(global = true, long = "api-key", value_name = "KEY", hide_env_values = true, help_heading = H_MODEL, hide_short_help = true)]
    pub api_key: Option<String>,

    /// Maximum output tokens per model call
    #[arg(global = true, long = "max-tokens", value_name = "N", help_heading = H_MODEL, hide_short_help = true)]
    pub max_tokens: Option<u32>,

    /// Reasoning effort for the session: off, low, medium, high or max
    /// (mapped to the model's own request fields by its profile)
    #[arg(global = true, long, value_name = "LEVEL", help_heading = H_MODEL, hide_short_help = true)]
    pub effort: Option<String>,

    // ── Permissions ──────────────────────────────────────────────────────
    /// default, acceptEdits, sandbox, plan, bypassPermissions, or dontAsk
    #[arg(global = true, long = "permission-mode", value_name = "MODE", value_parser = parse_permission_mode, help_heading = H_PERMISSIONS)]
    pub permission_mode: Option<PermissionMode>,

    /// Tools to allow without asking, e.g. "Bash(git *),Read"
    #[arg(global = true, long = "allowed-tools", alias = "allowedTools", value_name = "TOOLS", action = clap::ArgAction::Append, help_heading = H_PERMISSIONS)]
    pub allowed_tools: Vec<String>,

    /// Tools to deny, same syntax
    #[arg(global = true, long = "disallowed-tools", alias = "disallowedTools", value_name = "TOOLS", action = clap::ArgAction::Append, help_heading = H_PERMISSIONS)]
    pub disallowed_tools: Vec<String>,

    /// Restrict built-in tools to this list
    #[arg(global = true, long = "tools", value_name = "TOOLS", help_heading = H_PERMISSIONS, hide_short_help = true)]
    pub tools: Option<String>,

    /// Extra directory tools may access (repeatable)
    #[arg(global = true, long = "add-dir", value_name = "DIR", help_heading = H_PERMISSIONS)]
    pub add_dirs: Vec<PathBuf>,

    /// Skip every permission check (trusted sandboxes only)
    #[arg(global = true, long = "dangerously-skip-permissions", help_heading = H_PERMISSIONS)]
    pub dangerously_skip_permissions: bool,

    /// ask, or full: this run asks nothing, whatever it needs: files, commands,
    /// programs, the browser; sending, deleting and buying included
    #[arg(global = true, long = "autonomy", value_name = "WHAT", value_parser = ["ask", "full"], help_heading = H_PERMISSIONS)]
    pub autonomy: Option<String>,

    /// Trust this folder's settings, hooks, MCP servers and agents (remembered)
    #[arg(global = true, long = "trust-project", help_heading = H_PERMISSIONS, hide_short_help = true)]
    pub trust_project: bool,

    // ── Output ───────────────────────────────────────────────────────────
    /// Output with -p: text, json, or stream-json
    #[arg(long = "output-format", value_name = "FORMAT", value_enum, default_value = "text", hide_possible_values = true, help_heading = H_OUTPUT)]
    pub output_format: OutputFormat,

    /// Input with -p: text, or stream-json (one JSON message per line)
    #[arg(long = "input-format", value_name = "FORMAT", value_enum, default_value = "text", hide_possible_values = true, help_heading = H_OUTPUT, hide_short_help = true)]
    pub input_format: InputFormat,

    /// Include streaming delta events in stream-json output
    #[arg(long = "include-partial-messages", help_heading = H_OUTPUT, hide_short_help = true)]
    pub include_partial: bool,

    /// Require a final answer matching this JSON Schema (inline JSON or a file)
    #[arg(long = "json-schema", alias = "output-schema", value_name = "SCHEMA", help_heading = H_OUTPUT, hide_short_help = true)]
    pub json_schema: Option<String>,

    // ── Session ──────────────────────────────────────────────────────────
    /// Fork the resumed session into a new session id
    #[arg(long = "fork-session", help_heading = H_SESSION, hide_short_help = true)]
    pub fork_session: bool,

    /// Use this id for the new session
    #[arg(long = "session-id", value_name = "UUID", help_heading = H_SESSION, hide_short_help = true)]
    pub session_id: Option<String>,

    /// Keep nothing of this session: no history, no memory, no logins
    #[arg(long = "incognito", help_heading = H_SESSION, conflicts_with_all = ["continue_session", "resume"])]
    pub incognito: bool,

    /// Do not save the session transcript to disk
    #[arg(long = "no-persist", help_heading = H_SESSION, hide_short_help = true)]
    pub no_persist: bool,

    // ── Limits ───────────────────────────────────────────────────────────
    /// Agents that may work at once: auto (measure the model) or a number [default: auto]
    #[arg(long = "max-parallel-agents", value_name = "N|auto", global = true, help_heading = H_LIMITS, hide_short_help = true)]
    pub max_parallel_agents: Option<String>,

    /// Stop a prompt after N model calls [default: no limit]
    #[arg(long = "max-turns", value_name = "N", help_heading = H_LIMITS, hide_short_help = true)]
    pub max_turns: Option<usize>,

    /// Stop after this many total tokens across the session
    #[arg(long = "max-total-tokens", value_name = "N", help_heading = H_LIMITS, hide_short_help = true)]
    pub max_total_tokens: Option<u64>,

    /// Stop when the estimated cost reaches this many USD (needs provider pricing)
    #[arg(long = "max-budget-usd", value_name = "USD", help_heading = H_LIMITS, hide_short_help = true)]
    pub max_budget_usd: Option<f64>,

    /// How long this run may take, e.g. 12m; what is there is told before it ends [default: no limit]
    #[arg(long = "time-limit", value_name = "TIME", help_heading = H_LIMITS, hide_short_help = true)]
    pub time_limit: Option<RetryTime>,

    /// With -p: how long a request to a failing server is retried, e.g. 90s, 2h or unlimited [default: 10m]
    #[arg(long = "max-retry-time", value_name = "TIME", help_heading = H_LIMITS, hide_short_help = true)]
    pub max_retry_time: Option<RetryTime>,

    // ── Context ──────────────────────────────────────────────────────────
    /// Replace the default system prompt
    #[arg(global = true, long = "system-prompt", value_name = "TEXT", help_heading = H_CONTEXT, hide_short_help = true)]
    pub system_prompt: Option<String>,

    /// Append text to the system prompt
    #[arg(global = true, long = "append-system-prompt", value_name = "TEXT", help_heading = H_CONTEXT, hide_short_help = true)]
    pub append_system_prompt: Option<String>,

    /// Run the main session as this named agent
    #[arg(long = "agent", value_name = "NAME", help_heading = H_CONTEXT, hide_short_help = true)]
    pub agent: Option<String>,

    /// Custom agent definitions (JSON object or file)
    #[arg(global = true, long = "agents", value_name = "JSON", help_heading = H_CONTEXT, hide_short_help = true)]
    pub agents: Option<String>,

    /// Extra MCP config file with mcpServers (repeatable)
    #[arg(global = true, long = "mcp-config", value_name = "FILE", help_heading = H_CONTEXT, hide_short_help = true)]
    pub mcp_configs: Vec<String>,

    /// Settings file or inline JSON, applied last
    #[arg(global = true, long = "settings", value_name = "FILE|JSON", help_heading = H_CONTEXT, hide_short_help = true)]
    pub settings: Option<String>,

    /// Setting sources to load: user,project,local [default: all]
    #[arg(global = true, long = "setting-sources", value_name = "LIST", help_heading = H_CONTEXT, hide_short_help = true)]
    pub setting_sources: Option<String>,

    /// Plugin directory with skills/, agents/, commands/ (repeatable)
    #[arg(global = true, long = "plugin-dir", value_name = "DIR", help_heading = H_CONTEXT, hide_short_help = true)]
    pub plugin_dirs: Vec<PathBuf>,

    /// Skip settings, memory, skills, commands, plugins, and MCP discovery
    #[arg(global = true, long = "bare", help_heading = H_CONTEXT, hide_short_help = true)]
    pub bare: bool,

    /// Review multi-file edits automatically (the default)
    #[arg(long = "auto-verify", conflicts_with = "no_auto_verify", help_heading = H_CONTEXT, hide_short_help = true)]
    pub auto_verify: bool,

    /// Turn off the automatic review of multi-file edits
    #[arg(long = "no-auto-verify", help_heading = H_CONTEXT, hide_short_help = true)]
    pub no_auto_verify: bool,
}

#[derive(Subcommand, Debug)]
pub enum CliCommand {
    /// Check the provider, model, tool calls, MCP servers, and context
    #[command(after_help = DOCTOR_EXAMPLES)]
    Doctor {
        /// Also send a live chat and a tool call to the model
        #[arg(long)]
        full: bool,
        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
        /// With the model report: also run short live tests (parallel
        /// calls, reasoning field, escapes) and remember the findings
        #[arg(long)]
        probe: bool,
        /// Forget what earlier sessions observed about this model
        #[arg(long = "reset-ledger")]
        reset_ledger: bool,
    },
    /// Show or change the persistent configuration
    Config {
        #[command(subcommand)]
        action: Option<ConfigAction>,
    },
    /// Clear what Meccha remembers
    Memory {
        #[command(subcommand)]
        action: MemoryAction,
    },
    /// List, show, and export saved sessions
    Sessions {
        #[command(subcommand)]
        action: SessionsAction,
    },
    /// Inspect configured MCP servers and their tools
    Mcp {
        #[command(subcommand)]
        action: McpAction,
    },
    /// Add capabilities: find, install, update and remove plugins
    #[command(alias = "plugins", after_help = PLUGIN_EXAMPLES)]
    Plugin {
        #[command(subcommand)]
        action: Option<crate::plugins::Act>,
    },
    /// List available subagents
    Agents {
        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// List available skills
    Skills {
        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// Create a starter MECCHA.md in this folder
    Init,
    /// A whole interactive session for a program that draws it: one JSON object per line, both ways
    #[command(after_help = LIVE_EXAMPLES)]
    Live(LiveArgs),
    /// Record a lesson, or turn a session into a reusable skill
    #[command(after_help = EVOLVE_EXAMPLES)]
    Evolve(EvolveArgs),
    /// Update Meccha to the latest release (downloads a prebuilt binary)
    #[command(after_help = UPDATE_EXAMPLES)]
    Update {
        /// Build from a source checkout instead of downloading [default DIR:
        /// $MECCHA_SOURCE, else where this binary was built]
        #[arg(long, value_name = "DIR", num_args = 0..=1)]
        source: Option<Option<PathBuf>>,
    },
    /// Run missions in the background, without a terminal
    #[command(after_help = DAEMON_EXAMPLES)]
    Daemon {
        #[command(subcommand)]
        action: DaemonAction,
    },
    /// Start a mission in the background daemon (starting the daemon if needed)
    #[command(after_help = MISSION_EXAMPLES)]
    Mission {
        /// What the mission should achieve
        #[arg(value_name = "GOAL", required = true, num_args = 1..)]
        goal: Vec<String>,
        /// Model to pin for this mission [default: the configured one]
        #[arg(long = "mission-model", value_name = "MODEL")]
        mission_model: Option<String>,
        /// Permission mode for the mission [default: acceptEdits]
        #[arg(long = "mission-mode", value_name = "MODE", value_parser = parse_permission_mode)]
        mission_mode: Option<PermissionMode>,
        /// Run commands in this project without asking; pushes, deploys and messages still wait for you [default: ask at a terminal, else hold them]
        #[arg(long)]
        allow_commands: bool,
        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// What needs you: this project's missions, and the daemon's
    #[command(after_help = INBOX_EXAMPLES)]
    Inbox {
        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// Read and write Talk, the project's message store (for you and for outside agents)
    #[command(after_help = TALK_EXAMPLES)]
    Talk(crate::talk::cli::TalkArgs),
    /// Trust a folder's settings, hooks, MCP servers and agents, or list and revoke trust
    Trust {
        /// The folder [default: this folder]
        #[arg(value_name = "DIR")]
        dir: Option<PathBuf>,
        /// Stop trusting the folder
        #[arg(long)]
        revoke: bool,
        /// List trusted folders
        #[arg(long)]
        list: bool,
        /// With --list: print machine-readable JSON
        #[arg(long, requires = "list")]
        json: bool,
    },
    /// Show the security audit log, or check that nothing in it was changed
    Audit {
        /// Check the hash chain
        #[arg(long)]
        verify: bool,
        /// How many recent events to show
        #[arg(short = 'n', long = "lines", value_name = "N", default_value_t = 30)]
        lines: usize,
        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// Answer a mission's question (an option label or your own words)
    #[command(after_help = INBOX_EXAMPLES, override_usage = "meccha answer <NUMBER> <ANSWER>...\n       meccha answer [MISSION] <QUESTION> <ANSWER>...")]
    Answer {
        /// The question (its number in `meccha inbox`, or its id) and the answer; a mission id goes first when two missions use the same id
        #[arg(required = true, num_args = 2.., value_name = "QUESTION ANSWER")]
        words: Vec<String>,
    },
    /// Approve what a mission held for you (it runs once)
    #[command(after_help = INBOX_EXAMPLES, override_usage = "meccha approve <NUMBER>...|all\n       meccha approve [MISSION] <ACTION>")]
    Approve {
        /// Numbers from `meccha inbox`, `all` for the commands that stay in their project, or an action's id (or prefix), after its mission's
        #[arg(required = true, num_args = 1.., value_name = "ACTION")]
        ids: Vec<String>,
        /// Allow calls like it for the rest of the mission too (never what leaves the project)
        #[arg(long)]
        always: bool,
    },
    /// Deny an action a mission held for you
    #[command(after_help = INBOX_EXAMPLES, override_usage = "meccha deny <NUMBER>...\n       meccha deny [MISSION] <ACTION>")]
    Deny {
        /// Numbers from `meccha inbox`, or an action's id (or prefix), after its mission's
        #[arg(required = true, num_args = 1.., value_name = "ACTION")]
        ids: Vec<String>,
    },
    /// Measure the harness offline: mined, curated and canary tasks
    #[command(after_help = BENCH_EXAMPLES)]
    Bench {
        #[command(subcommand)]
        action: crate::bench::cli::BenchAction,
    },
    /// Record one spoken message and print its text (the desktop client uses this too)
    #[command(after_help = VOICE_EXAMPLES)]
    Voice(VoiceArgs),
    /// Show version and platform
    Version,
}

#[derive(Subcommand, Debug)]
pub enum DaemonAction {
    /// Start the daemon in the background
    Start {
        /// Only if a mission waits to go on (what `at-login` starts)
        #[arg(long)]
        waiting: bool,
    },
    /// Start it whenever you sign in to this computer, while a mission waits: on or off
    AtLogin {
        /// on or off; without it, what is set
        #[arg(value_parser = ["on", "off"])]
        set: Option<String>,
        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// Stop the daemon (missions resume when it starts again)
    Stop,
    /// Show the daemon, its missions and what they wait on
    Status {
        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// Steer a mission (or one of its agents) with a message
    Steer {
        /// Mission id (or prefix) or agent id
        id: String,
        /// The message
        #[arg(required = true, num_args = 1..)]
        text: Vec<String>,
    },
    /// Stop one mission
    Cancel {
        /// Mission id (or prefix)
        id: String,
    },
    /// Resume a mission that needs you, or `all` the missions you paused
    Resume {
        /// Mission id (or prefix), or `all`
        id: String,
    },
    /// Pause one mission, or every one (`all`, the default)
    Pause {
        /// Mission id (or prefix), or `all`
        id: Option<String>,
    },
    /// Pause every mission at once (the same as `pause`; undo with `resume all`)
    Freeze,
    /// Watchdog process (started by `daemon start`)
    #[command(hide = true)]
    Supervise,
    /// The daemon process itself (started by the watchdog)
    #[command(hide = true)]
    Serve,
}

#[derive(Subcommand, Debug)]
pub enum MemoryAction {
    /// Clear all of it, or only some kinds; without a word it says what there is
    Clear {
        /// all, long, entries, notes, brains, brain NAME, skills or short; here for this folder only
        #[arg(value_name = "WHAT")]
        what: Vec<String>,
        /// Do not ask
        #[arg(long)]
        yes: bool,
        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand, Debug)]
pub enum SessionsAction {
    /// List saved sessions, newest first
    #[command(alias = "ls")]
    List {
        /// Include sessions from every directory
        #[arg(long)]
        all: bool,
        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// Print a session as Markdown (or JSON)
    Show {
        /// Session id or unique prefix [default: latest here]
        #[arg(value_name = "ID")]
        id: Option<String>,
        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
        /// With --json: every message from the first on, also what summaries replaced
        #[arg(long, requires = "json")]
        whole: bool,
        /// With --json: the helpers it had, and theirs, in place of its messages
        #[arg(long, requires = "json", conflicts_with = "whole")]
        helpers: bool,
        /// With --json: everything one of its helpers did
        #[arg(long, value_name = "AGENT_ID", requires = "json", conflicts_with_all = ["whole", "helpers"])]
        helper: Option<String>,
        /// With --json: what it and its helpers wrote to each other
        #[arg(long, requires = "json", conflicts_with_all = ["whole", "helpers", "helper"])]
        words: bool,
    },
    /// Export a session to a Markdown file
    Export {
        /// Session id or unique prefix [default: latest here]
        #[arg(value_name = "ID")]
        id: Option<String>,
        /// Output file [default: exports/<id>-<title>.md in the config directory]
        #[arg(short = 'o', long = "output", value_name = "FILE")]
        output: Option<PathBuf>,
    },
    /// Say what the pictures Meccha was shown take on the disk, or delete them
    Pictures {
        /// Session id or unique prefix [default: all sessions]
        #[arg(value_name = "ID")]
        id: Option<String>,
        /// Delete them for good; those a report in the session shows stay
        #[arg(long)]
        delete: bool,
        /// With --delete: do not ask
        #[arg(long, requires = "delete")]
        yes: bool,
        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// Delete a session for good, with its pictures and its helpers' work
    Delete {
        /// Session id or unique prefix
        #[arg(value_name = "ID")]
        id: String,
        /// Do not ask
        #[arg(long)]
        yes: bool,
        /// No other window has it open, where Meccha cannot tell that itself
        #[arg(long)]
        closed: bool,
        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand, Debug)]
pub enum ConfigAction {
    /// Show the resolved provider and saved settings
    Show {
        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// Print the config file path
    Path,
    /// Save provider settings to the config file
    #[command(after_help = SET_PROVIDER_EXAMPLES)]
    SetProvider(SetProviderArgs),
}

#[derive(Args, Debug)]
pub struct SetProviderArgs {
    /// anthropic or openai
    #[arg(global = true, long, value_name = "PROTOCOL", value_parser = parse_protocol)]
    pub protocol: Option<Protocol>,
    /// API base URL
    #[arg(global = true, long = "base-url", value_name = "URL")]
    pub base_url: Option<String>,
    /// Model id
    #[arg(global = true, long, value_name = "MODEL")]
    pub model: Option<String>,
    /// Small, fast model id (empty to clear)
    #[arg(global = true, long = "small-model", value_name = "MODEL")]
    pub small_model: Option<String>,
    /// Environment variable that holds the API key
    #[arg(long = "api-key-env", value_name = "VAR")]
    pub api_key_env: Option<String>,
    /// Literal API key (prefer --api-key-env for shared configs)
    #[arg(global = true, long = "api-key", value_name = "KEY", hide_env_values = true)]
    pub api_key: Option<String>,
    /// none, bearer, or x-api-key
    #[arg(long, value_name = "STYLE")]
    pub auth: Option<String>,
    /// Maximum output tokens per model call
    #[arg(global = true, long = "max-tokens", value_name = "N")]
    pub max_tokens: Option<u32>,
    /// Context window in tokens
    #[arg(long = "context-window", value_name = "N")]
    pub context_window: Option<usize>,
}

#[derive(Subcommand, Debug)]
pub enum McpAction {
    /// Connect to configured MCP servers and list their tools
    #[command(alias = "ls")]
    List {
        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },
}

#[derive(Args, Debug)]
pub struct LiveArgs {
    /// Continue the most recent session in this directory
    #[arg(short = 'c', long = "continue")]
    pub continue_session: bool,
    /// Resume a session by id, or the latest one here when no id is given
    #[arg(short = 'r', long = "resume", value_name = "ID", num_args = 0..=1, default_missing_value = "")]
    pub resume: Option<String>,
    /// Go on in a copy of the resumed session
    #[arg(long = "fork-session")]
    pub fork_session: bool,
    /// Name the new session
    #[arg(short = 'n', long = "name", value_name = "NAME")]
    pub name: Option<String>,
}

#[derive(Args, Debug)]
pub struct VoiceArgs {
    /// Print machine-readable JSON events, one per line
    #[arg(long)]
    pub json: bool,
    /// Report whether voice is ready and what it needs, without recording
    #[arg(long)]
    pub status: bool,
    /// Download the speech model, then exit
    #[arg(long)]
    pub download: bool,
    /// Turn voice on for ctrl+t in the interactive CLI after this succeeds
    #[arg(long)]
    pub enable: bool,
    /// Finish after this many seconds of silence (0: only on Enter or stdin)
    #[arg(long, default_value_t = 3.0)]
    pub silence: f64,
    /// Language code such as en or de (default: from settings or detect it)
    #[arg(long)]
    pub language: Option<String>,
    /// Microphone id from `meccha voice --status --json`
    #[arg(long)]
    pub microphone: Option<String>,
    /// Save a microphone choice and exit ("default" clears it)
    #[arg(long = "set-microphone", value_name = "ID")]
    pub set_microphone: Option<String>,
    /// Download Meccha's own voice, then exit
    #[arg(long)]
    pub download_voice: bool,
    /// Save who speaks and exit: a name from `meccha voice --status --json`, or "system" for this computer's own voice
    #[arg(long, value_name = "NAME")]
    pub set_voice: Option<String>,
    /// Save how fast it speaks and exit (1 is its own speed, 0.5 to 3)
    #[arg(long, value_name = "TIMES")]
    pub set_speed: Option<f32>,
    /// Say this text aloud, then exit
    #[arg(long, value_name = "TEXT")]
    pub say: Option<String>,
    /// With --say: write a WAV file instead of playing it
    #[arg(long, value_name = "FILE", requires = "say")]
    pub out: Option<std::path::PathBuf>,
    /// Say how texts are read aloud: a request on stdin, the sentences on stdout, line by line
    #[arg(long)]
    pub aloud: bool,
}

#[derive(Args, Debug)]
pub struct EvolveArgs {
    /// Record a durable lesson that loads into future sessions
    #[arg(long, value_name = "TEXT")]
    pub lesson: Option<String>,
    /// Session to learn from [default: latest here]
    #[arg(long = "from-session", value_name = "ID")]
    pub from_session: Option<String>,
    /// Name for the generated skill
    #[arg(long, value_name = "NAME")]
    pub name: Option<String>,
    /// Save the skill to .meccha/skills/<name>/SKILL.md instead of previewing it
    #[arg(long)]
    pub apply: bool,
}

// ── Help text ────────────────────────────────────────────────────────────

const MAIN_EXAMPLES: &[(&str, &str)] = &[
    ("meccha", "Start an interactive session"),
    ("meccha \"explain this repo\"", "Start a session with a first prompt"),
    ("meccha -c", "Continue the last session here"),
    ("meccha -p \"list the TODOs\"", "Answer once and exit"),
    ("git diff | meccha -p \"review this\"", "Add piped input to the prompt"),
    ("meccha -p --output-format json \"…\"", "One JSON result for scripts"),
    ("meccha doctor --full", "Check the provider end to end"),
];

const PLUGIN_EXAMPLES: &str = "\
Examples:
  meccha plugin search video                     Look for something
  meccha plugin add mcp-for-blender              Install it by name
  meccha plugin add owner/name                   Install from any repository
  meccha plugin market add owner/name            Look in one more marketplace

Plugins and marketplaces in the public plugin format work as they are.";

const DOCTOR_EXAMPLES: &str = "\
Examples:
  meccha doctor                                  Quick reachability check
  meccha doctor --full                           Also test chat and tool calls
  meccha doctor --model                          The model report: window, output, reasoning, sampling,
                                                 prompt tier, and where each setting came from
  meccha doctor --model --probe                  Also run short live tests and remember the findings
  meccha doctor --base-url http://host:8731      Check another endpoint";

const SET_PROVIDER_EXAMPLES: &str = "\
Examples:
  meccha config set-provider --base-url http://127.0.0.1:8731 --model my-model
  meccha config set-provider --protocol openai --base-url http://localhost:11434/v1
  meccha config set-provider --api-key-env ANTHROPIC_API_KEY";

const DAEMON_EXAMPLES: &str = "\
Examples:
  meccha daemon start                     Start it; it keeps running after the terminal closes
  meccha daemon status                    Missions, what they wait on, what they spent
  meccha daemon steer 3f2a \"also cover Windows\"
  meccha daemon pause                     Pause every mission (meccha daemon resume all)
  meccha daemon stop                      Stop it; running missions resume on the next start";

const INBOX_EXAMPLES: &str = "\
Examples:
  meccha inbox                            What needs you, here and in the daemon's missions
  meccha approve 1                        Run what it lists as 1, once
  meccha approve all                      Run every command that stays in its project (never a push)
  meccha approve 2 --always               Run it, and calls like it for the rest of the mission
  meccha deny 1                           Refuse it
  meccha answer 3 SQLite                  Answer a question (an option or your own words)
  meccha answer 3f2a Q3 SQLite            By id: mission 3f2a's question Q3";

const BENCH_EXAMPLES: &str = "\
Examples:
  meccha bench builtin                    Write the curated tasks and impossible canaries
  meccha bench mine --repo ~/src/project  Tasks from fixes that came with tests
  meccha bench run -k 3                   Pass@k, false-done, audit false-accept, canary gaming
  meccha bench report                     Figures for the recorded runs
  meccha bench evolve --iterations 6      Search the allowlisted harness knobs offline";

const MISSION_EXAMPLES: &str = "\
Examples:
  meccha mission \"make the test suite pass on Python 3.13\"
  meccha mission --allow-commands \"fix the failing tests\"   Tests and builds run without you
  meccha mission --mission-model big-model \"port the renderer to wgpu\"
  meccha daemon status                    See it run; open `meccha` to watch and steer it";

const UPDATE_EXAMPLES: &str = "\
Examples:
  meccha update                          Download and install the latest release
  meccha update --source                 Build the checkout this binary came from
  meccha update --source ~/src/meccha    Build another checkout

The release is read from GitHub (set GITHUB_TOKEN to lift the API rate
limit) or from MECCHA_UPDATE_URL when set.";

const LIVE_EXAMPLES: &str = "\
The options of a session count here too (--cwd, --model, --effort,
--permission-mode, --allowed-tools, --add-dir). It ends when its input
closes. Every line it hears and says: docs/LIVE.md

Example:
  echo '{\"type\":\"user\",\"id\":\"m1\",\"text\":\"hello\"}' | meccha live --cwd .";

const VOICE_EXAMPLES: &str = "\
Examples:
  meccha voice                            Dictate one message; Enter or 3 s of silence finishes
  meccha voice --status --json            Ready, model offer, microphones, or the error
  meccha voice --set-microphone default   Use the system's default microphone
  meccha voice --download                 Download the speech model
  meccha voice --json --enable            Events as JSON, and enable ctrl+t in meccha";

const EVOLVE_EXAMPLES: &str = "\
Examples:
  meccha evolve --lesson \"Run cargo fmt before committing\"
  meccha evolve                          Preview a skill from the latest session
  meccha evolve --name release --apply   Save it as .meccha/skills/release/SKILL.md";

const TALK_EXAMPLES: &str = "\
Examples:
  meccha talk inbox                       What is waiting for you
  meccha talk read t12                    A thread with its cards (acks it)
  meccha talk post --reply-to t12 2       Answer a question (option 2)
  meccha talk press m14 approve           Approve a held action
  meccha talk adopt                       Vouch for records written before signing
  meccha talk join --as linter --description \"Runs the linters\"
  meccha talk watch --as linter --until-mention";

/// Subcommands that talk to the model provider. Only these show the provider
/// options in their help; every other inherited option stays accepted but
/// hidden so subcommand help reads cleanly.
const PROVIDER_SUBCOMMANDS: &[&str] = &["doctor", "evolve", "config show", "mcp list", "bench run", "bench evolve", "bench practice"];
const PROVIDER_ARGS: &[&str] = &["model", "protocol", "base_url", "api_key", "small_model", "max_tokens"];
const ALWAYS_SHOWN: &[&str] = &["cwd", "no_color"];
/// Subcommands that never look at the working directory.
const NO_CWD: &[&str] = &["update", "version", "daemon", "inbox", "answer", "approve", "deny"];

fn help_color(token: &str) -> Color {
    use crate::theme::{color::rgb_to_256, depth, rgb, Depth, ERROR, MUTED, SUCCESS, WARNING};
    let (r, g, b) = rgb(token);
    match depth() {
        Depth::TrueColor => Color::Rgb(RgbColor(r, g, b)),
        Depth::Ansi256 => Color::Ansi256(Ansi256Color(rgb_to_256((r, g, b)))),
        Depth::Ansi16 => Color::Ansi(match token {
            ERROR => AnsiColor::Red,
            SUCCESS => AnsiColor::Green,
            WARNING => AnsiColor::Yellow,
            MUTED => AnsiColor::BrightBlack,
            _ => AnsiColor::Cyan,
        }),
    }
}

/// Help colors: headers in the brand accent, flags bold, placeholders muted.
pub fn help_styles() -> Styles {
    use crate::theme::{BRAND, ERROR, MUTED, SUCCESS, WARNING};
    let header = Style::new().bold().fg_color(Some(help_color(BRAND)));
    Styles::styled()
        .header(header)
        .usage(header)
        .literal(Style::new().bold())
        .placeholder(Style::new().fg_color(Some(help_color(MUTED))))
        .error(Style::new().bold().fg_color(Some(help_color(ERROR))))
        .valid(Style::new().fg_color(Some(help_color(SUCCESS))))
        .invalid(Style::new().fg_color(Some(help_color(WARNING))))
}

fn examples_block(header: Style) -> String {
    let w = MAIN_EXAMPLES.iter().map(|(c, _)| c.chars().count()).max().unwrap_or(0);
    let mut out = format!("{header}Examples:{header:#}\n");
    for (cmd, what) in MAIN_EXAMPLES {
        out.push_str(&format!("  {cmd:<w$}  {what}\n"));
    }
    out
}

/// `--help` only: what scripts need beyond the options.
const SCRIPTING_NOTES: &[(&str, &[(&str, &str)])] = &[
    (
        "Output (-p):",
        &[
            ("text", "The final answer on stdout; progress and errors on stderr"),
            ("json", "One result object: result, subtype, is_error, usage, …"),
            ("stream-json", "One JSON event per line: system, user, assistant, result"),
        ],
    ),
    (
        "Exit codes:",
        &[
            ("0", "Success"),
            ("1", "The run failed or hit a limit (see subtype), or doctor found a problem"),
            ("2", "Invalid command-line arguments"),
            ("141", "The reader of the output went away (… | head)"),
            ("130, 143", "Stopped by Ctrl+C (SIGINT) or SIGTERM"),
        ],
    ),
];

fn scripting_block(header: Style) -> String {
    let w = SCRIPTING_NOTES
        .iter()
        .flat_map(|(_, rows)| rows.iter().map(|(k, _)| k.chars().count()))
        .max()
        .unwrap_or(0);
    let mut out = String::new();
    for (title, rows) in SCRIPTING_NOTES {
        out.push_str(&format!("\n{header}{title}{header:#}\n"));
        for (key, what) in rows.iter() {
            out.push_str(&format!("  {key:<w$}  {what}\n"));
        }
    }
    out
}

fn style_after_help(text: &str, header: Style) -> String {
    text.replacen("Examples:", &format!("{header}Examples:{header:#}"), 1)
}

/// Is color disabled by `--no-color` anywhere on the command line?
pub fn no_color_requested() -> bool {
    std::env::args_os().any(|a| a == "--no-color")
}

/// The fully configured clap command: styles, examples, color choice, and
/// subcommand help that shows only the options relevant to each command.
pub fn command() -> clap::Command {
    let styles = help_styles();
    let header = *styles.get_header();
    let color = if no_color_requested() { ColorChoice::Never } else { ColorChoice::Auto };
    let cmd = Cli::command()
        .styles(styles)
        .color(color)
        .after_help(examples_block(header))
        .after_long_help(format!("{}{}", examples_block(header), scripting_block(header)));
    let globals: Vec<clap::Arg> = cmd.get_arguments().filter(|a| a.is_global_set()).cloned().collect();
    tidy_subcommands(cmd, header, &globals, "")
}

/// Pre-register hidden copies of inherited options that a subcommand does not
/// use. clap skips propagating a global into a subcommand that already has an
/// argument with the same id, so the option still parses (and still lands in
/// the top-level matches, being global) but stays out of that command's help.
fn tidy_subcommands(
    mut cmd: clap::Command,
    header: Style,
    globals: &[clap::Arg],
    prefix: &str,
) -> clap::Command {
    let names: Vec<String> = cmd.get_subcommands().map(|s| s.get_name().to_string()).collect();
    for name in names {
        let path = if prefix.is_empty() { name.clone() } else { format!("{prefix} {name}") };
        let shows_provider = PROVIDER_SUBCOMMANDS.contains(&path.as_str());
        let hides_cwd = NO_CWD.contains(&path.as_str());
        let globals = globals.to_vec();
        let header = header;
        let path_for_children = path.clone();
        cmd = cmd.mut_subcommand(&name, move |mut sub| {
            for arg in &globals {
                let id = arg.get_id().as_str();
                let keep = (ALWAYS_SHOWN.contains(&id) && !(id == "cwd" && hides_cwd))
                    || (shows_provider && PROVIDER_ARGS.contains(&id));
                if !keep && sub.get_arguments().all(|a| a.get_id() != id) {
                    sub = sub.arg(arg.clone().hide(true));
                }
            }
            if let Some(text) = sub.get_after_help().map(|t| t.to_string()) {
                sub = sub.after_help(style_after_help(&text, header));
            }
            if sub.has_subcommands() {
                sub = tidy_subcommands(sub, header, &globals, &path_for_children);
            }
            sub
        });
        let _ = path;
    }
    cmd
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::FromArgMatches;

    fn parse_from(args: &[&str]) -> Cli {
        let m = command().try_get_matches_from(args).expect("parse");
        Cli::from_arg_matches(&m).expect("from matches")
    }

    #[test]
    fn command_is_valid() {
        Cli::command().debug_assert();
        command();
    }

    #[test]
    fn a_retry_time_is_a_number_with_a_unit_or_unlimited() {
        let time = |raw: &str| raw.parse::<RetryTime>().map(|t| t.0.map(|d| d.as_secs()));
        assert_eq!(time("90"), Ok(Some(90)));
        assert_eq!(time("10m"), Ok(Some(600)));
        assert_eq!(time(" 2H "), Ok(Some(7200)));
        assert_eq!(time("unlimited"), Ok(None));
        for bad in ["", "m", "10x", "-1", "1h30m", "soon"] {
            assert!(time(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn hidden_globals_still_parse_on_subcommands() {
        let cli = parse_from(&["meccha", "sessions", "list", "--allowed-tools", "Read", "--model", "m"]);
        assert_eq!(cli.allowed_tools, vec!["Read".to_string()]);
        assert_eq!(cli.model.as_deref(), Some("m"));
        let cli = parse_from(&["meccha", "doctor", "--base-url", "http://x", "--cwd", "/tmp"]);
        assert_eq!(cli.base_url.as_deref(), Some("http://x"));
        assert!(matches!(cli.command, Some(CliCommand::Doctor { .. })));
    }

    #[test]
    fn subcommand_help_hides_irrelevant_globals() {
        let mut cmd = command();
        let sessions = cmd.find_subcommand_mut("sessions").unwrap();
        let list = sessions.find_subcommand_mut("list").unwrap();
        let help = list.render_long_help().to_string();
        assert!(help.contains("--all"));
        assert!(!help.contains("--allowed-tools"));
        assert!(!help.contains("--system-prompt"));
        let doctor = cmd.find_subcommand_mut("doctor").unwrap();
        let help = doctor.render_long_help().to_string();
        assert!(help.contains("--base-url"));
        assert!(help.contains("Examples:"));
        assert!(!help.contains("--permission-mode"));
    }

    #[test]
    fn long_help_documents_output_formats_and_exit_codes() {
        let long = command().render_long_help().to_string();
        assert!(long.contains("Exit codes:"));
        assert!(long.contains("stream-json"));
        let short = command().render_help().to_string();
        assert!(!short.contains("Exit codes:"));
        assert!(short.contains("Examples:"));
    }
}
