//! Index assignment, `*` new-marking and the cached selector map (spec E
//! §1, §7.5, §8; browser-use `DOMTreeSerializer.serialize_accessible_elements`,
//! `_reserve_backend_node_ids`, `_allocate_selector_index`,
//! `_assign_interactive_indices_and_mark_new_nodes`, the DOM watchdog's
//! `on_BrowserStateRequestEvent`, `BrowserSession.update_cached_selector_map`).
//!
//! [`DomState`] is the package's state in `DaemonState::ext`: the engine's
//! cached selector map and browser state summary, plus the contract's synthetic
//! index table, and it implements [`IndexSource`].

use super::filter::{
    apply_bounding_box_filtering, create_simplified_tree, optimize_tree, SimpIdx, SimplifiedTree,
    DEFAULT_CONTAINMENT_THRESHOLD,
};
use super::paint_order::calculate_paint_order;
use super::serialize::{llm_representation, EMPTY_DOM_TEXT};
use super::tree::{build_enhanced_tree, DomConfig, DomTree, NodeIdx, DOCUMENT_FRAGMENT_NODE};
use crate::daemon_state::DaemonState;
use crate::session::{BrowserEvent, BrowserInstance};
use crate::traits::{EnhancedNode, IndexError, IndexSource, SyntheticEntry};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

/// `(str(session_id), backend_node_id)`: how browser-use keys a node across
/// captures.
pub type NodeKey = (String, i64);

/// The output of one serialization (browser-use `SerializedDOMState`).
#[derive(Debug, Clone, Default)]
pub struct SerializedDomState {
    pub tree: Arc<DomTree>,
    pub simp: SimplifiedTree,
    /// index -> node (the index is the backend node id unless it collided).
    pub selector_map: BTreeMap<u64, NodeIdx>,
}

impl SerializedDomState {
    /// browser-use `SerializedDOMState.llm_representation()`.
    pub fn llm_representation(&self) -> String {
        llm_representation(&self.tree, &self.simp)
    }
}

fn node_key(tree: &DomTree, i: NodeIdx) -> NodeKey {
    let n = tree.node(i);
    (
        n.session_id.clone().unwrap_or_else(|| "None".into()),
        n.backend_node_id,
    )
}

struct Assigner<'a> {
    tree: &'a DomTree,
    cache: HashMap<NodeIdx, bool>,
    reserved: HashSet<i64>,
    next_synthetic: i64,
    selector_map: BTreeMap<u64, NodeIdx>,
    previous: &'a HashSet<NodeKey>,
}

