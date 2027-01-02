//! Browser lifetime, targets and pages.
//!
//! - [`Browser`]: the lazily started handle. One per Meccha process
//!   ([`Browser::global`]), shareable as `Arc<Browser>`; nothing launches
//!   until the first [`Browser::start`] (or `new_page`, `pages`, ...).
//!   If the browser dies, calls on its pages fail with
//!   [`BrowserError::BrowserDead`] and the next `start` launches a new one.
//! - [`BrowserInstance`]: one running Chrome: its CDP connection, process,
//!   profile and target registry. Killed (process group, SIGKILL) when the
//!   last `Arc` drops, on [`BrowserInstance::shutdown`] (gracefully first),
//!   and at process exit.
//! - [`Page`]: one tab, addressed through its flattened CDP session.
//!
//! A background *target manager* task keeps the registry current from
//! `Target.*` events and prepares every attached target (OOPIF auto-attach, `Page`/lifecycle/`Network` domains, the
//! viewport, focus emulation, the window-geometry stealth script, then the
//! registered [`AttachHook`]s). It runs on its own task and spawns one task
//! per target, so a slow target never holds up the connection or another
//! target.

use super::beside::{stand::Stand, Beside};
use super::cdp::{CdpClient, CdpError, EventFilter, EventStream, SessionId};
use super::error::{BrowserError, Result};
use super::graphics::{self, Way};
use super::launch::{self, LaunchConfig, ProfileDir, StderrTail};
use futures_util::future::BoxFuture;
use super::cursor::Cursor;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::sync::watch;

/// Bound on each preparation step of a newly attached target.
const SETUP_STEP_TIMEOUT: Duration = Duration::from_secs(5);
/// Bound on each [`AttachHook`].
const HOOK_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a page waits for its target to be attached and prepared.
const ATTACH_WAIT: Duration = Duration::from_secs(15);

// ---------------------------------------------------------------------------
// Targets

/// A CDP target as the registry knows it.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct TargetInfo {
    pub target_id: String,
    /// `page`, `iframe`, `worker`, `service_worker`, `browser`, ...
    #[serde(rename = "type")]
    pub kind: String,
    pub url: String,
    pub title: String,
    pub opener_id: Option<String>,
    pub browser_context_id: Option<String>,
    /// Our flattened session to it, once attached.
    pub session_id: Option<SessionId>,
    /// The session the attach event arrived on: `None` for targets the
    /// browser attached (tabs), the page's session for its OOPIFs.
    pub parent_session_id: Option<SessionId>,
    /// Attached and prepared; commands sent now see the full setup.
    pub ready: bool,
    /// The renderer crashed (`Inspector.targetCrashed`).
    pub crashed: bool,
    /// Chrome says when it closes, as of every tab and frame. Of a worker,
    /// or a window of Chrome's own, only the end of our session is told.
    #[serde(skip)]
    pub(crate) listed: bool,
}

impl TargetInfo {
    /// The contract's tab id: the last 4 characters of the target id.
    pub fn tab_id(&self) -> String {
        tab_id(&self.target_id)
    }
    pub fn is_page(&self) -> bool {
        self.kind == "page"
    }

    pub(crate) fn from_cdp(info: &Value) -> Option<TargetInfo> {
        let s = |k: &str| info.get(k).and_then(Value::as_str).map(str::to_string);
        // What the start screen puts in the window's title bar is no page's title.
        let title = s("title").filter(|t| !super::pages::start::is_title(&s("url").unwrap_or_default(), t));
        let kind = s("type").unwrap_or_default();
        Some(TargetInfo {
            target_id: s("targetId")?,
            kind: if super::beside::rests(&s("url").unwrap_or_default()) { "resting".into() } else { kind },
            url: s("url").unwrap_or_default(),
            title: title.unwrap_or_default(),
            opener_id: s("openerId"),
            browser_context_id: s("browserContextId"),
            session_id: None,
            parent_session_id: None,
            ready: false,
            crashed: false,
            listed: false,
        })
    }

    fn merge_cdp(&mut self, other: TargetInfo) {
        self.kind = other.kind;
        self.url = other.url;
        self.title = other.title;
        // One [`TargetRegistry::led_from`] told stays.
        self.opener_id = other.opener_id.or(self.opener_id.take());
        self.browser_context_id = other.browser_context_id;
    }
}

/// The contract's tab id for a target id.
pub fn tab_id(target_id: &str) -> String {
    let n = target_id.chars().count();
    target_id.chars().skip(n.saturating_sub(4)).collect()
}

/// The live set of targets, kept by the target manager.
#[derive(Default)]
pub struct TargetRegistry {
    targets: Mutex<HashMap<String, TargetInfo>>,
    version: watch::Sender<u64>,
    // The actions package (additive): first-seen order of target ids, so callers can mirror
    // browser-use's SessionManager dict order ("last page target" = newest).
    order: Mutex<Vec<String>>,
    /// Targets about to get sessions that are not the tab's own, and how many.
    guests: Mutex<HashMap<String, usize>>,
}

impl TargetRegistry {
    /// Wait until Chrome reports a target destroyed, at most `max`. Its
    /// session detaches a little earlier; until this returns the target can
    /// still be listed.
    pub async fn gone(&self, target_id: &str, max: Duration) -> bool {
        let mut changes = self.version.subscribe();
        let wait = async { changes.wait_for(|_| self.get(target_id).is_none()).await.is_ok() };
        tokio::time::timeout(max, wait).await.unwrap_or(false)
    }

    /// Told of from now on: a tab that opens, closes or goes somewhere.
    pub(crate) fn changes(&self) -> watch::Receiver<u64> {
        self.version.subscribe()
    }

    /// The tab a link led from, where Chrome does not know it.
    pub(crate) fn led_from(&self, target_id: &str, from: &str) {
        self.update(|targets| {
            if let Some(t) = targets.get_mut(target_id) {
                t.opener_id = Some(from.to_string());
            }
        });
    }

    /// Whether this tab was opened by another one than `page`: by somebody
    /// else at work in this browser.
    pub fn anothers(&self, tab: &TargetInfo, page: &str) -> bool {
        tab.opener_id.as_deref().is_some_and(|from| from != page && self.get(from).is_some_and(|from| from.is_page()))
    }

    /// The next session attached to this target is the caller's own affair:
    /// the target keeps the session it has.
    pub(crate) fn expect_guest(&self, target_id: &str) {
        *self.guests.lock().unwrap().entry(target_id.to_string()).or_default() += 1;
    }

    /// Whether a session just attached to this target is one of those.
    fn is_guest(&self, target_id: &str) -> bool {
        let mut guests = self.guests.lock().unwrap();
        let Some(n) = guests.get_mut(target_id) else { return false };
        *n -= 1;
        if *n == 0 {
            guests.remove(target_id);
        }
        true
    }

    pub fn snapshot(&self) -> Vec<TargetInfo> {
        let mut v: Vec<_> = self.targets.lock().unwrap().values().cloned().collect();
        v.sort_by(|a, b| a.target_id.cmp(&b.target_id));
        v
    }
    pub fn get(&self, target_id: &str) -> Option<TargetInfo> {
        self.targets.lock().unwrap().get(target_id).cloned()
    }
    /// The target attached through `session_id`.
    pub fn by_session(&self, session_id: &str) -> Option<TargetInfo> {
        self.targets
            .lock()
            .unwrap()
            .values()
            .find(|t| t.session_id.as_deref() == Some(session_id))
            .cloned()
    }

    /// The actions package (additive): targets in the order the registry first saw them
    /// (browser-use `SessionManager._targets` insertion order).
    pub fn snapshot_in_order(&self) -> Vec<TargetInfo> {
        let targets = self.targets.lock().unwrap();
        let order = self.order.lock().unwrap();
        order.iter().filter_map(|id| targets.get(id).cloned()).collect()
    }

    /// What Chrome says a target is now, and whether it is a new one.
    fn told(&self, info: TargetInfo, new: bool) {
        self.update(|m| match m.get_mut(&info.target_id) {
            Some(t) => {
                t.merge_cdp(info);
                t.listed |= new;
            }
            None if new => drop(m.insert(info.target_id.clone(), TargetInfo { listed: true, ..info })),
            // One that is gone.
            None => {}
        });
    }

    /// A session ended. Nothing more is heard of a target that is not listed:
    /// kept, it would be taken for a tab whose short name is the same.
    fn detached(&self, session_id: &str) {
        self.update(|m| {
            m.retain(|_, t| t.listed || t.session_id.as_deref() != Some(session_id));
            for t in m.values_mut().filter(|t| t.session_id.as_deref() == Some(session_id)) {
                t.session_id = None;
                t.ready = false;
            }
        });
    }

