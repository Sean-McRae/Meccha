//! `click` (index-only variant) with `on_ClickElementEvent`,
//! `_click_element_node_impl` (occlusion check [B.1], scrollIntoView, mouse
//! sequence, JS fallbacks, checkbox verify), print-button handling
//! and download detection around the click.

use super::dropdown;
use super::tabs::switch_tab_event;
use super::{bu_action, spec};
use crate::actions::common::{
    click_description, downloads_dir, element_by_index, handle_browser_error, not_available, page_targets,
    selector_index, session_for_node, spawn_highlight, thousands, with_event_timeout, BuError, BuResult, CdpSession,
};
use crate::actions::js;
use crate::actions::model::{Field, ParamModel, Ty};
use crate::cursor;
use crate::input::heard::{self, Heard, UNANSWERED};
use crate::input::{mouse::TargetArgs, num::PyNum, reach::reach};
use crate::net;
use crate::net::downloads::{DownloadSignal, FileDownloaded};
use crate::pyfmt::{py_float_str, py_str, truthy};
use crate::session::tab_id;
use crate::traits::{ActionCtx, ActionResult, EnhancedNode, ParamKind, ParamSpec};
use base64::Engine as _;
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tokio::sync::broadcast;

const PARAMS: &[ParamSpec] = &[
    spec("index", ParamKind::Int, false, None, "Element index from browser_state"),
    spec("force", ParamKind::Bool, false, Some("false"), "Click by script even if covered or disabled"),
];

/// browser-use: ClickElementActionIndexOnly (schema title `ClickElementAction`)
pub fn model() -> ParamModel {
    ParamModel::type1(
        "ClickElementAction",
        vec![
            Field::required("index", Ty::Int).ge(1.0, "1").desc("Element index from browser_state"),
            Field::with_default("force", Ty::Bool, json!(false)).desc(PARAMS[1].description),
        ],
    )
}

bu_action!(Click, "click", "Click element by index.", PARAMS, false, click);

const CLICK_JS: &str = "function() { this.click(); }";
const CHECKED_JS: &str = "function() { return this.checked; }";

/// Between the pointer's arrival and the press, and from press to release: a
/// frame each, so that the page has drawn what the pointer does to it.
const FRAME: f64 = 0.017;

fn sleep(secs: f64) -> tokio::time::Sleep {
    tokio::time::sleep(Duration::from_secs_f64(secs))
}

/// Whether a click on the node is one on a link that opens a new tab.
const TO_NEW_TAB: &str = "function() { let n = this; while (n && !(n.matches && n.matches('a[href],area[href]'))) n = n.assignedSlot || n.parentNode || n.host; \
    n = n || (this.querySelector && this.querySelector('a[target]')); if (!n) return false; \
    const base = document.querySelector('base[target]'); return (n.target || (base && base.target) || '').toLowerCase() === '_blank'; }";

/// How long such a tab may take to come. One a script opens is there as soon
/// as the click is over.
const NEW_TAB: Duration = Duration::from_millis(500);

async fn leads_to_new_tab(s: &CdpSession, node: &EnhancedNode) -> bool {
    let Ok(Some(oid)) = s.resolve_node(node.backend_node_id).await else { return false };
    s.call_value(&oid, TO_NEW_TAB, &[]).await.is_ok_and(|v| v == true)
}

/// browser-use: Tools._detect_new_tab_opened
async fn detect_new_tab_opened(ctx: &ActionCtx, tabs_before: &HashSet<String>, expected: bool) -> String {
    let registry = ctx.instance.registry();
    let from = ctx.instance.focused_target().unwrap_or_default();
    let fresh = || page_targets(ctx).into_iter().find(|t| !tabs_before.contains(&t.target_id) && !registry.anothers(t, &from));
    let mut changes = registry.changes();
    let until = tokio::time::Instant::now() + NEW_TAB;
    let mut new_tab;
    loop {
        new_tab = fresh();
        if new_tab.is_some() {
            // Whose it is stands once it is ready.
            ctx.instance.opened().await;
            new_tab = fresh();
        }
        if new_tab.is_some() || !expected || !tokio::time::timeout_at(until, changes.changed()).await.is_ok_and(|told| told.is_ok()) {
            break;
        }
    }
    if let Some(t) = new_tab {
        let id4 = tab_id(&t.target_id);
        // `event_result(raise_if_any=False)`: handler errors do not raise.
        let _ = switch_tab_event(ctx, Some(&t.target_id)).await;
        return format!(". Automatically switched to new tab (tab_id: {id4}).");
    }
    String::new()
}

