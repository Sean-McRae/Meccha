//! The seams between the work packages, as traits, so each package can be
//! built and tested against fakes of the others:
//!
//! | Trait | Implemented by | Consumed by |
//! |---|---|---|
//! | [`IndexSource`] | the dom package `dom::selector_map` | the actions package, the input package, the capture package |
//! | [`FrameSource`] | the stream package `stream::frames` | the input package (`wait_for_visual_change`, key hold), the capture package (`/shot`) |
//! | [`ActDispatch`] | the control package `control::act` | the stream package (`/stream` `act` op), the input package (`batch`) |
//! | [`Action`] | the actions package builtins, the input package The contract actions | the control package (registry, `/act`) |
//!
//! Every method returns a boxed future so the traits are object safe
//! (`Arc<dyn FrameSource>` etc.). The fakes at the bottom ([`FakeIndex`],
//! [`FakeFrames`], [`FakeDispatch`], [`EchoAction`]) are for tests.
//!
//! Shapes that the contract returns as Python dicts stay `serde_json::Value`
//! (with `preserve_order`, so key order survives); the parts of the spec
//! name the keys.

use super::daemon_state::DaemonState;
use super::session::{BrowserInstance, Page};
use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

// ---------------------------------------------------------------------------
// IndexSource

/// A DOM node as the index knows it: the fields consumers read from
/// browser-use's `EnhancedDOMTreeNode`. the dom package may add fields (additive only;
/// construct with `..Default::default()` in fakes).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct EnhancedNode {
    pub node_id: i64,
    /// The engine index *is* the backend node id (not sequential).
    pub backend_node_id: i64,
    pub node_type: i64,
    /// Lower-case tag name (`node_name` lowered).
    pub tag: String,
    /// Attributes in document order (order matters for serialized output).
    pub attributes: Vec<(String, String)>,
    pub frame_id: Option<String>,
    /// The OOPIF target holding the node (browser-use `target_id`).
    pub target_id: Option<String>,
    /// The flattened session to address it through.
    pub session_id: Option<String>,
    /// Absolute page box `[x, y, width, height]` in CSS px, when known.
    pub absolute_position: Option<[f64; 4]>,
    pub is_visible: Option<bool>,
    pub is_scrollable: Option<bool>,
    pub shadow_root_type: Option<String>,
    /// The serialized line text the model saw for this node, if useful.
    pub text: Option<String>,
    // --- the dom package additions (additive): more `EnhancedDOMTreeNode` fields the
    // browser-use actions read. `dom::DomState::node_for_index` gives the
    // whole tree for walks (children, siblings, ancestors).
    /// CDP `nodeName` (upper-case for HTML elements, case kept for SVG).
    #[serde(default)]
    pub node_name: String,
    /// `snapshot_node.bounds` `[x, y, w, h]`: frame-local document
    /// coordinates at capture time (dpr-scaled).
    #[serde(default)]
    pub snapshot_bounds: Option<[f64; 4]>,
    /// `snapshot_node.computed_styles` (display, visibility, opacity, ...).
    #[serde(default)]
    pub computed_styles: Vec<(String, String)>,
    /// `ax_node.role` / `ax_node.name`.
    #[serde(default)]
    pub ax_role: Option<String>,
    #[serde(default)]
    pub ax_name: Option<String>,
    /// `ax_node.properties` in AX order (`null` value = Python None).
    #[serde(default)]
    pub ax_properties: Vec<(String, Value)>,
    /// `get_all_children_text()`.
    #[serde(default)]
    pub children_text: String,
    /// `xpath`.
    #[serde(default)]
    pub xpath: String,
    /// `is_actually_scrollable`.
    #[serde(default)]
    pub is_actually_scrollable: bool,
}

impl EnhancedNode {
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attributes
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }
}

/// A The contract synthetic index (>= 100000) entry: an element inside a frame the
/// engine did not index, reached by `frame_id` + `selector`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SyntheticEntry {
    pub frame_id: String,
    pub selector: String,
    pub url: Option<String>,
    /// From the main-frame pointer pass rather than a cross-origin frame.
    pub main: bool,
    /// `[x, y, w, h]` viewport box at index time.
    pub box_: Option<[f64; 4]>,
    /// Tag and text at index time: what tells it from another element that
    /// later stands in the same place.
    #[serde(default)]
    pub label: String,
}

/// Why an index lookup failed.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum IndexError {
    /// browser-use's text, matched by the contract's stale-index translation.
    #[error("Element index {0} not available - page may have changed. Try refreshing browser state.")]
    NotAvailable(u64),
    /// No `/state` has been taken in this session yet.
    #[error("no indexed state yet; call /state first")]
    NoState,
}

/// `SYNTHETIC_BASE`.
pub const SYNTHETIC_BASE: u64 = 100_000;