impl Assigner<'_> {
    /// browser-use `_is_interactive_cached`.
    fn interactive(&mut self, i: NodeIdx) -> bool {
        if let Some(&v) = self.cache.get(&i) {
            return v;
        }
        let v = super::clickable::is_interactive(self.tree, i);
        self.cache.insert(i, v);
        v
    }

    /// browser-use `_has_interactive_descendants`.
    fn has_interactive_descendants(&mut self, simp: &SimplifiedTree, s: SimpIdx) -> bool {
        for &c in &simp.nodes[s].children {
            if self.interactive(simp.nodes[c].original) || self.has_interactive_descendants(simp, c) {
                return true;
            }
        }
        false
    }

    /// browser-use `_is_inside_shadow_dom`.
    fn inside_shadow_dom(&self, i: NodeIdx) -> bool {
        let mut cur = self.tree.node(i).parent;
        while let Some(p) = cur {
            let n = self.tree.node(p);
            if n.node_type == DOCUMENT_FRAGMENT_NODE && n.shadow_root_type.is_some() {
                return true;
            }
            cur = n.parent;
        }
        false
    }

    /// browser-use `_reserve_backend_node_ids`.
    fn reserve(&mut self, simp: &SimplifiedTree) {
        let Some(root) = simp.root else {
            return;
        };
        let mut stack = vec![root];
        while let Some(s) = stack.pop() {
            self.reserved.insert(self.tree.node(simp.nodes[s].original).backend_node_id);
            stack.extend(simp.nodes[s].children.iter().copied());
        }
        self.next_synthetic = self.reserved.iter().copied().max().unwrap_or(0) + 1;
    }

    /// browser-use `_allocate_selector_index`.
    fn allocate(&mut self, backend_node_id: i64) -> u64 {
        if !self.selector_map.contains_key(&(backend_node_id as u64)) {
            return backend_node_id as u64;
        }
        while self.reserved.contains(&self.next_synthetic) {
            self.next_synthetic += 1;
        }
        let idx = self.next_synthetic;
        self.next_synthetic += 1;
        idx as u64
    }

    /// browser-use `_assign_interactive_indices_and_mark_new_nodes`.
    fn assign(&mut self, simp: &mut SimplifiedTree, s: SimpIdx) {
        let sn = &simp.nodes[s];
        if !sn.excluded_by_parent && !sn.ignored_by_paint_order {
            let o = sn.original;
            let tree = self.tree;
            let n = tree.node(o);
            let is_interactive = self.interactive(o);
            let is_visible = n.snapshot.is_some() && n.is_visible == Some(true);
            let is_scrollable = tree.is_actually_scrollable(o);
            let is_file_input = n.is_file_input();
            let is_shadow_dom_element = is_interactive
                && n.snapshot.is_none()
                && matches!(n.tag.as_str(), "input" | "button" | "select" | "textarea" | "a")
                && self.inside_shadow_dom(o);
            let mut make = false;
            if is_scrollable {
                let role = n.attr_or_empty("role").to_lowercase();
                let class_attr = n.attr_or_empty("class").to_lowercase();
                let class_list = super::py::split(&class_attr);
                let by_role = matches!(role.as_str(), "listbox" | "menu" | "combobox" | "menubar" | "tree" | "grid");
                let by_tag = n.tag == "select";
                let by_class = class_list.contains(&"dropdown")
                    || class_list.contains(&"dropdown-menu")
                    || class_list.contains(&"select-menu")
                    || (class_list.contains(&"ui") && class_attr.contains("dropdown"));
                if by_role || by_tag || by_class || !self.has_interactive_descendants(simp, s) {
                    make = true;
                }
            } else if is_interactive && (is_visible || is_file_input || is_shadow_dom_element) {
                make = true;
            }
            if make {
                let idx = self.allocate(n.backend_node_id);
                self.selector_map.insert(idx, o);
                let compound = simp.nodes[s].is_compound_component;
                let is_new = compound || (!self.previous.is_empty() && !self.previous.contains(&node_key(tree, o)));
                let sn = &mut simp.nodes[s];
                sn.is_interactive = true;
                sn.selector_index = Some(idx);
                if is_new {
                    sn.is_new = true;
                }
            }
        }
        let children = simp.nodes[s].children.clone();
        for c in children {
            self.assign(simp, c);
        }
    }
}

/// browser-use `DOMTreeSerializer(root, previous_state,
/// paint_order_filtering, session_id).serialize_accessible_elements()`.
pub fn serialize_accessible_elements(
    mut tree: DomTree,
    previous_node_ids: &HashSet<NodeKey>,
    paint_order_filtering: bool,
    session_id: Option<&str>,
) -> SerializedDomState {
    let mut simp = SimplifiedTree::default();
    if let Some(root) = tree.root {
        simp.root = create_simplified_tree(&mut tree, &mut simp, root, session_id);
    }
    if paint_order_filtering && simp.root.is_some() {
        calculate_paint_order(&tree, &mut simp);
    }
    let root = simp.root;
    simp.root = optimize_tree(&tree, &mut simp, root);
    let root = simp.root;
    if root.is_some() {
        apply_bounding_box_filtering(&tree, &mut simp, root, DEFAULT_CONTAINMENT_THRESHOLD);
    }
    let selector_map = {
        let mut a = Assigner {
            tree: &tree,
            cache: HashMap::new(),
            reserved: HashSet::new(),
            next_synthetic: 1,
            selector_map: BTreeMap::new(),
            previous: previous_node_ids,
        };
        a.reserve(&simp);
        if let Some(r) = simp.root {
            a.assign(&mut simp, r);
        }
        a.selector_map
    };
    SerializedDomState {
        tree: Arc::new(tree),
        simp,
        selector_map,
    }
}