/// browser-use: Tools._click_by_index
async fn click(ctx: &ActionCtx, p: Map<String, Value>) -> BuResult<ActionResult> {
    let index = p["index"].as_i64().unwrap_or(0);
    let r: BuResult<ActionResult> = async {
        if index == 0 {
            return Err(BuError::py(
                "AssertionError",
                "Cannot click on element with index 0. If there are no interactive elements use wait(), refresh(), etc. to troubleshoot",
            ));
        }
        let Some(node) = element_by_index(ctx, index) else {
            return Ok(ActionResult::content(not_available(index)));
        };
        let s = session_for_node(ctx, &node).await?;
        let element_desc = click_description(ctx, &s, &node).await;
        let tabs_before: HashSet<String> = page_targets(ctx).into_iter().map(|t| t.target_id).collect();
        let expected = leads_to_new_tab(&s, &node).await;
        spawn_highlight(s.clone(), node.backend_node_id);
        let mut metadata = with_event_timeout(
            "ClickElementEvent",
            "DefaultActionWatchdog.on_ClickElementEvent",
            15.0,
            FORCE.scope(p.get("force").and_then(Value::as_bool).unwrap_or(false), on_click_element(ctx, &node)),
        )
        .await?;
        if let Some(err) = metadata.as_ref().and_then(|m| m.get("validation_error")) {
            let msg = crate::pyfmt::py_str(err);
            if msg.contains("Cannot click on <select> elements.") {
                let mut dp = Map::new();
                dp.insert("index".into(), json!(index));
                if let Ok(r) = dropdown::dropdown_options(ctx, dp).await {
                    return Ok(r);
                }
            }
            return Ok(ActionResult {
                error: Some(msg),
                ..Default::default()
            });
        }
        let memory = format!("Clicked {element_desc}") + &detect_new_tab_opened(ctx, &tabs_before, expected).await + metadata.as_mut().and_then(|m| m.shift_remove("answered")).filter(|a| a == false).map_or("", |_| UNANSWERED);
        let memory = match metadata.as_ref().filter(|m| m.contains_key("pdf_generated")).and_then(|m| m.get("path")) {
            Some(path) => format!("Not pressed, as that opens a print dialog: the page as it prints is saved at {} ({element_desc})", py_str(path)),
            None => memory,
        };
        Ok(ActionResult {
            extracted_content: Some(memory),
            metadata: metadata.map(Value::Object),
            ..Default::default()
        })
    }
    .await;
    match r {
        Ok(r) => Ok(r),
        Err(e @ BuError::Browser { .. }) => handle_browser_error(e),
        Err(e) => Ok(ActionResult {
            error: Some(format!("Failed to click element {index}: {}", e.message())),
            ..Default::default()
        }),
    }
}

/// browser-use: BrowserSession.is_file_input
pub fn is_file_input(node: &EnhancedNode) -> bool {
    node.tag.eq_ignore_ascii_case("input") && node.attr("type").is_some_and(|t| t.eq_ignore_ascii_case("file"))
}

/// Whether a press on it opens the print dialog, which would hold the page:
/// its handler calls `print()` itself. A word with "print" in it is no such call.
fn opens_print_dialog(onclick: &str) -> bool {
    static CALL: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let call = CALL.get_or_init(|| regex::Regex::new(r"(?:^|[^\w$.])(?:(?:window|self|top|parent|globalThis)\s*\.\s*)?print\s*\(\s*\)").unwrap());
    call.is_match(onclick)
}

/// browser-use: DefaultActionWatchdog.on_ClickElementEvent
pub async fn on_click_element(ctx: &ActionCtx, node: &EnhancedNode) -> BuResult<Option<Map<String, Value>>> {
    if ctx.instance.focused_target().is_none() {
        return Err(BuError::browser(
            "Cannot execute click: browser session is corrupted (target_id=None). Session may have crashed.",
        ));
    }
    let idx = selector_index(ctx, node);
    if is_file_input(node) {
        let mut m = Map::new();
        m.insert(
            "validation_error".into(),
            json!(format!("Index {idx} - has an element which opens file upload dialog. To upload files please use a specific function to upload files")),
        );
        return Ok(Some(m));
    }
    if node.attr("onclick").is_some_and(opens_print_dialog) {
        if let Some(m) = handle_print_button_click(ctx).await {
            return Ok(Some(m));
        }
    }
    execute_click_with_download_detection(ctx, click_element_node_impl(ctx, node)).await
}