    fn update(&self, f: impl FnOnce(&mut HashMap<String, TargetInfo>)) {
        {
            let mut targets = self.targets.lock().unwrap();
            f(&mut targets);
            // The actions package (additive): keep the first-seen order in step.
            let mut order = self.order.lock().unwrap();
            order.retain(|id| targets.contains_key(id));
            let mut fresh: Vec<&String> =
                targets.keys().filter(|id| !order.contains(id)).collect();
            fresh.sort();
            order.extend(fresh.into_iter().cloned());
        }
        self.version.send_modify(|v| *v += 1);
    }

    /// Wait until `pred` holds for the target (or it is known gone).
    async fn wait_for(
        &self,
        target_id: &str,
        timeout: Duration,
        pred: impl Fn(&TargetInfo) -> bool,
    ) -> Option<TargetInfo> {
        let mut rx = self.version.subscribe();
        let deadline = tokio::time::Instant::now() + timeout;
        let mut known = false;
        loop {
            rx.borrow_and_update();
            match self.get(target_id) {
                Some(t) if pred(&t) => return Some(t),
                Some(_) => known = true,
                // It closed: no session of it comes any more.
                None if known => return None,
                None => {}
            }
            if tokio::time::timeout_at(deadline, rx.changed()).await.is_err() {
                return None;
            }
        }
    }
}

/// What an [`AttachHook`] receives for each attached target.
#[derive(Clone, Debug)]
pub struct AttachedTarget {
    pub cdp: CdpClient,
    pub session_id: SessionId,
    pub target: TargetInfo,
}

/// Runs for every target attached from now on (tabs, popups, OOPIFs,
/// workers), after the built-in preparation and before the target is marked
/// ready. Runs on its own task, bounded to 10 s; it may send commands and
/// await them. Register with [`Browser::on_attach`] before the first launch
/// to also cover the initial tab.
pub type AttachHook = Arc<dyn Fn(AttachedTarget) -> BoxFuture<'static, ()> + Send + Sync>;

type Hooks = Arc<Mutex<Vec<AttachHook>>>;

/// Settings the target manager applies to each page.
#[derive(Clone)]
struct PageSetup {
    viewport: Option<(u32, u32)>,
    init_scripts: Vec<String>,
    stealth_all_tabs: bool,
    /// It has a window ([`super::beside`]).
    window: bool,
}

/// Lifecycle signals, the hook points browser-use's watchdogs hang off.
/// Delivered on a broadcast channel ([`BrowserInstance::events`]); a
/// receiver that falls more than 1024 events behind sees `Lagged`.
#[derive(Debug, Clone, PartialEq)]
pub enum BrowserEvent {
    /// A new tab (page target) exists.
    TabCreated { target_id: String, url: String },
    /// A tab went away.
    TabClosed { target_id: String },
    /// A target (tab, popup, OOPIF, worker) was attached and prepared.
    TargetAttached { target: TargetInfo, session_id: SessionId },
    /// [`Page::navigate`] finished (loaded or not).
    NavigationComplete { target_id: String, url: String, loaded: bool },
    /// [`BrowserInstance::set_focus`] moved the agent focus.
    FocusChanged { target_id: String },
    /// The browser process ended (crash, kill or shutdown).
    BrowserStopped { reason: String },
}

type EventTx = tokio::sync::broadcast::Sender<BrowserEvent>;

async fn target_manager(
    cdp: CdpClient,
    mut events: EventStream,
    registry: Arc<TargetRegistry>,
    setup: PageSetup,
    hooks: Hooks,
    bus: EventTx,
) {
    while let Some(ev) = events.recv().await {
        let p = &ev.params;
        match ev.method.as_str() {
            "Target.targetCreated" | "Target.targetInfoChanged" => {
                if let Some(info) = p.get("targetInfo").and_then(TargetInfo::from_cdp) {
                    if ev.method == "Target.targetCreated" && info.is_page() {
                        let _ = bus.send(BrowserEvent::TabCreated {
                            target_id: info.target_id.clone(),
                            url: info.url.clone(),
                        });
                    }
                    registry.told(info, ev.method == "Target.targetCreated");
                }
            }
            "Target.targetDestroyed" => {
                if let Some(id) = p.get("targetId").and_then(Value::as_str) {
                    let mut was_page = false;
                    registry.update(|m| {
                        was_page = m.remove(id).is_some_and(|t| t.is_page());
                    });
                    if was_page {
                        let _ = bus.send(BrowserEvent::TabClosed {
                            target_id: id.to_string(),
                        });
                    }
                }
            }
            "Target.attachedToTarget" => {
                let Some(info) = p.get("targetInfo").and_then(TargetInfo::from_cdp) else {
                    continue;
                };
                let Some(sid) = p.get("sessionId").and_then(Value::as_str).map(str::to_string)
                else {
                    continue;
                };
                if registry.is_guest(&info.target_id) {
                    continue;
                }
                let waiting = p
                    .get("waitingForDebugger")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let parent = ev.session_id.clone();
                let mut snapshot = info.clone();
                registry.update(|m| {
                    let t = m.entry(info.target_id.clone()).or_insert(info);
                    t.session_id = Some(sid.clone());
                    t.parent_session_id = parent;
                    t.ready = false;
                    snapshot = t.clone();
                });
                tokio::spawn(prepare_target(
                    cdp.clone(),
                    registry.clone(),
                    snapshot,
                    sid,
                    waiting,
                    setup.clone(),
                    hooks.clone(),
                    bus.clone(),
                ));
            }
            "Target.detachedFromTarget" => {
                if let Some(sid) = p.get("sessionId").and_then(Value::as_str) {
                    registry.detached(sid);
                }
            }
            "Inspector.targetCrashed" => {
                if let Some(sid) = ev.session_id.as_deref() {
                    registry.update(|m| {
                        for t in m.values_mut() {
                            if t.session_id.as_deref() == Some(sid) {
                                t.crashed = true;
                            }
                        }
                    });
                }
            }
            _ => {}
        }
    }
}

async fn step(cdp: &CdpClient, sid: &str, method: &str, params: Value) {
    if let Err(e) = cdp
        .send_timeout(method, params, Some(sid), SETUP_STEP_TIMEOUT)
        .await
    {
        log::debug!("browser: target setup {method} failed: {e}");
    }
}

#[allow(clippy::too_many_arguments)] // one spawned task's whole context
async fn prepare_target(
    cdp: CdpClient,
    registry: Arc<TargetRegistry>,
    target: TargetInfo,
    sid: SessionId,
    waiting: bool,
    setup: PageSetup,
    hooks: Hooks,
    bus: EventTx,
) {
    let auto_attach = json!({"autoAttach": true, "waitForDebuggerOnStart": false, "flatten": true});
    let mut steps: Vec<(&str, Value)> = Vec::new();
    if matches!(target.kind.as_str(), "page" | "iframe") {
        steps.push(("Target.setAutoAttach", auto_attach));
        steps.push(("Page.enable", Value::Null));
        steps.push(("Page.setLifecycleEventsEnabled", json!({"enabled": true})));
        steps.push(("Page.addScriptToEvaluateOnNewDocument", super::input::heard::at_start()));
        steps.extend(super::sight::at_start().map(|script| ("Page.addScriptToEvaluateOnNewDocument", script)));
        steps.push(("Media.enable", Value::Null));
        steps.push(("WebAudio.enable", Value::Null));
    }
    if target.kind == "page" {
        steps.push(("Network.enable", Value::Null));
        if let Some((w, h)) = setup.viewport {
            steps.push(("Emulation.setDeviceMetricsOverride", json!({"width": w, "height": h, "deviceScaleFactor": 1.0, "mobile": false})));
        }
        if setup.window {
            steps.push(super::beside::run());
        }
        if setup.stealth_all_tabs {
            steps.push(("Emulation.setFocusEmulationEnabled", json!({"enabled": true})));
        }
        let stealth = setup.stealth_all_tabs.then(|| launch::WINDOW_GEOMETRY_STEALTH_JS.to_string());
        for source in stealth.into_iter().chain(setup.init_scripts.iter().cloned()) {
            steps.push(("Page.addScriptToEvaluateOnNewDocument", json!({"source": source, "runImmediately": true})));
        }
        let ours = json!({"source": super::capture::canvas::CANVAS_JS, "worldName": super::capture::canvas::WORLD, "runImmediately": true});
        steps.push(("Page.addScriptToEvaluateOnNewDocument", ours));
    }
    // One after the other in the tab, but none waits here for the one before:
    // a new tab takes its time to answer the first.
    let sent: Vec<_> = steps.into_iter().map(|(method, params)| (method, cdp.begin(method, params, Some(&sid)))).collect();
    for (method, sent) in sent {
        let done = match sent {
            Ok(sent) => sent.answer(method, SETUP_STEP_TIMEOUT).await,
            Err(e) => Err(e),
        };
        if let Err(e) = done {
            log::debug!("browser: target setup {method} failed: {e}");
        }
    }
    let hooks: Vec<AttachHook> = hooks.lock().unwrap().clone();
    for hook in hooks {
        let fut = hook(AttachedTarget {
            cdp: cdp.clone(),
            session_id: sid.clone(),
            target: target.clone(),
        });
        if tokio::time::timeout(HOOK_TIMEOUT, fut).await.is_err() {
            log::warn!("browser: an attach hook ran past {HOOK_TIMEOUT:?} and was dropped");
        }
    }
    // The input package (additive): resume every new page too, not only those reporting
    // `waitingForDebugger`. Measured on Chrome 161 (bare headless, pipe,
    // browser-level auto-attach): a `window.open` popup is held until it
    // gets this command even though it reports `waitingForDebugger: false`,
    // and the opener's `Runtime.evaluate` of the `window.open` never answers
    // meanwhile (test_foreground's popup case). On a page that is not held
    // it is a no-op answering `{}`.
    if waiting || target.kind == "page" {
        step(&cdp, &sid, "Runtime.runIfWaitingForDebugger", Value::Null).await;
    }
    let mut ready = None;
    registry.update(|m| {
        if let Some(t) = m.get_mut(&target.target_id) {
            if t.session_id.as_deref() == Some(sid.as_str()) {
                t.ready = true;
                ready = Some(t.clone());
            }
        }
    });
    if let Some(target) = ready {
        let _ = bus.send(BrowserEvent::TargetAttached {
            target,
            session_id: sid,
        });
    }
}