/// The trait-level view of a node (plus the the dom package additions consumers read).
pub fn enhanced_node(tree: &DomTree, i: NodeIdx) -> EnhancedNode {
    let n = tree.node(i);
    EnhancedNode {
        node_id: n.node_id,
        backend_node_id: n.backend_node_id,
        node_type: n.node_type,
        tag: n.tag.clone(),
        attributes: n.attributes.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
        frame_id: n.frame_id.clone(),
        target_id: Some(n.target_id.clone()),
        session_id: n.session_id.clone(),
        absolute_position: n.absolute_position.map(|r| r.as_array()),
        is_visible: n.is_visible,
        is_scrollable: n.is_scrollable,
        shadow_root_type: n.shadow_root_type.clone(),
        text: None,
        node_name: n.node_name.clone(),
        snapshot_bounds: n.bounds().map(|r| r.as_array()),
        computed_styles: n
            .snapshot
            .as_ref()
            .and_then(|s| s.computed_styles.as_ref())
            .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
            .unwrap_or_default(),
        ax_role: n.ax_node.as_ref().and_then(|a| a.role.clone()),
        ax_name: n.ax_node.as_ref().and_then(|a| a.name.clone()),
        ax_properties: n
            .ax_node
            .as_ref()
            .and_then(|a| a.properties.as_ref())
            .map(|p| p.iter().map(|p| (p.name.clone(), p.value.clone())).collect())
            .unwrap_or_default(),
        children_text: tree.get_all_children_text(i),
        xpath: tree.xpath(i),
        is_actually_scrollable: tree.is_actually_scrollable(i),
    }
}

/// browser-use `_cached_selector_map`: the last successful build's index.
#[derive(Debug, Clone, Default)]
pub struct SelectorMap {
    pub tree: Arc<DomTree>,
    /// The simplified tree the index was assigned on (what the page view
    /// renders).
    pub simp: Arc<SimplifiedTree>,
    pub by_index: BTreeMap<u64, NodeIdx>,
    pub nodes: BTreeMap<u64, EnhancedNode>,
}

impl SelectorMap {
    fn from_state(s: &SerializedDomState) -> Self {
        SelectorMap {
            tree: s.tree.clone(),
            simp: Arc::new(s.simp.clone()),
            by_index: s.selector_map.clone(),
            nodes: s
                .selector_map
                .iter()
                .map(|(&k, &i)| (k, enhanced_node(&s.tree, i)))
                .collect(),
        }
    }

    /// browser-use `BrowserSession._cached_selector_indices`.
    pub fn indices(&self) -> HashMap<NodeKey, u64> {
        self.by_index
            .iter()
            .map(|(&k, &i)| (node_key(&self.tree, i), k))
            .collect()
    }
}

/// browser-use `_cached_browser_state_summary`: the fields /state reads.
#[derive(Debug, Clone, Default)]
pub struct CachedSummary {
    pub url: String,
    pub title: String,
    pub target_id: String,
    /// `{(str(session_id), backend_node_id)}` of its selector map (the `*`
    /// baseline of the next build).
    pub selector_ids: HashSet<NodeKey>,
}

#[derive(Default)]
struct Inner {
    instance: Weak<BrowserInstance>,
    /// browser-use `BrowserSession.id`.
    session_uuid: String,
    selector_map: Option<Arc<SelectorMap>>,
    summary: Option<CachedSummary>,
    /// `session._meccha_frame_index`.
    frame_index: BTreeMap<u64, SyntheticEntry>,
    /// What the last /state added to the DOM text beyond the engine's own.
    tail: String,
}

