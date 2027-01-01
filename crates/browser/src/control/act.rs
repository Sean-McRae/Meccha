//! `POST /act` and the single-action path every caller shares (§12, §15-§17): `/act` and each `batch` step
//! go through [`dispatch_single`], which this
//! module also exposes as [`ActDispatch`] ([`dispatcher`]).
//!
//! The registry is the session's action table (`S['tools']`, built at
//! /start). the actions package owns browser-use's `Registry` (validation and error text);
//! until it is wired with [`super::Wiring::set_registry_builder`],
//! [`SimpleRegistry`] stands in: same slots, same unknown-action and
//! error-wrapping text, an approximation of pydantic's validation.

use super::super::daemon_state::{now, DaemonState};
use super::super::dispatch::{Request, Response};
use super::super::pyfmt::{py_float, py_float_str, py_repr, py_round_int, py_str, truthy};
use super::super::session::BrowserInstance;
use super::super::traits::{
    wrong_params, ActDispatch, ActionCtx, ActionError, ActionResult, IndexSource, ParamKind, ParamSpec,
};
use super::bounded::{best_effort_stop_loading, bound, raised, run_bounded};
use super::lock::lenient_json;
use super::signals::{log_latency, record_history};
use crate::actions::builtin::upload::files_named;
use crate::input::{dialogs, secret};
use super::{with_stealth, ActionSource, ControlState, Wiring};
use futures_util::future::BoxFuture;
use indexmap::IndexMap;
use regex::Regex;
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock, Weak};
use std::time::Instant;

pub const DEFAULT_ACTION_TIMEOUT: f64 = 60.0;

/// Plus the core's own wording of the same
/// condition ([`super::super::BrowserError::BrowserDead`] and a closed CDP
/// connection), which the Rust engine reports instead of browser-use's.
pub const DEAD_BROWSER_SIGNS: &[&str] = &[
    "SessionManager not initialized",
    "Expected at least one handler to return a non-None result",
    "CDP still not connected",
    "Reconnection failed",
    "Root CDP client not initialized",
    "Client is stopping",
    "the browser is not running",
    "browser connection closed",
];

/// What can be done on a tab where a dialog waits for its answer.
const PAST_A_DIALOG: &[&str] = &[
    "resolve_dialog", "dialog_mode", "stop_loading", "switch", "close", "wait", "batch", "screenshot", "read_file", "write_file", "replace_file", "done",
];

/// The 504 hint for a timed-out `navigate`.
pub const NAVIGATE_TIMEOUT_HINT: &str = "navigation aborted; the session is usable again \u{2014} re-/state and retry";

// ---------------------------------------------------------------------------
// The registry seam

/// What /act needs from the session's action registry (browser-use
/// `Registry`; the actions package's implementation plugs in through
/// [`super::Wiring::set_registry_builder`]).
pub trait ActionRegistry: Send + Sync {
    /// Action names in registration order.
    fn names(&self) -> Vec<String>;
    /// The verbatim description (may be empty).
    fn description(&self, name: &str) -> Option<String>;
    /// The param model's fields, in declaration order.
    fn params(&self, name: &str) -> Option<&'static [ParamSpec]>;
    /// browser-use `Registry.execute_action`: unknown names, validation and
    /// browser-use's error wrapping included.
    fn execute<'a>(
        &'a self,
        name: &'a str,
        params: Map<String, Value>,
        ctx: &'a ActionCtx,
    ) -> BoxFuture<'a, Result<ActionResult, ActionError>>;
    /// The registry's own `action_docs` (its param models), when it has one.
    fn docs(&self) -> Option<Map<String, Value>> {
        None
    }
    /// The registry's own `_coerce_params`, when it has one.
    fn coerce(&self, _name: &str, _params: &Map<String, Value>) -> Option<Map<String, Value>> {
        None
    }
}

/// The actions package's browser-use `Registry` (pydantic-faithful validation and error
/// text, `action_docs`, `_coerce_params`) as the session registry: the contract's
/// `Tools(exclude_actions=['extract'])` with the packages' actions
/// registered over it (a same-named action keeps the built-in's slot).
pub struct EngineRegistry(pub crate::actions::Registry);

impl EngineRegistry {
    pub fn from_sources(sources: &[ActionSource]) -> Self {
        let mut r = crate::actions::Registry::browser_engine();
        for src in sources {
            for a in src() {
                r.register(a);
            }
        }
        EngineRegistry(r)
    }
}

impl ActionRegistry for EngineRegistry {
    fn names(&self) -> Vec<String> {
        self.0.names()
    }
    fn description(&self, name: &str) -> Option<String> {
        self.0.get(name).map(|a| a.description.clone())
    }
    fn params(&self, name: &str) -> Option<&'static [ParamSpec]> {
        self.0.get(name).map(|a| a.action.params())
    }
    fn execute<'a>(
        &'a self,
        name: &'a str,
        params: Map<String, Value>,
        ctx: &'a ActionCtx,
    ) -> BoxFuture<'a, Result<ActionResult, ActionError>> {
        Box::pin(self.0.execute_action(name, params, ctx))
    }
    fn docs(&self) -> Option<Map<String, Value>> {
        Some(self.0.action_docs())
    }
    fn coerce(&self, name: &str, params: &Map<String, Value>) -> Option<Map<String, Value>> {
        Some(self.0.coerce_params(name, params))
    }
}