// ---------------------------------------------------------------------------
// The running browser

#[derive(Default)]
struct ProcessState {
    exited: Mutex<Option<String>>,
    exit_tx: watch::Sender<bool>,
}

/// One running Chrome.
pub struct BrowserInstance {
    cdp: CdpClient,
    pid: u32,
    chrome_path: PathBuf,
    headless: bool,
    version: Value,
    profile: ProfileDir,
    data_dir: PathBuf,
    registry: Arc<TargetRegistry>,
    process: Arc<ProcessState>,
    stderr: StderrTail,
    shut_down: Mutex<bool>,
    /// How many films are being made of its pages.
    films: std::sync::atomic::AtomicUsize,
    bus: EventTx,
    focused: Mutex<Option<String>>,
    /// The tabs that had the focus before, the last one at the end.
    earlier: Mutex<Vec<String>>,
    /// The places made here, and the one the focused tab is in.
    places: Mutex<(HashSet<String>, Option<String>)>,
    /// Whether the extensions run in such places too, once it was tried.
    everywhere: tokio::sync::OnceCell<bool>,
    extension_dirs: Vec<PathBuf>,
    stealth_all: bool,
    cursor: Option<Arc<Cursor>>,
    /// For one with a window.
    pub(crate) beside: Option<Beside>,
}

impl std::fmt::Debug for BrowserInstance {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BrowserInstance")
            .field("pid", &self.pid)
            .field("chrome", &self.chrome_path)
            .field("headless", &self.headless)
            .field("alive", &self.is_alive())
            .finish()
    }
}

/// Held by the start under way.
static STARTS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Chrome's answer to the first command. On a busy machine it may take
/// minutes, and it comes: a browser that lives and works is waited for. Its
/// end closes the connection, which ends the wait at once. One that lives
/// but has not worked for ten times `patience` is stuck.
async fn first_answer(cdp: &CdpClient, pid: u32, patience: Duration) -> std::result::Result<Value, String> {
    const LONG: Duration = Duration::from_secs(7 * 24 * 3600);
    let answer = cdp.send_timeout("Browser.getVersion", Value::Null, None, LONG);
    tokio::pin!(answer);
    let (mut worked, mut since) = (meccha_sys::clock::cpu_of(pid as i32), Instant::now());
    loop {
        match tokio::time::timeout(patience.min(Duration::from_secs(5)), &mut answer).await {
            Ok(r) => return r.map_err(|e| e.to_string()),
            Err(_) => {
                let now = meccha_sys::clock::cpu_of(pid as i32);
                if now != worked {
                    (worked, since) = (now, Instant::now());
                } else if since.elapsed() >= patience * 10 {
                    return Err(format!("it runs, but has done nothing for {} s", since.elapsed().as_secs()));
                }
            }
        }
    }
}

impl BrowserInstance {
    /// Find Chrome, start it, connect, and set up target tracking.
    pub async fn launch(config: &LaunchConfig, hooks_: Vec<AttachHook>) -> Result<Arc<Self>> {
        Self::launch_with_hooks(config, Arc::new(Mutex::new(hooks_))).await
    }

    async fn launch_with_hooks(config: &LaunchConfig, hooks: Hooks) -> Result<Arc<Self>> {
        let chrome = launch::chrome(config.chrome_path.as_deref()).await?;
        // Neither needs the other, and the first time on a machine each takes
        // its seconds.
        let (way, extensions) = tokio::join!(
            async {
                let _turn = STARTS.lock().await;
                graphics::settle(&chrome).await
            },
            async {
                if !config.extensions {
                    return Vec::new();
                }
                super::extensions::ensure_default_extensions(&config.extension_cache, config.cookie_banners).await
            }
        );
        let mut ran = false;
        match Self::start(config, hooks.clone(), way, extensions.clone(), &mut ran).await {
            // The card is never the reason for no browser, unless it was
            // asked for.
            Err(_) if ran && way != Way::Processor && graphics::given().is_none() => {
                let other = Self::start(config, hooks, Way::Processor, extensions, &mut ran).await;
                // Where neither starts, the card is not to blame.
                if other.is_ok() { graphics::failed(way, &chrome) } else { graphics::works(way, &chrome) }
                other
            }
            done => done,
        }
    }