/// Dialog state supplied by the input package (pending and last dialog, and
/// re-arming the handler).
pub trait DialogSource: Send + Sync {
    fn reassert(&self, st: Arc<DaemonState>) -> futures_util::future::BoxFuture<'static, ()>;
    fn pending(&self) -> Value;
    fn last(&self) -> Value;
}

/// The dom package's package state (fetched with `DaemonState::ext::<DomState>()`).
#[derive(Default)]
pub struct DomState {
    inner: Mutex<Inner>,
    /// browser-use's event bus runs state requests one at a time; a build
    /// that outlives the contract's 3 s wait keeps running and the next one queues.
    build_lock: tokio::sync::Mutex<()>,
    dialogs: Mutex<Option<Arc<dyn DialogSource>>>,
    settled: std::sync::atomic::AtomicBool,
    /// `_OOPIF_SESSIONS`: frame id -> a session `_frame_world`
    /// attached itself (process-wide in the contract, so not reset per browser;
    /// stale entries self-heal).
    oopif_sessions: Mutex<HashMap<String, String>>,
}

impl DomState {
    /// Bind to the live browser instance: a new instance (a /start) starts
    /// from empty caches (a fresh browser-use session), and focus changes
    /// clear the engine caches (browser-use `AgentFocusChangedEvent`).
    pub fn sync_instance(self: &Arc<Self>, inst: &Arc<BrowserInstance>) {
        let mut g = self.inner.lock().unwrap();
        let same = g.instance.upgrade().is_some_and(|i| Arc::ptr_eq(&i, inst));
        if same {
            return;
        }
        *g = Inner {
            instance: Arc::downgrade(inst),
            session_uuid: uuid::Uuid::new_v4().to_string(),
            ..Inner::default()
        };
        drop(g);
        let mut rx = inst.events();
        let weak = Arc::downgrade(self);
        let inst_weak = Arc::downgrade(inst);
        tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(BrowserEvent::FocusChanged { target_id }) => {
                        let Some(me) = weak.upgrade() else {
                            return;
                        };
                        let mut g = me.inner.lock().unwrap();
                        let bound = g.instance.upgrade();
                        let ours = bound.is_some_and(|b| inst_weak.upgrade().is_some_and(|i| Arc::ptr_eq(&b, &i)));
                        if !ours {
                            return;
                        }
                        // The capture's own tab gaining focus again changes nothing.
                        if g.summary.as_ref().is_some_and(|s| s.target_id == target_id) {
                            continue;
                        }
                        g.summary = None;
                        g.selector_map = None;
                    }
                    Ok(_) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                }
            }
        });
    }

    /// browser-use `BrowserSession.id`.
    pub fn session_uuid(&self) -> String {
        self.inner.lock().unwrap().session_uuid.clone()
    }

    /// browser-use `BrowserSession._cached_selector_map` (None until a build succeeded).
    pub fn selector_map(&self) -> Option<Arc<SelectorMap>> {
        self.inner.lock().unwrap().selector_map.clone()
    }

    /// browser-use `BrowserSession._cached_browser_state_summary`.
    pub fn cached_summary(&self) -> Option<CachedSummary> {
        self.inner.lock().unwrap().summary.clone()
    }

    /// `session._meccha_frame_index = frame_index` (replaced wholesale).
    pub fn publish_frame_index(&self, index: BTreeMap<u64, SyntheticEntry>) {
        self.inner.lock().unwrap().frame_index = index;
    }

    /// The sections the last /state appended to the engine's text (frames it
    /// did not enter, elements clickable by cursor only).
    pub fn publish_tail(&self, tail: String) {
        self.inner.lock().unwrap().tail = tail;
    }

    pub fn tail(&self) -> String {
        self.inner.lock().unwrap().tail.clone()
    }

    /// The next build need not wait for the page to load: the caller has
    /// just seen it come to rest.
    pub fn set_settled(&self) {
        self.settled.store(true, std::sync::atomic::Ordering::Relaxed);
    }

    /// Make an element the index left out addressable by `index` until the
    /// next build.
    pub fn adopt(&self, index: u64, node: EnhancedNode) {
        let mut g = self.inner.lock().unwrap();
        let mut m = g.selector_map.as_deref().cloned().unwrap_or_default();
        m.nodes.insert(index, node);
        g.selector_map = Some(Arc::new(m));
    }

    /// The published synthetic table.
    pub fn frame_index(&self) -> BTreeMap<u64, SyntheticEntry> {
        self.inner.lock().unwrap().frame_index.clone()
    }

    /// The enhanced tree and arena index behind an engine index (for actions
    /// that walk children, siblings or ancestors).
    pub fn node_for_index(&self, index: u64) -> Option<(Arc<DomTree>, NodeIdx)> {
        let m = self.selector_map()?;
        let i = *m.by_index.get(&index)?;
        Some((m.tree.clone(), i))
    }

    /// browser-use `BrowserSession.get_selector_index(node)`: the index of a node by
    /// `(session, backend id)`, defaulting to its backend id.
    pub fn selector_index(&self, session_id: Option<&str>, backend_node_id: i64) -> u64 {
        let key = (session_id.unwrap_or("None").to_string(), backend_node_id);
        self.selector_map()
            .and_then(|m| m.indices().get(&key).copied())
            .unwrap_or(backend_node_id as u64)
    }

    /// Install the input package's dialog state.
    pub fn set_dialog_source(&self, src: Arc<dyn DialogSource>) {
        *self.dialogs.lock().unwrap() = Some(src);
    }

    pub fn dialog_source(&self) -> Option<Arc<dyn DialogSource>> {
        self.dialogs.lock().unwrap().clone()
    }

    pub fn oopif_session(&self, frame_id: &str) -> Option<String> {
        self.oopif_sessions.lock().unwrap().get(frame_id).cloned()
    }

    pub fn remember_oopif_session(&self, frame_id: &str, session_id: &str) {
        self.oopif_sessions
            .lock()
            .unwrap()
            .insert(frame_id.to_string(), session_id.to_string());
    }

    pub fn forget_oopif_session(&self, frame_id: &str) {
        self.oopif_sessions.lock().unwrap().remove(frame_id);
    }

    fn store_build(&self, inst: &Arc<BrowserInstance>, summary: CachedSummary, map: Option<SelectorMap>) {
        let mut g = self.inner.lock().unwrap();
        if !g.instance.upgrade().is_some_and(|i| Arc::ptr_eq(&i, inst)) {
            return;
        }
        if let Some(m) = map {
            g.selector_map = Some(Arc::new(m));
        }
        g.summary = Some(summary);
    }
}

