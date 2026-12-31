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
        label: |i| ("Compare".into(), [field(i, "result"), field(i, "reference")].iter().filter(|p| !p.is_empty()).map(|p| p.rsplit('/').next().unwrap_or(p).to_string()).collect::<Vec<_>>().join(" with ")),
    },
    ExtTool {
        name: crate::first_look::TOOL,
        summary: "see the real things a request rests on before you start",
        def: crate::first_look::tool_def,
        run: crate::first_look::tool_run,
        // Its searches go by the rules for searches.
        access: |_| Access::ReadOnly,
        parallel: false,
        label: |i| ("Look up".into(), i["look"].as_array().into_iter().flatten().map(|l| field(l, "for")).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" · ")),
    },
    ExtTool {
        name: "Watch",
        summary: "see what happens in a video or animation and hear a sound: timed frames, movement, cuts, loudness, beat; or hold two against each other; or watch along live: the person's camera, a window, the screen, a film, a stream, and tell them at once what they wait for",
        def: super::watch::tool_def,
        run: super::watch::run,
        access: super::watch::access,
        parallel: false,
        label: |i| ("Watch".into(), super::watch::label(i)),
    },
    ExtTool {
        name: "Generate",
        summary: "have a model or program built for it make a picture or whatever else has a card here, several to choose from; you direct",
        def: super::generate::tool_def,
        run: super::generate::run,
        access: super::generate::access,
        parallel: false,
        label: |i| ("Generate".into(), joined(&[field(i, "action"), field(i, "name"), field(i, "to")])),
    },
    ExtTool {
        name: "Plugins",
        summary: "add a capability that is missing here: find and install plugins, skills and tool servers for programs (3D, game engines, video, sound and more), or connect a tool server you wrote yourself",
        def: crate::plugins::tool_def,
        run: crate::plugins::run,
        access: crate::plugins::access,
        parallel: false,
        label: |i| ("Plugins".into(), joined(&[field(i, "action"), field(i, "name"), field(i, "query")])),
    },
    ExtTool {
        name: "Paint",
        summary: "make a picture from a described scene (lit forms, real materials, exact pixels at any size), or turn a real picture into a scene to start from",
        def: super::paint::tool_def,
        run: super::paint::run,
        access: super::paint::access,
        parallel: false,
        label: |i| ("Paint".into(), field(i, "to").rsplit('/').next().unwrap_or_default().to_string()),
    },
    ExtTool {
        name: "Terminal",
        summary: "interactive PTY sessions (REPLs, TUIs, git rebase -i, prompts) with keys, screens and handover to the user",
        def: super::terminal::tool_def,
        run: super::terminal::run,
        access: super::terminal::access,
        parallel: false,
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
        label: |i| ("Monitor".into(), ["command", "file", "watch", "socket", "task_id"].iter().map(|k| field(i, k)).find(|v| !v.is_empty()).unwrap_or_default()),
    },
    ExtTool {
        name: "Script",
        summary: "run JavaScript that calls Meccha tools (read, grep, bash, edit, ...) and returns only the part you need",
        def: super::script::tool_def,
        run: super::script::run,
        access: |_| Access::ReadOnly,
        parallel: false,
        label: |i| ("Script".into(), described(i, "code")),
    },
    ExtTool {
        name: "Repl",
        summary: "persistent Python and Node sessions whose variables and imports survive between calls",
        def: super::repl::tool_def,
        run: super::repl::run,
        access: super::repl::access,
        parallel: false,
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
        label: |i| ("Worktree".into(), joined(&[field(i, "action"), field(i, "id")])),
    },
    ExtTool {
        name: "BestOf",
        summary: "run n isolated attempts at one task in parallel, check each with a command, keep the best",
        def: super::worktree::best_of_def,
        run: super::worktree::best_of,
        access: |_| Access::Ask,
        parallel: false,
        label: |i| (format!("Best of {}", i.get("n").and_then(|n| n.as_u64()).unwrap_or(2).max(2)), described(i, "prompt")),
    },
    ExtTool {
        name: "ContextStatus",
        summary: "tokens used and left in your context window, the biggest tool results, and clearing them",
        def: super::context_tools::status_def,
        run: super::context_tools::status,
        access: |_| Access::ReadOnly,
        parallel: true,
        label: |_| ("Context".into(), String::new()),
    },
    ExtTool {
        name: "Handoff",
        summary: "end this context window on purpose with your own summary and continue in a fresh one",
        def: super::context_tools::handoff_def,
        run: super::context_tools::handoff,
        access: |_| Access::ReadOnly,
        parallel: false,
        label: |_| ("Handoff".into(), String::new()),
    },
    ExtTool {
        name: "Computer",
        summary: "desktop control: windows and their controls by name, screenshots, mouse and keyboard, any program (Windows, WSL, macOS, X11, Wayland)",
        def: super::computer::tool_def,
        run: super::computer::run,
        access: super::computer::access,
        parallel: false,
        label: |i| ("Computer".into(), super::computer::call_label(i)),
    },
    // Code intelligence (src/code): access by `crate::code::access`.
    ExtTool {
        name: "Lsp",
        summary: "go to definition, references, callers, hover, symbols, rename and diagnostics from the project's language server",
        def: crate::code::lsp::tool::tool_def,
        run: crate::code::lsp::tool::run,
        access: |i| crate::code::access("Lsp", i),
        parallel: false,
        label: |i| ("Lsp".into(), joined(&[field(i, "action"), ["symbol", "query", "file_path"].iter().map(|k| field(i, k)).find(|v| !v.is_empty()).unwrap_or_default()])),
    },
    ExtTool {
        name: "CodeSearch",
        summary: "ranked search for code by what it does or by identifiers; returns the matching functions",
        def: crate::code::search::tool_def,
        run: crate::code::search::run,
        access: |i| crate::code::access("CodeSearch", i),
        parallel: true,
        label: |i| ("Code search".into(), format!("\"{}\"", field(i, "query"))),
    },
    ExtTool {
        name: "SymbolEdit",
        summary: "replace, insert before or after, or delete a whole function, class or method by name",
        def: crate::code::symbol_edit::tool_def,
        run: crate::code::symbol_edit::run,
        access: |i| crate::code::access("SymbolEdit", i),
        parallel: false,
        label: |i| ("Symbol edit".into(), joined(&[field(i, "action"), field(i, "symbol"), field(i, "file_path")])),
    },
    ExtTool {
        name: "AstGrep",
        summary: "structural search and rewrite with code patterns like `$A.unwrap()`",
        def: crate::code::astgrep::tool_def,
        run: crate::code::astgrep::run,
        access: |i| crate::code::access("AstGrep", i),
        parallel: false,
        label: |i| ("AstGrep".into(), joined(&[first_line(&field(i, "pattern")), if field(i, "rewrite").is_empty() { String::new() } else { format!("→ {}", first_line(&field(i, "rewrite"))) }])),
    },
    ExtTool {
        name: "TestImpact",
        summary: "which tests a change affects and the commands that run them; run them, against a baseline too",
        def: crate::code::test_impact::tool_def,
        run: crate::code::test_impact::run,
        access: |i| crate::code::access("TestImpact", i),
        parallel: false,
        label: |i| ("Test impact".into(), if i.get("run").and_then(|v| v.as_bool()).unwrap_or(false) { "run".into() } else { String::new() }),
    },
    ExtTool {
        name: "Debug",
        summary: "breakpoints, stepping, stack, variables and eval in a running program through a debug adapter",
        def: crate::code::dap::tool_def,
        run: crate::code::dap::run,
        access: |i| crate::code::access("Debug", i),
        parallel: false,
        label: |i| ("Debug".into(), joined(&[field(i, "action"), ["program", "expression", "name", "file"].iter().map(|k| field(i, k)).find(|v| !v.is_empty()).unwrap_or_default()])),
    },
    ExtTool {
        name: "ApplyPatch",
        summary: "multi-file edits in the `*** Begin Patch` format (add, update, move and delete files at once)",
        def: crate::code::patch::tool_def,
        run: crate::code::patch::run,
        access: |i| crate::code::access("ApplyPatch", i),
        parallel: false,
        label: |i| {
            let files = crate::code::patch::parse(super::names::given("ApplyPatch", i, "patch").and_then(|v| v.as_str()).unwrap_or("")).map(|hunks| hunks.iter().flat_map(|h| h.paths()).collect::<Vec<_>>()).unwrap_or_default();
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
        label: |i| ("Checkpoint".into(), joined(&[field(i, "action"), ["name", "file_path"].iter().map(|k| field(i, k)).find(|v| !v.is_empty()).unwrap_or_default()])),
    },
    ExtTool {
        name: "DepSource",
        summary: "the on-disk source of the exact locked version of a dependency, or a definition in it",
        def: crate::code::dep_source::tool_def,
        run: crate::code::dep_source::run,
        access: |i| crate::code::access("DepSource", i),
        parallel: true,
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

pub async fn dispatch(ctx: &ToolContext, tool: &ExtTool, input: &Value) -> ToolOutcome {
    if lacks_a_desktop(tool.name) && !settings(ctx).enabled(tool.name) && !(cfg!(test) && input["display"] == "test") {
        return ToolOutcome::err(format!(
            "{} needs a desktop, and there is none here (a server, a container or a remote shell). Use the program's own command line or files with Bash, or Browser for anything on the web.",
            tool.name
        ));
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

/// `"tools": {…}` in settings.json: a profile for every model, tools
/// offered whatever this machine looks like, and per-model-pattern profiles
/// over it.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolSettings {
    #[serde(flatten)]
    pub base: ToolProfile,
    /// Tools offered even where what they need was not found (`["Computer"]`
    /// where no desktop shows).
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
/// What works on a desktop, and is offered wherever there is one.
const NEEDS_A_DESKTOP: &[&str] = &["Computer"];

fn lacks_a_desktop(name: &str) -> bool {
    NEEDS_A_DESKTOP.contains(&name) && !desktop_here()
}

/// Whether this session has a desktop to look at and act on. It does not
/// change while Meccha runs, so neither does the tool list. A test never
/// touches the desktop of whoever runs it.
pub fn desktop_here() -> bool {
    static HERE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    !cfg!(test) && *HERE.get_or_init(|| has_desktop(std::env::consts::OS, |name| std::env::var_os(name).is_some_and(|v| !v.is_empty()), || {
        // In WSL the desktop people mean is Windows'.
        crate::daemon::notify::is_wsl() && super::sandbox::which("powershell.exe").is_some()
    }))
}

fn has_desktop(os: &str, set: impl Fn(&str) -> bool, windows_around: impl Fn() -> bool) -> bool {
    match os {
        // A shell reached over SSH has no part in the desktop there.
        "windows" | "macos" => !set("SSH_CONNECTION"),
        _ => set("DISPLAY") || set("WAYLAND_DISPLAY") || windows_around(),
    }
}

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

    /// Whether `name` is offered at all (what needs a desktop only where
    /// there is one; code mode off hides Script).
    pub fn offered(&self, name: &str) -> bool {
        if name == "Script" && self.script_mode == Some(false) {
            return false;
        }
        !lacks_a_desktop(name) || Self::listed(&self.enable, name) || Self::listed(&self.load, name)
    }

    /// The tools in `at_hand` are loaded from the start and all others wait,
    /// except where the person or a model table chose otherwise.
    pub fn starts_with(&mut self, at_hand: &[String], all: &[ToolDef]) {
        for def in all {
            if Self::listed(&self.load, &def.name) || Self::listed(&self.defer, &def.name) {
                continue;
            }
            let list = if Self::listed(at_hand, &def.name) { &mut self.load } else { &mut self.defer };
            list.push(def.name.clone());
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

/// The tool list for one model request: every tool the session's tier
/// (under the profile) sends up front, shaped by the tier, plus the
/// deferred ones in `loaded` (those that joined the list, see
/// `agent::loaded_tools`), with the deferred catalog appended to
/// ToolSearch's description (fixed for the session, so the cached prompt
/// never changes because of it). Without ToolSearch (`can_search` false)
/// nothing is deferred: there would be no way to load it.
pub fn offered_defs(
    all: Vec<ToolDef>,
    profile: &Profile,
    tier: &crate::models::tier::TierSpec,
    loaded: &HashSet<String>,
    sandboxed: bool,
    can_search: bool,
) -> Vec<ToolDef> {
    let mcp_tools = all.iter().filter(|d| d.name.starts_with("mcp__")).count();
    let mut catalog: Vec<String> = Vec::new();
    let mut out = Vec::new();
    for def in all {
        if !profile.offered(&def.name) {
            continue;
        }
        if can_search && profile.deferred(&def, tier, mcp_tools) {
            catalog.push(if tier.catalog_names_only { def.name.clone() } else { format!("{} — {}", def.name, catalog_line(&def)) });
            if !loaded.contains(&def.name) {
                continue;
            }
        }
        let mut def = tier.shape(def);
        if def.name == "Bash" && sandboxed {
            super::sandbox::add_bash_parameter(&mut def);
        }
        out.push(def);
    }
    if !catalog.is_empty() {
        if let Some(search) = out.iter_mut().find(|d| d.name == "ToolSearch") {
            if tier.catalog_names_only {
                search.description.push_str("\n\nDeferred tools (load with select:Name, then call them): ");
                search.description.push_str(&catalog.join(", "));
            } else {
                search.description.push_str("\n\nDeferred tools (not in your tool list until loaded; load with select:Name, then call them):\n- ");
                search.description.push_str(&catalog.join("\n- "));
            }
        }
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

/// The native tools that wait behind ToolSearch, each with what it is for.
pub fn waiting(ctx: &ToolContext) -> Vec<(String, String)> {
    let profile = profile_for(settings(ctx), &ctx.runtime.provider.models, &ctx.runtime.model);
    let spec = &ctx.runtime.plan.tier.spec;
    super::builtin_tools().iter().filter(|d| profile.offered(&d.name) && profile.deferred(d, spec, 0)).map(|d| (d.name.clone(), catalog_line(d))).collect()
}

/// Rank `catalog` against a ToolSearch query: `select:A,B` gives those by
/// exact name, all of them and no others; other words score by name (high)
/// and description (low) matches, at most `max_results`, best first.
pub fn search(catalog: Vec<ToolDef>, query: &str, max_results: usize) -> Vec<ToolDef> {
    let query = query.trim();
    let lower = query.to_ascii_lowercase();
    let direct: Vec<&str> = query.strip_prefix("select:").map(|rest| rest.split(',').map(str::trim).filter(|s| !s.is_empty()).collect()).unwrap_or_default();
    // Asked for by name, those come and no others: "select" and "computer"
    // are words of many tools.
    let named: Vec<ToolDef> = catalog.iter().filter(|def| direct.iter().any(|want| want.eq_ignore_ascii_case(&def.name))).cloned().collect();
    if !named.is_empty() {
        return named;
    }
    let lower = lower.trim_start_matches("select:").to_string();
    let terms: Vec<&str> = lower.split(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '-').filter(|s| !s.is_empty()).collect();
    // The catalog's line says in plain words what a tool is for.
    let texts: Vec<(String, String)> = catalog.iter().map(|def| (def.name.to_ascii_lowercase(), format!("{} {}", catalog_line(def), def.description).to_ascii_lowercase())).collect();
    // A word of one or two letters is in the middle of many others.
    let has = |text: &str, term: &str| if term.len() < 3 { text.split(|c: char| !c.is_ascii_alphanumeric()).any(|word| word == term) } else { text.contains(term) };
    // The fewer tools a word is in, the more it says: of "work a desktop
    // program" that is "desktop".
    let says: Vec<(&str, f64)> = terms
        .iter()
        .map(|term| {
            let tools = texts.iter().filter(|(name, description)| has(name, term) || has(description, term)).count();
            (*term, (1.0 + texts.len() as f64 / tools.max(1) as f64).ln())
        })
        .collect();
    let mut scored: Vec<(f64, ToolDef)> = Vec::new();
    for (def, (name, description)) in catalog.into_iter().zip(&texts) {
        let mut score = 0.0;
        if *name == lower {
            score += 500.0;
        }
        if name.contains(&lower) {
            score += 100.0;
        }
        for (term, weight) in &says {
            if has(name, term) {
                score += 12.0 * weight;
            }
            if has(description, term) {
                score += 3.0 * weight;
            }
        }
        if score > 0.0 {
            scored.push((score, def));
        }
    }
    scored.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.name.cmp(&b.1.name)));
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
static NOTICES: Mutex<Vec<Notice>> = Mutex::new(Vec::new());

struct Notice {
    session: String,
    says: Says,
    /// When the newest of it was seen.
    at: std::time::Instant,
    /// The agent asked to be told of it even in the middle of a thought.
    now: bool,
    /// It is read along with the next thing and begins no step by itself.
    aside: bool,
}

enum Says {
    Text(String),
    Lines(Lines),
    /// What a source has to say is worded when it is read: words that were
    /// still changing are never old then.
    Live { id: String, body: Body },
}

/// Gives what was not told yet; nothing: an empty text.
pub type Body = std::sync::Arc<dyn Fn() -> String + Send + Sync>;

/// What a source that is watched has said. What it says before the agent has
/// read the last of it joins that: one event with everything up to now, not
/// one after another that are long past.
pub struct Lines {
    pub id: String,
    pub source: String,
    pub lines: Vec<String>,
    pub ended: Option<String>,
    /// Where a text too long to show is put.
    pub session_dir: std::path::PathBuf,
}

/// The most of one event that is shown at once; the whole is in a file then.
const EVENT_CAP: usize = 4_000;

/// How long ago, where that is long enough to matter.
fn age(at: std::time::Instant) -> String {
    let ago = at.elapsed().as_secs_f64();
    if ago < 0.5 { String::new() } else { format!(" seen=\"{ago:.1}s ago\"") }
}

impl Notice {
    fn text(self) -> String {
        let age = age(self.at);
        match self.says {
            Says::Text(text) => match text.strip_prefix("<background-task ") {
                Some(rest) => format!("<background-task{age} {rest}"),
                None => text,
            },
            Says::Live { id, body } => match body() {
                text if text.is_empty() => text,
                text => format!("<monitor-event id=\"{}\"{age}>\n{text}\n</monitor-event>", id.replace('"', "'")),
            },
            Says::Lines(said) => {
                let ended = said.ended.map(|e| format!(" ended=\"{}\"", e.replace('"', "'"))).unwrap_or_default();
                let head = format!("<monitor-event id=\"{}\" source=\"{}\"", said.id, said.source.replace('"', "'"));
                let body = crate::compaction::kept_whole(&said.session_dir, "monitor", &said.lines.join("\n"), EVENT_CAP);
                if body.is_empty() {
                    return format!("{head}{age}{ended} />");
                }
                format!("{head} lines=\"{}\"{age}{ended}>\n{body}\n</monitor-event>", said.lines.len())
            }
        }
    }
}

fn changed() -> &'static tokio::sync::watch::Sender<u64> {
    static TX: std::sync::OnceLock<tokio::sync::watch::Sender<u64>> = std::sync::OnceLock::new();
    TX.get_or_init(|| tokio::sync::watch::channel(0).0)
}

/// Wake whoever waits on [`wait_for`] (a notice arrived or a blocker ended).
pub fn bump() {
    changed().send_modify(|n| *n = n.wrapping_add(1));
}

pub fn post_notice(session: &str, text: String) {
    NOTICES.lock().unwrap().push(Notice { session: session.to_string(), says: Says::Text(text), at: std::time::Instant::now(), now: false, aside: false });
    bump();
}

/// Tell `session` what a watched source says; `now`: see [`cuts_in`].
pub fn post_lines(session: &str, said: Lines, now: bool) {
    {
        let mut waiting = NOTICES.lock().unwrap();
        let at = std::time::Instant::now();
        let same = waiting.iter_mut().find_map(|n| match &mut n.says {
            Says::Lines(before) if n.session == session && before.id == said.id => Some((before, &mut n.at, &mut n.now)),
            _ => None,
        });
        match same {
            Some((before, seen, urgent)) => {
                before.lines.extend(said.lines);
                before.ended = said.ended.or(before.ended.take());
                *seen = at;
                *urgent |= now;
            }
            None => waiting.push(Notice { session: session.to_string(), says: Says::Lines(said), at, now, aside: false }),
        }
    }
    bump();
}

/// Tell `session` that the source `id` has something to say; `now`: see
/// [`cuts_in`].
pub fn post_live(session: &str, id: &str, now: bool, body: &Body) {
    {
        let mut waiting = NOTICES.lock().unwrap();
        let at = std::time::Instant::now();
        match waiting.iter_mut().find(|n| n.session == session && matches!(&n.says, Says::Live { id: known, .. } if known == id)) {
            Some(before) => {
                before.at = at;
                before.now |= now;
                before.aside = false;
            }
            None => waiting.push(Notice { session: session.to_string(), says: Says::Live { id: id.to_string(), body: body.clone() }, at, now, aside: false }),
        }
    }
    bump();
}

/// The same for what `session` need not act on: it is read with whatever
/// comes next, and wakes nobody.
pub fn post_aside(session: &str, id: &str, body: &Body) {
    let mut waiting = NOTICES.lock().unwrap();
    let at = std::time::Instant::now();
    if !waiting.iter().any(|n| n.session == session && matches!(&n.says, Says::Live { id: known, .. } if known == id)) {
        waiting.push(Notice { session: session.to_string(), says: Says::Live { id: id.to_string(), body: body.clone() }, at, now: false, aside: true });
    }
}

/// The agent has read elsewhere what `id` had to say.
pub fn drop_live(session: &str, id: &str) {
    NOTICES.lock().unwrap().retain(|n| n.session != session || !matches!(&n.says, Says::Live { id: known, .. } if known == id));
}

pub fn has_notices(session: &str) -> bool {
    NOTICES.lock().unwrap().iter().any(|n| n.session == session && !n.aside)
}

pub fn take_notices(session: &str) -> Vec<String> {
    let taken: Vec<Notice> = {
        let mut guard = NOTICES.lock().unwrap();
        let (taken, kept) = std::mem::take(&mut *guard).into_iter().partition(|n| n.session == session);
        *guard = kept;
        taken
    };
    taken.into_iter().map(Notice::text).filter(|text| !text.is_empty()).collect()
}

/// Drop `session`'s undelivered notices that open with `start`.
pub fn drop_notices(session: &str, start: &str) {
    NOTICES.lock().unwrap().retain(|n| n.session != session || !matches!(&n.says, Says::Text(text) if text.starts_with(start)));
}

/// Whether something waits that the agent wants to know at once.
pub fn urgent(session: &str) -> bool {
    NOTICES.lock().unwrap().iter().any(|n| n.now && n.session == session)
}

/// Resolves once [`urgent`]: what the agent is thinking was thought without it.
pub async fn cuts_in(session: &str) {
    let mut rx = changed().subscribe();
    while !urgent(session) {
        if rx.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

/// Until something may have changed ([`bump`]), at most `most`.
pub async fn stir(most: std::time::Duration) {
    let mut rx = changed().subscribe();
    let _ = tokio::time::timeout(most, rx.changed()).await;
}

/// True while something the agent asked to hear back from is pending (a
/// monitor with `until`, a sound it wants to be told of): its turn does not
/// end yet.
pub fn blocking(session: &str) -> bool {
    super::monitor::pending_until(session) || super::listen::awaits(session) || super::watch::awaits(session)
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
    // What a call made directly would be asked about or held for.
    let mut leaving = None;
    if !matches!(decision, Decision::Deny(_)) {
        let (live, alone) = {
            let guard = ctx.state.mission.lock().unwrap();
            let live = guard.as_ref().filter(|m| m.is_live());
            (live.is_some(), live.is_some_and(|m| ctx.runtime.unattended || m.ext.unattended))
        };
        if let Some(ask) = crate::security::egress_gate(&ctx.permissions, &ctx.state, name, &input, alone).await {
            crate::security::audit::record("egress-ask", name, &ask.host, &ask.reason);
            decision = Decision::Ask(ask.reason.clone());
            leaving = Some(ask);
        }
        let bypassed = matches!(decision, Decision::Allow) && ctx.permissions.current_mode() == crate::config::PermissionMode::BypassPermissions;
        if live && (alone || bypassed) && !ctx.permissions.nothing_waits() {
            let placed = crate::tools::browser::placed(&ctx.session_id, name, &input);
            if let Some(effect) = crate::permissions::external_effect(name, &placed, &ctx.cwd, &|p| ctx.permissions.within_workspace(p)) {
                return ToolOutcome::err(format!("Not done from in here: it {effect}, and that waits for the person's word. Call {name} for it directly: it is held for them, and the work goes on around it."));
            }
        }
    }
    match decision {
        Decision::Allow => {}
        Decision::Deny(reason) => return ToolOutcome::err(crate::ui::rule_denial_message(&reason)),
        Decision::Ask(reason) if ctx.permissions.full_autonomy() => return ToolOutcome::err(ctx.state.account.not_done(name, &crate::permissions::permission_target(name, &input), &reason)),
        Decision::Ask(reason) => {
            if !ctx.interactive {
                return ToolOutcome::err(crate::ui::unattended_denial_message(name, &reason, ""));
            }
            if let Some(tx) = &ctx.event_tx {
                crate::dictate::wait_until_finished();
                let _ = tx.send(crate::agent::AgentEvent::PromptActive(true));
            }
            let shown = ctx.permissions.as_asked(name, crate::tools::browser::shown(&ctx.session_id, name, &input).await);
            if let Some(ask) = &leaving {
                crate::security::prepare_grant(name, &shown, ask);
            }
            let placed = crate::tools::browser::placed(&ctx.session_id, name, &input);
            let runs = ctx.permissions.runs_if_free(name, &placed) && leaving.as_ref().is_none_or(|ask| !ask.stays(name, &ctx.state));
            let choice = ctx.prompter.permission_now(crate::ui::PermissionAsk { asker: Default::default(), tool: name, input: &shown, reason: &reason, while_there: false, judge: Some((ctx.permissions.as_ref(), runs)) });
            if let Some(tx) = &ctx.event_tx {
                let _ = tx.send(crate::agent::AgentEvent::PromptActive(false));
            }
            if let (Some(ask), PermissionChoice::Allow | PermissionChoice::AllowAlways) = (&leaving, &choice) {
                crate::security::approved(&ctx.permissions, name, &input, ask, matches!(choice, PermissionChoice::AllowAlways));
            }
            match choice {
                PermissionChoice::Allow => {}
                PermissionChoice::Freed => {
                    let anew = match crate::security::egress_gate(&ctx.permissions, &ctx.state, name, &input, false).await {
                        Some(ask) => Decision::Ask(ask.reason),
                        None => ctx.permissions.check(name, &placed),
                    };
                    match anew {
                        Decision::Allow => {}
                        Decision::Deny(reason) => return ToolOutcome::err(crate::ui::rule_denial_message(&reason)),
                        Decision::Ask(reason) => return ToolOutcome::err(ctx.state.account.not_done(name, &crate::permissions::permission_target(name, &input), &reason)),
                    }
                }
                // The host alone was granted then.
                PermissionChoice::AllowAlways if leaving.is_some() => {}
                PermissionChoice::AllowAlways => ctx.permissions.remember_session(name, &shown),
                PermissionChoice::DenyWithFeedback(feedback) => return ToolOutcome::err(crate::ui::denial_message(name, Some(&feedback))),
                _ => return ToolOutcome::err(crate::ui::denial_message(name, None)),
            }
        }
    }
    let account = &ctx.state.account;
    if ctx.permissions.nothing_waits() {
        account.begins(&id, name, &crate::tools::browser::placed(&ctx.session_id, name, &input));
    }
    // Whoever called needs the result, however long it takes.
    let outcome = super::execute_tool(&ToolContext { long_goes_on: false, ..ctx.clone() }, name, &input).await;
    account.ends(&id, outcome.is_error.then_some(outcome.output.as_str()));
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

    /// The list for `model` at the tier its profile chose, else `standard`
    /// (the largest tier a roomy window picks).
    fn offer(all: Vec<ToolDef>, settings: &ToolSettings, model: &str, loaded: &HashSet<String>) -> Vec<ToolDef> {
        let profile = settings.resolve(model);
        let tier = tier(profile.set.as_deref().unwrap_or("standard"));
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

    #[test]
    fn standard_profile_keeps_the_usual_tools_and_defers_the_new_ones() {
        let settings = ToolSettings::default();
        let offered = offer(defs(), &settings, "any-model", &HashSet::new());
        let names: Vec<&str> = offered.iter().map(|d| d.name.as_str()).collect();
        for core in ["Read", "Edit", "Bash", "MultiEdit", "TodoWrite", "FieldNotes", "Wait", "ToolSearch"] {
            assert!(names.contains(&core), "{core} missing from {names:?}");
        }
        for ext in ["Terminal", "Monitor", "Script", "Repl", "ContextStatus", "Computer", "NotebookEdit", "TaskCreate", "CodeMap"] {
            assert!(!names.contains(&ext), "{ext} should be deferred");
        }
        let search = offered.iter().find(|d| d.name == "ToolSearch").unwrap();
        assert!(search.description.contains("Terminal — interactive PTY") && search.description.contains("NotebookEdit — "), "{}", search.description);
        // Without a desktop (a test has none) what needs one is not listed.
        assert!(!search.description.contains("Computer"), "{}", search.description);
        // Without ToolSearch nothing can be loaded, so nothing is deferred.
        let blind = offered_defs(defs(), &settings.resolve("any-model"), &tier("minimal"), &HashSet::new(), false, false);
        assert!(blind.iter().any(|d| d.name == "Terminal") && blind.iter().any(|d| d.name == "TaskCreate"));
    }

    /// A plain sentence finds the tool by the word that says something, not
    /// by its little words.
    #[test]
    fn a_plain_sentence_finds_its_tool() {
        for (query, tool) in [("work a desktop program", "Computer"), ("take a look at the desktop", "Computer"), ("open a website in a browser", "Browser")] {
            let found: Vec<String> = search(crate::tools::builtin_tool_defs(), query, 3).into_iter().map(|d| d.name).collect();
            assert!(found.iter().any(|n| n == tool), "{query}: {found:?}");
        }
    }

    #[test]
    fn a_desktop_is_found_where_there_is_one() {
        let with = |os: &str, vars: &[&str], around: bool| has_desktop(os, |name| vars.contains(&name), || around);
        assert!(with("windows", &[], false) && with("macos", &[], false));
        assert!(with("linux", &["DISPLAY"], false) && with("linux", &["WAYLAND_DISPLAY"], false));
        assert!(with("linux", &[], true), "Windows around WSL");
        assert!(!with("linux", &[], false), "a server");
        assert!(!with("windows", &["SSH_CONNECTION"], false) && !with("macos", &["SSH_CONNECTION"], false));
    }

    #[test]
    fn loading_a_deferred_tool_adds_it_and_keeps_the_catalog_stable() {
        let settings = ToolSettings::default();
        let before = offer(defs(), &settings, "m", &HashSet::new());
        let loaded: HashSet<String> = ["Terminal".to_string()].into();
        let after = offer(defs(), &settings, "m", &loaded);
        assert!(after.iter().any(|d| d.name == "Terminal"));
        let desc = |v: &[ToolDef]| v.iter().find(|d| d.name == "ToolSearch").unwrap().description.clone();
        assert_eq!(desc(&before), desc(&after), "the catalog must not change when a tool loads");
    }

    #[test]
    fn lean_and_full_profiles_and_per_model_overrides() {
        let settings: ToolSettings = serde_json::from_value(json!({
            "profile": "standard",
            "enable": ["Computer"],
            "models": {
                "*tiny*": {"profile": "lean"},
                "big-*": {"profile": "full", "defer": ["Computer"]},
                "coder-*": {"load": ["Script"]}
            }
        }))
        .unwrap();
        let names = |model: &str| -> Vec<String> { offer(defs(), &settings, model, &HashSet::new()).into_iter().map(|d| d.name).collect() };
        let lean = names("my-TINY-model");
        assert!(lean.contains(&"Read".to_string()) && lean.contains(&"Bash".to_string()));
        assert!(!lean.contains(&"MultiEdit".to_string()) && !lean.contains(&"TaskCreate".to_string()), "{lean:?}");
        let full = names("big-1");
        assert!(full.contains(&"Terminal".to_string()) && full.contains(&"Repl".to_string()));
        assert!(!full.contains(&"Computer".to_string()), "defer wins for this model");
        let coder = names("coder-7b");
        assert!(coder.contains(&"Script".to_string()) && !coder.contains(&"Terminal".to_string()), "{coder:?}");
        // Computer is enabled, so it is in the catalog, desktop or not.
        let all = offer(defs(), &settings, "other", &HashSet::new());
        assert!(all.iter().find(|d| d.name == "ToolSearch").unwrap().description.contains("Computer — desktop"));
    }

    #[test]
    fn script_mode_is_per_model_and_table_profiles_sit_under_user_settings() {
        // A model table says code mode for one family and lean for another.
        register_model_profile("registry-test-coder-*", ToolProfile { script_mode: Some(true), ..ToolProfile::default() });
        register_model_profile("registry-test-small-*", ToolProfile { default_set: Some("lean".into()), deferred: vec!["Edit".into()], ..ToolProfile::default() });
        let names = |settings: &ToolSettings, model: &str| -> Vec<String> { offer(defs(), settings, model, &HashSet::new()).into_iter().map(|d| d.name).collect() };
        let none = ToolSettings::default();
        assert!(names(&none, "registry-test-coder-1").contains(&"Script".to_string()));
        assert!(!names(&none, "other-model").contains(&"Script".to_string()), "deferred elsewhere");
        let small = names(&none, "registry-test-small-3b");
        assert!(!small.contains(&"Edit".to_string()) && !small.contains(&"MultiEdit".to_string()), "{small:?}");
        // The user's settings win over the table.
        let user: ToolSettings = serde_json::from_value(json!({"scriptMode": false, "models": {"registry-test-small-*": {"load": ["Edit"]}}})).unwrap();
        assert!(!names(&user, "registry-test-coder-1").contains(&"Script".to_string()), "code mode off hides Script");
        let search = offer(defs(), &user, "registry-test-coder-1", &HashSet::new()).into_iter().find(|d| d.name == "ToolSearch").unwrap();
        assert!(!search.description.contains("Script —"), "and drops it from the catalog");
        assert!(names(&user, "registry-test-small-3b").contains(&"Edit".to_string()));
        // The settings shape round-trips with the same keys.
        let back = serde_json::to_value(&user).unwrap();
        assert_eq!(back["scriptMode"], false);
        // The model table's own `tools` section sits between the two, and
        // its `tier` names the set.
        let table = ToolProfile { default_set: Some("minimal".into()), load: vec!["Terminal".into()], ..ToolProfile::default() };
        let profile = resolve_profile(&none, "registry-test-table", Some(&table));
        assert_eq!(profile.set.as_deref(), Some("minimal"));
        let terminal = (find("Terminal").unwrap().def)();
        assert!(!profile.deferred(&terminal, &tier("minimal"), 0), "the table loads it");
        let parsed: ToolProfile = serde_json::from_value(json!({"tier": "auto", "load": ["Repl"]})).unwrap();
        assert_eq!(resolve_profile(&none, "m", Some(&parsed)).set, None, "auto lets the window choose");
    }

    #[test]
    fn registered_deferred_tools_leave_the_prompt_and_stay_searchable() {
        let heavy = ToolDef::new("RegistryTestHeavy", "A heavy tool for tests. It has a long schema.", json!({"type": "object", "properties": {}}));
        register_deferred(&heavy);
        register_deferred(&heavy); // idempotent
        let mut all = defs();
        all.push(heavy.clone());
        let settings = ToolSettings::default();
        let offered = offer(all.clone(), &settings, "m", &HashSet::new());
        assert!(!offered.iter().any(|d| d.name == "RegistryTestHeavy"));
        let search_desc = &offered.iter().find(|d| d.name == "ToolSearch").unwrap().description;
        assert_eq!(search_desc.matches("RegistryTestHeavy — A heavy tool for tests.").count(), 1, "{search_desc}");
        let loaded: HashSet<String> = ["RegistryTestHeavy".to_string()].into();
        assert!(offer(all.clone(), &settings, "m", &loaded).iter().any(|d| d.name == "RegistryTestHeavy"));
        // A profile's load wins over the registration.
        let load: ToolSettings = serde_json::from_value(json!({"load": ["RegistryTestHeavy"]})).unwrap();
        assert!(offer(all.clone(), &load, "m", &HashSet::new()).iter().any(|d| d.name == "RegistryTestHeavy"));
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

    #[test]
    fn a_small_window_gets_a_smaller_tier_unless_a_set_was_chosen() {
        let client = crate::provider::ProviderClient::new(crate::config::ProviderConfig {
            protocol: crate::config::Protocol::Openai,
            base_url: "http://10.0.0.9:8080".into(),
            auth: Some("none".into()),
            ..Default::default()
        })
        .unwrap();
        let resolved = client.models.resolve("registry-window-model");
        let names = |settings: &ToolSettings, window: usize| -> (String, Vec<String>) {
            let profile = settings.resolve("registry-window-model");
            let (plan, _) = crate::models::session::fit(resolved.clone(), window, 1.0, "test", &defs(), &profile);
            let names = offered_defs(defs(), &profile, &plan.tier.spec, &HashSet::new(), false, true).into_iter().map(|d| d.name).collect();
            (plan.tier.name().to_string(), names)
        };
        let default = ToolSettings::default();
        let (roomy_tier, roomy) = names(&default, 400_000);
        let (tiny_tier, tiny) = names(&default, 8_000);
        assert_eq!((roomy_tier.as_str(), tiny_tier.as_str()), ("standard", "minimal"));
        assert!(roomy.iter().any(|n| n == "MultiEdit") && !tiny.iter().any(|n| n == "MultiEdit"), "{tiny:?}");
        assert!(["Read", "Bash", "Edit", "ToolSearch"].iter().all(|n| tiny.iter().any(|t| t == n)), "{tiny:?}");
        let chosen = ToolSettings { base: ToolProfile { default_set: Some("standard".into()), ..ToolProfile::default() }, ..ToolSettings::default() };
        assert_eq!(names(&chosen, 8_000), ("standard".to_string(), roomy));
    }

    /// Browser is offered up front in a roomy window, and ToolSearch does
    /// not name it there (a model told about it there loads it needlessly);
    /// in a small window it is deferred and listed in the catalog.
    #[test]
    fn browser_is_up_front_in_a_roomy_window_and_in_the_catalog_in_a_small_one() {
        let client = crate::provider::ProviderClient::new(crate::config::ProviderConfig {
            protocol: crate::config::Protocol::Openai,
            base_url: "http://10.0.0.9:8080".into(),
            auth: Some("none".into()),
            ..Default::default()
        })
        .unwrap();
        let resolved = client.models.resolve("registry-browser-model");
        let profile = ToolSettings::default().resolve("registry-browser-model");
        let offered = |window: usize, loaded: &HashSet<String>| -> (String, bool, String) {
            let (plan, _) = crate::models::session::fit(resolved.clone(), window, 1.0, "test", &defs(), &profile);
            let list = offered_defs(defs(), &profile, &plan.tier.spec, loaded, false, true);
            let search = list.iter().find(|d| d.name == "ToolSearch").unwrap().description.clone();
            (plan.tier.name().to_string(), list.iter().any(|d| d.name == "Browser"), search)
        };
        let none = HashSet::new();
        for window in [16_000, 32_000, 64_000, 128_000, 200_000, 524_288] {
            let (tier, up_front, _) = offered(window, &none);
            eprintln!("window {window}: tier {tier}, Browser up front: {up_front}");
        }
        let (_, up_front, search) = offered(524_288, &none);
        assert!(up_front && !search.contains("Browser"), "{search}");
        let (tier, up_front, search) = offered(16_000, &none);
        assert!(!up_front && search.contains("Browser"), "{tier}: {search}");
        assert!(offered(16_000, &["Browser".to_string()].into()).1, "loading it offers it");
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

    #[test]
    fn what_is_worded_when_it_is_read_is_never_old() {
        let count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(1));
        let said = count.clone();
        let body: Body = std::sync::Arc::new(move || match said.load(std::sync::atomic::Ordering::SeqCst) {
            0 => String::new(),
            n => format!("{n} words"),
        });
        post_live("reg-live", "a song", false, &body);
        assert!(!urgent("reg-live"));
        count.store(7, std::sync::atomic::Ordering::SeqCst);
        post_live("reg-live", "a song", true, &body);
        assert!(urgent("reg-live"));
        assert_eq!(take_notices("reg-live"), ["<monitor-event id=\"a song\">\n7 words\n</monitor-event>"]);
        post_live("reg-live", "a song", false, &body);
        count.store(0, std::sync::atomic::Ordering::SeqCst);
        assert!(take_notices("reg-live").is_empty(), "nothing to say is no message");
        post_live("reg-live", "a song", true, &body);
        drop_live("reg-live", "a song");
        assert!(!has_notices("reg-live"));
    }

    #[tokio::test]
    async fn what_a_source_says_before_it_is_read_is_one_event_with_its_age() {
        let dir = tempfile::tempdir().unwrap();
        let said = |id: &str, line: &str, ended: Option<&str>| Lines { id: id.into(), source: "file a.log".into(), lines: vec![line.into()], ended: ended.map(String::from), session_dir: dir.path().into() };
        post_lines("reg-one", said("mon_a", "10 percent", None), false);
        post_lines("reg-one", said("mon_b", "other", None), false);
        assert!(!urgent("reg-one"));
        post_lines("reg-one", said("mon_a", "90 percent", Some("done")), true);
        tokio::time::timeout(std::time::Duration::from_secs(20), cuts_in("reg-one")).await.expect("it cuts in");
        assert!(!urgent("reg-other"));
        NOTICES.lock().unwrap().iter_mut().filter(|n| n.session == "reg-one").for_each(|n| n.at -= std::time::Duration::from_secs(3));
        let told = take_notices("reg-one");
        assert_eq!(told.len(), 2, "{told:?}");
        assert!(told[0].contains("lines=\"2\" seen=\"3.") && told[0].contains(" ended=\"done\">\n10 percent\n90 percent\n"), "{told:?}");
        assert!(told[1].contains("mon_b") && !urgent("reg-one"), "{told:?}");
    }
}
