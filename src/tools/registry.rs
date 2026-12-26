//! Which tools a model sees up front, and the native tools that are loaded
//! on demand.
//!
//! Every tool schema sent costs context on every request, and many visible
//! tools make a model pick worse. So the core set stays small and the rest
//! are *deferred*: ToolSearch's description lists them by name with one
//! line each, and `ToolSearch(select:Name)` loads a schema for the rest of
//! the session. A [`ToolProfile`] per model (from a model table via
//! [`register_model_profile`], then `"tools"` in settings, optionally per
//! model pattern) picks how much is loaded up front and whether code mode
//! is on; [`resolve_profile`] layers them.
//!
//! A new native tool registers in one place: an [`ExtTool`] entry in
//! [`EXT_TOOLS`] (schema, handler, permission access, catalog line). It is
//! deferred by default; dispatch, input validation, the permission engine,
//! ToolSearch and the tool list all pick it up from there. Any other tool
//! (built-in or MCP) is moved out of the prompt with [`register_deferred`];
//! [`search`] is ToolSearch's ranking.

use super::{ToolContext, ToolOutcome};
use crate::provider::ToolDef;
use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Mutex;

/// What a call may do without asking, for the permission engine.
pub enum Access {
    /// Only reads (or only affects the agent's own context): never asks.
    ReadOnly,
    /// Decided exactly as this other call would be (e.g. a PTY that starts
    /// a command is checked as `Bash` with that command).
    Like(String, Value),
    /// Reads these files and nothing else: each is decided as a Read of it.
    Reads(Vec<String>),
    /// Makes one file from others: a Write of it, and a Read of each.
    Makes { file: String, from: Vec<String> },
    /// Needs approval as itself (allowed in bypass mode, asked otherwise).
    Ask,
}

pub type Handler = for<'a> fn(&'a ToolContext, &'a Value) -> BoxFuture<'a, ToolOutcome>;

/// A native tool outside the core set.
pub struct ExtTool {
    pub name: &'static str,
    /// One line for the deferred catalog in ToolSearch's description.
    pub summary: &'static str,
    pub def: fn() -> ToolDef,
    pub run: Handler,
    pub access: fn(&Value) -> Access,
    /// Safe to run concurrently with other read-only calls of one batch.
    pub parallel: bool,
    /// Offered only when the user turned it on (`"tools": {"enable": [...]}`).
    pub opt_in: bool,
    /// The transcript's verb and target for a call: `("Terminal", "start · python3")`.
    pub label: fn(&Value) -> (String, String),
}

fn field(input: &Value, key: &str) -> String {
    input.get(key).and_then(|v| v.as_str()).unwrap_or("").split_whitespace().collect::<Vec<_>>().join(" ")
}

fn first_line(text: &str) -> String {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    if line.chars().count() > 60 {
        format!("{}…", line.chars().take(59).collect::<String>())
    } else {
        line.to_string()
    }
}

/// `description`, else the first line of `code`.
fn described(input: &Value, code: &str) -> String {
    let d = field(input, "description");
    if d.is_empty() { first_line(input.get(code).and_then(|v| v.as_str()).unwrap_or("")) } else { d }
}

fn joined(parts: &[String]) -> String {
    parts.iter().filter(|p| !p.is_empty()).cloned().collect::<Vec<_>>().join(" · ")
}

/// The transcript's verb and target for an extension tool call.
pub fn label(name: &str, input: &Value) -> Option<(String, String)> {
    find(name).map(|t| (t.label)(input))
}