    async fn start(config: &LaunchConfig, hooks: Hooks, way: Way, extension_dirs: Vec<PathBuf>, ran: &mut bool) -> Result<Arc<Self>> {
        let chrome = launch::chrome(config.chrome_path.as_deref()).await?;
        let headless = launch::resolve_headless(config.headless, |k| std::env::var(k).ok());
        launch::create_private_dir(&config.downloads_dir())?;
        let user_agent = match (&config.user_agent, headless) {
            (Some(ua), _) => Some(ua.clone()),
            // It says that it is headless.
            (None, true) if config.plain => None,
            (None, true) => launch::chrome_major_version(&chrome)
                .await
                .map(launch::headless_user_agent),
            (None, false) => None,
        };
        // One start at a time: several at once are all slow, and each sees
        // what the ones before it left of the memory.
        let _turn = STARTS.lock().await;
        if config.further {
            launch::room_for_another()?;
        }
        let profile = launch::prepare_profile(&config.profile, config.plain)?;
        let args = launch::build_args(
            config,
            headless,
            &profile.path,
            user_agent.as_deref(),
            launch::in_container(),
            config.extensions.then_some(extension_dirs.as_slice()),
            way,
        );
        graphics::starting(way, &chrome);
        *ran = true;
        let stand = if headless { None } else { Stand::open().map(Arc::new) };
        let spawned = match launch::spawn_chrome(&chrome, &args, way, stand.as_deref().map(Stand::display)) {
            Ok(s) => s,
            Err(e) => {
                if profile.owned {
                    let _ = meccha_sys::fs::remove_dir_all(&profile.path);
                }
                return Err(e);
            }
        };
        let pid = spawned.pid;
        launch::register_spawned(pid, profile.owned.then(|| profile.path.clone()));
        let cdp = CdpClient::connect_with_timeout(
            spawned.from_chrome,
            spawned.to_chrome,
            config.command_timeout,
        );

        let (bus, _) = tokio::sync::broadcast::channel(1024);
        // Reap the child, then clean up any helper left in its group.
        let process = Arc::new(ProcessState::default());
        {
            let process = process.clone();
            let cdp = cdp.clone();
            let bus: EventTx = bus.clone();
            let mut child = spawned.child;
            tokio::spawn(async move {
                let status = child.wait().await;
                launch::kill_group(pid);
                let text = match status {
                    Ok(s) => format!("Chrome (pid {pid}) exited: {s}"),
                    Err(e) => format!("Chrome (pid {pid}) could not be waited on: {e}"),
                };
                *process.exited.lock().unwrap() = Some(text.clone());
                process.exit_tx.send_replace(true);
                cdp.set_exit_note(text.clone());
                cdp.close("the browser process exited");
                let _ = bus.send(BrowserEvent::BrowserStopped { reason: text });
            });
        }

        let registry = Arc::new(TargetRegistry::default());
        // Subscribe before anything can attach.
        let events = cdp.subscribe(EventFilter::methods(["Target.*", "Inspector.targetCrashed"]));
        tokio::spawn(target_manager(
            cdp.clone(),
            events,
            registry.clone(),
            PageSetup {
                viewport: config.viewport,
                init_scripts: config.init_scripts.clone(),
                stealth_all_tabs: config.stealth_all_tabs,
                window: !headless,
            },
            hooks,
            bus.clone(),
        ));

        let cursor = Cursor::start(config.cursor, headless, &cdp, &registry, bus.subscribe());
        if let Some(stand) = stand.clone() {
            cdp.on_input(move || stand.acts());
        }
        let tabs = Arc::downgrade(&registry);
        cdp.tabs_by(move |session| {
            let tabs = tabs.upgrade()?;
            let mut target = tabs.by_session(session)?;
            // A frame of another process hangs on the page it is in.
            while !target.is_page() {
                target = tabs.by_session(target.parent_session_id.as_deref()?)?;
            }
            Some(target.target_id)
        });
        let instance = Arc::new(BrowserInstance {
            cdp: cdp.clone(),
            pid,
            chrome_path: chrome.clone(),
            headless,
            version: Value::Null,
            profile: profile.clone(),
            data_dir: config.data_dir.clone(),
            registry,
            process,
            stderr: spawned.stderr,
            shut_down: Mutex::new(false),
            films: Default::default(),
            bus,
            focused: Mutex::new(None),
            earlier: Mutex::default(),
            places: Mutex::default(),
            everywhere: tokio::sync::OnceCell::new(),
            extension_dirs,
            stealth_all: config.stealth_all_tabs,
            cursor,
            beside: (!headless).then(|| Beside::new(pid, &profile.path, stand)),
        });
        // From here, dropping `instance` on error kills Chrome and removes
        // the profile.
        let version = match first_answer(&cdp, pid, config.launch_timeout).await {
            Ok(v) => v,
            Err(e) => {
                // Let the waiter record the exit, if that is what happened.
                tokio::time::sleep(Duration::from_millis(200)).await;
                let mut msg = format!("{} did not answer: {e}", chrome.display());
                if let Some(exit) = instance.exit_status() {
                    msg.push_str(&format!("; {exit}"));
                }
                let tail = instance.stderr_tail();
                if !tail.is_empty() {
                    msg.push_str(&format!("; stderr: {}", tail.join(" | ")));
                }
                return Err(BrowserError::Launch(msg));
            }
        };
        graphics::watch(way, &chrome, &cdp);
        let setup = async {
            cdp.send(
                "Target.setDiscoverTargets",
                json!({"discover": true, "filter": [{"type": "page"}, {"type": "iframe"}]}),
                None,
            )
            .await?;
            cdp.send(
                "Target.setAutoAttach",
                json!({"autoAttach": true, "waitForDebuggerOnStart": false, "flatten": true}),
                None,
            )
            .await?;
            // browser-use's PermissionsWatchdog default grant, all origins.
            super::beside::permit(&instance, None).await?;
            cdp.send(
                "Browser.setDownloadBehavior",
                json!({"behavior": "allow",
                       "downloadPath": config.downloads_dir().to_string_lossy(),
                       "eventsEnabled": true}),
                None,
            )
            .await?;
            Ok::<(), CdpError>(())
        };
        if let Err(e) = setup.await {
            return Err(BrowserError::Launch(format!("browser setup failed: {e}")));
        }
        // Make sure every page that already exists is attached (auto-attach
        // normally covers them; this is the belt to its braces).
        if let Ok(list) = cdp.send("Target.getTargets", Value::Null, None).await {
            for t in list
                .get("targetInfos")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                if t.get("type").and_then(Value::as_str) == Some("page")
                    && t.get("attached").and_then(Value::as_bool) == Some(false)
                {
                    if let Some(id) = t.get("targetId").and_then(Value::as_str) {
                        let _ = cdp
                            .send("Target.attachToTarget", json!({"targetId": id, "flatten": true}), None)
                            .await;
                    }
                }
            }
        }
        // Safe: nothing else holds the Arc yet besides us.
        let mut instance = instance;
        if let Some(inst) = Arc::get_mut(&mut instance) {
            inst.version = version;
        }
        if instance.beside.is_some() {
            super::beside::links::follow(&instance);
            if let Some(cursor) = &instance.cursor {
                let inst = Arc::downgrade(&instance);
                cursor.watched_by(move || inst.upgrade().and_then(|i| Some(!i.beside.as_ref()?.front().is_null())).unwrap_or(true));
            }
        }
        instance.initial_focus().await?;
        Ok(instance)
    }

    /// browser-use's startup: new-tab pages become `about:blank`, a tab is
    /// created if none exists, focus goes to the first; then the contract's /start
    /// steps 15-16 on it: `ensure_foreground` and the window-geometry script.
    async fn initial_focus(self: &Arc<Self>) -> Result<()> {
        let mut pages: Vec<TargetInfo> = self
            .refresh_targets()
            .await?
            .into_iter()
            .filter(TargetInfo::is_page)
            .collect();
        if pages.is_empty() {
            let page = self.new_page(None).await?;
            pages = page.info().into_iter().collect();
        }
        for t in &pages {
            if t.url.starts_with("chrome://newtab") || t.url.starts_with("chrome://new-tab-page") {
                if let Ok(p) = self.page(&t.target_id).await {
                    let _ = p
                        .send("Page.navigate", json!({"url": "about:blank"}))
                        .await;
                }
            }
        }
        let Some(first) = pages.first() else {
            return Ok(());
        };
        let page = self.page(&first.target_id).await?;
        self.set_focus(page.target_id());
        let _ = page.bring_to_front().await;
        if !self.config_stealth_all_tabs() {
            let _ = page
                .send(
                    "Page.addScriptToEvaluateOnNewDocument",
                    json!({"source": launch::WINDOW_GEOMETRY_STEALTH_JS, "runImmediately": true}),
                )
                .await;
        }
        Ok(())
    }

    fn config_stealth_all_tabs(&self) -> bool {
        // Recorded via the hook setup; the instance does not keep the config.
        self.stealth_all
    }

    /// Lifecycle signals ([`BrowserEvent`]). Subscribe before triggering.
    pub fn events(&self) -> tokio::sync::broadcast::Receiver<BrowserEvent> {
        self.bus.subscribe()
    }

    /// Unpacked extension directories loaded into this browser.
    pub fn extension_dirs(&self) -> &[PathBuf] {
        &self.extension_dirs
    }

    /// The agent-focused tab (browser-use `agent_focus_target_id`).
    pub fn focused_target(&self) -> Option<String> {
        let id = self.focused.lock().unwrap().clone()?;
        self.registry.get(&id).filter(TargetInfo::is_page).map(|t| t.target_id)
    }

    /// Move the agent focus (emits [`BrowserEvent::FocusChanged`]).
    /// Does not foreground the tab in Chrome; [`Page::bring_to_front`] does.
    pub fn set_focus(&self, target_id: &str) {
        if let Some(tab) = self.registry.get(target_id) {
            let mut places = self.places.lock().unwrap();
            places.1 = tab.browser_context_id.filter(|p| places.0.contains(p));
        }
        let changed = {
            let mut f = self.focused.lock().unwrap();
            let changed = f.as_deref() != Some(target_id);
            if let Some(before) = f.replace(target_id.to_string()).filter(|_| changed) {
                let mut earlier = self.earlier.lock().unwrap();
                earlier.retain(|t| t != target_id && *t != before);
                earlier.push(before);
            }
            changed
        };
        if changed {
            let _ = self.bus.send(BrowserEvent::FocusChanged {
                target_id: target_id.to_string(),
            });
        }
    }

    /// The focused tab as a [`Page`]; when it is gone, the one that had the
    /// focus before it (a sign-in window closes itself), else the first open
    /// tab, which then has the focus.
    pub async fn focused_page(self: &Arc<Self>) -> Result<Page> {
        if let Some(id) = self.focused_target() {
            if let Ok(p) = self.page(&id).await {
                return Ok(p);
            }
        }
        let before = self.earlier.lock().unwrap().clone();
        for id in before.iter().rev().filter(|id| self.registry.get(id).is_some_and(|t| t.is_page() && self.at_hand(&t))) {
            if let Ok(p) = self.page(id).await {
                self.set_focus(id);
                return Ok(p);
            }
        }
        let first = match self.pages().await?.into_iter().find(|p| p.info().is_none_or(|t| self.at_hand(&t))) {
            Some(p) => p,
            None => self.new_page(None).await?,
        };
        self.set_focus(first.target_id());
        Ok(first)
    }

    /// The connection, for anything this module does not wrap.
    pub fn cdp(&self) -> &CdpClient {
        &self.cdp
    }
    /// Chrome's main process id (also its process group id).
    pub fn pid(&self) -> u32 {
        self.pid
    }
    pub fn chrome_path(&self) -> &Path {
        &self.chrome_path
    }
    pub fn headless(&self) -> bool {
        self.headless
    }
    /// A film is made of its pages for as long as this is kept: somebody looks
    /// at them, also between two calls.
    pub fn film(self: &Arc<Self>) -> Filming {
        self.films.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Filming(self.clone())
    }
    pub(crate) fn filmed(&self) -> bool {
        self.films.load(std::sync::atomic::Ordering::Relaxed) > 0
    }
    /// `Browser.getVersion` (`product`, `userAgent`, `protocolVersion`, ...).
    /// The cursor drawn over the window, that of the agent whose turn it is;
    /// `None` without one to draw on, or
    /// when it is turned off.
    pub fn cursor(&self) -> Option<Arc<Cursor>> {
        self.cursor.as_ref().map(Cursor::mine)
    }
    pub fn version(&self) -> &Value {
        &self.version
    }
    pub fn user_data_dir(&self) -> &Path {
        &self.profile.path
    }
    /// Whether the profile is a temporary one removed at shutdown.
    pub fn profile_is_temporary(&self) -> bool {
        self.profile.owned
    }
    /// `MECCHA_BROWSER_DATA_DIR`: HAR, screenshots, uploads.
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }
    pub fn downloads_dir(&self) -> PathBuf {
        self.data_dir.join("downloads")
    }
    pub fn registry(&self) -> &Arc<TargetRegistry> {
        &self.registry
    }

    /// The process is running and the connection is open.
    pub fn is_alive(&self) -> bool {
        self.process.exited.lock().unwrap().is_none() && !self.cdp.is_closed()
    }
    /// How the process ended, once it has.
    pub fn exit_status(&self) -> Option<String> {
        self.process.exited.lock().unwrap().clone()
    }
    /// Resolves when the Chrome process has exited.
    pub async fn wait_exit(&self) {
        let mut rx = self.process.exit_tx.subscribe();
        while !*rx.borrow_and_update() {
            if rx.changed().await.is_err() {
                return;
            }
        }
    }
    /// Chrome's last stderr lines.
    pub fn stderr_tail(&self) -> Vec<String> {
        self.stderr.lock().unwrap().iter().cloned().collect()
    }

    /// The registry's targets (all types).
    pub fn targets(&self) -> Vec<TargetInfo> {
        self.registry.snapshot()
    }
    /// Our session to a target (tab or OOPIF), if attached.
    pub fn session_for_target(&self, target_id: &str) -> Option<SessionId> {
        self.registry.get(target_id).and_then(|t| t.session_id)
    }
    /// Chrome's own target list (`Target.getTargets`), merged with our
    /// sessions.
    pub async fn refresh_targets(&self) -> Result<Vec<TargetInfo>> {
        self.ensure_alive()?;
        let list = self.cdp.send("Target.getTargets", Value::Null, None).await?;
        Ok(list
            .get("targetInfos")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(TargetInfo::from_cdp)
            .map(|mut t| {
                if let Some(known) = self.registry.get(&t.target_id) {
                    t.session_id = known.session_id;
                    t.parent_session_id = known.parent_session_id;
                    t.ready = known.ready;
                    t.crashed = known.crashed;
                }
                t
            })
            .collect())
    }

    /// Attach a new flattened session to any target (`Target.attachToTarget`).
    /// Normally unnecessary: auto-attach already gave every tab and OOPIF a
    /// session ([`BrowserInstance::session_for_target`]).
    pub async fn attach(&self, target_id: &str) -> Result<SessionId> {
        self.ensure_alive()?;
        let r = self
            .cdp
            .send(
                "Target.attachToTarget",
                json!({"targetId": target_id, "flatten": true}),
                None,
            )
            .await?;
        r.get("sessionId")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| BrowserError::TargetGone {
                target_id: target_id.into(),
                reason: "attachToTarget returned no session".into(),
            })
    }

    /// A session beside the one the tab has, for live pictures of one's own. The
    /// tab keeps its session, also when this one ends, and nothing is set up
    /// or started in it. Attached with [`Self::attach`] it would take its place.
    pub async fn attach_beside(&self, target_id: &str) -> Result<SessionId> {
        self.registry.expect_guest(target_id);
        let session = self.attach(target_id).await;
        if session.is_err() {
            // None will come.
            self.registry.is_guest(target_id);
        }
        session
    }

    /// A place of its own in this browser: its tabs share no cookies, storage
    /// or logins with any other tab. (A browser context.)
    pub async fn new_place(&self) -> Result<String> {
        self.ensure_alive()?;
        self.extensions_everywhere().await;
        let made = self.cdp.send("Target.createBrowserContext", Value::Null, None).await?;
        let place = made.get("browserContextId").and_then(Value::as_str).ok_or_else(|| BrowserError::Launch("createBrowserContext returned no id".into()))?.to_string();
        self.places.lock().unwrap().0.insert(place.clone());
        // What the launch sets for the browser's own.
        super::beside::permit(self, Some(&place)).await?;
        self.cdp
            .send(
                "Browser.setDownloadBehavior",
                json!({"behavior": "allow", "downloadPath": self.downloads_dir().to_string_lossy(), "eventsEnabled": true, "browserContextId": place}),
                None,
            )
            .await?;
        Ok(place)
    }

    /// Whether the extensions run in every place, not only in the browser's
    /// own. A Chrome of before 2025 cannot.
    pub async fn extensions_everywhere(&self) -> bool {
        *self
            .everywhere
            .get_or_init(|| async {
                for dir in &self.extension_dirs {
                    let load = json!({"path": dir.to_string_lossy(), "enableInIncognito": true});
                    if let Err(e) = self.cdp.send("Extensions.loadUnpacked", load, None).await {
                        log::debug!("browser: the extensions stay in the browser's own place: {e}");
                        return false;
                    }
                }
                true
            })
            .await
    }

    /// Whether the person is in this tab, or was since it was last looked at
    /// (`seen`: it is looked at now). `None` where they have no window.
    pub async fn met(&self, target_id: &str, seen: bool) -> Option<super::beside::Met> {
        Some(self.beside.as_ref()?.met(self, target_id, seen).await)
    }

    /// Wait for a tab that a link is opening right now, until it is ready and
    /// on its way.
    pub async fn opened(&self) {
        if let Some(beside) = &self.beside {
            let _ = tokio::time::timeout(Duration::from_secs(5), beside.opening.lock()).await;
        }
    }

    /// Close a place with its tabs and all that was kept in it.
    pub async fn close_place(&self, place: &str) {
        let _ = self.cdp.send("Target.disposeBrowserContext", json!({"browserContextId": place}), None).await;
        self.places.lock().unwrap().0.remove(place);
    }

    /// Whether a tab is in the same place as the focused one: the others are
    /// another agent's.
    pub fn at_hand(&self, tab: &TargetInfo) -> bool {
        let places = self.places.lock().unwrap();
        tab.browser_context_id.as_ref().filter(|p| places.0.contains(*p)) == places.1.as_ref()
    }

    /// The place with logins of its own that a tab is in.
    pub(crate) fn place_of(&self, target_id: &str) -> Option<String> {
        let place = self.registry.get(target_id)?.browser_context_id?;
        self.places.lock().unwrap().0.contains(&place).then_some(place)
    }

    /// Open a tab (`about:blank` when `url` is `None`), in the place the
    /// focused one is in, and return it once attached and prepared. Does not wait for `url` to load; use
    /// [`Page::navigate`] for that.
    pub async fn new_page(self: &Arc<Self>, url: Option<&str>) -> Result<Page> {
        let place = self.places.lock().unwrap().1.clone();
        self.new_page_in(place.as_deref(), url).await
    }

    /// [`BrowserInstance::new_page`] in this place; `None` is the browser's own.
    pub async fn new_page_in(self: &Arc<Self>, place: Option<&str>, url: Option<&str>) -> Result<Page> {
        self.ensure_alive()?;
        let mut tab = json!({"url": url.unwrap_or("about:blank")});
        if let Some(place) = place {
            tab["browserContextId"] = json!(place);
        }
        let mut opens = false;
        if let Some(beside) = &self.beside {
            // Where the person works nothing comes over it, nor takes the
            // keyboard.
            opens = match place {
                Some(place) => {
                    let there = |t: &TargetInfo| (t.is_page() || t.kind == "resting") && t.browser_context_id.as_deref() == Some(place);
                    if !self.registry.snapshot().iter().any(there) {
                        let rests = json!({"url": super::beside::resting(), "browserContextId": place, "background": true, "newWindow": true});
                        self.cdp.send("Target.createTarget", rests, None).await.map_err(|e| self.dead_or(e.into()))?;
                        super::beside::behind(self.pid);
                    }
                    false
                }
                None => !beside.room(self).await && !self.registry.snapshot().iter().any(TargetInfo::is_page),
            };
            tab["background"] = json!(true);
            tab["newWindow"] = json!(opens);
        }
        let r = self
            .cdp
            .send("Target.createTarget", tab, None)
            .await
            .map_err(|e| self.dead_or(e.into()))?;
        if opens {
            super::beside::behind(self.pid);
        }
        let target_id = r
            .get("targetId")
            .and_then(Value::as_str)
            .ok_or_else(|| BrowserError::Launch("createTarget returned no targetId".into()))?
            .to_string();
        self.page(&target_id).await
    }

    /// An error where a target is closed. One the events have not told of may
    /// be new: Chrome is asked.
    async fn is_there(&self, target_id: &str) -> Result<()> {
        if self.registry.get(target_id).is_some() || self.refresh_targets().await?.iter().any(|t| t.target_id == target_id) {
            return Ok(());
        }
        Err(BrowserError::TargetGone { target_id: target_id.into(), reason: "no such target".into() })
    }

    /// A [`Page`] for an existing page target, once attached and prepared.
    pub async fn page(self: &Arc<Self>, target_id: &str) -> Result<Page> {
        self.ensure_alive()?;
        self.is_there(target_id).await?;
        let ready = self
            .registry
            .wait_for(target_id, ATTACH_WAIT, |t| t.ready && t.session_id.is_some())
            .await;
        let info = match ready {
            Some(t) => t,
            None => {
                self.is_there(target_id).await?;
                // Not auto-attached (or slow): attach explicitly.
                self.attach(target_id).await?;
                self.registry
                    .wait_for(target_id, ATTACH_WAIT, |t| t.ready && t.session_id.is_some())
                    .await
                    .ok_or_else(|| BrowserError::Timeout(format!(
                        "target {target_id} was not attached within {ATTACH_WAIT:?}"
                    )))?
            }
        };
        if !info.is_page() {
            return Err(BrowserError::TargetGone {
                target_id: target_id.into(),
                reason: format!("target is a {}, not a page", info.kind),
            });
        }
        Ok(Page {
            instance: self.clone(),
            target_id: target_id.to_string(),
            session_id: info.session_id.unwrap_or_default(),
        })
    }

    /// Every open tab, in target-id order.
    pub async fn pages(self: &Arc<Self>) -> Result<Vec<Page>> {
        let mut out = Vec::new();
        for t in self.refresh_targets().await? {
            if t.is_page() {
                if let Ok(p) = self.page(&t.target_id).await {
                    out.push(p);
                }
            }
        }
        Ok(out)
    }

    /// Close Chrome: `Browser.close`, then SIGKILL its process group if it
    /// lingers; then remove a temporary profile. Idempotent.
    pub async fn shutdown(&self) -> Result<()> {
        {
            let mut done = self.shut_down.lock().unwrap();
            if *done {
                return Ok(());
            }
            *done = true;
        }
        if self.is_alive() {
            let _ = self
                .cdp
                .send_timeout("Browser.close", Value::Null, None, Duration::from_secs(3))
                .await;
            if tokio::time::timeout(Duration::from_secs(5), self.wait_exit())
                .await
                .is_err()
            {
                launch::kill_group(self.pid);
            }
        }
        if self.exit_status().is_none() {
            launch::kill_group(self.pid);
            let _ = tokio::time::timeout(Duration::from_secs(5), self.wait_exit()).await;
        }
        self.cdp.close("the browser was shut down");
        let _ = self.bus.send(BrowserEvent::BrowserStopped {
            reason: "shut down".into(),
        });
        launch::unregister_spawned(self.pid);
        if self.profile.owned {
            let _ = meccha_sys::fs::remove_dir_all(&self.profile.path);
        }
        Ok(())
    }

    fn ensure_alive(&self) -> Result<()> {
        if self.is_alive() {
            return Ok(());
        }
        Err(BrowserError::BrowserDead(self.death_reason()))
    }

    fn death_reason(&self) -> String {
        if *self.shut_down.lock().unwrap() {
            return "it was shut down".into();
        }
        self.exit_status()
            .or_else(|| self.cdp.close_reason())
            .unwrap_or_else(|| "the connection closed".into())
    }

    /// Turn a connection-closed error into [`BrowserError::BrowserDead`].
    fn dead_or(&self, e: BrowserError) -> BrowserError {
        if e.is_browser_dead() {
            BrowserError::BrowserDead(self.death_reason())
        } else {
            e
        }
    }
}