/// Python `re.sub(r'[^\w\s-]', '', s)`.
fn strip_non_word(s: &str) -> String {
    s.chars()
        .filter(|&c| c.is_alphanumeric() || c == '_' || crate::actions::registry::py_isspace(c) || c == '-')
        .collect()
}

/// `base (n)ext` dedupe in a directory (`os.path.splitext` rules).
pub fn dedupe_path(dir: &Path, filename: &str) -> PathBuf {
    let path = dir.join(filename);
    if !path.exists() {
        return path;
    }
    let (base, ext) = splitext(filename);
    let mut n = 1;
    while dir.join(format!("{base} ({n}){ext}")).exists() {
        n += 1;
    }
    dir.join(format!("{base} ({n}){ext}"))
}

/// Python `os.path.splitext` for a bare file name.
pub fn splitext(name: &str) -> (&str, &str) {
    let lead = name.len() - name.trim_start_matches('.').len();
    match name[lead..].rfind('.') {
        Some(i) => name.split_at(lead + i),
        None => (name, ""),
    }
}

/// browser-use: DefaultActionWatchdog._handle_print_button_click
async fn handle_print_button_click(ctx: &ActionCtx) -> Option<Map<String, Value>> {
    let page = ctx.instance.focused_page().await.ok()?;
    let s = CdpSession::of_page(&page);
    let r = s
        .send_timeout("Page.printToPDF", json!({"printBackground": true, "preferCSSPageSize": true}), 15.0)
        .await
        .ok()?;
    let data = r.get("data").and_then(Value::as_str).filter(|d| !d.is_empty())?;
    let bytes = base64::engine::general_purpose::STANDARD.decode(data).ok()?;
    let title = page.info().map(|t| t.title).unwrap_or_else(|| "Unknown page title".into());
    let safe: String = strip_non_word(&title).chars().take(50).collect();
    let filename = if safe.is_empty() { "print.pdf".to_string() } else { format!("{safe}.pdf") };
    let dir = downloads_dir(ctx);
    std::fs::create_dir_all(&dir).ok()?;
    let path = dedupe_path(&dir, &filename);
    std::fs::write(&path, &bytes).ok()?;
    let path_s = path.display().to_string();
    let file_size = path.metadata().map(|m| m.len()).unwrap_or(bytes.len() as u64);
    // `event_bus.dispatch(FileDownloadedEvent(...))`: the session tracks it.
    if let Some(net) = net::session_net(&ctx.state) {
        let page_url = page.info().map(|t| t.url).unwrap_or_else(|| "about:blank".into());
        net.downloads.dispatch_file_downloaded(FileDownloaded {
            guid: None,
            url: page_url,
            path: path_s.clone(),
            file_name: path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            file_size,
            file_type: Some("pdf".into()),
            mime_type: Some("application/pdf".into()),
            from_cache: false,
            auto_download: false,
        });
    }
    let mut m = Map::new();
    m.insert("pdf_generated".into(), json!(true));
    m.insert("path".into(), json!(path_s));
    Some(m)
}

// ---------------------------------------------------------------------------
// Download detection

/// The click's `download_info` / `progress_info` dicts and its two
/// `asyncio.Event`s.
#[derive(Default)]
struct DownloadState {
    guid: Option<String>,
    /// `download_info['suggested_filename']` (unset until a start).
    suggested_filename: Option<String>,
    started: bool,
    completed: bool,
    last_update: Option<Instant>,
    received: u64,
    total: u64,
    state: String,
    info: Map<String, Value>,
}

/// `info.get(key, default)` of a callback dict.
fn get_or<'a>(info: &'a Value, key: &str, default: &'a Value) -> &'a Value {
    info.get(key).unwrap_or(default)
}