impl IndexSource for DomState {
    fn engine_node(&self, index: u64) -> Result<EnhancedNode, IndexError> {
        self.selector_map()
            .and_then(|m| m.nodes.get(&index).cloned())
            .ok_or(IndexError::NotAvailable(index))
    }

    fn synthetic(&self, index: u64) -> Option<SyntheticEntry> {
        self.inner.lock().unwrap().frame_index.get(&index).cloned()
    }

    fn engine_items(&self) -> Vec<(u64, EnhancedNode)> {
        self.selector_map()
            .map(|m| m.nodes.iter().map(|(&k, v)| (k, v.clone())).collect())
            .unwrap_or_default()
    }
}

/// The package's [`IndexSource`] for `ActionCtx.index`.
pub fn index_source(st: &DaemonState) -> Arc<dyn IndexSource> {
    st.ext::<DomState>()
}

/// browser-use DOM watchdog `_get_pending_network_requests` JS (verbatim).
pub const PENDING_REQUESTS_JS: &str = r#"
(function() {
	const now = performance.now();
	const resources = performance.getEntriesByType('resource');
	const pending = [];

	// Check document readyState
	const docLoading = document.readyState !== 'complete';

	// Common ad/tracking domains and patterns to filter out
	const adDomains = [
		// Standard ad/tracking networks
		'doubleclick.net', 'googlesyndication.com', 'googletagmanager.com',
		'facebook.net', 'analytics', 'ads', 'tracking', 'pixel',
		'hotjar.com', 'clarity.ms', 'mixpanel.com', 'segment.com',
		// Analytics platforms
		'demdex.net', 'omtrdc.net', 'adobedtm.com', 'ensighten.com',
		'newrelic.com', 'nr-data.net', 'google-analytics.com',
		// Social media trackers
		'connect.facebook.net', 'platform.twitter.com', 'platform.linkedin.com',
		// CDN/image hosts (usually not critical for functionality)
		'.cloudfront.net/image/', '.akamaized.net/image/',
		// Common tracking paths
		'/tracker/', '/collector/', '/beacon/', '/telemetry/', '/log/',
		'/events/', '/eventBatch', '/track.', '/metrics/'
	];

	// Get resources that are still loading (responseEnd is 0)
	let totalResourcesChecked = 0;
	let filteredByResponseEnd = 0;
	const allDomains = new Set();

	for (const entry of resources) {
		totalResourcesChecked++;

		// Track all domains from recent resources (for logging)
		try {
			const hostname = new URL(entry.name).hostname;
			if (hostname) allDomains.add(hostname);
		} catch (e) {}

		if (entry.responseEnd === 0) {
			filteredByResponseEnd++;
			const url = entry.name;

			// Filter out ads and tracking
			const isAd = adDomains.some(domain => url.includes(domain));
			if (isAd) continue;

			// Filter out data: URLs and very long URLs (often inline resources)
			if (url.startsWith('data:') || url.length > 500) continue;

			const loadingDuration = now - entry.startTime;

			// Skip requests that have been loading for >10 seconds (likely stuck/polling)
			if (loadingDuration > 10000) continue;

			const resourceType = entry.initiatorType || 'unknown';

			// Filter out non-critical resources (images, fonts, icons) if loading >3 seconds
			const nonCriticalTypes = ['img', 'image', 'icon', 'font'];
			if (nonCriticalTypes.includes(resourceType) && loadingDuration > 3000) continue;

			// Filter out image URLs even if type is unknown
			const isImageUrl = /\.(jpg|jpeg|png|gif|webp|svg|ico)(\?|$)/i.test(url);
			if (isImageUrl && loadingDuration > 3000) continue;

			pending.push({
				url: url,
				method: 'GET',
				loading_duration_ms: Math.round(loadingDuration),
				resource_type: resourceType
			});
		}
	}

	return {
		pending_requests: pending,
		document_loading: docLoading,
		document_ready_state: document.readyState,
		debug: {
			total_resources: totalResourcesChecked,
			with_response_end_zero: filteredByResponseEnd,
			after_all_filters: pending.length,
			all_domains: Array.from(allDomains)
		}
	};
})()
"#;