/// The stand-in registry: actions from the [`ActionSource`]s, a later
/// source's action replacing a same-named one in its original slot, and
/// `extract` excluded (the contract builds `Tools(exclude_actions=['extract'])`).
#[derive(Default)]
pub struct SimpleRegistry {
    actions: IndexMap<String, Arc<dyn super::super::traits::Action>>,
}

impl SimpleRegistry {
    pub const EXCLUDED: &'static [&'static str] = &["extract"];

    pub fn from_sources(sources: &[ActionSource]) -> Self {
        let mut r = SimpleRegistry::default();
        for src in sources {
            for a in src() {
                r.register(a);
            }
        }
        r
    }

    /// Register, replacing in place (Python dict semantics).
    pub fn register(&mut self, a: Arc<dyn super::super::traits::Action>) {
        if !Self::EXCLUDED.contains(&a.name()) {
            self.actions.insert(a.name().to_string(), a);
        }
    }
}

/// browser-use's wrapping of an exception raised inside an action.
pub fn wrap_action_error(name: &str, e: ActionError) -> ActionError {
    if e.type_name == "TimeoutError" {
        return ActionError::runtime(format!("Error executing action {name} due to timeout."));
    }
    if e.message.contains("requires browser_session but none provided")
        || e.message.contains("requires page_extraction_llm but none provided")
    {
        return ActionError::runtime(e.message);
    }
    ActionError::runtime(format!("Error executing action {name}: {}", e.message))
}

/// pydantic-lax coercion of one value to a field kind (an approximation;
/// The actions package's registry carries the exact rules).
fn coerce_kind(kind: ParamKind, v: &Value) -> Result<Value, &'static str> {
    match kind {
        ParamKind::Any => Ok(v.clone()),
        ParamKind::Int => match v {
            Value::Bool(b) => Ok(json!(*b as i64)),
            Value::Number(n) if n.is_i64() || n.is_u64() => Ok(v.clone()),
            Value::Number(n) => {
                let f = n.as_f64().unwrap_or(f64::NAN);
                if f.fract() == 0.0 {
                    Ok(json!(f as i64))
                } else {
                    Err("Input should be a valid integer, got a number with a fractional part")
                }
            }
            Value::String(s) => s
                .trim()
                .parse::<i64>()
                .map(Value::from)
                .map_err(|_| "Input should be a valid integer, unable to parse string as an integer"),
            _ => Err("Input should be a valid integer"),
        },
        ParamKind::Float => match v {
            Value::Bool(b) => Ok(json!(if *b { 1.0 } else { 0.0 })),
            Value::Number(n) => Ok(json!(n.as_f64().unwrap_or(0.0))),
            Value::String(_) => py_float(v)
                .map(|f| json!(f))
                .ok_or("Input should be a valid number, unable to parse string as a number"),
            _ => Err("Input should be a valid number"),
        },
        ParamKind::Str => match v {
            Value::String(_) => Ok(v.clone()),
            _ => Err("Input should be a valid string"),
        },
        ParamKind::Bool => match v {
            Value::Bool(_) => Ok(v.clone()),
            Value::Number(n) if n.as_f64() == Some(0.0) => Ok(json!(false)),
            Value::Number(n) if n.as_f64() == Some(1.0) => Ok(json!(true)),
            Value::String(s) => match s.to_ascii_lowercase().as_str() {
                "true" | "1" | "yes" | "on" | "t" | "y" => Ok(json!(true)),
                "false" | "0" | "no" | "off" | "f" | "n" => Ok(json!(false)),
                _ => Err("Input should be a valid boolean, unable to interpret input"),
            },
            _ => Err("Input should be a valid boolean"),
        },
        ParamKind::List => match v {
            Value::Array(_) => Ok(v.clone()),
            _ => Err("Input should be a valid list"),
        },
        ParamKind::Object => match v {
            Value::Object(_) => Ok(v.clone()),
            _ => Err("Input should be a valid dictionary"),
        },
    }
}

/// Validate and complete params against the model (defaults filled in;
/// unknown keys passed through). `Err` is [`wrong_params`]' line.
fn validate(name: &str, specs: &[ParamSpec], params: Map<String, Value>) -> Result<Map<String, Value>, String> {
    let mut out = Map::new();
    let mut errors: Vec<String> = Vec::new();
    for spec in specs {
        match params.get(spec.name) {
            None => match spec.default_value() {
                Some(d) => {
                    out.insert(spec.name.into(), d);
                }
                None if spec.optional => {
                    out.insert(spec.name.into(), Value::Null);
                }
                None => errors.push(format!("{}: Field required", spec.name)),
            },
            Some(Value::Null) if spec.optional || spec.default == Some("null") => {
                out.insert(spec.name.into(), Value::Null);
            }
            Some(v) => match coerce_kind(spec.kind, v) {
                Ok(c) => {
                    out.insert(spec.name.into(), c);
                }
                Err(msg) => errors.push(format!("{}: {msg}, got {}", spec.name, py_repr(v))),
            },
        }
    }
    for (k, v) in &params {
        if !out.contains_key(k) && !specs.iter().any(|s| s.name == k) {
            out.insert(k.clone(), v.clone());
        }
    }
    if errors.is_empty() {
        return Ok(out);
    }
    let takes: Vec<(&str, bool)> = specs.iter().map(|s| (s.name, s.default.is_none() && !s.optional)).collect();
    Err(wrong_params(name, &errors, &takes))
}