/// The last full `/state`'s index (engine selector map + synthetic table).
pub trait IndexSource: Send + Sync {
    /// `_node_for_index` / browser-use `get_element_by_index`.
    fn engine_node(&self, index: u64) -> Result<EnhancedNode, IndexError>;
    /// `_synthetic_entry` (`session._meccha_frame_index.get(idx)`).
    fn synthetic(&self, index: u64) -> Option<SyntheticEntry>;
    /// Every engine-indexed node in index order (for `_marks_overlay`).
    fn engine_items(&self) -> Vec<(u64, EnhancedNode)>;
    /// Whether `index` belongs to the synthetic table. In a long session the
    /// engine's own node numbers pass [`SYNTHETIC_BASE`] too, so an index
    /// that high is synthetic unless the engine knows it.
    fn is_synthetic(&self, index: u64) -> bool {
        index >= SYNTHETIC_BASE && (self.synthetic(index).is_some() || self.engine_node(index).is_err())
    }
}

// ---------------------------------------------------------------------------
// FrameSource

/// One pushed screencast frame (`_LATEST_FRAME`).
#[derive(Debug, Clone, Default)]
pub struct Frame {
    /// Monotonic for the process's life.
    pub id: u64,
    /// `time.time()` at push.
    pub ts: f64,
    /// Base64 JPEG exactly as CDP sent it.
    pub data: Arc<String>,
    /// `Page.screencastFrame.metadata`.
    pub meta: Value,
}

/// The latest screencast frames, kept fresh on demand.
pub trait FrameSource: Send + Sync {
    fn ensure_fresh_frame(&self, max_age_ms: Option<f64>) -> BoxFuture<'_, ()>;
    /// The latest frame, if any.
    fn latest(&self) -> Option<Frame>;
    /// `_prev_frame_image(window_ms)`'s frame choice.
    fn prev(&self, window_ms: f64) -> Option<Frame>;
    /// `_frame_capture()` -> `(jpeg_bytes, {'id','age_ms','source'})`.
    fn frame_capture(&self) -> BoxFuture<'_, Option<(Vec<u8>, Value)>>;
    fn frame_interval_s(&self) -> Option<f64>;
    /// -> `{changed, elapsed_ms, before, after, via}` or None.
    fn frame_wait_change(
        &self,
        cx: f64,
        cy: f64,
        w: f64,
        h: f64,
        timeout_s: f64,
        threshold: f64,
    ) -> BoxFuture<'_, Option<Value>>;
}

// ---------------------------------------------------------------------------
// ActDispatch

/// One action dispatch with the contract's status and body (`_dispatch_single`).
pub trait ActDispatch: Send + Sync {
    /// `(status, body)`; `timeout` in seconds (None = 60.0).
    fn dispatch_single(
        &self,
        name: &str,
        params: Value,
        timeout: Option<f64>,
    ) -> BoxFuture<'_, (u16, Value)>;
}

// ---------------------------------------------------------------------------
// Action

/// A parameter's type in browser-use's (pydantic) param model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum ParamKind {
    Int,
    Float,
    Str,
    Bool,
    List,
    Object,
    Any,
}

/// One declared parameter, in declaration order.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct ParamSpec {
    pub name: &'static str,
    pub kind: ParamKind,
    /// `Optional[...]` (accepts null).
    pub optional: bool,
    /// Default as JSON text (`"true"`, `"0.5"`, `"null"`); `None` = required.
    pub default: Option<&'static str>,
    pub description: &'static str,
}

impl ParamSpec {
    pub const fn required(name: &'static str, kind: ParamKind) -> Self {
        ParamSpec {
            name,
            kind,
            optional: false,
            default: None,
            description: "",
        }
    }
    pub const fn with_default(name: &'static str, kind: ParamKind, default: &'static str) -> Self {
        ParamSpec {
            name,
            kind,
            optional: false,
            default: Some(default),
            description: "",
        }
    }
    pub fn default_value(&self) -> Option<Value> {
        self.default.and_then(|d| serde_json::from_str(d).ok())
    }
}

/// The answer to a call that does not fit, in one line: what is wrong, then
/// what the action takes (`(name, required)`, as declared).
pub fn wrong_params(action: &str, wrong: &[String], params: &[(&str, bool)]) -> String {
    let named = |required: bool| params.iter().filter(|p| p.1 == required).map(|p| p.0).collect::<Vec<_>>().join(", ");
    let (needed, free) = (named(true), named(false));
    let takes = match (needed.is_empty(), params.len()) {
        (_, 0) => "nothing".to_string(),
        (true, 1) => format!("{free}, optional"),
        (true, 2) => format!("{free}, both optional"),
        (true, _) => format!("{free}, all optional"),
        (false, _) if free.is_empty() => needed,
        (false, _) => format!("{needed}; optional: {free}"),
    };
    format!("Invalid parameters for {action}: {}. {action} takes: {takes}", wrong.join("; "))
}