/// See [`BrowserInstance::film`].
pub struct Filming(Arc<BrowserInstance>);

impl Drop for Filming {
    fn drop(&mut self) {
        self.0.films.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
    }
}

impl Drop for BrowserInstance {
    fn drop(&mut self) {
        if self.exit_status().is_none() {
            launch::kill_group(self.pid);
        }
        self.cdp.close("the browser was dropped");
        launch::unregister_spawned(self.pid);
        if self.profile.owned {
            let _ = meccha_sys::fs::remove_dir_all(&self.profile.path);
        }
    }
}

// ---------------------------------------------------------------------------
// Pages

/// When [`Page::navigate_with`] counts a page as loaded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WaitUntil {
    /// `Page.navigate` returned (the navigation committed).
    Commit,
    DomContentLoaded,
    #[default]
    Load,
    NetworkIdle,
}

#[derive(Debug, Clone, Default)]
pub struct NavigateOptions {
    pub wait_until: WaitUntil,
    /// How long to wait for the load signal after `Page.navigate` returns.
    /// `None`: browser-use's rule, 3 s within the same host, 8 s otherwise.
    pub timeout: Option<Duration>,
    /// Bound on `Page.navigate` itself (default 20 s).
    pub nav_timeout: Option<Duration>,
    pub referrer: Option<String>,
}