impl ActionRegistry for SimpleRegistry {
    fn names(&self) -> Vec<String> {
        self.actions.keys().cloned().collect()
    }
    fn description(&self, name: &str) -> Option<String> {
        self.actions.get(name).map(|a| a.description().to_string())
    }
    fn params(&self, name: &str) -> Option<&'static [ParamSpec]> {
        self.actions.get(name).map(|a| a.params())
    }
    fn execute<'a>(
        &'a self,
        name: &'a str,
        params: Map<String, Value>,
        ctx: &'a ActionCtx,
    ) -> BoxFuture<'a, Result<ActionResult, ActionError>> {
        Box::pin(async move {
            let Some(action) = self.actions.get(name) else {
                return Err(ActionError::value(format!("Action {name} not found")));
            };
            let params = validate(name, action.params(), params).map_err(ActionError::runtime)?;
            action.run(ctx, params).await.map_err(|e| wrap_action_error(name, e))
        })
    }
}

/// `{name: {description, params}}` in registry order.
pub fn action_docs(reg: &dyn ActionRegistry) -> Map<String, Value> {
    if let Some(docs) = reg.docs() {
        return docs;
    }
    reg.names()
        .into_iter()
        .map(|n| {
            let description = reg.description(&n).unwrap_or_default().trim().to_string();
            let params: Vec<&str> = reg.params(&n).unwrap_or(&[]).iter().map(|p| p.name).collect();
            (n, json!({"description": description, "params": params}))
        })
        .collect()
}

/// The session registry, or (before any /start) a fresh one from the
/// sources, for the contract and the tool description.
pub fn registry(state: &DaemonState) -> Arc<dyn ActionRegistry> {
    state
        .ext::<ControlState>()
        .tools()
        .unwrap_or_else(|| state.ext::<Wiring>().build_registry())
}

// ---------------------------------------------------------------------------
// Translation helpers

/// An exact float aimed at an int-only field is
/// rounded half to even (632.5 -> 632); top-level keys only.
pub fn coerce_params(reg: &dyn ActionRegistry, name: &str, params: &Map<String, Value>) -> Map<String, Value> {
    if let Some(out) = reg.coerce(name, params) {
        return out;
    }
    let Some(specs) = reg.params(name) else {
        return params.clone();
    };
    let mut out = params.clone();
    for (k, v) in params {
        let Value::Number(n) = v else { continue };
        if !n.is_f64() {
            continue;
        }
        if specs.iter().any(|s| s.name == k && s.kind == ParamKind::Int) {
            out.insert(k.clone(), json!(py_round_int(n.as_f64().unwrap_or(0.0))));
        }
    }
    out
}

pub fn engine_stale_index_error(name: &str, res: &ActionResult) -> Option<String> {
    static RE: OnceLock<Regex> = OnceLock::new();
    if name != "click" && name != "input" {
        return None;
    }
    let text = res.extracted_content.as_deref()?;
    let re = RE.get_or_init(|| Regex::new(r"^Element index (\d+) not available\b").unwrap());
    re.is_match(text)
        .then(|| format!("{text} Call /state to refresh the index, then retry."))
}

/// From the last /state's cached map.
pub fn click_disabled_state(index: &dyn IndexSource, idx: Option<&Value>) -> Option<bool> {
    let Some(Value::Number(n)) = idx else {
        return None;
    };
    let f = n.as_f64()?.trunc();
    if f < 0.0 {
        return None;
    }
    let node = index.engine_node(f as u64).ok()?;
    let aria = node.attr("aria-disabled").unwrap_or("").trim().to_lowercase();
    Some(node.attr("disabled").is_some() || aria == "true")
}

/// The recovery text when `err` means the
/// browser is gone (also sets `S['browser_dead']`).
pub fn dead_browser_note(state: &DaemonState, err: &str) -> Option<&'static str> {
    if !DEAD_BROWSER_SIGNS.iter().any(|s| err.contains(s)) {
        return None;
    }
    state.session.lock().unwrap().browser_dead = true;
    Some(crate::capture::DEAD_BROWSER_NOTE)
}

/// The focused tab's `location.href` through the capture package's
/// [`crate::capture::shot::active_url`]; `''` on any failure.
pub async fn active_url(state: &DaemonState) -> String {
    let Some(inst) = state.instance() else {
        return String::new();
    };
    let page = inst.focused_page().await.ok();
    crate::capture::shot::active_url(page.as_ref()).await
}

fn expand_user(p: &str) -> PathBuf {
    if p == "~" {
        return crate::host::home_dir();
    }
    if let Some(rest) = p.strip_prefix("~/") {
        return crate::host::home_dir().join(rest);
    }
    PathBuf::from(p)
}