/// browser-use's `ActionResult`. `_result_dict` emits the fields in the
/// order `extracted_content, error, long_term_memory, is_done, success`,
/// skipping `None` and `false`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ActionResult {
    pub extracted_content: Option<String>,
    pub error: Option<String>,
    pub is_done: Option<bool>,
    pub success: Option<bool>,
    pub long_term_memory: Option<String>,
    pub attachments: Vec<String>,
    pub metadata: Option<Value>,
}

impl ActionResult {
    pub fn content(text: impl Into<String>) -> Self {
        ActionResult {
            extracted_content: Some(text.into()),
            ..Default::default()
        }
    }

    /// `_result_dict`: the five reported fields, `None`/`false` dropped.
    pub fn result_dict(&self) -> Map<String, Value> {
        let mut m = Map::new();
        if let Some(v) = &self.extracted_content {
            m.insert("extracted_content".into(), Value::String(v.clone()));
        }
        if let Some(v) = &self.error {
            m.insert("error".into(), Value::String(v.clone()));
        }
        if let Some(v) = &self.long_term_memory {
            m.insert("long_term_memory".into(), Value::String(v.clone()));
        }
        if self.is_done == Some(true) {
            m.insert("is_done".into(), Value::Bool(true));
        }
        if self.success == Some(true) {
            m.insert("success".into(), Value::Bool(true));
        }
        m
    }
}

/// A Python exception as the contract reports it: `f'{type(e).__name__}: {e}'`.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[error("{type_name}: {message}")]
pub struct ActionError {
    /// `ValueError`, `RuntimeError`, `TimeoutError`, `BrowserError`, ...
    pub type_name: String,
    pub message: String,
}

impl ActionError {
    pub fn new(type_name: impl Into<String>, message: impl Into<String>) -> Self {
        ActionError {
            type_name: type_name.into(),
            message: message.into(),
        }
    }
    pub fn value(message: impl Into<String>) -> Self {
        Self::new("ValueError", message)
    }
    pub fn runtime(message: impl Into<String>) -> Self {
        Self::new("RuntimeError", message)
    }
}

impl From<super::error::BrowserError> for ActionError {
    fn from(e: super::error::BrowserError) -> Self {
        ActionError::new("BrowserError", e.to_string())
    }
}

/// Everything an action may use. Built per dispatch by the control package.
#[derive(Clone)]
pub struct ActionCtx {
    pub instance: Arc<BrowserInstance>,
    /// The agent-focused tab.
    pub page: Page,
    pub state: Arc<DaemonState>,
    pub index: Arc<dyn IndexSource>,
    pub frames: Option<Arc<dyn FrameSource>>,
    /// For `batch` steps.
    pub dispatch: Option<Arc<dyn ActDispatch>>,
    /// The contract's upload allowlist for this dispatch.
    pub available_file_paths: Vec<String>,
    /// browser-use `FileSystem` data dir (`FS_DIR/browseruse_agent_data`).
    pub file_system_dir: PathBuf,
}

/// One registry action.
pub trait Action: Send + Sync {
    fn name(&self) -> &'static str;
    /// Verbatim; some are empty and must stay empty.
    fn description(&self) -> &'static str;
    /// Declaration order.
    fn params(&self) -> &'static [ParamSpec];
    /// browser-use `terminates_sequence`.
    fn terminates_sequence(&self) -> bool {
        false
    }
    fn run<'a>(
        &'a self,
        ctx: &'a ActionCtx,
        params: Map<String, Value>,
    ) -> BoxFuture<'a, Result<ActionResult, ActionError>>;
}

// ---------------------------------------------------------------------------
// Fakes for tests

/// An [`IndexSource`] over fixed maps.
#[derive(Debug, Default)]
pub struct FakeIndex {
    pub engine: BTreeMap<u64, EnhancedNode>,
    pub synthetic: BTreeMap<u64, SyntheticEntry>,
}

impl IndexSource for FakeIndex {
    fn engine_node(&self, index: u64) -> Result<EnhancedNode, IndexError> {
        self.engine
            .get(&index)
            .cloned()
            .ok_or(IndexError::NotAvailable(index))
    }
    fn synthetic(&self, index: u64) -> Option<SyntheticEntry> {
        self.synthetic.get(&index).cloned()
    }
    fn engine_items(&self) -> Vec<(u64, EnhancedNode)> {
        self.engine.iter().map(|(k, v)| (*k, v.clone())).collect()
    }
}

/// A [`FrameSource`] that serves scripted frames and answers.
#[derive(Default)]
pub struct FakeFrames {
    pub frames: Mutex<Vec<Frame>>,
    pub interval_s: Option<f64>,
    pub wait_answer: Option<Value>,
    pub capture: Option<(Vec<u8>, Value)>,
}