/// What a navigation did.
#[derive(Debug, Clone, Serialize)]
pub struct Navigation {
    pub url: String,
    pub frame_id: String,
    /// `None` for same-document navigations (fragment, History API).
    pub loader_id: Option<String>,
    /// The wanted signal was seen. `false` means the wait ran out; the page
    /// is usually still usable (`note` says what was seen).
    pub loaded: bool,
    pub note: Option<String>,
    pub elapsed_ms: u64,
}

/// Options for [`Page::evaluate_with`].
#[derive(Debug, Clone)]
pub struct EvalOptions {
    pub await_promise: bool,
    pub return_by_value: bool,
    pub user_gesture: bool,
    /// Run in this execution context (a frame's world) instead of the main
    /// frame's default one.
    pub context_id: Option<i64>,
    /// Defaults to the connection's command timeout.
    pub timeout: Option<Duration>,
}

impl Default for EvalOptions {
    fn default() -> Self {
        EvalOptions {
            await_promise: true,
            return_by_value: true,
            user_gesture: false,
            context_id: None,
            timeout: None,
        }
    }
}

/// One tab. Cheap to clone; clones address the same tab.
#[derive(Clone)]
pub struct Page {
    instance: Arc<BrowserInstance>,
    target_id: String,
    session_id: SessionId,
}

impl std::fmt::Debug for Page {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Page")
            .field("target_id", &self.target_id)
            .field("session_id", &self.session_id)
            .finish()
    }
}

impl Page {
    pub fn target_id(&self) -> &str {
        &self.target_id
    }
    /// The contract's 4-character tab id.
    pub fn tab_id(&self) -> String {
        tab_id(&self.target_id)
    }
    /// The flattened session this page is driven through.
    pub fn session_id(&self) -> &str {
        &self.session_id
    }
    pub fn cdp(&self) -> &CdpClient {
        &self.instance.cdp
    }
    pub fn instance(&self) -> &Arc<BrowserInstance> {
        &self.instance
    }
    /// The registry's view of this tab (url, title, crashed, ...).
    pub fn info(&self) -> Option<TargetInfo> {
        self.instance.registry.get(&self.target_id)
    }
    /// The tab is gone (closed, detached or the browser died).
    pub fn is_closed(&self) -> bool {
        !self.instance.is_alive()
            || self
                .info()
                .is_none_or(|t| t.session_id.as_deref() != Some(self.session_id.as_str()))
    }

    /// A command on this page's session with the default deadline.
    pub async fn send(&self, method: &str, params: Value) -> Result<Value> {
        self.send_timeout(method, params, self.instance.cdp.default_timeout())
            .await
    }