/// `os.path.abspath`: joined with the working directory, `.`/`..`
/// collapsed lexically.
fn abspath(p: &Path) -> PathBuf {
    let joined = if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir().unwrap_or_default().join(p)
    };
    let mut out = PathBuf::new();
    for c in joined.components() {
        match c {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// `glob(root/'**'/'*', recursive=True)`: every entry below `root`, hidden
/// names skipped (and not descended), capped so a huge tree stays cheap.
fn glob_tree(root: &Path, out: &mut Vec<String>) {
    const CAP: usize = 200_000;
    let walker = walkdir::WalkDir::new(meccha_sys::path::spelled(&root.to_string_lossy()))
        .min_depth(1)
        .follow_links(false)
        .into_iter()
        .filter_entry(|e| !e.file_name().to_string_lossy().starts_with('.'));
    for e in walker.flatten() {
        if out.len() >= CAP {
            break;
        }
        out.push(e.path().to_string_lossy().to_string());
    }
}

/// the upload allowlist of `_dispatch_single`: everything under
/// `DATA_DIR` and `PROJECT_DIR`, plus the exact file an `upload_file` names.
/// Computed only for the actions that read it (`upload_file`, `read_file`).
pub fn available_file_paths(state: &DaemonState, name: &str, params: &Map<String, Value>) -> Vec<String> {
    if name != "upload_file" && name != "read_file" {
        return Vec::new();
    }
    let mut allowed = Vec::new();
    glob_tree(&state.paths.data_dir, &mut allowed);
    let project = state.ext::<ControlState>().project_dir.lock().unwrap().clone();
    if let Some(p) = project {
        glob_tree(&p, &mut allowed);
    }
    if name == "upload_file" {
        for path in params.get("path").map(files_named).unwrap_or_default() {
            allowed.push(meccha_sys::path::spelled(&abspath(&expand_user(&meccha_sys::path::spelled(&path))).to_string_lossy()));
        }
    }
    allowed
}

/// The files an `upload_file` names, by their whole paths: one that is not
/// whole is read from the working folder. If nothing is there it stays as
/// written, for it may be a file of the browser's own.
fn whole_path(state: &DaemonState, params: &mut Map<String, Value>) {
    // Several files invite the plural.
    for other in ["paths", "files", "file"] {
        if let Some(named) = params.shift_remove(other) {
            params.entry("path").or_insert(named);
        }
    }
    let folder = state.ext::<ControlState>().project_dir.lock().unwrap().clone().unwrap_or_default();
    let mut all: Vec<Value> = params
        .get("path")
        .map(files_named)
        .unwrap_or_default()
        .into_iter()
        .map(|asked| {
            let path = expand_user(&meccha_sys::path::spelled(&asked));
            let whole = abspath(&folder.join(&path));
            json!(if path.is_absolute() || whole.is_file() { meccha_sys::path::spelled(&whole.to_string_lossy()) } else { asked })
        })
        .collect();
    match all.len() {
        0 => {}
        1 => drop(params.insert("path".into(), all.remove(0))),
        _ => drop(params.insert("path".into(), Value::Array(all))),
    }
}

/// The `str()` of an action name as the contract prints it.
pub fn action_name(v: &Value) -> String {
    match v {
        Value::Null => "None".into(),
        other => py_str(other),
    }
}

/// `dict(params)` on a non-object, as Python fails it.
fn params_type_error(v: &Value) -> ActionError {
    let t = match v {
        Value::Null => "NoneType",
        Value::Bool(_) => "bool",
        Value::Number(n) if n.is_f64() => "float",
        Value::Number(_) => "int",
        Value::String(_) => "str",
        Value::Array(_) => "list",
        Value::Object(_) => "dict",
    };
    match v {
        Value::String(_) | Value::Array(_) => {
            ActionError::new("TypeError", format!("cannot convert '{t}' to a dict of action params"))
        }
        _ => ActionError::new("TypeError", format!("'{t}' object is not iterable")),
    }
}

// ---------------------------------------------------------------------------
// The dispatch path

/// The context one dispatch runs in.
async fn action_ctx(
    state: &Arc<DaemonState>,
    inst: Arc<BrowserInstance>,
    allowed: Vec<String>,
) -> Result<ActionCtx, ActionError> {
    let wiring = state.ext::<Wiring>();
    let page = inst.focused_page().await?;
    Ok(ActionCtx {
        instance: inst,
        page,
        state: state.clone(),
        index: wiring.index(state),
        dispatch: Some(dispatcher(state)),
        available_file_paths: allowed,
        file_system_dir: state.paths.file_system_data_dir(),
    })
}

async fn frame_act(ctx: ActionCtx, name: &str, params: Map<String, Value>) -> Result<ActionResult, ActionError> {
    match ctx.state.ext::<Wiring>().frame_act() {
        Some(f) => f(ctx, name.to_string(), params).await,
        None => Err(ActionError::new(
            "NotImplementedError",
            "frame_act is not wired yet (TODO input: input::frames::frame_act)",
        )),
    }
}

/// `_dispatch_single`'s inner `_dispatch()`.
async fn dispatch_inner(
    state: Arc<DaemonState>,
    inst: Arc<BrowserInstance>,
    name: String,
    params: Value,
) -> Result<ActionResult, ActionError> {
    let Value::Object(mut params) = params else {
        return Err(params_type_error(&params));
    };
    if name == "upload_file" {
        whole_path(&state, &mut params);
    }
    super::super::capture::still::did(&state, &name, &params);
    let allowed = available_file_paths(&state, &name, &params);
    if name == "click" || name == "input" {
        if params.get("frame_id").is_some_and(truthy) && params.get("selector").is_some_and(truthy) {
            let ctx = action_ctx(&state, inst, allowed).await?;
            return frame_act(ctx, &name, params).await;
        }
        let idx = params.get("index").and_then(|v| match v {
            Value::Number(n) if !n.is_f64() => n.as_u64(),
            _ => None,
        });
        // A long session's own node numbers pass the synthetic base too.
        let index = state.ext::<Wiring>().index(&state);
        if let Some(idx) = idx.filter(|i| index.is_synthetic(*i)) {
            let entry = index.synthetic(idx);
            let Some(entry) = entry else {
                return Err(ActionError::value(format!(
                    "stale synthetic index {idx}: cross-origin frames were re-indexed since that /state. Call \
                     /state to refresh -- do NOT just retry this same integer, a fresh /state can reassign it \
                     to a DIFFERENT element. If the page re-renders too fast for /state to keep up, target the \
                     element directly instead: frame_id+selector (same click/input call) or an evaluate/`/js` \
                     click."
                )));
            };
            let mut fp = Map::new();
            fp.insert("frame_id".into(), json!(entry.frame_id));
            fp.insert("selector".into(), json!(entry.selector));
            if name == "input" {
                fp.insert("text".into(), params.get("text").cloned().unwrap_or(json!("")));
                fp.insert("clear".into(), params.get("clear").cloned().unwrap_or(json!(true)));
            }
            let ctx = action_ctx(&state, inst, allowed).await?;
            return frame_act(ctx, &name, fp).await;
        }
    }
    let reg = registry(&state);
    let coerced = coerce_params(reg.as_ref(), &name, &params);
    let ctx = match action_ctx(&state, inst, allowed).await {
        Ok(c) => c,
        Err(e) if reg.names().contains(&name) => return Err(wrap_action_error(&name, e)),
        Err(_) => return Err(ActionError::value(format!("Action {name} not found"))),
    };
    reg.execute(&name, coerced, &ctx).await
}

/// Actions after which something is held down on purpose. (The steps of a
/// batch come here one by one.)
const STAYS_DOWN: &[&str] = &["key_down", "mouse_down", "batch"];
/// Actions that write for a while in the field that has the keyboard.
const WRITES: &[&str] = &["input", "type_paced", "send_keys"];

/// `_dispatch_single(name, params, timeout)` -> `(status, body)`.
pub async fn dispatch_single(state: Arc<DaemonState>, name: String, params: Value, timeout: f64) -> (u16, Value) {
    let Some(inst) = state.instance() else {
        return (
            500,
            json!({"ok": false, "error": "AttributeError: 'NoneType' object has no attribute 'get_or_create_cdp_session'"}),
        );
    };
    if let Some(why) = dialogs::blocked_by(&state, &inst).filter(|_| !PAST_A_DIALOG.contains(&name.as_str())) {
        return (500, json!({"ok": false, "error": why}));
    }
    if let Some(why) = super::super::beside::theirs(&inst, &name, &params).await {
        return (500, json!({"ok": false, "error": why}));
    }
    // While a drag stands, first the agent says what becomes of it. (The
    // steps of a batch come here one by one.)
    let free = |name: &str| super::super::beside::leaves_alone(name) && name != "mouse_up" || PAST_A_DIALOG.contains(&name) || matches!(name, "batch" | "key_up");
    if !free(&name) && params.get("do").is_none_or(Value::is_null) {
        let hands = state.ext::<super::super::input::hands::Hands>();
        if let Some(why) = hands.in_the_way() {
            return (500, json!({"ok": false, "error": why}));
        }
        hands.goes_on_by_hand();
    }
    let wiring = state.ext::<Wiring>();
    // ensure_foreground: best effort, not time-bounded.
    for h in wiring.before_dispatch() {
        h(state.clone()).await;
    }
    let cdp = inst.cdp().clone();
    let _action = (!STAYS_DOWN.contains(&name.as_str())).then(|| cdp.together().action());
    let _writing = WRITES.contains(&name.as_str()).then(|| inst.focused_target()).flatten().map(|tab| cdp.together().writing(&tab));
    let keyed = params.as_object().and_then(|p| secret::keyed_text(&name, p)).map(str::to_string);
    let mut hush = keyed.is_some() && secret::focused(&state, &inst).await;
    let fut = dispatch_inner(state.clone(), inst.clone(), name.clone(), params.clone());
    let run = run_bounded(fut, bound(timeout));
    // What a page asks on the way is answered by whoever sent the action:
    // it ends there, and does nothing more once that is answered. (The steps
    // of a batch end one by one.)
    let mut outcome = if PAST_A_DIALOG.contains(&name.as_str()) {
        run.await
    } else {
        tokio::select! {
            biased;
            done = run => done,
            () = dialogs::asked(&state, &inst) => Ok(Ok(ActionResult::content(format!("{name}: a dialog came up and waits for an answer")))),
        }
    };
    if name == "evaluate" && !matches!(&outcome, Ok(Ok(r)) if r.error.is_none()) {
        super::super::capture::still::refused(&state);
    }
    if let Some(text) = &keyed {
        // A frame named in the call got the focus only on the way.
        hush = hush || params.get("frame_id").is_some_and(truthy) && secret::focused(&state, &inst).await;
        if hush {
            secret::typed(&state, text);
            outcome = outcome.map(|r| r.map(|r| secret::hushed(r, text)).map_err(|e| secret::hushed_error(e, text)));
        }
    }
    let res = match outcome {
        Ok(Ok(res)) => res,
        Err(None) => {
            if name == "navigate" {
                best_effort_stop_loading(&state).await;
            }
            let hint = if name == "navigate" { json!(NAVIGATE_TIMEOUT_HINT) } else { Value::Null };
            return (
                504,
                json!({"ok": false, "error": format!("action {name} timed out after {}s", py_float_str(timeout)),
                       "hint": hint}),
            );
        }
        Ok(Err(e)) => return error_reply(&state, &name, e).await,
        Err(Some(panic)) => return error_reply(&state, &name, ActionError::new("PanicException", panic)).await,
    };
    if let Some(stale) = engine_stale_index_error(&name, &res) {
        return (500, json!({"ok": false, "error": stale}));
    }
    let mut out = Map::new();
    out.insert("ok".into(), json!(true));
    out.extend(res.result_dict());
    if name == "click" {
        let index = wiring.index(&state);
        let idx = params.get("index");
        if let Some(d) = click_disabled_state(index.as_ref(), idx) {
            out.insert("disabled".into(), json!(d));
        }
    }
    (200, Value::Object(out))
}

async fn error_reply(state: &DaemonState, name: &str, e: ActionError) -> (u16, Value) {
    if name == "navigate" {
        best_effort_stop_loading(state).await;
    }
    let error = e.to_string();
    let mut out = json!({"ok": false, "error": error});
    if let Some(note) = dead_browser_note(state, &error) {
        out["browser_dead"] = json!(true);
        out["hint"] = json!(note);
    }
    if error.contains("Invalid parameters") {
        return (400, out);
    }
    (500, out)
}

/// `_batch_step_dispatch`: the single path
/// as [`ActDispatch`]. Holds the daemon weakly so it can be stored anywhere.
pub struct Dispatcher {
    state: Weak<DaemonState>,
}

impl ActDispatch for Dispatcher {
    fn dispatch_single(&self, name: &str, params: Value, timeout: Option<f64>) -> BoxFuture<'_, (u16, Value)> {
        // `timeout or 60.0`
        let t = timeout.filter(|t| *t != 0.0).unwrap_or(DEFAULT_ACTION_TIMEOUT);
        let name = name.to_string();
        let state = self.state.upgrade();
        Box::pin(async move {
            match state {
                Some(st) => dispatch_single(st, name, params, t).await,
                None => (500, json!({"ok": false, "error": "RuntimeError: the daemon is gone"})),
            }
        })
    }
}

/// The single-action path for `batch`.
pub fn dispatcher(state: &Arc<DaemonState>) -> Arc<dyn ActDispatch> {
    Arc::new(Dispatcher {
        state: Arc::downgrade(state),
    })
}

// ---------------------------------------------------------------------------
// POST /act

async fn act_locked(state: Arc<DaemonState>, who: String, name: String, params: Value, timeout: f64) -> (u16, Value) {
    let _act = state.locks.act.lock().await;
    if let Some(inst) = state.instance() {
        inst.cdp().together().turn(&who);
    }
    let (status, out) = dispatch_single(state.clone(), name.clone(), params, timeout).await;
    if status != 200 {
        return (status, out);
    }
    let Value::Object(mut out) = out else {
        return (status, out);
    };
    let current = out.get("extracted_content").and_then(Value::as_str).map(str::to_string);
    {
        let mut s = state.session.lock().unwrap();
        let previous = s.last_action_signal.take();
        let same = matches!((&previous, &current), (Some(p), Some(c)) if p == c);
        out.insert("no_change_since_last_action".into(), json!(same));
        s.last_action_signal = current;
    }
    // A page that waits for an answer cannot say where it is.
    if state.instance().is_some_and(|inst| dialogs::pending_dialog(&state, &inst).is_some()) {
        return (200, Value::Object(out));
    }
    let mut active = active_url(&state).await;
    // The tab may be closing itself; the work is in the one before then.
    let t0 = std::time::Instant::now();
    while active.is_empty() && t0.elapsed() < std::time::Duration::from_millis(300) {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        active = active_url(&state).await;
    }
    if active.starts_with("http") || name == "navigate" {
        state.session.lock().unwrap().last_url = Some(active);
    } else if let Some(note) = crate::capture::shot::tab_lost_note(&state, &active) {
        out.insert("tab_lost".into(), json!(true));
        out.insert("note".into(), json!(note));
        eprintln!("\u{26a0}\u{fe0f}  tab lost: {note}");
    }
    (200, Value::Object(out))
}

pub async fn act(state: Arc<DaemonState>, req: Request) -> Response {
    let body = match req.json_body() {
        Ok(b) => b,
        Err(r) => return r,
    };
    let name_v = body.get("action").cloned().unwrap_or(Value::Null);
    let params = body.get("params").cloned().unwrap_or_else(|| json!({}));
    let timeout = body
        .get("timeout")
        .map_or(Some(DEFAULT_ACTION_TIMEOUT), py_float)
        .unwrap_or(DEFAULT_ACTION_TIMEOUT);
    if state.instance().is_none() {
        return Response::json(400, json!({"error": "no session; POST /start first"}));
    }
    let name = action_name(&name_v);
    let wiring = state.ext::<Wiring>();
    let t0 = Instant::now();
    let fut = act_locked(state.clone(), super::lock::client_id(&req).to_string(), name, params.clone(), timeout);
    let ((status, out), stealth_s) = with_stealth(&wiring, fut).await;
    let total_ms = t0.elapsed().as_secs_f64() * 1000.0;
    log_latency(
        &state.paths.latency_log,
        "/act",
        name_v.as_str(),
        total_ms,
        stealth_s * 1000.0,
    );
    let ok = out.get("ok").is_some_and(truthy);
    record_history(&state, "act", &name_v, &params, ok, total_ms);
    Response::json(status, out)
}

// ---------------------------------------------------------------------------
// POST /observer_note

/// The observer's one-slot mailbox, delivered once
/// on the driver's next /state.
pub async fn observer_note(state: Arc<DaemonState>, req: Request) -> Response {
    let Some(body) = lenient_json(&req) else {
        return raised(ActionError::new("AttributeError", "'list' object has no attribute 'get'"));
    };
    let text = match body.get("text") {
        Some(Value::String(t)) if !t.trim().is_empty() => t.trim().to_string(),
        _ => return Response::json(400, json!({"ok": false, "error": "missing \"text\""})),
    };
    let mut n = state.observer_note.lock().unwrap();
    n.text = Some(text);
    n.ts = Some(now());
    n.delivered = false;
    Response::ok(json!({"ok": true}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::traits::{EchoAction, EnhancedNode, FakeIndex};

    struct IntAction;
    impl super::super::super::traits::Action for IntAction {
        fn name(&self) -> &'static str {
            "mouse_click"
        }
        fn description(&self) -> &'static str {
            "  Click at viewport x,y  "
        }
        fn params(&self) -> &'static [ParamSpec] {
            const P: &[ParamSpec] = &[
                ParamSpec::required("x", ParamKind::Int),
                ParamSpec::required("y", ParamKind::Int),
                ParamSpec::with_default("seconds", ParamKind::Float, "0.5"),
            ];
            P
        }
        fn run<'a>(&'a self, _c: &'a ActionCtx, p: Map<String, Value>) -> BoxFuture<'a, Result<ActionResult, ActionError>> {
            Box::pin(async move { Ok(ActionResult::content(Value::Object(p).to_string())) })
        }
    }

    fn reg() -> SimpleRegistry {
        let src: ActionSource = Arc::new(|| {
            vec![
                Arc::new(EchoAction) as Arc<dyn super::super::super::traits::Action>,
                Arc::new(IntAction),
            ]
        });
        SimpleRegistry::from_sources(&[src])
    }

    #[test]
    fn coerce_rounds_half_even_only_for_int_fields() {
        let r = reg();
        let p = json!({"x": 632.5, "y": 633.5, "seconds": 1.5, "extra": 2.5});
        let out = coerce_params(&r, "mouse_click", p.as_object().unwrap());
        assert_eq!(Value::Object(out), json!({"x": 632, "y": 634, "seconds": 1.5, "extra": 2.5}));
        let out = coerce_params(&r, "nope", p.as_object().unwrap());
        assert_eq!(out["x"], json!(632.5));
        let out = coerce_params(&r, "mouse_click", json!({"x": -0.5, "y": 7}).as_object().unwrap());
        assert_eq!(out["x"], json!(0));
    }

    #[test]
    fn registry_order_replace_and_exclude() {
        struct Named(&'static str, &'static str);
        impl super::super::super::traits::Action for Named {
            fn name(&self) -> &'static str {
                self.0
            }
            fn description(&self) -> &'static str {
                self.1
            }
            fn params(&self) -> &'static [ParamSpec] {
                &[]
            }
            fn run<'a>(&'a self, _c: &'a ActionCtx, _p: Map<String, Value>) -> BoxFuture<'a, Result<ActionResult, ActionError>> {
                Box::pin(async { Ok(ActionResult::default()) })
            }
        }
        let builtins: ActionSource = Arc::new(|| {
            vec![
                Arc::new(Named("done", "d")) as Arc<dyn super::super::super::traits::Action>,
                Arc::new(Named("extract", "x")),
                Arc::new(Named("screenshot", "builtin")),
                Arc::new(Named("evaluate", "builtin")),
            ]
        });
        let custom: ActionSource = Arc::new(|| {
            vec![
                Arc::new(Named("viewport_size", "v")) as Arc<dyn super::super::super::traits::Action>,
                Arc::new(Named("screenshot", "meccha")),
            ]
        });
        let r = SimpleRegistry::from_sources(&[builtins, custom]);
        assert_eq!(r.names(), ["done", "screenshot", "evaluate", "viewport_size"]);
        assert_eq!(r.description("screenshot").unwrap(), "meccha");
        let docs = action_docs(&r);
        assert_eq!(docs["done"], json!({"description": "d", "params": []}));
    }

    #[test]
    fn validation_text_and_errors() {
        let err = validate("mouse_click", IntAction.params_static(), json!({"x": 1}).as_object().unwrap().clone())
            .unwrap_err();
        assert_eq!(err, "Invalid parameters for mouse_click: y: Field required. mouse_click takes: x, y; optional: seconds");
        let ok = validate("mouse_click", IntAction.params_static(), json!({"x": "5", "y": 2.0}).as_object().unwrap().clone())
            .unwrap();
        assert_eq!(Value::Object(ok), json!({"x": 5, "y": 2, "seconds": 0.5}));
        let e = wrap_action_error("navigate", ActionError::new("TimeoutError", ""));
        assert_eq!(e.to_string(), "RuntimeError: Error executing action navigate due to timeout.");
        let e = wrap_action_error("mouse_click", ActionError::new("KeyError", "'foo'"));
        assert_eq!(e.to_string(), "RuntimeError: Error executing action mouse_click: 'foo'");
    }

    impl IntAction {
        fn params_static(&self) -> &'static [ParamSpec] {
            <Self as super::super::super::traits::Action>::params(self)
        }
    }

    #[test]
    fn stale_index_disabled_and_tab_lost() {
        let res = ActionResult::content(
            "Element index 7 not available - page may have changed. Try refreshing browser state.",
        );
        let e = engine_stale_index_error("click", &res).unwrap();
        assert!(e.ends_with("Try refreshing browser state. Call /state to refresh the index, then retry."));
        assert!(engine_stale_index_error("scroll", &res).is_none());
        assert!(engine_stale_index_error("input", &ActionResult::content("Element index 7 not availablex")).is_none());

        let mut idx = FakeIndex::default();
        idx.engine.insert(
            3,
            EnhancedNode {
                attributes: vec![("aria-disabled".into(), " TRUE ".into())],
                ..Default::default()
            },
        );
        idx.engine.insert(4, EnhancedNode::default());
        idx.engine.insert(
            5,
            EnhancedNode {
                attributes: vec![("disabled".into(), "".into())],
                ..Default::default()
            },
        );
        assert_eq!(click_disabled_state(&idx, Some(&json!(3))), Some(true));
        assert_eq!(click_disabled_state(&idx, Some(&json!(4.9))), Some(false));
        assert_eq!(click_disabled_state(&idx, Some(&json!(5))), Some(true));
        assert_eq!(click_disabled_state(&idx, Some(&json!(true))), None);
        assert_eq!(click_disabled_state(&idx, Some(&json!(99))), None);
        assert_eq!(click_disabled_state(&idx, None), None);

        // `_tab_lost_note` as /act uses it (the capture package's, over `S['last_url']`).
        let st = DaemonState::for_config(crate::LaunchConfig::default());
        let note = |last: Option<&str>, active: &str| {
            st.session.lock().unwrap().last_url = last.map(str::to_string);
            crate::capture::shot::tab_lost_note(&st, active)
        };
        let n = note(Some("https://a.test/x"), "about:blank").unwrap();
        assert!(n.starts_with("active tab is now about:blank; last page was https://a.test/x."));
        assert!(note(Some("https://a.test/x"), "").unwrap().contains("now blank;"));
        assert!(note(Some("https://a.test/x"), "https://b.test/").is_none());
        assert!(note(Some("about:blank"), "").is_none());
        assert!(note(None, "").is_none());
    }

    #[tokio::test]
    async fn act_needs_a_session_and_a_json_body() {
        let st = DaemonState::for_config(crate::LaunchConfig::default());
        let r = act(st.clone(), Request::post("/act", json!({"action": "wait"}))).await;
        assert_eq!(r.status, 400);
        assert_eq!(r.json_value().unwrap(), &json!({"error": "no session; POST /start first"}));
        let mut bad = Request::new("POST", "/act");
        bad.body = Some(b"{oops".to_vec());
        let r = act(st.clone(), bad).await;
        assert_eq!(r.status, 400);
        assert!(r.json_value().unwrap()["error"].as_str().unwrap().contains("JSON"));
        assert!(st.history.lock().unwrap().is_empty(), "no history without a session");
    }

    #[tokio::test]
    async fn observer_note_slot() {
        let st = DaemonState::for_config(crate::LaunchConfig::default());
        let r = observer_note(st.clone(), Request::post("/observer_note", json!({"text": "  "}))).await;
        assert_eq!(r.status, 400);
        assert_eq!(r.json_value().unwrap()["error"], "missing \"text\"");
        let r = observer_note(st.clone(), Request::post("/observer_note", json!({"text": " look left "}))).await;
        assert_eq!(r.json_value().unwrap(), &json!({"ok": true}));
        let n = st.observer_note.lock().unwrap().clone();
        assert_eq!(n.text.as_deref(), Some("look left"));
        assert!(!n.delivered);
        let r = observer_note(st.clone(), Request::post("/observer_note", json!([1]))).await;
        assert_eq!(r.status, 500);
    }

    #[test]
    fn allowlist_and_paths() {
        assert_eq!(abspath(Path::new("/a/b/../c/./d")), if cfg!(windows) { std::env::current_dir().unwrap().join("/a/c/d") } else { PathBuf::from("/a/c/d") });
        assert_eq!(action_name(&Value::Null), "None");
        assert_eq!(action_name(&json!(5)), "5");
        assert_eq!(params_type_error(&Value::Null).to_string(), "TypeError: 'NoneType' object is not iterable");
    }
}
