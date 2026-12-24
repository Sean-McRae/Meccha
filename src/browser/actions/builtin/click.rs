//! `click` (F §1.6, index-only variant) with `on_ClickElementEvent`,
//! `_click_element_node_impl` (occlusion check [B.1], scrollIntoView, mouse
//! sequence, JS fallbacks, checkbox verify), print-button handling (F §2.9)
//! and download detection around the click (F §2.3).

use super::dropdown;
use super::tabs::switch_tab_event;
use super::{bu_action, spec};
use crate::browser::actions::common::{
    click_description, element_by_index, handle_browser_error, not_available, page_targets, selector_index,
    session_for_node, spawn_highlight, thousands, with_event_timeout, BuError, BuResult, CdpSession,
};
use crate::browser::actions::hooks::EngineHooks;
use crate::browser::actions::js;
use crate::browser::actions::model::{Field, ParamModel, Ty};
use crate::browser::cdp::{EventFilter, EventStream};
use crate::browser::pyfmt::py_float_str;
use crate::browser::session::tab_id;
use crate::browser::traits::{ActionCtx, ActionResult, EnhancedNode, ParamKind, ParamSpec};
use base64::Engine as _;
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const PARAMS: &[ParamSpec] = &[spec("index", ParamKind::Int, false, None, "Element index from browser_state")];

/// pyris: ClickElementActionIndexOnly (schema title `ClickElementAction`)
pub fn model() -> ParamModel {
    ParamModel::type1(
        "ClickElementAction",
        vec![Field::required("index", Ty::Int).ge(1.0, "1").desc("Element index from browser_state")],
    )
}

bu_action!(Click, "click", "Click element by index.", PARAMS, false, click);

const CLICK_JS: &str = "function() { this.click(); }";
const CHECKED_JS: &str = "function() { return this.checked; }";

fn sleep(secs: f64) -> tokio::time::Sleep {
    tokio::time::sleep(Duration::from_secs_f64(secs))
}

/// pyris: Tools._detect_new_tab_opened
async fn detect_new_tab_opened(ctx: &ActionCtx, tabs_before: &HashSet<String>) -> String {
    sleep(0.05).await;
    let new_tab = page_targets(ctx).into_iter().find(|t| !tabs_before.contains(&t.target_id));
    if let Some(t) = new_tab {
        let id4 = tab_id(&t.target_id);
        // `event_result(raise_if_any=False)`: handler errors do not raise.
        let _ = switch_tab_event(ctx, Some(&t.target_id)).await;
        return format!(". Automatically switched to new tab (tab_id: {id4}).");
    }
    String::new()
}

/// pyris: Tools._click_by_index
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
        let element_desc = click_description(&s, &node).await;
        let tabs_before: HashSet<String> = page_targets(ctx).into_iter().map(|t| t.target_id).collect();
        spawn_highlight(s.clone(), node.backend_node_id);
        let metadata = with_event_timeout(
            "ClickElementEvent",
            "DefaultActionWatchdog.on_ClickElementEvent",
            15.0,
            on_click_element(ctx, &node),
        )
        .await?;
        if let Some(err) = metadata.as_ref().and_then(|m| m.get("validation_error")) {
            let msg = crate::browser::pyfmt::py_str(err);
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
        let memory = format!("Clicked {element_desc}") + &detect_new_tab_opened(ctx, &tabs_before).await;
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

/// pyris: BrowserSession.is_file_input
pub fn is_file_input(node: &EnhancedNode) -> bool {
    node.tag.eq_ignore_ascii_case("input") && node.attr("type").is_some_and(|t| t.eq_ignore_ascii_case("file"))
}

/// pyris: DefaultActionWatchdog._is_print_related_element
fn is_print_related(node: &EnhancedNode) -> bool {
    node.attr("onclick").is_some_and(|o| o.to_lowercase().contains("print"))
}

/// pyris: DefaultActionWatchdog.on_ClickElementEvent
pub async fn on_click_element(ctx: &ActionCtx, node: &EnhancedNode) -> BuResult<Option<Map<String, Value>>> {
    if ctx.instance.focused_target().is_none() {
        return Err(BuError::browser(
            "Cannot execute click: browser session is corrupted (target_id=None). Session may have crashed.",
        ));
    }
    let idx = selector_index(node);
    if is_file_input(node) {
        let mut m = Map::new();
        m.insert(
            "validation_error".into(),
            json!(format!("Index {idx} - has an element which opens file upload dialog. To upload files please use a specific function to upload files")),
        );
        return Ok(Some(m));
    }
    if is_print_related(node) {
        if let Some(m) = handle_print_button_click(ctx).await {
            return Ok(Some(m));
        }
    }
    execute_click_with_download_detection(ctx, click_element_node_impl(ctx, node)).await
}

/// Python `re.sub(r'[^\w\s-]', '', s)`.
fn strip_non_word(s: &str) -> String {
    s.chars()
        .filter(|&c| c.is_alphanumeric() || c == '_' || crate::browser::actions::registry::py_isspace(c) || c == '-')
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

/// pyris: DefaultActionWatchdog._handle_print_button_click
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
    let dir = ctx.instance.downloads_dir();
    std::fs::create_dir_all(&dir).ok()?;
    let path = dedupe_path(&dir, &filename);
    std::fs::write(&path, &bytes).ok()?;
    let path_s = path.display().to_string();
    // FileDownloadedEvent -> BrowserSession.on_FileDownloadedEvent.
    ctx.state.ext::<EngineHooks>().record_download(&path_s);
    let mut m = Map::new();
    m.insert("pdf_generated".into(), json!(true));
    m.insert("path".into(), json!(path_s));
    Some(m)
}

// ---------------------------------------------------------------------------
// Download detection

#[derive(Default)]
struct DownloadState {
    guid: Option<String>,
    suggested_filename: String,
    started: bool,
    completed: bool,
    last_update: Option<Instant>,
    received: u64,
    total: u64,
    state: String,
    info: Map<String, Value>,
}

/// browser-use `_sanitize_download_filename`.
pub fn sanitize_download_filename(name: &str) -> String {
    let s = name.replace('\0', "").replace('\\', "/");
    let last = s.rsplit('/').next().unwrap_or("").to_string();
    if last.is_empty() || last == "." || last == ".." {
        "download".into()
    } else {
        last
    }
}

fn dir_names(dir: &Path) -> HashSet<String> {
    std::fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .filter(|e| e.path().is_file())
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| !n.starts_with('.'))
                .collect()
        })
        .unwrap_or_default()
}