/// Every native tool outside the core set. Add new tools here.
pub static EXT_TOOLS: &[ExtTool] = &[
    ExtTool {
        name: "Compare",
        summary: "measure a file exactly, or how a result differs from the real thing: pictures, sound, text, data, folders",
        def: super::compare::tool_def,
        run: super::compare::run,
        access: |i| Access::Reads(super::compare::reads(i)),
        parallel: true,
        opt_in: false,
        label: |i| ("Compare".into(), [field(i, "result"), field(i, "reference")].iter().filter(|p| !p.is_empty()).map(|p| p.rsplit('/').next().unwrap_or(p).to_string()).collect::<Vec<_>>().join(" with ")),
    },
    ExtTool {
        name: "Watch",
        summary: "see what happens in a video or animation and hear a sound: timed frames, movement, cuts, loudness, beat; or hold two against each other",
        def: super::watch::tool_def,
        run: super::watch::run,
        access: |i| Access::Reads(super::watch::reads(i)),
        parallel: false,
        opt_in: false,
        label: |i| ("Watch".into(), [field(i, "file"), field(i, "against")].iter().filter(|p| !p.is_empty()).map(|p| p.rsplit('/').next().unwrap_or(p).to_string()).collect::<Vec<_>>().join(" with ")),
    },
    ExtTool {
        name: "Generate",
        summary: "have a model or program built for it make a picture or whatever else has a card here, several to choose from; you direct",
        def: super::generate::tool_def,
        run: super::generate::run,
        access: super::generate::access,
        parallel: false,
        opt_in: false,
        label: |i| ("Generate".into(), joined(&[field(i, "action"), field(i, "name"), field(i, "to")])),
    },
    ExtTool {
        name: "Plugins",
        summary: "add a capability that is missing here: find and install plugins, skills and tool servers for programs (3D, game engines, video, sound and more)",
        def: crate::plugins::tool_def,
        run: crate::plugins::run,
        access: crate::plugins::access,
        parallel: false,
        opt_in: false,
        label: |i| ("Plugins".into(), joined(&[field(i, "action"), field(i, "name"), field(i, "query")])),
    },
    ExtTool {
        name: "Paint",
        summary: "make a picture from a described scene (lit forms, real materials, exact pixels at any size), or turn a real picture into a scene to start from",
        def: super::paint::tool_def,
        run: super::paint::run,
        access: super::paint::access,
        parallel: false,
        opt_in: false,
        label: |i| ("Paint".into(), field(i, "to").rsplit('/').next().unwrap_or_default().to_string()),
    },
    ExtTool {
        name: "Terminal",
        summary: "interactive PTY sessions (REPLs, TUIs, git rebase -i, prompts) with keys, screens and handover to the user",
        def: super::terminal::tool_def,
        run: super::terminal::run,
        access: super::terminal::access,
        parallel: false,
        opt_in: false,
        label: |i| {
            let action = field(i, "action");
            let target = match action.as_str() {
                "start" => { let c = field(i, "command"); if c.is_empty() { "shell".into() } else { c } }
                "write" | "paste" => { let keys: Vec<String> = i.get("keys").and_then(|k| k.as_array()).map(|a| a.iter().filter_map(|k| k.as_str().map(str::to_string)).collect()).unwrap_or_default(); joined(&[field(i, "id"), first_line(i.get("text").and_then(|v| v.as_str()).unwrap_or("")), keys.join(" ")]) }
                _ => field(i, "id"),
            };
            ("Terminal".into(), joined(&[action, target]))
        },
    },
    ExtTool {
        name: "Monitor",
        summary: "stream lines from a command, a log file, file changes or a socket to you as events instead of polling",
        def: super::monitor::tool_def,
        run: super::monitor::run,
        access: super::monitor::access,
        parallel: false,
        opt_in: false,
        label: |i| ("Monitor".into(), ["command", "file", "watch", "socket", "task_id"].iter().map(|k| field(i, k)).find(|v| !v.is_empty()).unwrap_or_default()),
    },
    ExtTool {
        name: "Script",
        summary: "run JavaScript that calls Meccha tools (read, grep, bash, edit, ...) and returns only the part you need",
        def: super::script::tool_def,
        run: super::script::run,
        access: |_| Access::ReadOnly,
        parallel: false,
        opt_in: false,
        label: |i| ("Script".into(), described(i, "code")),
    },
    ExtTool {
        name: "Repl",
        summary: "persistent Python and Node sessions whose variables and imports survive between calls",
        def: super::repl::tool_def,
        run: super::repl::run,
        access: super::repl::access,
        parallel: false,
        opt_in: false,
        label: |i| {
            let lang = if field(i, "language").starts_with('n') || field(i, "language").starts_with('j') { "Node" } else { "Python" };
            let action = field(i, "action");
            (lang.into(), if action.is_empty() || action == "exec" { described(i, "code") } else { action })
        },
    },
    ExtTool {
        name: "Worktree",
        summary: "list, diff, merge or discard the git worktrees of isolated subagents (Agent isolation=worktree)",
        def: super::worktree::worktree_tool_def,
        run: super::worktree::worktree_tool,
        access: super::worktree::worktree_access,
        parallel: false,
        opt_in: false,
        label: |i| ("Worktree".into(), joined(&[field(i, "action"), field(i, "id")])),
    },
    ExtTool {
        name: "BestOf",
        summary: "run n isolated attempts at one task in parallel, check each with a command, keep the best",
        def: super::worktree::best_of_def,
        run: super::worktree::best_of,
        access: |_| Access::Ask,
        parallel: false,
        opt_in: false,
        label: |i| (format!("Best of {}", i.get("n").and_then(|n| n.as_u64()).unwrap_or(2).max(2)), described(i, "prompt")),
    },
    ExtTool {
        name: "ContextStatus",
        summary: "tokens used and left in your context window, the biggest tool results, and clearing them",
        def: super::context_tools::status_def,
        run: super::context_tools::status,
        access: |_| Access::ReadOnly,
        parallel: true,
        opt_in: false,
        label: |_| ("Context".into(), String::new()),
    },
    ExtTool {
        name: "Handoff",
        summary: "end this context window on purpose with your own summary and continue in a fresh one",
        def: super::context_tools::handoff_def,
        run: super::context_tools::handoff,
        access: |_| Access::ReadOnly,
        parallel: false,
        opt_in: false,
        label: |_| ("Handoff".into(), String::new()),
    },
    ExtTool {
        name: "Computer",
        summary: "desktop control: screenshots, mouse and keyboard (X11, Wayland, WSL, macOS)",
        def: super::computer::tool_def,
        run: super::computer::run,
        access: super::computer::access,
        parallel: false,
        opt_in: true,
        label: |i| {
            let action = field(i, "action");
            let at = match (i.get("x").and_then(|v| v.as_i64()), i.get("y").and_then(|v| v.as_i64())) {
                (Some(x), Some(y)) => format!("{x}, {y}"),
                _ => String::new(),
            };
            ("Computer".into(), joined(&[action, at, first_line(&field(i, "text")), field(i, "keys")]))
        },
    },
    // Code intelligence (src/code): access by `crate::code::access`.
    ExtTool {
        name: "Lsp",
        summary: "go to definition, references, callers, hover, symbols, rename and diagnostics from the project's language server",
        def: crate::code::lsp::tool::tool_def,
        run: crate::code::lsp::tool::run,
        access: |i| crate::code::access("Lsp", i),
        parallel: false,
        opt_in: false,
        label: |i| ("Lsp".into(), joined(&[field(i, "action"), ["symbol", "query", "file_path"].iter().map(|k| field(i, k)).find(|v| !v.is_empty()).unwrap_or_default()])),
    },
    ExtTool {
        name: "CodeSearch",
        summary: "ranked search for code by what it does or by identifiers; returns the matching functions",
        def: crate::code::search::tool_def,
        run: crate::code::search::run,
        access: |i| crate::code::access("CodeSearch", i),
        parallel: true,
        opt_in: false,
        label: |i| ("Code search".into(), format!("\"{}\"", field(i, "query"))),
    },
    ExtTool {
        name: "SymbolEdit",
        summary: "replace, insert before or after, or delete a whole function, class or method by name",
        def: crate::code::symbol_edit::tool_def,
        run: crate::code::symbol_edit::run,
        access: |i| crate::code::access("SymbolEdit", i),
        parallel: false,
        opt_in: false,
        label: |i| ("Symbol edit".into(), joined(&[field(i, "action"), field(i, "symbol"), field(i, "file_path")])),
    },
    ExtTool {
        name: "AstGrep",
        summary: "structural search and rewrite with code patterns like `$A.unwrap()`",
        def: crate::code::astgrep::tool_def,
        run: crate::code::astgrep::run,
        access: |i| crate::code::access("AstGrep", i),
        parallel: false,
        opt_in: false,
        label: |i| ("AstGrep".into(), joined(&[first_line(&field(i, "pattern")), if field(i, "rewrite").is_empty() { String::new() } else { format!("→ {}", first_line(&field(i, "rewrite"))) }])),
    },
    ExtTool {
        name: "TestImpact",
        summary: "which tests a change affects and the commands that run them; run them, against a baseline too",
        def: crate::code::test_impact::tool_def,
        run: crate::code::test_impact::run,
        access: |i| crate::code::access("TestImpact", i),
        parallel: false,
        opt_in: false,
        label: |i| ("Test impact".into(), if i.get("run").and_then(|v| v.as_bool()).unwrap_or(false) { "run".into() } else { String::new() }),
    },
    ExtTool {
        name: "Debug",
        summary: "breakpoints, stepping, stack, variables and eval in a running program through a debug adapter",
        def: crate::code::dap::tool_def,
        run: crate::code::dap::run,
        access: |i| crate::code::access("Debug", i),
        parallel: false,
        opt_in: false,
        label: |i| ("Debug".into(), joined(&[field(i, "action"), ["program", "expression", "name", "file"].iter().map(|k| field(i, k)).find(|v| !v.is_empty()).unwrap_or_default()])),
    },
    ExtTool {
        name: "ApplyPatch",
        summary: "multi-file edits in the `*** Begin Patch` format (add, update, move and delete files at once)",
        def: crate::code::patch::tool_def,
        run: crate::code::patch::run,
        access: |i| crate::code::access("ApplyPatch", i),
        parallel: false,
        opt_in: false,
        label: |i| {
            let files = crate::code::patch::parse(i.get("patch").and_then(|v| v.as_str()).unwrap_or("")).map(|hunks| hunks.iter().flat_map(|h| h.paths()).collect::<Vec<_>>()).unwrap_or_default();
            ("Patch".into(), if files.len() > 3 { format!("{} · +{} more", files[..3].join(", "), files.len() - 3) } else { files.join(", ") })
        },
    },
    ExtTool {
        name: "Checkpoint",
        summary: "list, diff and restore your own earlier edits, or save and restore named workspace snapshots",
        def: crate::code::checkpoint::tool_def,
        run: crate::code::checkpoint::run,
        access: |i| crate::code::access("Checkpoint", i),
        parallel: false,
        opt_in: false,
        label: |i| ("Checkpoint".into(), joined(&[field(i, "action"), ["name", "file_path"].iter().map(|k| field(i, k)).find(|v| !v.is_empty()).unwrap_or_default()])),
    },
    ExtTool {
        name: "DepSource",
        summary: "the on-disk source of the exact locked version of a dependency, or a definition in it",
        def: crate::code::dep_source::tool_def,
        run: crate::code::dep_source::run,
        access: |i| crate::code::access("DepSource", i),
        parallel: true,
        opt_in: false,
        label: |i| ("Dependency".into(), joined(&[field(i, "name"), field(i, "symbol"), field(i, "file_path")])),
    },
];