    /// A command on this page's session with an explicit deadline.
    pub async fn send_timeout(&self, method: &str, params: Value, timeout: Duration) -> Result<Value> {
        self.check()?;
        let done = self
            .instance
            .cdp
            .send_timeout(method, params, Some(&self.session_id), timeout)
            .await
            .map_err(|e| self.classify(e));
        if method == "Page.stopScreencast" && self.instance.beside.is_some() {
            let (method, params) = super::beside::run();
            let _ = self.instance.cdp.send_timeout(method, params, Some(&self.session_id), timeout).await;
        }
        done
    }

    /// Events from this page's session only (`filter`'s scope is replaced).
    pub fn subscribe(&self, filter: EventFilter) -> EventStream {
        self.instance.cdp.subscribe(filter.session(self.session_id.clone()))
    }

    /// Navigate and wait for `load` (browser-use's default timeouts).
    pub async fn navigate(&self, url: &str) -> Result<Navigation> {
        self.navigate_with(url, NavigateOptions::default()).await
    }

    pub async fn navigate_with(&self, url: &str, opts: NavigateOptions) -> Result<Navigation> {
        let started = Instant::now();
        let timeout = opts.timeout.unwrap_or_else(|| {
            let current = self.info().map(|t| t.url).unwrap_or_default();
            if host_of(url).is_some() && host_of(url) == host_of(&current) {
                Duration::from_secs(3)
            } else {
                Duration::from_secs(8)
            }
        });
        // Subscribe first so the load event cannot slip past.
        let mut lifecycle = self.subscribe(EventFilter::method("Page.lifecycleEvent"));
        let mut params = json!({"url": url, "transitionType": "address_bar"});
        if let Some(r) = &opts.referrer {
            params["referrer"] = Value::String(r.clone());
        }
        let nav_timeout = opts.nav_timeout.unwrap_or(Duration::from_secs(20));
        let r = self.send_timeout("Page.navigate", params, nav_timeout).await?;
        if let Some(err) = r.get("errorText").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            return Err(BrowserError::Navigation {
                url: url.into(),
                reason: err.into(),
            });
        }
        let frame_id = r
            .get("frameId")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let loader_id = r.get("loaderId").and_then(Value::as_str).map(str::to_string);
        let done = |loaded: bool, note: Option<String>| Navigation {
            url: url.to_string(),
            frame_id: frame_id.clone(),
            loader_id: loader_id.clone(),
            loaded,
            note,
            elapsed_ms: started.elapsed().as_millis() as u64,
        };
        let Some(loader) = loader_id.clone() else {
            return Ok(done(true, Some("same-document navigation".into())));
        };
        let accept: &[&str] = match opts.wait_until {
            WaitUntil::Commit => return Ok(done(true, None)),
            WaitUntil::DomContentLoaded => &["DOMContentLoaded", "load", "networkIdle"],
            WaitUntil::Load => &["load", "networkIdle"],
            WaitUntil::NetworkIdle => &["networkIdle"],
        };
        let mut seen: Vec<String> = Vec::new();
        let got = lifecycle
            .wait_for(timeout, |ev| {
                let p = &ev.params;
                let name = p.get("name").and_then(Value::as_str).unwrap_or("");
                let same_loader = p.get("loaderId").and_then(Value::as_str) == Some(loader.as_str());
                let same_frame = p.get("frameId").and_then(Value::as_str) == Some(frame_id.as_str());
                if same_loader && same_frame {
                    if seen.len() < 12 {
                        seen.push(name.to_string());
                    }
                    return accept.contains(&name);
                }
                false
            })
            .await
            .map_err(|e| self.classify(e))?;
        let nav = match got {
            Some(_) => done(true, None),
            None => done(
                false,
                Some(format!(
                    "timeout after {:?} waiting for {:?} (saw: {})",
                    timeout,
                    opts.wait_until,
                    if seen.is_empty() { "nothing".to_string() } else { seen.join(", ") }
                )),
            ),
        };
        let _ = self.instance.bus.send(BrowserEvent::NavigationComplete {
            target_id: self.target_id.clone(),
            url: nav.url.clone(),
            loaded: nav.loaded,
        });
        Ok(nav)
    }

    /// `Runtime.evaluate` with `returnByValue` and `awaitPromise`: the
    /// expression's value as JSON (`undefined` is `null`; `NaN`, `Infinity`,
    /// `-0` and bigints come back as their string form). A thrown exception
    /// or rejected promise is [`BrowserError::Js`].
    pub async fn evaluate(&self, expression: &str) -> Result<Value> {
        self.evaluate_with(expression, EvalOptions::default()).await
    }

    pub async fn evaluate_with(&self, expression: &str, opts: EvalOptions) -> Result<Value> {
        let mut params = json!({
            "expression": expression,
            "returnByValue": opts.return_by_value,
            "awaitPromise": opts.await_promise,
        });
        if opts.user_gesture {
            params["userGesture"] = Value::Bool(true);
        }
        if let Some(ctx) = opts.context_id {
            params["contextId"] = json!(ctx);
        }
        let timeout = opts
            .timeout
            .unwrap_or_else(|| self.instance.cdp.default_timeout());
        let r = self.send_timeout("Runtime.evaluate", params, timeout).await?;
        remote_value(&r, opts.return_by_value)
    }

    /// `Page.getFrameTree` (the main frame and its in-process children;
    /// OOPIFs are separate targets, see [`BrowserInstance::targets`]).
    pub async fn frame_tree(&self) -> Result<Value> {
        let r = self.send("Page.getFrameTree", Value::Null).await?;
        Ok(r.get("frameTree").cloned().unwrap_or(Value::Null))
    }

    pub async fn main_frame_id(&self) -> Result<String> {
        let tree = self.frame_tree().await?;
        tree.pointer("/frame/id")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| BrowserError::TargetGone {
                target_id: self.target_id.clone(),
                reason: "no main frame".into(),
            })
    }

    /// The live URL (`location.href` through CDP's frame tree, no page JS).
    pub async fn url(&self) -> Result<String> {
        let tree = self.frame_tree().await?;
        Ok(tree
            .pointer("/frame/url")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string())
    }

    /// Make this the tab Chrome treats as visible and focused (the contract's
    /// `ensure_foreground`: `Page.bringToFront` plus focus emulation). A
    /// window stays where it is ([`super::beside`]).
    pub async fn bring_to_front(&self) -> Result<()> {
        match &self.instance.beside {
            Some(beside) => beside.work(&self.instance, &self.target_id).await,
            None => drop(self.send("Page.bringToFront", Value::Null).await?),
        }
        self.send("Emulation.setFocusEmulationEnabled", json!({"enabled": true}))
            .await?;
        Ok(())
    }

    /// Bring the window with this tab in front of the person, who wants to
    /// see it. An error where there is no window.
    pub async fn show(&self) -> Result<()> {
        if self.instance.headless {
            return Err(BrowserError::Launch("this browser has no window; start {headless: false, force: true} opens one".into()));
        }
        if let Some(beside) = &self.instance.beside {
            beside.wanted();
        }
        self.send("Page.bringToFront", Value::Null).await?;
        super::beside::forward(self.instance.pid);
        Ok(())
    }

    /// Close the tab and wait (briefly) for Chrome to confirm it is gone.
    pub async fn close(&self) -> Result<()> {
        if !self.instance.is_alive() {
            return Ok(());
        }
        self.instance
            .cdp
            .send("Target.closeTarget", json!({"targetId": self.target_id}), None)
            .await
            .map_err(|e| self.classify(e))?;
        self.instance.registry.gone(&self.target_id, Duration::from_secs(5)).await;
        Ok(())
    }

    fn check(&self) -> Result<()> {
        self.instance.ensure_alive()?;
        match self.info() {
            None => Err(BrowserError::TargetGone {
                target_id: self.target_id.clone(),
                reason: "the tab was closed".into(),
            }),
            Some(t) if t.crashed => Err(BrowserError::TargetGone {
                target_id: self.target_id.clone(),
                reason: "the tab crashed".into(),
            }),
            Some(t) if t.session_id.as_deref() != Some(self.session_id.as_str()) => {
                Err(BrowserError::TargetGone {
                    target_id: self.target_id.clone(),
                    reason: "the tab was detached".into(),
                })
            }
            Some(_) => Ok(()),
        }
    }

    fn classify(&self, e: CdpError) -> BrowserError {
        match &e {
            CdpError::Closed(_) => BrowserError::BrowserDead(self.instance.death_reason()),
            CdpError::Protocol { message, .. }
                if message.contains("Session with given id not found")
                    || message.contains("No target with given id") =>
            {
                BrowserError::TargetGone {
                    target_id: self.target_id.clone(),
                    reason: message.clone(),
                }
            }
            _ => BrowserError::Cdp(e),
        }
    }
}

fn host_of(url: &str) -> Option<&str> {
    let rest = url.split_once("://")?.1;
    Some(rest.split(['/', '?', '#']).next().unwrap_or(""))
}