/// The DownloadsWatchdog's view of one CDP download event, fed into the
/// click's start/progress/complete callbacks.
fn on_download_event(ctx: &ActionCtx, st: &mut DownloadState, ev: &crate::browser::cdp::Event, snapshot: &mut HashSet<String>) {
    let p = &ev.params;
    let guid = p.get("guid").and_then(Value::as_str).unwrap_or_default().to_string();
    match ev.method.as_str() {
        "Browser.downloadWillBegin" => {
            st.guid = Some(guid);
            st.suggested_filename = sanitize_download_filename(
                p.get("suggestedFilename").and_then(Value::as_str).filter(|s| !s.is_empty()).unwrap_or("download"),
            );
            st.started = true;
        }
        "Browser.downloadProgress" => {
            if st.guid.as_deref().is_some_and(|g| !g.is_empty() && g != guid) {
                return;
            }
            st.last_update = Some(Instant::now());
            st.received = p.get("receivedBytes").and_then(Value::as_f64).unwrap_or(0.0) as u64;
            st.total = p.get("totalBytes").and_then(Value::as_f64).unwrap_or(0.0) as u64;
            st.state = p.get("state").and_then(Value::as_str).unwrap_or_default().to_string();
            if st.state != "completed" {
                return;
            }
            let dir = ctx.instance.downloads_dir();
            let found = match p.get("filePath").and_then(Value::as_str).filter(|f| !f.is_empty()) {
                Some(fp) => Some(PathBuf::from(fp)),
                None => {
                    let mut hit = None;
                    if let Ok(rd) = std::fs::read_dir(&dir) {
                        for e in rd.flatten() {
                            let name = e.file_name().to_string_lossy().into_owned();
                            let path = e.path();
                            if path.is_file()
                                && !name.starts_with('.')
                                && !snapshot.contains(&name)
                                && path.metadata().map(|m| m.len() > 4).unwrap_or(false)
                            {
                                snapshot.insert(name);
                                hit = Some(path);
                                break;
                            }
                        }
                    }
                    hit
                }
            };
            // pyris: DownloadsWatchdog._track_download
            if let Some(path) = found.filter(|p| p.exists()) {
                let size = path.metadata().map(|m| m.len()).unwrap_or(0);
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let ext = path
                    .extension()
                    .map(|e| e.to_string_lossy().to_lowercase())
                    .filter(|e| !e.is_empty());
                let path_s = path.display().to_string();
                st.info = Map::new();
                st.info.insert("path".into(), json!(path_s));
                st.info.insert("file_name".into(), json!(name));
                st.info.insert("file_size".into(), json!(size));
                st.info.insert("file_type".into(), ext.map(Value::String).unwrap_or(Value::Null));
                st.info.insert("mime_type".into(), Value::Null);
                st.completed = true;
                ctx.state.ext::<EngineHooks>().record_download(&path_s);
            }
        }
        _ => {}
    }
}