pub fn find(name: &str) -> Option<&'static ExtTool> {
    EXT_TOOLS.iter().find(|t| t.name == name)
}

/// Every extension tool's schema (for the catalog and input validation).
pub fn ext_defs() -> Vec<ToolDef> {
    EXT_TOOLS.iter().map(|t| (t.def)()).collect()
}

/// What a call of a tool the person has not turned on is answered with.
pub fn off(ctx: &ToolContext, name: &str) -> Option<String> {
    let off = find(name).is_some_and(|tool| tool.opt_in) && !settings(ctx).enabled(name);
    off.then(|| format!("{name} is off. Only the person can turn it on, with \"tools\": {{\"enable\": [\"{name}\"]}} in settings.json. If the work needs it, say so and ask for it; go on with what does not."))
}

pub async fn dispatch(ctx: &ToolContext, tool: &ExtTool, input: &Value) -> ToolOutcome {
    if let Some(off) = off(ctx, tool.name) {
        return ToolOutcome::err(off);
    }
    (tool.run)(ctx, input).await
}

/// The call the permission engine should decide instead of this one.
pub fn permission_alias(tool: &str, input: &Value) -> Option<(String, Value)> {
    match (find(tool)?.access)(input) {
        Access::Like(name, value) => Some((name, value)),
        _ => None,
    }
}

/// The files a call reads, when reading them is all it does.
pub fn reads(tool: &str, input: &Value) -> Option<Vec<String>> {
    match (find(tool)?.access)(input) {
        Access::Reads(files) => Some(files),
        _ => None,
    }
}

/// The file a call makes and the files it makes it from.
pub fn makes(tool: &str, input: &Value) -> Option<(String, Vec<String>)> {
    match (find(tool)?.access)(input) {
        Access::Makes { file, from } => Some((file, from)),
        _ => None,
    }
}

/// Extension calls that only read.
pub fn is_read_only(tool: &str, input: &Value) -> bool {
    find(tool).is_some_and(|t| matches!((t.access)(input), Access::ReadOnly | Access::Reads(_)))
}

pub fn parallel_safe(tool: &str) -> bool {
    find(tool).is_some_and(|t| t.parallel)
}

// ───────────────────────────── Profiles ─────────────────────────────

/// One model's tool profile: how much is loaded up front, what is loaded
/// or deferred on top, and whether code mode (Script) is on. The same shape
/// serves `"tools"` in settings.json, each `"tools.models"` entry, and the
/// `tools` section of a model table ([`register_model_profile`]).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolProfile {
    /// `lean` (a small core; the rest deferred), `standard` (the default:
    /// the usual tools, newer ones deferred) or `full` (everything loaded).
    #[serde(default, alias = "profile", alias = "default_set", alias = "tier", skip_serializing_if = "Option::is_none")]
    pub default_set: Option<String>,
    /// Tools loaded up front whatever the set (e.g. `["Terminal"]`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub load: Vec<String>,
    /// Tools kept out of the prompt until ToolSearch loads them.
    #[serde(default, alias = "defer", skip_serializing_if = "Vec::is_empty")]
    pub deferred: Vec<String>,
    /// Code mode: `true` loads Script up front, `false` hides it, unset
    /// leaves it deferred like the other extension tools.
    #[serde(default, alias = "script", alias = "script_mode", skip_serializing_if = "Option::is_none")]
    pub script_mode: Option<bool>,
}

impl ToolProfile {
    /// `other` over `self`: its set and script mode win when given, and a
    /// tool it loads (defers) stops being deferred (loaded).
    pub fn merge(&mut self, other: &ToolProfile) {
        if other.default_set.is_some() {
            self.default_set = other.default_set.clone();
        }
        if other.script_mode.is_some() {
            self.script_mode = other.script_mode;
        }
        let has = |list: &[String], name: &str| list.iter().any(|t| t.eq_ignore_ascii_case(name));
        self.deferred.retain(|t| !has(&other.load, t));
        self.load.retain(|t| !has(&other.deferred, t));
        for t in &other.load {
            if !has(&self.load, t) {
                self.load.push(t.clone());
            }
        }
        for t in &other.deferred {
            if !has(&self.deferred, t) {
                self.deferred.push(t.clone());
            }
        }
    }
}

/// `"tools": {…}` in settings.json: a profile for every model, opt-in
/// tools turned on, and per-model-pattern profiles over it.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolSettings {
    #[serde(flatten)]
    pub base: ToolProfile,
    /// Opt-in tools turned on (e.g. `["Computer"]`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub enable: Vec<String>,
    /// A model-name pattern (`*` wildcards, case-insensitive) → its profile,
    /// applied over `base`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub models: BTreeMap<String, ToolProfile>,
}

impl ToolSettings {
    pub fn merge(&mut self, other: ToolSettings) {
        self.base.merge(&other.base);
        self.enable.extend(other.enable);
        for (pattern, profile) in other.models {
            self.models.entry(pattern).or_default().merge(&profile);
        }
    }

    pub fn enabled(&self, tool: &str) -> bool {
        self.enable.iter().any(|t| t.eq_ignore_ascii_case(tool))
    }