/// The click's direct DownloadsWatchdog callbacks (`on_download_start`,
/// `on_download_progress`, `on_download_complete`).
fn on_download_signal(st: &mut DownloadState, sig: &DownloadSignal) {
    let empty = json!("");
    let zero = json!(0);
    match sig {
        DownloadSignal::Start(info) => {
            if info.get("auto_download").is_some_and(truthy) {
                return;
            }
            st.guid = Some(py_str(get_or(info, "guid", &empty)));
            st.suggested_filename = Some(py_str(get_or(info, "suggested_filename", &json!("download"))));
            st.started = true;
        }
        DownloadSignal::Progress(info) => {
            let guid = info.get("guid").map(py_str);
            if st.guid.as_deref().is_some_and(|g| !g.is_empty()) && guid.as_deref() != st.guid.as_deref() {
                return;
            }
            st.last_update = Some(Instant::now());
            st.received = get_or(info, "received_bytes", &zero).as_u64().unwrap_or(0);
            st.total = get_or(info, "total_bytes", &zero).as_u64().unwrap_or(0);
            st.state = py_str(get_or(info, "state", &empty));
        }
        DownloadSignal::Complete(info) => {
            if info.get("auto_download").is_some_and(truthy) {
                return;
            }
            let guid = info.get("guid").filter(|g| truthy(g)).map(py_str);
            if let (Some(mine), Some(theirs)) = (st.guid.as_deref().filter(|g| !g.is_empty()), guid.as_deref()) {
                if mine != theirs {
                    return;
                }
            }
            st.info = Map::new();
            st.info.insert("path".into(), get_or(info, "path", &empty).clone());
            st.info.insert("file_name".into(), get_or(info, "file_name", &empty).clone());
            st.info.insert("file_size".into(), get_or(info, "file_size", &zero).clone());
            st.info.insert("file_type".into(), info.get("file_type").cloned().unwrap_or(Value::Null));
            st.info.insert("mime_type".into(), info.get("mime_type").cloned().unwrap_or(Value::Null));
            st.completed = true;
        }
        DownloadSignal::FileDownloaded(_) => {}
    }
}

/// `asyncio.wait_for(event.wait(), timeout)`, fed by the watchdog's signals.
async fn pump(
    rx: &mut Option<broadcast::Receiver<DownloadSignal>>,
    st: &mut DownloadState,
    timeout: Duration,
    done: fn(&DownloadState) -> bool,
) -> bool {
    let deadline = tokio::time::Instant::now() + timeout;
    while !done(st) {
        let Some(r) = rx.as_mut() else {
            // No watchdog: nothing can set the event.
            tokio::time::sleep_until(deadline).await;
            return false;
        };
        match tokio::time::timeout_at(deadline, r.recv()).await {
            Ok(Ok(sig)) => on_download_signal(st, &sig),
            Ok(Err(broadcast::error::RecvError::Lagged(_))) => continue,
            Ok(Err(broadcast::error::RecvError::Closed)) => *rx = None,
            Err(_) => return done(st),
        }
    }
    true
}

/// Set while the caller watches what an action does and so sees a download
/// start: the action itself need not wait to find out.
#[derive(Default)]
pub struct Watched(pub std::sync::atomic::AtomicBool);

/// browser-use: DefaultActionWatchdog._execute_click_with_download_detection
/// (the callbacks are registered on the session's DownloadsWatchdog, the net package).
async fn execute_click_with_download_detection<F>(ctx: &ActionCtx, click: F) -> BuResult<Option<Map<String, Value>>>
where
    F: std::future::Future<Output = BuResult<Option<Map<String, Value>>>>,
{
    // Under a watch the caller sees a download start, whenever it does.
    let start_timeout = if ctx.state.ext::<Watched>().0.load(std::sync::atomic::Ordering::Relaxed) { 0.0 } else { 0.5 };
    const COMPLETE_TIMEOUT: f64 = 30.0;
    let mut rx = net::session_net(&ctx.state).map(|n| n.downloads.subscribe());
    if rx.is_none() {
        log::warn!("[ClickWithDownload] No downloads_watchdog available!");
    }
    let mut metadata = click.await?;
    if metadata.as_ref().is_some_and(|m| m.contains_key("validation_error")) {
        return Ok(metadata);
    }
    let mut st = DownloadState::default();
    let started = pump(&mut rx, &mut st, Duration::from_secs_f64(start_timeout), |s| s.started).await;
    if started {
        let completed = pump(&mut rx, &mut st, Duration::from_secs_f64(COMPLETE_TIMEOUT), |s| s.completed).await;
        let m = metadata.get_or_insert_with(Map::new);
        if completed {
            m.insert("download".into(), Value::Object(st.info.clone()));
        } else {
            let filename = st.suggested_filename.clone().unwrap_or_else(|| "unknown".into());
            let active = st.last_update.is_some_and(|t| t.elapsed().as_secs_f64() < 5.0) && st.state == "inProgress";
            let t = py_float_str(COMPLETE_TIMEOUT);
            if active {
                let progress = if st.total > 0 {
                    format!(
                        "{:.1}% ({}/{} bytes)",
                        st.received as f64 / st.total as f64 * 100.0,
                        thousands(st.received),
                        thousands(st.total)
                    )
                } else {
                    format!("{} bytes downloaded (total size unknown)", thousands(st.received))
                };
                m.insert(
                    "download_in_progress".into(),
                    json!({
                        "file_name": filename,
                        "received_bytes": st.received,
                        "total_bytes": st.total,
                        "state": st.state,
                        "message": format!("Download timed out after {t}s but is still in progress: {filename} - {progress}. The download appears to be progressing normally. Consider using the wait action to allow more time for the download to complete."),
                    }),
                );
            } else {
                let message = if st.received > 0 {
                    format!("Download timed out after {t}s: {filename}. Last progress: {} bytes received. The download may have stalled or completed - check the downloads folder.", thousands(st.received))
                } else {
                    format!("Download timed out after {t}s: {filename}. No progress data received - the download may have failed to start properly.")
                };
                m.insert(
                    "download_timeout".into(),
                    json!({
                        "file_name": filename,
                        "received_bytes": st.received,
                        "total_bytes": st.total,
                        "message": message,
                    }),
                );
            }
        }
    }
    Ok(metadata)
}