/// browser-use DOM watchdog `_get_pending_network_requests` (count
/// only; the list itself feeds the Agent prompt, which is not used here).
pub async fn pending_network_requests(inst: &Arc<BrowserInstance>, sid: &str) -> usize {
    let r = inst
        .cdp()
        .send(
            "Runtime.evaluate",
            json!({"expression": PENDING_REQUESTS_JS, "returnByValue": true}),
            Some(sid),
        )
        .await;
    let Ok(r) = r else {
        return 0;
    };
    let res = r.get("result").unwrap_or(&Value::Null);
    if res.get("type").and_then(Value::as_str) != Some("object") {
        return 0;
    }
    res.get("value")
        .and_then(|v| v.get("pending_requests"))
        .and_then(Value::as_array)
        .map(|a| a.len().min(20))
        .unwrap_or(0)
}

/// What the contract's `_fetch_state_and_text()` returns: `st.url`, `st.title` and
/// `st.dom_state.llm_representation()`.
#[derive(Debug, Clone, PartialEq)]
pub struct StateSummary {
    pub url: String,
    pub title: String,
    pub text: String,
    /// Why there is no text, where the page could not be read.
    pub unread: Option<String>,
}

/// The DOM service config for this daemon (browser-use profile defaults,
/// `cross_origin_iframes` from `MECCHA_BROWSER_ENGINE_XORIGIN`).
pub fn dom_config(st: &DaemonState) -> DomConfig {
    DomConfig {
        cross_origin_iframes: st.browser.config().engine_cross_origin,
        list_disabled: true,
        ..DomConfig::default()
    }
}