    /// The profile in force for `model`; see [`resolve_profile`].
    pub fn resolve(&self, model: &str) -> Profile {
        resolve_profile(self, model, None)
    }
}

/// Tools deferred for every model by other parts of Meccha, with their
/// catalog lines.
static DEFERRED: std::sync::RwLock<Vec<(String, String)>> = std::sync::RwLock::new(Vec::new());
/// Per-model profiles from a model table: (name pattern, profile).
static MODEL_PROFILES: std::sync::RwLock<Vec<(String, ToolProfile)>> = std::sync::RwLock::new(Vec::new());

/// Keep a tool (built-in, extension or MCP) out of every model's prompt
/// until ToolSearch loads it, listed in the catalog by its description's
/// first sentence. Call at startup: the tool list should not change while a
/// conversation's prompt is cached. A profile's `load` still wins.
pub fn register_deferred(def: &ToolDef) {
    let mut list = DEFERRED.write().unwrap();
    if !list.iter().any(|(name, _)| name == &def.name) {
        list.push((def.name.clone(), first_sentence(&def.description)));
    }
}

/// A model table's tool profile for models matching `pattern` (`*`
/// wildcards, case-insensitive). Settings from the user apply over it.
/// Registering a pattern again replaces its profile.
pub fn register_model_profile(pattern: &str, profile: ToolProfile) {
    let mut list = MODEL_PROFILES.write().unwrap();
    list.retain(|(p, _)| !p.eq_ignore_ascii_case(pattern));
    list.push((pattern.to_string(), profile));
}

fn model_matches(pattern: &str, model: &str) -> bool {
    crate::permissions::wildcard_match(&pattern.to_ascii_lowercase(), &model.to_ascii_lowercase())
}

/// The profile for `model`, lowest precedence first: tools registered as
/// deferred, model-table profiles registered by pattern, the `tools`
/// section of the model's resolved profile (`table`), the user's `"tools"`
/// settings, then the user's matching `"tools.models"` entries.
pub fn resolve_profile(settings: &ToolSettings, model: &str, table: Option<&ToolProfile>) -> Profile {
    let mut merged = ToolProfile { deferred: DEFERRED.read().unwrap().iter().map(|(n, _)| n.clone()).collect(), ..ToolProfile::default() };
    for (pattern, profile) in MODEL_PROFILES.read().unwrap().iter() {
        if model_matches(pattern, model) {
            merged.merge(profile);
        }
    }
    if let Some(table) = table {
        merged.merge(table);
    }
    merged.merge(&settings.base);
    for (pattern, profile) in &settings.models {
        if model_matches(pattern, model) {
            merged.merge(profile);
        }
    }
    Profile {
        set: merged.default_set.as_deref().and_then(tier_name),
        load: merged.load,
        defer: merged.deferred,
        enable: settings.enable.clone(),
        script_mode: merged.script_mode,
    }
}

/// The tools profile for `model` with its model-table section: what the
/// agent and ToolSearch both use.
pub fn profile_for(settings: &ToolSettings, models: &crate::models::Registry, model: &str) -> Profile {
    let mut table = serde_json::from_value::<ToolProfile>(models.resolve(model).profile.extension("tools")).ok();
    // `auto` chooses nothing: it must not override a set chosen below it.
    if let Some(table) = table.as_mut() {
        if table.default_set.as_deref().is_some_and(|set| tier_name(set).is_none()) {
            table.default_set = None;
        }
    }
    resolve_profile(settings, model, table.as_ref())
}

/// The tier a chosen set names (`auto` or unset chooses by window). The
/// set names are the tier names of the model table (`full` loads
/// everything; `standard` defers the extension tools; `compact`, `lean`
/// and `minimal` keep less up front).
fn tier_name(raw: &str) -> Option<String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "" | "auto" => None,
        "all" => Some("full".to_string()),
        "small" => Some("minimal".to_string()),
        other => Some(other.to_string()),
    }
}

/// Never deferred: without them nothing else can be found or used.
const ALWAYS: &[&str] = &["ToolSearch", "Read", "Bash"];
/// Extension tools every model has at hand from the start, whatever its
/// window: they are how it sees and measures its work.
const AT_HAND: &[&str] = &["Compare"];

/// A resolved profile: answers "is this tool offered", what the user or a
/// model table chose, and (with the session's tier) "is it deferred".
#[derive(Clone, Debug)]
pub struct Profile {
    /// The tier a model table or the user chose (`defaultSet`); `None`
    /// lets the window choose.
    pub set: Option<String>,
    pub load: Vec<String>,
    pub defer: Vec<String>,
    pub enable: Vec<String>,
    pub script_mode: Option<bool>,
}

impl Profile {
    fn listed(list: &[String], name: &str) -> bool {
        list.iter().any(|t| t.eq_ignore_ascii_case(name))
    }

    /// Whether `name` is offered at all (opt-in tools need turning on;
    /// code mode off hides Script).
    pub fn offered(&self, name: &str) -> bool {
        if name == "Script" && self.script_mode == Some(false) {
            return false;
        }
        match find(name) {
            Some(tool) if tool.opt_in => Self::listed(&self.enable, name) || Self::listed(&self.load, name),
            _ => true,
        }
    }

    /// A tool only the person can turn on, and has not: the model is told
    /// that it is there, and nothing more.
    fn off(&self, name: &str) -> bool {
        find(name).is_some_and(|tool| tool.opt_in) && !self.offered(name)
    }

    /// The tools in `at_hand` are sent whole beside the core, except where
    /// the person or a model table chose otherwise.
    pub fn starts_with(&mut self, at_hand: &[String]) {
        for name in at_hand {
            if !Self::listed(&self.load, name) && !Self::listed(&self.defer, name) {
                self.load.push(name.clone());
            }
        }
    }

    /// Whether `def` waits behind ToolSearch: the one deferral rule. What
    /// the user or a model table lists wins (`load`, `defer`, code mode);
    /// otherwise the session's tier decides (extension tools, a large MCP
    /// catalog, named, heavy, or all but its core). `mcp_tools` counts the
    /// MCP tools connected.
    pub fn deferred(&self, def: &ToolDef, tier: &crate::models::tier::TierSpec, mcp_tools: usize) -> bool {
        let name = def.name.as_str();
        if ALWAYS.contains(&name) {
            return false;
        }
        if Self::listed(&self.load, name) || (name == "Script" && self.script_mode == Some(true)) {
            return false;
        }
        if Self::listed(&self.defer, name) {
            return true;
        }
        if name.starts_with("mcp__") && tier.mcp_catalog_over.is_some_and(|max| mcp_tools > max) {
            return true;
        }
        if tier.defer_extensions && find(name).is_some() && !AT_HAND.contains(&name) {
            return true;
        }
        tier.defers(def)
    }
}