// ---------------------------------------------------------------------------
// The click itself

/// browser-use: DefaultActionWatchdog._check_element_occlusion
pub async fn check_element_occlusion(s: &CdpSession, backend_node_id: i64, x: f64, y: f64) -> bool {
    let r: BuResult<bool> = async {
        let Some(oid) = s.resolve_node(backend_node_id).await? else {
            return Ok(true);
        };
        let r = s.call_on(&oid, js::OCCLUSION_CHECK, &[json!(x), json!(y)], true).await?;
        let Some(v) = r.pointer("/result/value") else {
            return Ok(true);
        };
        Ok(!v.get("isClickable").is_some_and(crate::pyfmt::truthy))
    }
    .await;
    r.unwrap_or(false)
}

/// `function() { this.click(); }` on the node.
async fn js_click(s: &CdpSession, backend_node_id: i64, assert_msg: &str) -> BuResult<()> {
    let oid = s
        .resolve_node(backend_node_id)
        .await?
        .ok_or_else(|| BuError::py("AssertionError", assert_msg))?;
    crate::input::press::by_script(&s.cdp, &s.session_id, backend_node_id).await.map_err(BuError::exception)?;
    s.send("Runtime.callFunctionOn", json!({"functionDeclaration": CLICK_JS, "objectId": oid}))
        .await?;
    Ok(())
}

tokio::task_local! {
    /// `click {force: true}`.
    static FORCE: bool;
}

/// Said when the page took the element away before it could be pressed.
/// Nothing was pressed then.
pub const LEFT: &str = "the element left the page before it was pressed; nothing was clicked";

/// Where an element was found ready for a click.
struct Place {
    /// On the surface of its session.
    x: f64,
    y: f64,
    /// The same point in the element's own document, and the element's corner.
    own: (f64, f64),
    corner: (f64, f64),
    oid: String,
    /// The page has drawn it anew meanwhile.
    anew: bool,
}

enum Still {
    There,
    /// So does what the page has drawn in its place.
    Anew,
    Moved,
    Left,
}

/// Whether a press lands on the element yet: a page may have drawn itself anew
/// or put something in above since it was found.
async fn still_there(s: &CdpSession, p: &Place, heard: &Option<Heard>) -> Still {
    if let Some(h) = heard {
        return match h.stays(p.own, p.corner).await.as_deref() {
            Some("moved") => Still::Moved,
            Some("left") => Still::Left,
            Some("anew") => Still::Anew,
            // A page that is stopped cannot say; the press shows what stops it.
            _ => Still::There,
        };
    }
    const JS: &str = "function (x, y, bx, by) { if (!this.isConnected) return 'left'; const r = this.getBoundingClientRect(); \
        return (x >= r.left && x <= r.right && y >= r.top && y <= r.bottom) || Math.hypot(r.x - bx, r.y - by) < 2 ? 'there' : 'moved'; }";
    let args = [json!(p.own.0), json!(p.own.1), json!(p.corner.0), json!(p.corner.1)];
    match tokio::time::timeout(Duration::from_secs(2), s.call_value(&p.oid, JS, &args)).await {
        Ok(Ok(v)) if v == "moved" => Still::Moved,
        Ok(Ok(v)) if v == "left" => Still::Left,
        // A page that is stopped cannot say; the press shows what stops it.
        Ok(Ok(_)) | Err(_) => Still::There,
        // Its document is gone with it.
        Ok(Err(_)) => Still::Left,
    }
}