/// browser-use `BrowserSession.get_browser_state_summary(include_screenshot=False)`
/// -> DOM watchdog `on_BrowserStateRequestEvent` ->
/// `_build_dom_tree_without_highlights` -> `DomService.get_serialized_dom_tree`.
/// One build, no screenshot. Updates the cached selector map (on a
/// successful build) and the cached summary (http/https pages only).
pub async fn get_browser_state_summary(st: &DaemonState, inst: &Arc<BrowserInstance>) -> Result<StateSummary, String> {
    let dom = st.ext::<DomState>();
    dom.sync_instance(inst);
    let _bus = dom.build_lock.lock().await;
    let budget = Duration::from_secs_f64(state_request_timeout());
    match tokio::time::timeout(budget, on_browser_state_request(st, inst, &dom)).await {
        Ok(r) => r,
        Err(_) => Ok(state_request_timed_out(inst, &dom)),
    }
}

/// browser-use `BrowserStateRequestEvent.event_timeout`
/// (`TIMEOUT_BrowserStateRequestEvent`, 30 s).
pub fn state_request_timeout() -> f64 {
    static V: std::sync::OnceLock<f64> = std::sync::OnceLock::new();
    *V.get_or_init(|| {
        std::env::var("TIMEOUT_BrowserStateRequestEvent")
            .ok()
            .and_then(|v| crate::pyfmt::py_float(&Value::String(v)))
            .filter(|t| t.is_finite() && *t > 0.0)
            .unwrap_or(30.0)
    })
}

/// browser-use `BrowserSession.get_browser_state_summary`'s
/// `TimeoutError` branch: clear the selector map and cache a
/// non-actionable state (url/title from the focused target, else the last
/// cached state, else `about:blank` / `Browser state unavailable`).
fn state_request_timed_out(inst: &Arc<BrowserInstance>, dom: &DomState) -> StateSummary {
    let cached = dom.cached_summary();
    let target = inst.focused_target().and_then(|id| inst.registry().get(&id));
    let url = target
        .as_ref()
        .map(|t| t.url.clone())
        .filter(|u| !u.is_empty())
        .or_else(|| cached.as_ref().map(|c| c.url.clone()))
        .unwrap_or_else(|| "about:blank".into());
    let title = target
        .as_ref()
        .map(|t| t.title.clone())
        .filter(|t| !t.is_empty())
        .or_else(|| cached.as_ref().map(|c| c.title.clone()))
        .unwrap_or_else(|| "Browser state unavailable".into());
    {
        let mut g = dom.inner.lock().unwrap();
        g.selector_map = Some(Arc::new(SelectorMap::default()));
        g.summary = Some(CachedSummary {
            url: url.clone(),
            title: title.clone(),
            target_id: target.map(|t| t.target_id).unwrap_or_default(),
            selector_ids: HashSet::new(),
        });
    }
    StateSummary {
        url,
        title,
        text: EMPTY_DOM_TEXT.into(),
        unread: None,
    }
}