/// Unwrap a `Runtime.evaluate`/`callFunctionOn` result: the value, or the
/// exception as [`BrowserError::Js`]. Public for the layers that call
/// `Runtime.callFunctionOn` themselves.
pub fn remote_value(result: &Value, by_value: bool) -> Result<Value> {
    if let Some(ex) = result.get("exceptionDetails") {
        let text = ex
            .pointer("/exception/description")
            .and_then(Value::as_str)
            .or_else(|| ex.pointer("/exception/value").and_then(Value::as_str))
            .or_else(|| ex.get("text").and_then(Value::as_str))
            .unwrap_or("uncaught exception")
            .to_string();
        return Err(BrowserError::Js {
            text,
            details: Box::new(ex.clone()),
        });
    }
    let obj = result.get("result").cloned().unwrap_or(Value::Null);
    if !by_value {
        return Ok(obj);
    }
    if let Some(u) = obj.get("unserializableValue").and_then(Value::as_str) {
        return Ok(Value::String(u.to_string()));
    }
    Ok(obj.get("value").cloned().unwrap_or(Value::Null))
}

// ---------------------------------------------------------------------------
// The lazy handle

/// The browser a Meccha process drives: launched on first use, relaunched
/// on the next use after it dies, shut down by [`Browser::shutdown`], when
/// the last reference to its instance drops, or at process exit.
pub struct Browser {
    config: LaunchConfig,
    live: Mutex<Option<Arc<BrowserInstance>>>,
    start_lock: tokio::sync::Mutex<()>,
    hooks: Hooks,
}

impl std::fmt::Debug for Browser {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Browser")
            .field("instance", &self.instance())
            .finish()
    }
}

static GLOBAL: OnceLock<Arc<Browser>> = OnceLock::new();

impl Browser {
    pub fn new(config: LaunchConfig) -> Arc<Browser> {
        Arc::new(Browser {
            config,
            live: Mutex::new(None),
            start_lock: tokio::sync::Mutex::new(()),
            hooks: Arc::new(Mutex::new(Vec::new())),
        })
    }

    /// The process-wide browser, configured by [`LaunchConfig::from_env`]
    /// the first time this is called. Not launched until used.
    pub fn global() -> Arc<Browser> {
        GLOBAL
            .get_or_init(|| Browser::new(LaunchConfig::from_env()))
            .clone()
    }

    pub fn config(&self) -> &LaunchConfig {
        &self.config
    }

    /// Run `hook` for every target attached from now on (see [`AttachHook`]).
    pub fn on_attach(&self, hook: AttachHook) {
        self.hooks.lock().unwrap().push(hook);
    }

    /// The running instance, launching (or relaunching after a crash) as
    /// needed. Concurrent callers share one launch.
    pub async fn start(&self) -> Result<Arc<BrowserInstance>> {
        if let Some(i) = self.instance() {
            return Ok(i);
        }
        let _guard = self.start_lock.lock().await;
        if let Some(i) = self.instance() {
            return Ok(i);
        }
        let stale = self.live.lock().unwrap().take();
        if let Some(old) = stale {
            let _ = old.shutdown().await;
        }
        let inst = BrowserInstance::launch_with_hooks(&self.config, self.hooks.clone()).await?;
        *self.live.lock().unwrap() = Some(inst.clone());
        Ok(inst)
    }

    /// Launch with `config` instead of the handle's own, shutting down any
    /// running instance first and keeping every registered hook; later
    /// [`Browser::start`] calls return this instance while it lives.
    ///
    /// Added for the control package (`control::start`): the contract's POST /start takes headless,
    /// proxy and the profile per request, so one handle launches with a
    /// per-call config.
    pub async fn start_with(&self, config: &LaunchConfig) -> Result<Arc<BrowserInstance>> {
        let _guard = self.start_lock.lock().await;
        let stale = self.live.lock().unwrap().take();
        if let Some(old) = stale {
            let _ = old.shutdown().await;
        }
        let inst = BrowserInstance::launch_with_hooks(config, self.hooks.clone()).await?;
        *self.live.lock().unwrap() = Some(inst.clone());
        Ok(inst)
    }

    /// The running instance, without launching; `None` if not started or
    /// dead.
    pub fn instance(&self) -> Option<Arc<BrowserInstance>> {
        self.live
            .lock()
            .unwrap()
            .as_ref()
            .filter(|i| i.is_alive())
            .cloned()
    }

    pub fn is_running(&self) -> bool {
        self.instance().is_some()
    }

    /// The last instance launched, alive or not (to report how it died).
    pub fn last_instance(&self) -> Option<Arc<BrowserInstance>> {
        self.live.lock().unwrap().clone()
    }

    /// Open a new tab (starting the browser if needed).
    pub async fn new_page(&self) -> Result<Page> {
        self.start().await?.new_page(None).await
    }

    /// The agent-focused tab (the first tab after launch), or a new one if
    /// none is open.
    pub async fn first_page(&self) -> Result<Page> {
        self.start().await?.focused_page().await
    }

    /// Every open tab (starting the browser if needed).
    pub async fn pages(&self) -> Result<Vec<Page>> {
        self.start().await?.pages().await
    }

    /// Close the browser if one is running. The handle stays usable: the
    /// next call launches a fresh browser.
    pub async fn shutdown(&self) -> Result<()> {
        let _guard = self.start_lock.lock().await;
        let inst = self.live.lock().unwrap().take();
        if let Some(i) = inst {
            i.shutdown().await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_values() {
        assert_eq!(remote_value(&json!({"result": {"type": "number", "value": 2}}), true).unwrap(), json!(2));
        assert_eq!(remote_value(&json!({"result": {"type": "undefined"}}), true).unwrap(), Value::Null);
        assert_eq!(
            remote_value(&json!({"result": {"type": "number", "unserializableValue": "NaN"}}), true).unwrap(),
            json!("NaN")
        );
        let err = remote_value(
            &json!({"result": {}, "exceptionDetails": {"text": "Uncaught", "exception": {"description": "Error: boom\n    at x"}}}),
            true,
        )
        .unwrap_err();
        assert!(matches!(err, BrowserError::Js { ref text, .. } if text.starts_with("Error: boom")));
    }

    #[test]
    fn of_what_is_gone_nothing_is_kept() {
        let registry = TargetRegistry::default();
        let info = |id: &str, kind: &str| TargetInfo::from_cdp(&json!({"targetId": id, "type": kind})).unwrap();
        let attached = |id: &str, kind: &str| {
            registry.update(|m| m.entry(id.into()).or_insert(info(id, kind)).session_id = Some(format!("to {id}")));
        };
        registry.told(info("tab", "page"), true);
        for (id, kind) in [("tab", "page"), ("worker", "service_worker"), ("popup", "browser_ui")] {
            attached(id, kind);
        }
        // Chrome calls a window of its own a page once it closes.
        registry.told(info("popup", "page"), false);
        for id in ["worker", "popup", "tab"] {
            registry.detached(&format!("to {id}"));
        }
        registry.told(info("popup", "page"), false);
        let left = registry.snapshot();
        assert_eq!(left.iter().map(|t| (t.target_id.as_str(), &t.session_id)).collect::<Vec<_>>(), [("tab", &None)]);
    }

    #[tokio::test]
    async fn nobody_waits_for_a_tab_that_closed() {
        let registry = Arc::new(TargetRegistry::default());
        let tab = TargetInfo::from_cdp(&json!({"targetId": "T", "type": "page"})).unwrap();
        let wait = |registry: Arc<TargetRegistry>| async move {
            let t0 = Instant::now();
            (registry.wait_for("T", ATTACH_WAIT, |t| t.ready).await.is_some(), t0.elapsed() < ATTACH_WAIT / 3)
        };
        // Its session goes first, then the tab.
        registry.update(|m| drop(m.insert("T".into(), tab.clone())));
        let closes = registry.clone();
        let (said, ()) = tokio::join!(wait(registry.clone()), async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            closes.update(|m| drop(m.remove("T")));
        });
        assert_eq!(said, (false, true));
        // A new one is told of a little later.
        let opens = registry.clone();
        let (said, ()) = tokio::join!(wait(registry.clone()), async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            opens.update(|m| drop(m.insert("T".into(), TargetInfo { ready: true, ..tab })));
        });
        assert_eq!(said, (true, true));
    }

    #[test]
    fn ids_and_hosts() {
        assert_eq!(tab_id("ABCDEF123456"), "3456");
        assert_eq!(tab_id("ab"), "ab");
        assert_eq!(host_of("http://127.0.0.1:80/x?y"), Some("127.0.0.1:80"));
        assert_eq!(host_of("about:blank"), None);
    }
}