impl FrameSource for FakeFrames {
    fn ensure_fresh_frame(&self, _max_age_ms: Option<f64>) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
    fn latest(&self) -> Option<Frame> {
        self.frames.lock().unwrap().last().cloned()
    }
    fn prev(&self, _window_ms: f64) -> Option<Frame> {
        let f = self.frames.lock().unwrap();
        f.len().checked_sub(2).and_then(|i| f.get(i).cloned())
    }
    fn frame_capture(&self) -> BoxFuture<'_, Option<(Vec<u8>, Value)>> {
        Box::pin(async { self.capture.clone() })
    }
    fn frame_interval_s(&self) -> Option<f64> {
        self.interval_s
    }
    fn frame_wait_change(
        &self,
        _cx: f64,
        _cy: f64,
        _w: f64,
        _h: f64,
        _timeout_s: f64,
        _threshold: f64,
    ) -> BoxFuture<'_, Option<Value>> {
        Box::pin(async { self.wait_answer.clone() })
    }
}

/// An [`ActDispatch`] that records calls and answers `200 {ok:true}` (or
/// the scripted reply).
#[derive(Default)]
pub struct FakeDispatch {
    pub calls: Mutex<Vec<(String, Value, Option<f64>)>>,
    pub reply: Option<(u16, Value)>,
}

impl ActDispatch for FakeDispatch {
    fn dispatch_single(
        &self,
        name: &str,
        params: Value,
        timeout: Option<f64>,
    ) -> BoxFuture<'_, (u16, Value)> {
        self.calls
            .lock()
            .unwrap()
            .push((name.to_string(), params, timeout));
        let reply = self
            .reply
            .clone()
            .unwrap_or((200, serde_json::json!({"ok": true})));
        Box::pin(async move { reply })
    }
}

/// An [`Action`] that returns its params as `extracted_content`.
pub struct EchoAction;

impl Action for EchoAction {
    fn name(&self) -> &'static str {
        "echo"
    }
    fn description(&self) -> &'static str {
        "Echo the params back (test action)"
    }
    fn params(&self) -> &'static [ParamSpec] {
        const P: &[ParamSpec] = &[ParamSpec::with_default("text", ParamKind::Str, "\"\"")];
        P
    }
    fn run<'a>(
        &'a self,
        _ctx: &'a ActionCtx,
        params: Map<String, Value>,
    ) -> BoxFuture<'a, Result<ActionResult, ActionError>> {
        Box::pin(async move { Ok(ActionResult::content(Value::Object(params).to_string())) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn result_dict_drops_none_and_false() {
        let r = ActionResult {
            extracted_content: Some(String::new()),
            is_done: Some(false),
            success: Some(true),
            ..Default::default()
        };
        assert_eq!(
            Value::Object(r.result_dict()),
            json!({"extracted_content": "", "success": true})
        );
        let keys: Vec<String> = ActionResult {
            extracted_content: Some("a".into()),
            error: Some("e".into()),
            long_term_memory: Some("m".into()),
            is_done: Some(true),
            success: Some(true),
            ..Default::default()
        }
        .result_dict()
        .keys()
        .cloned()
        .collect();
        assert_eq!(keys, ["extracted_content", "error", "long_term_memory", "is_done", "success"]);
    }

    #[tokio::test]
    async fn fakes_are_object_safe_and_work() {
        let mut idx = FakeIndex::default();
        idx.engine.insert(
            7,
            EnhancedNode {
                backend_node_id: 7,
                tag: "button".into(),
                attributes: vec![("id".into(), "go".into())],
                ..Default::default()
            },
        );
        let idx: Arc<dyn IndexSource> = Arc::new(idx);
        assert_eq!(idx.engine_node(7).unwrap().attr("id"), Some("go"));
        assert_eq!(
            idx.engine_node(8).unwrap_err().to_string(),
            "Element index 8 not available - page may have changed. Try refreshing browser state."
        );
        let frames: Arc<dyn FrameSource> = Arc::new(FakeFrames {
            interval_s: Some(0.016),
            ..Default::default()
        });
        frames.ensure_fresh_frame(None).await;
        assert_eq!(frames.frame_interval_s(), Some(0.016));
        assert!(frames.frame_wait_change(1.0, 1.0, 2.0, 2.0, 1.0, 8.0).await.is_none());
        let d = Arc::new(FakeDispatch::default());
        let dd: Arc<dyn ActDispatch> = d.clone();
        assert_eq!(dd.dispatch_single("click", json!({"index": 1}), None).await.0, 200);
        assert_eq!(d.calls.lock().unwrap()[0].0, "click");
        let a: Box<dyn Action> = Box::new(EchoAction);
        assert_eq!(a.params()[0].default_value(), Some(json!("")));
        assert_eq!(ActionError::value("x").to_string(), "ValueError: x");
    }
}