async fn pump(
    ctx: &ActionCtx,
    stream: &mut EventStream,
    st: &mut DownloadState,
    snapshot: &mut HashSet<String>,
    timeout: Duration,
    done: fn(&DownloadState) -> bool,
) -> bool {
    let deadline = tokio::time::Instant::now() + timeout;
    while !done(st) {
        match tokio::time::timeout_at(deadline, stream.recv()).await {
            Ok(Some(ev)) => on_download_event(ctx, st, &ev, snapshot),
            Ok(None) => return false,
            Err(_) => return done(st),
        }
    }
    true
}

/// pyris: DefaultActionWatchdog._execute_click_with_download_detection
async fn execute_click_with_download_detection<F>(ctx: &ActionCtx, click: F) -> BuResult<Option<Map<String, Value>>>
where
    F: std::future::Future<Output = BuResult<Option<Map<String, Value>>>>,
{
    const START_TIMEOUT: f64 = 0.5;
    const COMPLETE_TIMEOUT: f64 = 30.0;
    let mut stream = ctx
        .instance
        .cdp()
        .subscribe(EventFilter::methods(["Browser.downloadWillBegin", "Browser.downloadProgress"]));
    let mut snapshot = ctx.state.ext::<EngineHooks>().downloads_snapshot(&ctx.instance.downloads_dir(), dir_names);
    let mut metadata = click.await?;
    if metadata.as_ref().is_some_and(|m| m.contains_key("validation_error")) {
        return Ok(metadata);
    }
    let mut st = DownloadState::default();
    let started = pump(ctx, &mut stream, &mut st, &mut snapshot, Duration::from_secs_f64(START_TIMEOUT), |s| s.started).await;
    if started {
        let completed =
            pump(ctx, &mut stream, &mut st, &mut snapshot, Duration::from_secs_f64(COMPLETE_TIMEOUT), |s| s.completed).await;
        let m = metadata.get_or_insert_with(Map::new);
        if completed {
            m.insert("download".into(), Value::Object(st.info.clone()));
        } else {
            let filename = if st.suggested_filename.is_empty() { "unknown".to_string() } else { st.suggested_filename.clone() };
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
    ctx.state.ext::<EngineHooks>().store_downloads_snapshot(snapshot);
    Ok(metadata)
}

// ---------------------------------------------------------------------------
// The click itself

/// pyris: DefaultActionWatchdog._check_element_occlusion
pub async fn check_element_occlusion(s: &CdpSession, backend_node_id: i64, x: f64, y: f64) -> bool {
    let r: BuResult<bool> = async {
        let Some(oid) = s.resolve_node(backend_node_id).await? else {
            return Ok(true);
        };
        let r = s.call_on(&oid, js::OCCLUSION_CHECK, &[json!(x), json!(y)], true).await?;
        let Some(v) = r.pointer("/result/value") else {
            return Ok(true);
        };
        Ok(!v.get("isClickable").is_some_and(crate::browser::pyfmt::truthy))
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
    s.send("Runtime.callFunctionOn", json!({"functionDeclaration": CLICK_JS, "objectId": oid}))
        .await?;
    Ok(())
}

/// pyris: DefaultActionWatchdog._click_element_node_impl
pub async fn click_element_node_impl(ctx: &ActionCtx, node: &EnhancedNode) -> BuResult<Option<Map<String, Value>>> {
    let r = click_element_inner(ctx, node).await;
    match r {
        Err(e @ BuError::Browser { .. }) => Err(e),
        Err(e) => {
            let idx = selector_index(node);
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
    let idx = selector_index(node);
    if tag == "select" {
        return Ok(validation(format!(
            "Cannot click on <select> elements. Use dropdown_options(index={idx}) action instead."
        )));
    }
    if tag == "input" && ty == "file" {
        return Ok(validation(format!("Cannot click on file input element (index={idx}). File uploads must be handled using upload_file_to_element action.")));
    }
    let s = session_for_node(ctx, node).await?;
    let backend = node.backend_node_id;
    let is_toggle = tag == "input" && (ty == "checkbox" || ty == "radio");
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
    let m = s.send("Page.getLayoutMetrics", Value::Null).await?;
    let vw = m
        .pointer("/layoutViewport/clientWidth")
        .and_then(Value::as_f64)
        .ok_or_else(|| BuError::py("KeyError", "'layoutViewport'"))?;
    let vh = m
        .pointer("/layoutViewport/clientHeight")
        .and_then(Value::as_f64)
        .ok_or_else(|| BuError::py("KeyError", "'layoutViewport'"))?;
    if s.send("DOM.scrollIntoViewIfNeeded", json!({"backendNodeId": backend})).await.is_ok() {
        sleep(0.05).await;
    }
    let rect = crate::browser::actions::common::element_coordinates(&s, backend).await;
    let Some(rect) = rect else {
        let r = async {
            js_click(&s, backend, "Failed to find DOM element based on backendNodeId, maybe page content changed?").await?;
            sleep(0.05).await;
            Ok::<(), BuError>(())
        }
        .await;
        return match r {
            Ok(()) => Ok(None),
            Err(e) if e.message().contains("No node with given id found") => {
                Err(BuError::exception("Element with given id not found"))
            }
            Err(e) => Err(BuError::exception(format!("Failed to click element: {}", e.message()))),
        };
    };
    let (x, y, w, h) = (rect.x, rect.y, rect.width, rect.height);
    let quad = [x, y, x + w, y, x + w, y + h, x, y + h];
    // Best visible quad (one quad here, as in browser-use).
    let xs = [quad[0], quad[2], quad[4], quad[6]];
    let ys = [quad[1], quad[3], quad[5], quad[7]];
    let cx = xs.iter().sum::<f64>() / 4.0;
    let cy = ys.iter().sum::<f64>() / 4.0;
    let cx = 0f64.max((vw - 1.0).min(cx));
    let cy = 0f64.max((vh - 1.0).min(cy));
    if check_element_occlusion(&s, backend, cx, cy).await {
        let r = async {
            js_click(&s, backend, "Failed to find DOM element based on backendNodeId").await?;
            sleep(0.05).await;
            Ok::<(), BuError>(())
        }
        .await;
        return match r {
            Ok(()) => Ok(None),
            Err(e) => Err(BuError::exception(format!("Failed to click occluded element: {}", e.message()))),
        };
    }
    let result: BuResult<Option<Map<String, Value>>> = async {
        s.send("Input.dispatchMouseEvent", json!({"type": "mouseMoved", "x": cx, "y": cy})).await?;
        sleep(0.05).await;
        match s
            .send_timeout(
                "Input.dispatchMouseEvent",
                json!({"type": "mousePressed", "x": cx, "y": cy, "button": "left", "clickCount": 1}),
                3.0,
            )
            .await
        {
            Ok(_) => sleep(0.08).await,
            Err(e) if e.is_timeout() => {}
            Err(e) => return Err(e.into()),
        }
        match s
            .send_timeout(
                "Input.dispatchMouseEvent",
                json!({"type": "mouseReleased", "x": cx, "y": cy, "button": "left", "clickCount": 1}),
                5.0,
            )
            .await
        {
            Ok(_) => {}
            Err(e) if e.is_timeout() => {}
            Err(e) => return Err(e.into()),
        }
        if let (true, Some(pre), Some(oid)) = (is_toggle, pre_checked.as_ref().filter(|v| !v.is_null()), checkbox_oid.as_deref()) {
            let verify: BuResult<Value> = async {
                sleep(0.05).await;
                let mut post = s.call_value(oid, CHECKED_JS, &[]).await?;
                if &post == pre {
                    s.send("Runtime.callFunctionOn", json!({"functionDeclaration": CLICK_JS, "objectId": oid}))
                        .await?;
                    sleep(0.05).await;
                    post = s.call_value(oid, CHECKED_JS, &[]).await?;
                }
                Ok(post)
            }
            .await;
            if let Ok(post) = verify {
                let mut m = Map::new();
                m.insert("click_x".into(), json!(cx));
                m.insert("click_y".into(), json!(cy));
                m.insert("checked".into(), post);
                return Ok(Some(m));
            }
        }
        let mut m = Map::new();
        m.insert("click_x".into(), json!(cx));
        m.insert("click_y".into(), json!(cy));
        Ok(Some(m))
    }
    .await;
    let result = match result {
        Ok(m) => Ok(m),
        Err(e) => {
            let fallback = async {
                js_click(&s, backend, "Failed to find DOM element based on backendNodeId, maybe page content changed?").await?;
                sleep(0.1).await;
                Ok::<(), BuError>(())
            }
            .await;
            match fallback {
                Ok(()) => Ok(None),
                Err(_) => Err(BuError::exception(format!("Failed to click element: {}", e.message()))),
            }
        }
    };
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

    #[test]
    fn filename_helpers() {
        assert_eq!(splitext("a.pdf"), ("a", ".pdf"));
        assert_eq!(splitext(".bashrc"), (".bashrc", ""));
        assert_eq!(splitext("a.b.c"), ("a.b", ".c"));
        assert_eq!(splitext("noext"), ("noext", ""));
        assert_eq!(strip_non_word("Hello: World! (v2)-x_y"), "Hello World v2-x_y");
        assert_eq!(sanitize_download_filename("a\\b/c.txt"), "c.txt");
        assert_eq!(sanitize_download_filename(".."), "download");
        assert_eq!(sanitize_download_filename("x/"), "download");
    }
}