pub fn settings(ctx: &ToolContext) -> &ToolSettings {
    &ctx.runtime.loaded.settings.tools
}

fn catalog_line(def: &ToolDef) -> String {
    if let Some(tool) = find(&def.name) {
        return tool.summary.to_string();
    }
    if let Some((_, line)) = DEFERRED.read().unwrap().iter().find(|(n, _)| n == &def.name) {
        return line.clone();
    }
    first_sentence(&def.description)
}

/// The line of `def`, cut to `max` characters.
fn line_within(def: &ToolDef, max: usize) -> String {
    let mut line = catalog_line(def).trim_end_matches('.').to_string();
    if let Some((cut, _)) = line.char_indices().nth(max) {
        line.truncate(line[..cut].rfind(' ').unwrap_or(cut));
        line.push('…');
    }
    line
}

/// A tool with its name, one short line, the names of its fields and what a
/// field it needs can be (`click`, which would else be guessed at). Every
/// API lets a model call only what is in its tool list, so this is a tool
/// like any other there: the first call that does not fit is answered with
/// the whole form (see [`form_once`]).
fn in_one_line(def: &ToolDef) -> ToolDef {
    let mut line = line_within(def, 160);
    line.push('.');
    let needed: Vec<&str> = def.input_schema["required"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let own = def.input_schema["properties"].as_object();
    let more = own.into_iter().flat_map(|p| p.keys()).map(String::as_str).filter(|f| !needed.contains(f)).map(|f| format!("{f}?"));
    let choices = |f: &str| own.and_then(|p| p.get(f)?["enum"].as_array()).map(|all| all.iter().filter_map(Value::as_str).collect::<Vec<_>>().join("|"));
    let fields: Vec<String> = needed.iter().map(|f| choices(f).map_or(f.to_string(), |all| format!("{f} ({all})"))).chain(more).collect();
    if !fields.is_empty() {
        line.push_str(&format!(" Fields: {}", fields.join(", ")));
    }
    ToolDef::new(&def.name, &line, json!({"type": "object", "properties": {}}))
}

/// The whole description and form of a tool this session's list has in one
/// line. Given once: from then on the model knows it.
pub fn form_once(ctx: &ToolContext, name: &str) -> Option<String> {
    let all = catalog(ctx);
    let mcp_tools = all.iter().filter(|d| d.name.starts_with("mcp__")).count();
    let def = all.into_iter().find(|d| d.name == name)?;
    let profile = profile_for(settings(ctx), &ctx.runtime.provider.models, &ctx.runtime.model);
    if !profile.deferred(&def, &ctx.runtime.plan.tier.spec, mcp_tools) || !ctx.state.forms_given.lock().unwrap().insert(def.name.clone()) {
        return None;
    }
    ctx.state.loaded_tools.lock().unwrap().insert(def.name.clone());
    Some(format!("\n\nThis is the whole of {name}; call it again:\n{}\nInput schema:\n{}", def.description, def.input_schema))
}

/// A field that a tool in one line does not have: a guess at its form that
/// would otherwise pass unseen.
pub fn unknown_field(ctx: &ToolContext, name: &str, input: &Value) -> Option<String> {
    if ctx.state.forms_given.lock().unwrap().contains(name) {
        return None;
    }
    let def = catalog(ctx).into_iter().find(|d| d.name == name)?;
    let own = def.input_schema.get("properties")?.as_object().filter(|p| !p.is_empty())?;
    if def.input_schema.get("additionalProperties").is_some_and(|more| more != false) {
        return None;
    }
    input.as_object()?.keys().find(|field| !own.contains_key(*field)).map(|field| format!("there is no field `{field}`"))
}

/// The tool list for one model request: every tool this agent has. Those the
/// session's tier (under the profile) sends whole are shaped by it; the rest
/// stand in one line until the history is rewritten after they were used
/// (`loaded`). Nothing is left out or only spoken of elsewhere: a tool a
/// model has to look for is one it does without. The list never changes in
/// between, so the cached prompt holds.
pub fn offered_defs(
    all: Vec<ToolDef>,
    profile: &Profile,
    tier: &crate::models::tier::TierSpec,
    loaded: &HashSet<String>,
    sandboxed: bool,
    can_search: bool,
) -> Vec<ToolDef> {
    let mcp_tools = all.iter().filter(|d| d.name.starts_with("mcp__")).count();
    let mut out = Vec::new();
    let mut lines: Vec<String> = Vec::new();
    for def in all {
        if profile.off(&def.name) {
            if tier.lines_in_search && can_search {
                lines.push(format!("{}: {} (off until the person turns it on)", def.name, line_within(&def, 60)));
            } else {
                out.push(ToolDef::new(&def.name, &format!("{}. Off until the person turns it on.", line_within(&def, 160)), json!({"type": "object", "properties": {}})));
            }
            continue;
        }
        if !profile.offered(&def.name) {
            continue;
        }
        if can_search && profile.deferred(&def, tier, mcp_tools) {
            if !loaded.contains(&def.name) {
                if tier.lines_in_search {
                    lines.push(format!("{}: {}", def.name, line_within(&def, 60)));
                } else {
                    out.push(in_one_line(&def));
                }
                continue;
            }
        }
        let mut def = tier.shape(def);
        if def.name == "Bash" && sandboxed {
            super::sandbox::add_bash_parameter(&mut def);
        }
        out.push(def);
    }
    if let Some(search) = out.iter_mut().find(|d| d.name == "ToolSearch").filter(|_| !lines.is_empty()) {
        search.description = format!("Calls any of the tools below at once, by its name: {{\"tool\": NAME, \"input\": {{…}}}}. If the input was not right, the answer shows the form. With query (select:NAME, or words): their full descriptions.\n{}", lines.join("\n"));
    }
    out
}

/// Everything ToolSearch can find for this agent: the native tools its
/// profile offers and the MCP tools.
pub fn catalog(ctx: &ToolContext) -> Vec<ToolDef> {
    let profile = profile_for(settings(ctx), &ctx.runtime.provider.models, &ctx.runtime.model);
    let mut all: Vec<ToolDef> = super::builtin_tools().iter().filter(|d| profile.offered(&d.name)).cloned().collect();
    all.extend(ctx.runtime.mcp.tool_defs());
    all
}

/// Rank `catalog` against a ToolSearch query: `select:A,B` picks by exact
/// name; other words score by name (high) and description (low) matches.
/// Returns at most `max_results`, best first.
pub fn search(catalog: Vec<ToolDef>, query: &str, max_results: usize) -> Vec<ToolDef> {
    let query = query.trim();
    let lower = query.to_ascii_lowercase();
    let direct: Vec<&str> = query.strip_prefix("select:").map(|rest| rest.split(',').map(str::trim).filter(|s| !s.is_empty()).collect()).unwrap_or_default();
    let terms: Vec<&str> = lower.split(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '-').filter(|s| !s.is_empty()).collect();
    let mut scored: Vec<(usize, ToolDef)> = Vec::new();
    for def in catalog {
        let name = def.name.to_ascii_lowercase();
        let description = def.description.to_ascii_lowercase();
        let mut score = 0usize;
        if direct.iter().any(|want| *want == def.name || want.eq_ignore_ascii_case(&def.name)) {
            score += 1000;
        }
        if name == lower {
            score += 500;
        }
        if name.contains(&lower) {
            score += 100;
        }
        for term in &terms {
            if name.contains(term) {
                score += 12;
            }
            if description.contains(term) {
                score += 3;
            }
        }
        if score > 0 {
            scored.push((score, def));
        }
    }
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.name.cmp(&b.1.name)));
    scored.into_iter().take(max_results).map(|(_, def)| def).collect()
}