/// Bring the element into view and wait (up to 2 s) until a click on it
/// lands; the point to click in the coordinates of its session. When it
/// never would, an error that says why, and nothing is clicked: a script
/// click on a covered or disabled control does what no user of the page
/// could, and reports a success that did not happen. With `heard` it is what
/// is meant, also where the page draws it anew meanwhile: one step in the page
/// follows it, so that no answer has to come back in between.
async fn ready(s: &CdpSession, node: &EnhancedNode, heard: &Option<Heard>) -> BuResult<Place> {
    static MEANT: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
        format!(
            "async function (o) {{ const el = this.here(); if (!el) return {{ state: 'gone' }}; \
             const r = await ({}).call(el, {{ ...o, here: () => this.here() }}); return {{ ...r, anew: this.redrawn }}; }}",
            crate::actions::js::READY.trim()
        )
    });
    let left = || Err(BuError::browser_ltm(LEFT.to_string(), LEFT.to_string()));
    let (oid, code) = match heard {
        Some(h) => (h.object().to_string(), MEANT.as_str()),
        None => match s.resolve_node(node.backend_node_id).await {
            Ok(Some(oid)) => (oid, crate::actions::js::READY),
            _ => return left(),
        },
    };
    let r = s
        .send_timeout(
            "Runtime.callFunctionOn",
            json!({
                "functionDeclaration": code,
                "objectId": oid,
                "arguments": [{"value": {"timeout": 2000, "enabled": true}}],
                "returnByValue": true,
                "awaitPromise": true,
            }),
            6.0,
        )
        .await;
    let r = match r {
        // Its document is gone, and what stood for it with that.
        Err(e) if heard.is_some() && !e.is_timeout() => return left(),
        r => r?,
    };
    let v = r.pointer("/result/value").cloned().unwrap_or(Value::Null);
    let num = |k: &str| v.get(k).and_then(Value::as_f64).unwrap_or(0.0);
    let text = |p: &str| v.pointer(p).and_then(Value::as_str).unwrap_or("").to_string();
    let refuse = |why: String| Err(BuError::browser_ltm(why.clone(), why));
    let place = |x: f64, y: f64| Ok(Place { x, y, own: (num("lx"), num("ly")), corner: (num("bx"), num("by")), oid: oid.clone(), anew: v.get("anew").is_some_and(truthy) });
    match text("/state").as_str() {
        "ready" if v.get("cross").is_some_and(truthy) => {
            // In a frame whose parents a script may not read: the renderer
            // knows where the element is on the session's own surface.
            let rect = crate::actions::common::element_coordinates(s, node.backend_node_id).await;
            let (x, y) = rect.map_or((num("lx"), num("ly")), |r| (r.x + r.width / 2.0, r.y + r.height / 2.0));
            place(x, y)
        }
        "ready" => place(num("x"), num("y")),
        "gone" => left(),
        "disabled" => refuse("The element is disabled; not clicked. Something else on the page has to enable it first.".into()),
        "covered" => {
            let mut by = text("/by/kind");
            let name = text("/by/text");
            if !name.is_empty() {
                by.push_str(&format!(" \"{name}\""));
            } else if !text("/by/id").is_empty() {
                by.push_str(&format!(" #{}", text("/by/id")));
            }
            let buttons: Vec<&str> =
                v.pointer("/by/buttons").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
            let buttons = if buttons.is_empty() { String::new() } else { format!(" It has: {}.", buttons.join(", ")) };
            refuse(format!("The element is covered by {by}; not clicked.{buttons} Close or move what covers it, or click{{force:true}} to click by script."))
        }
        "offscreen" | "hidden" => refuse("The element has no visible place on the page; not clicked. click{force:true} clicks it by script.".into()),
        other => Err(BuError::exception(format!("no place to click ({other})"))),
    }
}