/// browser-use `DOMWatchdog.on_BrowserStateRequestEvent` (DOM only,
/// no screenshot) with `_build_dom_tree_without_highlights`.
async fn on_browser_state_request(
    st: &DaemonState,
    inst: &Arc<BrowserInstance>,
    dom: &DomState,
) -> Result<StateSummary, String> {
    let page = inst.focused_page().await.map_err(|e| e.to_string())?;
    let target_id = page.target_id().to_string();
    let page_url = page.info().map(|t| t.url).unwrap_or_default();
    let scheme = page_url.to_lowercase();
    let scheme = scheme.split(':').next().unwrap_or("");
    // Local files and data: pages are pages; the browser's own are not.
    if matches!(scheme, "" | "about" | "chrome" | "chrome-extension" | "chrome-error" | "devtools") {
        return Ok(StateSummary {
            url: page_url,
            title: "Empty Tab".into(),
            text: EMPTY_DOM_TEXT.into(),
            unread: None,
        });
    }
    let settled = dom.settled.swap(false, std::sync::atomic::Ordering::Relaxed);
    if settled {
        // Seen to be at rest a moment ago.
    } else if let Ok(n) = tokio::time::timeout(Duration::from_secs(2), pending_network_requests(inst, page.session_id())).await {
        if n > 0 {
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
    }
    let previous: HashSet<NodeKey> = dom.cached_summary().map(|s| s.selector_ids).unwrap_or_default();
    let cfg = dom_config(st);
    let session_uuid = dom.session_uuid();
    let mut unread = None;
    let built = match build_enhanced_tree(inst, cfg, &target_id).await {
        Ok(tree) => Some(serialize_accessible_elements(
            DomTree { list_disabled: cfg.list_disabled, ..tree },
            &previous,
            cfg.paint_order_filtering,
            Some(&session_uuid),
        )),
        Err(e) => {
            log::debug!("dom: state build failed: {e}");
            unread = Some(e);
            None
        }
    };
    // browser-use reads the title from the target (1 s bound, 'Page' on error).
    let title = inst
        .registry()
        .get(&target_id)
        .map(|t| t.title)
        .unwrap_or_else(|| "Page".into());
    let (text, ids, map) = match &built {
        Some(s) => {
            let map = SelectorMap::from_state(s);
            let ids = s.selector_map.values().map(|&i| node_key(&s.tree, i)).collect();
            (s.llm_representation(), ids, Some(map))
        }
        None => (EMPTY_DOM_TEXT.to_string(), HashSet::new(), None),
    };
    dom.store_build(
        inst,
        CachedSummary {
            url: page_url.clone(),
            title: title.clone(),
            target_id,
            selector_ids: ids,
        },
        map,
    );
    Ok(StateSummary {
        url: page_url,
        title,
        text,
        unread,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dom::snapshot::{DomRect, SnapshotNode};
    use crate::dom::tree::{DomNode, ELEMENT_NODE};

    fn el(tag: &str, backend: i64, session: &str, children: Vec<NodeIdx>) -> DomNode {
        DomNode {
            node_type: ELEMENT_NODE,
            node_name: tag.to_uppercase(),
            tag: tag.into(),
            backend_node_id: backend,
            session_id: Some(session.into()),
            is_visible: Some(true),
            snapshot: Some(SnapshotNode {
                bounds: Some(DomRect::new(0.0, backend as f64 * 50.0, 40.0, 40.0)),
                ..SnapshotNode::default()
            }),
            children: Some(children),
            ..DomNode::default()
        }
    }

    #[test]
    fn indices_are_backend_ids_with_collision_fallback_and_new_marks() {
        // Two buttons with the same backend id from different sessions.
        let tree = DomTree {
            list_disabled: false,
            unread: Vec::new(),
            nodes: vec![
                el("div", 1, "A", vec![1, 2, 3]),
                el("button", 7, "A", vec![]),
                el("button", 7, "B", vec![]),
                el("a", 9, "A", vec![]),
            ],
            root: Some(0),
        };
        let s = serialize_accessible_elements(tree.clone(), &HashSet::new(), false, None);
        let keys: Vec<u64> = s.selector_map.keys().copied().collect();
        assert_eq!(keys, vec![7, 9, 10]);
        assert_eq!(s.selector_map[&10], 2);
        let text = s.llm_representation();
        assert_eq!(text, "[7]<button />\n[10]<button />\n[9]<a />");
        // A previous state that knew only (A,7): the others get a star.
        let prev: HashSet<NodeKey> = [("A".to_string(), 7)].into_iter().collect();
        let s = serialize_accessible_elements(tree, &prev, false, None);
        assert_eq!(s.llm_representation(), "[7]<button />\n*[10]<button />\n*[9]<a />");
    }
}