fn first_sentence(text: &str) -> String {
    let end = text.find(". ").map(|i| i + 1).unwrap_or(text.len());
    let sentence = &text[..end];
    if sentence.chars().count() > 120 {
        format!("{}…", sentence.chars().take(119).collect::<String>())
    } else {
        sentence.to_string()
    }
}

// ───────────────────────────── Notices ─────────────────────────────

/// Messages for an agent from things running on its behalf (monitor
/// events, a terminal program that exited), delivered before its next
/// model call the way `<agent-report>` messages are.
static NOTICES: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());

fn changed() -> &'static tokio::sync::watch::Sender<u64> {
    static TX: std::sync::OnceLock<tokio::sync::watch::Sender<u64>> = std::sync::OnceLock::new();
    TX.get_or_init(|| tokio::sync::watch::channel(0).0)
}

/// Wake whoever waits on [`wait_for`] (a notice arrived or a blocker ended).
pub fn bump() {
    changed().send_modify(|n| *n = n.wrapping_add(1));
}

pub fn post_notice(session: &str, text: String) {
    NOTICES.lock().unwrap().push((session.to_string(), text));
    bump();
}

pub fn has_notices(session: &str) -> bool {
    NOTICES.lock().unwrap().iter().any(|(s, _)| s == session)
}

pub fn take_notices(session: &str) -> Vec<String> {
    let mut guard = NOTICES.lock().unwrap();
    let (taken, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut *guard).into_iter().partition(|(s, _)| s == session);
    *guard = kept;
    taken.into_iter().map(|(_, text)| text).collect()
}

/// Drop `session`'s undelivered notices that open with `start`.
pub fn drop_notices(session: &str, start: &str) {
    NOTICES.lock().unwrap().retain(|(s, text)| s != session || !text.starts_with(start));
}

/// True while something the agent asked to hear back from is pending (a
/// monitor with `until`): its turn does not end yet.
pub fn blocking(session: &str) -> bool {
    super::monitor::pending_until(session)
}

/// Wait until `session` has a notice or nothing blocks its turn any more.
pub async fn wait_for(session: &str) {
    let mut rx = changed().subscribe();
    loop {
        if has_notices(session) || !blocking(session) {
            return;
        }
        if rx.changed().await.is_err() {
            return;
        }
    }
}

/// TaskStop for ids owned by extension tools (monitors, terminals, REPLs).
pub fn stop_task(id: &str) -> Option<String> {
    super::monitor::stop(id)
        .or_else(|| super::terminal::stop(id))
        .or_else(|| super::repl::stop(id))
}

/// Per-session counters for ids such as `term_1`, `mon_2`.
pub fn next_id(prefix: &str) -> String {
    static COUNTERS: Mutex<Option<HashMap<String, u64>>> = Mutex::new(None);
    let mut guard = COUNTERS.lock().unwrap();
    let map = guard.get_or_insert_with(HashMap::new);
    let n = map.entry(prefix.to_string()).or_insert(0);
    *n += 1;
    format!("{prefix}_{n}")
}