/// browser-use: DefaultActionWatchdog._click_element_node_impl
pub async fn click_element_node_impl(ctx: &ActionCtx, node: &EnhancedNode) -> BuResult<Option<Map<String, Value>>> {
    let r = click_element_inner(ctx, node).await;
    match r {
        Err(e @ BuError::Browser { .. }) => Err(e),
        // Nothing is wrong with the element: it was not to be pressed.
        Err(e) if crate::input::press::is_refused(e.message()) || heard::has_moved(e.message()) => {
            let why = e.message().trim_start_matches("Failed to click element: ").to_string();
            Err(BuError::browser_ltm(why.clone(), why))
        }
        Err(e) => {
            let idx = selector_index(ctx, node);
            let tag = if node.tag.is_empty() { "unknown" } else { node.tag.as_str() };
            let mut info = format!("<{tag}");
            if idx != 0 {
                info.push_str(&format!(" index={idx}"));
            }
            info.push('>');
            let mut detail = format!("Failed to click element {info}. The element may not be interactable or visible.");
            if idx != 0 {
                detail.push_str(&format!(" If the page changed after navigation/interaction, the index [{idx}] may be stale. Get fresh browser state before retrying."));
            }
            Err(BuError::browser_ltm(format!("Failed to click element: {}", e.message()), detail))
        }
        ok => ok,
    }
}

fn validation(msg: String) -> Option<Map<String, Value>> {
    let mut m = Map::new();
    m.insert("validation_error".into(), json!(msg));
    Some(m)
}