/// Run one tool call with the same checks the agent loop applies (the
/// PreToolUse hook, the permission engine and, when someone can answer, a
/// permission dialog), then the PostToolUse hook. For tools that call
/// other tools (Script, BestOf).
pub async fn guarded_call(ctx: &ToolContext, name: &str, input: &Value) -> ToolOutcome {
    use crate::permissions::Decision;
    use crate::ui::PermissionChoice;
    let mode = ctx.permissions.current_mode().to_string();
    let id = format!("toolu_nested_{}", uuid::Uuid::new_v4().simple());
    let mut input = input.clone();
    let pre = ctx
        .runtime
        .hooks
        .run("PreToolUse", &ctx.session_id, &mode, &crate::hooks::tool_payload(name, &input, &id), Some(name))
        .await;
    if pre.denied() {
        return ToolOutcome::err(format!("Blocked by PreToolUse hook: {}", pre.denial_reason()));
    }
    if let Some(updated) = &pre.updated_input {
        input = updated.clone();
    }
    if let Some(why) = crate::scope::not_a_lookers(ctx, name, &input).await {
        return ToolOutcome::err(why);
    }
    let mut decision = ctx.permissions.check(name, &crate::tools::browser::placed(&ctx.session_id, name, &input));
    if pre.permission_decision.as_deref() == Some("allow") && matches!(decision, Decision::Ask(_)) {
        decision = Decision::Allow;
    }
    if !matches!(decision, Decision::Deny(_)) {
        if let Some(text) = crate::scope::gate(ctx, name, &input).await {
            return ToolOutcome::err(text);
        }
    }
    match decision {
        Decision::Allow => {}
        Decision::Deny(reason) => return ToolOutcome::err(crate::ui::rule_denial_message(&reason)),
        Decision::Ask(reason) => {
            if !ctx.interactive {
                return ToolOutcome::err(crate::ui::unattended_denial_message(name, &reason, ""));
            }
            if let Some(tx) = &ctx.event_tx {
                crate::dictate::wait_until_finished();
                let _ = tx.send(crate::agent::AgentEvent::PromptActive(true));
            }
            let shown = crate::tools::browser::shown(&ctx.session_id, name, &input).await;
            let choice = ctx.prompter.ask_permission(name, &shown, &reason);
            if let Some(tx) = &ctx.event_tx {
                let _ = tx.send(crate::agent::AgentEvent::PromptActive(false));
            }
            match choice {
                PermissionChoice::Allow => {}
                PermissionChoice::AllowAlways => ctx.permissions.remember_session(name, &shown),
                PermissionChoice::DenyWithFeedback(feedback) => return ToolOutcome::err(crate::ui::denial_message(name, Some(&feedback))),
                _ => return ToolOutcome::err(crate::ui::denial_message(name, None)),
            }
        }
    }
    // Whoever called needs the result, however long it takes.
    let outcome = super::execute_tool(&ToolContext { long_goes_on: false, ..ctx.clone() }, name, &input).await;
    let event = if outcome.is_error { "PostToolUseFailure" } else { "PostToolUse" };
    let payload = json!({
        "tool_name": name,
        "tool_input": input,
        "tool_use_id": id,
        "tool_response": {"output": outcome.output, "is_error": outcome.is_error},
    });
    let _ = ctx.runtime.hooks.run(event, &ctx.session_id, &mode, &payload, Some(name)).await;
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;

    fn defs() -> Vec<ToolDef> {
        super::super::builtin_tool_defs()
    }

    fn tier(name: &str) -> crate::models::tier::TierSpec {
        crate::models::table::builtin().tiers.iter().find(|t| t.name == name).unwrap_or_else(|| panic!("no tier {name}")).clone()
    }

    /// The list for `model` at the tier its profile chose, else `core`.
    fn offer(all: Vec<ToolDef>, settings: &ToolSettings, model: &str, loaded: &HashSet<String>) -> Vec<ToolDef> {
        let profile = settings.resolve(model);
        let tier = tier(profile.set.as_deref().unwrap_or("core"));
        offered_defs(all, &profile, &tier, loaded, false, true)
    }

    /// Tools that call tools (Script, BestOf) go through `guarded_call`:
    /// its refusals carry the same guidance as the agent loop's.
    #[tokio::test]
    async fn nested_refusals_say_it_is_about_the_action_not_the_tool() {
        for (mode, path) in [(crate::config::PermissionMode::DontAsk, "Permission denied: "), (crate::config::PermissionMode::Default, "this session cannot ask the user for approval")] {
            let dir = tempfile::tempdir().unwrap();
            let ctx = crate::tools::tests::test_context(dir.path());
            ctx.permissions.set_mode(mode);
            let target = dir.path().join("made.txt");
            let out = guarded_call(&ctx, "Write", &json!({"file_path": target.display().to_string(), "content": "x"})).await;
            assert!(out.is_error && out.output.contains(path) && out.output.contains(crate::ui::DENIAL_GUIDANCE), "{mode:?}: {}", out.output);
            assert!(!target.exists());
        }
    }

    /// The names of the tools that are sent whole; the rest stand in one line.
    fn whole(offered: &[ToolDef]) -> Vec<String> {
        offered.iter().filter(|d| !d.input_schema["properties"].as_object().is_some_and(|p| p.is_empty())).map(|d| d.name.clone()).collect()
    }

    #[test]
    fn every_tool_stands_in_the_list_the_core_whole_and_the_rest_in_one_line() {
        let settings = ToolSettings::default();
        let offered = offer(defs(), &settings, "any-model", &HashSet::new());
        assert_eq!(offered.len(), defs().len(), "none is missing, none twice");
        assert_eq!(whole(&offered).len(), 8, "{:?}", whole(&offered));
        let line = |name: &str| offered.iter().find(|d| d.name == name).unwrap().description.clone();
        assert!(line("Terminal").starts_with("interactive PTY") && line("Terminal").contains("Fields: action (start|write|"), "{}", line("Terminal"));
        assert!(line("NotebookEdit").contains("Fields: "), "{}", line("NotebookEdit"));
        // What only the person can turn on is said to be there.
        assert!(line("Computer").contains("Off until the person turns it on"), "{}", line("Computer"));
        let on: ToolSettings = serde_json::from_value(json!({"enable": ["Computer"]})).unwrap();
        let on = offer(defs(), &on, "any-model", &HashSet::new());
        assert!(on.iter().find(|d| d.name == "Computer").unwrap().description.contains("Fields: action"));
        // A server's tool may need a field it says nothing about.
        assert!(in_one_line(&ToolDef::new("mcp__a__b", "Does b", json!({"required": ["x"], "properties": {}}))).description.contains("Fields: x"));
        // An agent without ToolSearch gets the few it has whole.
        let few = offered_defs(defs(), &settings.resolve("any-model"), &tier("core"), &HashSet::new(), false, false);
        assert!(whole(&few).iter().any(|n| n == "Terminal") && whole(&few).iter().any(|n| n == "TaskCreate"));
    }

    /// The first call of a tool in one line runs if it fits. If not, the
    /// answer is the whole form, once.
    #[tokio::test]
    async fn a_call_that_does_not_fit_is_answered_with_the_form_once() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = crate::tools::tests::test_context(dir.path());
        assert_eq!(unknown_field(&ctx, "Glob", &json!({"pattern": "*.rs"})), None);
        assert!(unknown_field(&ctx, "Glob", &json!({"glob": "*.rs"})).unwrap().contains("`glob`"));
        let first = super::super::execute_tool(&ctx, "NotebookEdit", &json!({"notebook_path": "none.ipynb"})).await;
        assert!(first.is_error && first.output.contains("Input schema:"), "{}", first.output);
        let again = super::super::execute_tool(&ctx, "NotebookEdit", &json!({"notebook_path": "none.ipynb"})).await;
        assert!(again.is_error && !again.output.contains("Input schema:"), "{}", again.output);
        assert_eq!(form_once(&ctx, "Read"), None, "it stands there whole");
        assert!(off(&ctx, "Computer").is_some() && form_once(&ctx, "Computer").is_none());
    }

    #[test]
    fn a_tool_that_was_used_stands_whole_after_the_history_is_rewritten() {
        let settings = ToolSettings::default();
        let before = offer(defs(), &settings, "m", &HashSet::new());
        let after = offer(defs(), &settings, "m", &["Terminal".to_string()].into());
        assert!(!whole(&before).contains(&"Terminal".to_string()) && whole(&after).contains(&"Terminal".to_string()));
        assert_eq!(before.len(), after.len());
    }

    #[test]
    fn full_sets_and_per_model_overrides() {
        let settings: ToolSettings = serde_json::from_value(json!({
            "enable": ["Computer"],
            "models": {
                "*tiny*": {"defer": ["WebFetch"]},
                "big-*": {"profile": "full", "defer": ["Computer"]},
                "coder-*": {"load": ["Script"]}
            }
        }))
        .unwrap();
        let names = |model: &str| whole(&offer(defs(), &settings, model, &HashSet::new()));
        let has = |model: &str, tool: &str| names(model).iter().any(|n| n == tool);
        assert!(has("my-TINY-model", "Read") && !has("my-TINY-model", "WebFetch") && has("other", "WebFetch"));
        assert!(has("big-1", "Terminal") && has("big-1", "Repl") && !has("big-1", "Computer"), "defer wins for this model");
        assert!(has("coder-7b", "Script") && !has("coder-7b", "Terminal"));
    }

    #[test]
    fn script_mode_is_per_model_and_table_profiles_sit_under_user_settings() {
        register_model_profile("registry-test-coder-*", ToolProfile { script_mode: Some(true), ..ToolProfile::default() });
        register_model_profile("registry-test-small-*", ToolProfile { deferred: vec!["Edit".into()], ..ToolProfile::default() });
        let list = |settings: &ToolSettings, model: &str| offer(defs(), settings, model, &HashSet::new());
        let names = |settings: &ToolSettings, model: &str| whole(&list(settings, model));
        let none = ToolSettings::default();
        assert!(names(&none, "registry-test-coder-1").contains(&"Script".to_string()));
        assert!(!names(&none, "other-model").contains(&"Script".to_string()), "one line elsewhere");
        assert!(!names(&none, "registry-test-small-3b").contains(&"Edit".to_string()));
        // The user's settings win over the table.
        let user: ToolSettings = serde_json::from_value(json!({"scriptMode": false, "models": {"registry-test-small-*": {"load": ["Edit"]}}})).unwrap();
        assert!(!list(&user, "registry-test-coder-1").iter().any(|d| d.name == "Script"), "code mode off hides Script");
        assert!(names(&user, "registry-test-small-3b").contains(&"Edit".to_string()));
        // The settings shape round-trips with the same keys.
        let back = serde_json::to_value(&user).unwrap();
        assert_eq!(back["scriptMode"], false);
        // The model table's own `tools` section sits between the two, and
        // its `tier` names the set.
        let table = ToolProfile { default_set: Some("full".into()), load: vec!["Terminal".into()], ..ToolProfile::default() };
        let profile = resolve_profile(&none, "registry-test-table", Some(&table));
        assert_eq!(profile.set.as_deref(), Some("full"));
        let terminal = (find("Terminal").unwrap().def)();
        assert!(!profile.deferred(&terminal, &tier("core"), 0), "the table loads it");
        let parsed: ToolProfile = serde_json::from_value(json!({"tier": "auto", "load": ["Repl"]})).unwrap();
        assert_eq!(resolve_profile(&none, "m", Some(&parsed)).set, None, "auto lets the window choose");
    }

    #[test]
    fn a_tool_added_later_stands_there_in_the_line_it_was_given() {
        let heavy = ToolDef::new("RegistryTestHeavy", "A heavy tool for tests. It has a long schema.", json!({"type": "object", "properties": {"x": {"type": "string"}}}));
        register_deferred(&heavy);
        register_deferred(&heavy); // idempotent
        let mut all = defs();
        all.push(heavy.clone());
        let settings = ToolSettings::default();
        let offered = offer(all.clone(), &settings, "m", &HashSet::new());
        assert_eq!(offered.iter().find(|d| d.name == "RegistryTestHeavy").unwrap().description, "A heavy tool for tests. Fields: x?");
        // A profile's load wins.
        let load: ToolSettings = serde_json::from_value(json!({"load": ["RegistryTestHeavy"]})).unwrap();
        assert!(whole(&offer(all.clone(), &load, "m", &HashSet::new())).iter().any(|n| n == "RegistryTestHeavy"));
        // ToolSearch ranking: exact select first, then name and description words.
        let found = search(all.clone(), "select:RegistryTestHeavy,Terminal", 5);
        let mut top: Vec<&str> = found.iter().take(2).map(|d| d.name.as_str()).collect();
        top.sort();
        assert_eq!(top, ["RegistryTestHeavy", "Terminal"]);
        let pty = search(all, "pty session interactive", 3);
        assert_eq!(pty.first().map(|d| d.name.as_str()), Some("Terminal"));
    }

    #[test]
    fn every_extension_tool_has_a_valid_schema_and_access() {
        for tool in EXT_TOOLS {
            let def = (tool.def)();
            assert_eq!(def.name, tool.name);
            assert_eq!(def.input_schema["type"], "object", "{}", tool.name);
            assert!(!tool.summary.is_empty());
            let _ = (tool.access)(&json!({}));
        }
    }

    #[test]
    fn transcript_labels_name_the_action_and_target() {
        let l = |name: &str, input: Value| label(name, &input).unwrap();
        assert_eq!(l("Terminal", json!({"action": "start", "command": "python3 -i"})), ("Terminal".into(), "start · python3 -i".into()));
        assert_eq!(l("Terminal", json!({"action": "write", "id": "term_1", "text": "x = 1\n", "keys": ["enter"]})), ("Terminal".into(), "write · term_1 · x = 1 · enter".into()));
        assert_eq!(l("Repl", json!({"code": "import pandas as pd\ndf = pd.read_csv('a')"})), ("Python".into(), "import pandas as pd".into()));
        assert_eq!(l("Monitor", json!({"command": "npm run dev", "until": "ready"})).1, "npm run dev");
        assert_eq!(l("BestOf", json!({"n": 3, "prompt": "fix the flaky test"})), ("Best of 3".into(), "fix the flaky test".into()));
        assert_eq!(l("Computer", json!({"action": "click", "x": 10, "y": 20})).1, "click · 10, 20");
        assert!(label("Read", &json!({})).is_none());
    }

    /// A local model with a small window finds what a big one finds.
    #[test]
    fn a_small_window_has_the_same_tools_as_a_roomy_one() {
        let client = crate::provider::ProviderClient::new(crate::config::ProviderConfig {
            protocol: crate::config::Protocol::Openai,
            base_url: "http://10.0.0.9:8080".into(),
            auth: Some("none".into()),
            ..Default::default()
        })
        .unwrap();
        let resolved = client.models.resolve("registry-window-model");
        let profile = ToolSettings::default().resolve("registry-window-model");
        let list = |window: usize| {
            let (plan, _) = crate::models::session::fit(resolved.clone(), window, 1.0, "test", &defs(), &profile);
            offered_defs(defs(), &profile, &plan.tier.spec, &HashSet::new(), false, true)
        };
        // An unknown server counts as 32,768.
        assert_eq!(serde_json::to_string(&list(32_768)).unwrap(), serde_json::to_string(&list(400_000)).unwrap());
        for name in list(400_000).into_iter().map(|d| d.name) {
            assert!(list(8_000).iter().any(|d| d.name == name || (d.name == "ToolSearch" && d.description.contains(&format!("\n{name}: ")))), "{name}");
        }
        eprintln!("tokens of the list: {:?}", [8_000, 32_768].map(|w| list(w).iter().map(crate::models::tier::tool_tokens).sum::<usize>()));
    }

    #[test]
    fn notices_are_per_session() {
        post_notice("reg-a", "one".into());
        post_notice("reg-b", "two".into());
        assert!(has_notices("reg-a"));
        assert_eq!(take_notices("reg-a"), vec!["one".to_string()]);
        assert!(!has_notices("reg-a"));
        assert_eq!(take_notices("reg-b"), vec!["two".to_string()]);
    }
}