async fn click_element_inner(ctx: &ActionCtx, node: &EnhancedNode) -> BuResult<Option<Map<String, Value>>> {
    let tag = node.tag.to_lowercase();
    let ty = node.attr("type").unwrap_or("").to_lowercase();
    let idx = selector_index(ctx, node);
    if tag == "select" {
        return Ok(validation(format!(
            "Cannot click on <select> elements. Use dropdown_options(index={idx}) action instead."
        )));
    }
    if tag == "input" && ty == "file" {
        return Ok(validation(format!("[{idx}] takes a file: give it one with upload_file{{index: {idx}, path}}.")));
    }
    let s = session_for_node(ctx, node).await?;
    let backend = node.backend_node_id;
    let is_toggle = tag == "input" && (ty == "checkbox" || ty == "radio");
    // What is meant, before the page can move on.
    let was = ctx.state.ext::<heard::Meant>().take(backend);
    let heard = Heard::node(&s.cdp, &ctx.instance, &s.session_id, backend, was, false, false).await;
    let still = || async {
        match &heard {
            Some(h) => h.still("pressed").await.map_err(|why| BuError::browser_ltm(why.clone(), why)),
            None => Ok(()),
        }
    };
    let force = FORCE.try_with(|f| *f).unwrap_or(false);
    // Where nothing on the page is what was meant, what is there is told.
    let place = || async {
        match ready(&s, node, &heard).await {
            Err(e) if e.message().contains(LEFT) => still().await.and(Err(e)),
            other => other,
        }
    };
    let mut at = if force { None } else { Some(place().await?) };
    // One that never holds still is pressed where it was last.
    let mut restless = false;
    for _ in 0..4 {
        let Some(p) = &at else {
            cursor::approach_node(ctx, &s, backend).await;
            break;
        };
        // This passes between the move and the press below.
        cursor::approach(ctx, &s, p.x, p.y, Duration::from_secs_f64(FRAME)).await;
        s.send("Input.dispatchMouseEvent", json!({"type": "mouseMoved", "x": p.x, "y": p.y})).await?;
        sleep(FRAME).await;
        restless |= p.anew;
        match still_there(&s, p, &heard).await {
            Still::There => break,
            Still::Anew => {
                restless = true;
                break;
            }
            Still::Moved | Still::Left => {
                let now = place().await?;
                restless |= now.anew;
                let hover = json!({"type": "mouseMoved", "x": now.x, "y": now.y});
                at = Some(now);
                if restless {
                    // It would be elsewhere again by the next answer: pressed at
                    // once, and what lies there is compared at the press itself.
                    let _ = s.cdp.begin("Input.dispatchMouseEvent", hover, Some(&s.session_id));
                    break;
                }
            }
        }
    }
    let next = match &heard {
        Some(h) if is_toggle => h.next().await,
        _ => None,
    };
    let backend = next.unwrap_or(backend);
    let mut pre_checked: Option<Value> = None;
    let mut checkbox_oid: Option<String> = None;
    if is_toggle && backend != 0 {
        if let Ok(Some(oid)) = s.resolve_node(backend).await {
            if let Ok(v) = s.call_value(&oid, CHECKED_JS, &[]).await {
                pre_checked = Some(v);
            }
            checkbox_oid = Some(oid);
        }
    }
    if !restless {
        still().await?;
    }
    let Some(Place { x: cx, y: cy, .. }) = at else {
        // Asked for: a click by script, which nothing on top can stop.
        return match js_click(&s, backend, "Failed to find DOM element based on backendNodeId, maybe page content changed?").await {
            Ok(()) => Ok(None),
            Err(e) if e.message().contains("No node with given id found") => {
                Err(BuError::exception("Element with given id not found"))
            }
            Err(e) => Err(BuError::exception(format!("Failed to click element: {}", e.message()))),
        };
    };
    // A frame's element is clicked on the frame's own session, which finds it
    // wherever the frame is drawn. The page's own may just have come up over
    // a frame of another site, which would get the click in its place.
    if s.session_id == ctx.page.session_id() {
        let at = |v: f64| PyNum::Float(v);
        if let Err(e) = reach(ctx, &s.cdp, &s.session_id, &TargetArgs::default(), at(cx), at(cy), 0, 0).await {
            return Err(BuError::browser_ltm(e.message.clone(), e.message));
        }
    }
    let result: BuResult<Option<Map<String, Value>>> = async {
        let event = |kind: &str| json!({"type": kind, "x": cx, "y": cy, "button": "left", "clickCount": 1});
        // Between press and release a page that draws itself anew may put
        // another button there, and the click is none.
        let held = if restless { Duration::ZERO } else { Duration::from_secs_f64(FRAME) };
        let done = s.cdp.press_and_release(event("mousePressed"), event("mouseReleased"), held, &s.session_id, Duration::from_secs(5)).await?;
        let (answered, row) = match heard {
            Some(h) => h.taken(done).await.map(|t| (!t.unanswered, t.row)).map_err(|why| BuError::browser_ltm(why.clone(), why))?,
            None => (done, String::new()),
        };
        ctx.state.ext::<heard::Meant>().pressed(&row);
        if let (true, Some(pre), Some(oid)) = (is_toggle, pre_checked.as_ref().filter(|v| !v.is_null()), checkbox_oid.as_deref()) {
            let verify: BuResult<Value> = async {
                // One that takes a moment is waited for, never clicked again:
                // that would set it back.
                let mut post = Value::Null;
                for _ in 0..6 {
                    sleep(0.05).await;
                    post = s.call_value(oid, CHECKED_JS, &[]).await?;
                    if &post != pre {
                        break;
                    }
                }
                Ok(post)
            }
            .await;
            if let Ok(post) = verify {
                let mut m = Map::new();
                m.insert("click_x".into(), json!(cx));
                m.insert("click_y".into(), json!(cy));
                m.insert("checked".into(), post);
                m.insert("answered".into(), json!(answered));
                return Ok(Some(m));
            }
        }
        let mut m = Map::new();
        m.insert("click_x".into(), json!(cx));
        m.insert("click_y".into(), json!(cy));
        m.insert("answered".into(), json!(answered));
        Ok(Some(m))
    }
    .await;
    // The press may have gone through before the error came: a second click
    // by another way is the agent's to decide.
    let result = result.map_err(|e| match e {
        told @ BuError::Browser { .. } => told,
        e => BuError::exception(format!("Failed to click element: {}", e.message())),
    });
    // finally: refocus the agent target and release a paused debugger.
    if let Ok(Ok(page)) = tokio::time::timeout(Duration::from_secs(3), ctx.instance.focused_page()).await {
        let _ = page
            .send_timeout("Runtime.runIfWaitingForDebugger", Value::Null, Duration::from_secs(2))
            .await;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    // A button is only kept from being pressed when its press prints.
    #[test]
    fn only_a_call_of_print_opens_the_print_dialog() {
        for yes in ["window.print()", "print();return false", "show(); window . print ( )", "if(ok)print()"] {
            assert!(opens_print_dialog(yes), "{yes}");
        }
        for no in ["startSprint()", "fingerprint()", "open('blueprint')", "m.innerHTML='<button>Print…</button>'", "printReport()", "doc.print()", "print(3)", "go('/print')"] {
            assert!(!opens_print_dialog(no), "{no}");
        }
    }

    #[test]
    fn filename_helpers() {
        assert_eq!(splitext("a.pdf"), ("a", ".pdf"));
        assert_eq!(splitext(".bashrc"), (".bashrc", ""));
        assert_eq!(splitext("a.b.c"), ("a.b", ".c"));
        assert_eq!(splitext("noext"), ("noext", ""));
        assert_eq!(strip_non_word("Hello: World! (v2)-x_y"), "Hello World v2-x_y");
    }
}
