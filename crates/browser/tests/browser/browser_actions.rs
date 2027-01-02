//! The engine actions against real headless Chromium and a local fixture
//! server (tests/fixtures/browser). Mirrors the contract's test_action_list,
//! test_param_coercion, test_errors, test_extract_action,
//! test_click_disabled_ack (engine side), test_save_as_pdf, test_upload,
//! test_downloads (click side) and test_act_no_change_signal (engine side),
//! plus direct coverage of every built-in. Element lookup uses a small
//! selector-based `IndexSource` (index = backend node id, as the engine's).
//! Every Chrome test skips with a printed reason when no Chrome is found;
//! nothing here talks to anything but 127.0.0.1.

use crate::chrome;
use meccha_browser::actions::Registry;
use meccha_browser::daemon_state::DaemonState;
use meccha_browser::net;
use meccha_browser::traits::{
    ActionCtx, ActionError, ActionResult, EnhancedNode, IndexError, IndexSource, SyntheticEntry,
};
use meccha_browser::{Browser, BrowserEvent, LaunchConfig, Page};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

fn config(chrome: &Path, data: &Path) -> LaunchConfig {
    LaunchConfig {
        chrome_path: Some(chrome.to_path_buf()),
        headless: Some(true),
        data_dir: data.to_path_buf(),
        extensions: false,
        ..LaunchConfig::default()
    }
}

fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/browser")
}

/// Static files from tests/fixtures/browser, one task per connection.
async fn fixture_server() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let dir = fixtures_dir();
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                return;
            };
            let dir = dir.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 8192];
                let mut got = Vec::new();
                loop {
                    let n = match sock.read(&mut buf).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => n,
                    };
                    got.extend_from_slice(&buf[..n]);
                    if got.windows(4).any(|w| w == b"\r\n\r\n") {
                        break;
                    }
                }
                let head = String::from_utf8_lossy(&got).to_string();
                let path = head.split_whitespace().nth(1).unwrap_or("/").to_string();
                let path = path.split('?').next().unwrap_or("/").trim_start_matches('/').to_string();
                let file = dir.join(&path);
                let (status, ctype, body) = match (path.contains(".."), std::fs::read(&file)) {
                    (false, Ok(b)) => {
                        let ctype = if path.ends_with(".json") {
                            "application/json"
                        } else {
                            "text/html; charset=utf-8"
                        };
                        ("200 OK", ctype, b)
                    }
                    _ => ("404 Not Found", "text/plain", b"nope".to_vec()),
                };
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = sock.write_all(head.as_bytes()).await;
                let _ = sock.write_all(&body).await;
                let _ = sock.shutdown().await;
            });
        }
    });
    format!("http://127.0.0.1:{}", addr.port())
}

/// A minimal engine index: CSS selector -> node, keyed by backend node id.
#[derive(Default)]
struct SelectorIndex {
    nodes: Mutex<BTreeMap<u64, EnhancedNode>>,
}

impl IndexSource for SelectorIndex {
    fn engine_node(&self, index: u64) -> Result<EnhancedNode, IndexError> {
        self.nodes
            .lock()
            .unwrap()
            .get(&index)
            .cloned()
            .ok_or(IndexError::NotAvailable(index))
    }
    fn synthetic(&self, _index: u64) -> Option<SyntheticEntry> {
        None
    }
    fn engine_items(&self) -> Vec<(u64, EnhancedNode)> {
        self.nodes.lock().unwrap().iter().map(|(k, v)| (*k, v.clone())).collect()
    }
}

impl SelectorIndex {
    /// Index the element `selector` matches on `page`; returns its index.
    async fn index(&self, page: &Page, selector: &str) -> u64 {
        let expr = format!("document.querySelector({})", serde_json::to_string(selector).unwrap());
        let r = page.send("Runtime.evaluate", json!({"expression": expr})).await.unwrap();
        let oid = r
            .pointer("/result/objectId")
            .and_then(Value::as_str)
            .unwrap_or_else(|| panic!("no element for {selector}: {r}"))
            .to_string();
        let d = page.send("DOM.describeNode", json!({"objectId": oid})).await.unwrap();
        let n = &d["node"];
        let attrs = n["attributes"].as_array().cloned().unwrap_or_default();
        let rect = page
            .send(
                "Runtime.callFunctionOn",
                json!({"objectId": oid, "returnByValue": true,
                       "functionDeclaration": "function() { const r = this.getBoundingClientRect(); return [r.x + scrollX, r.y + scrollY, r.width, r.height]; }"}),
            )
            .await
            .unwrap();
        let pos: Vec<f64> = rect["result"]["value"]
            .as_array()
            .map(|a| a.iter().filter_map(Value::as_f64).collect())
            .unwrap_or_default();
        let node = EnhancedNode {
            node_id: n["nodeId"].as_i64().unwrap_or(0),
            backend_node_id: n["backendNodeId"].as_i64().unwrap(),
            node_type: 1,
            tag: n["nodeName"].as_str().unwrap().to_lowercase(),
            attributes: attrs
                .chunks(2)
                .map(|p| (p[0].as_str().unwrap().to_string(), p[1].as_str().unwrap().to_string()))
                .collect(),
            absolute_position: (pos.len() == 4).then(|| [pos[0], pos[1], pos[2], pos[3]]),
            is_visible: Some(true),
            ..Default::default()
        };
        let idx = node.backend_node_id as u64;
        self.nodes.lock().unwrap().insert(idx, node);
        idx
    }
}

struct Env {
    _data: tempfile::TempDir,
    data_dir: PathBuf,
    base: String,
    browser: Arc<Browser>,
    reg: Registry,
    index: Arc<SelectorIndex>,
    ctx: ActionCtx,
}

impl Env {
    async fn new(chrome: &Path) -> Env {
        Env::start(chrome, false).await
    }

    /// A session as `/start` opens it: the net package's watchdogs (and, with `har`,
    /// HAR recording to `<data>/session.har`, the contract's default).
    async fn start(chrome: &Path, har: bool) -> Env {
        let data = tempfile::tempdir().unwrap();
        let data_dir = data.path().to_path_buf();
        let base = fixture_server().await;
        let browser = Browser::new(config(chrome, &data_dir));
        let page = browser.first_page().await.unwrap();
        let instance = page.instance().clone();
        let state = DaemonState::new(browser.clone());
        let har_path = data_dir.join("session.har").display().to_string();
        net::on_session_start(&state, &instance, har.then_some(har_path.as_str())).await;
        let index = Arc::new(SelectorIndex::default());
        let ctx = ActionCtx {
            instance,
            page,
            file_system_dir: state.paths.fs_dir.join("browseruse_agent_data"),
            state,
            index: index.clone(),
            dispatch: None,
            available_file_paths: Vec::new(),
        };
        Env {
            _data: data,
            data_dir,
            base,
            browser,
            reg: Registry::browser_engine(),
            index,
            ctx,
        }
    }

    async fn act(&self, name: &str, params: Value) -> Result<ActionResult, ActionError> {
        let p = params.as_object().cloned().unwrap_or_default();
        let p = self.reg.coerce_params(name, &p);
        self.reg.execute_action(name, p, &self.ctx).await
    }

    async fn ok(&self, name: &str, params: Value) -> ActionResult {
        match self.act(name, params.clone()).await {
            Ok(r) => r,
            Err(e) => panic!("{name} {params} failed: {e}"),
        }
    }

    async fn focused(&self) -> Page {
        self.ctx.instance.focused_page().await.unwrap()
    }

    async fn js(&self, expr: &str) -> Value {
        self.focused().await.evaluate(expr).await.unwrap()
    }

    async fn idx(&self, selector: &str) -> u64 {
        let page = self.focused().await;
        self.index.index(&page, selector).await
    }

    async fn goto(&self, path: &str) -> String {
        let url = format!("{}/{path}", self.base);
        let r = self.ok("navigate", json!({"url": url})).await;
        assert_eq!(r.long_term_memory.as_deref(), Some(format!("Navigated to {url}").as_str()), "{r:?}");
        url
    }

    /// `browser_session.downloaded_files`.
    fn downloaded_files(&self) -> Vec<String> {
        net::session_net(&self.ctx.state).unwrap().downloads.downloaded_files()
    }

    async fn shutdown(self) {
        net::on_session_stop(&self.ctx.state).await;
        self.browser.shutdown().await.unwrap();
    }
}

/// The page title browser-use reads (`SessionManager` target title): Chrome
/// sends `Target.targetInfoChanged` at commit, when the title is still
/// `host:port/path`, and not again when the document sets its title; then
/// `re.sub(r'[^\w\s-]', '', title)`.
fn stale_title_stem(base: &str, path: &str) -> String {
    format!("{}/{path}", base.trim_start_matches("http://"))
        .chars()
        .filter(|c| c.is_alphanumeric() || *c == '_' || *c == '-' || c.is_whitespace())
        .collect()
}

fn content(r: &ActionResult) -> &str {
    r.extracted_content.as_deref().unwrap_or("")
}

// ---------------------------------------------------------------------------
// No Chrome needed

/// test_action_list / test_extract_action (advertising side) / _action_docs.
#[test]
fn action_list_docs_and_coercion() {
    let reg = Registry::browser_engine();
    let names = reg.names();
    assert_eq!(
        names,
        [
            "done", "search", "navigate", "go_back", "wait", "click", "input", "upload_file", "switch", "close",
            "search_page", "find_elements", "scroll", "send_keys", "find_text", "screenshot", "save_as_pdf",
            "dropdown_options", "select_dropdown", "write_file", "replace_file", "read_file", "evaluate",
        ]
    );
    assert!(!names.iter().any(|n| n == "extract"));
    let full = Registry::browser_use(&[]);
    assert_eq!(full.names().len(), 24);
    assert_eq!(full.names()[10], "extract");

    let docs = reg.action_docs();
    assert_eq!(docs["click"], json!({"description": "Click element by index.", "params": ["index", "force"]}));
    assert_eq!(docs["input"]["params"], json!(["index", "text", "clear"]));
    assert_eq!(docs["search"]["description"], json!(""));
    assert_eq!(docs["wait"]["params"], json!(["seconds"]));
    assert_eq!(
        docs["save_as_pdf"]["params"],
        json!(["file_name", "print_background", "landscape", "scale", "paper_format", "display_header_footer", "header_template", "footer_template"])
    );
    assert_eq!(docs["write_file"]["params"], json!(["file_name", "content", "append", "trailing_newline", "leading_newline"]));
    assert_eq!(docs["go_back"]["params"], json!(["description"]));
    assert!(reg.get("navigate").unwrap().terminates_sequence);
    assert!(reg.get("evaluate").unwrap().terminates_sequence);
    assert!(!reg.get("click").unwrap().terminates_sequence);

    // test_param_coercion: exact floats for int-only fields round half-even.
    let p = json!({"index": 632.5}).as_object().unwrap().clone();
    assert_eq!(reg.coerce_params("click", &p)["index"], json!(632));
    let p = json!({"index": 633.5, "pages": 2.5}).as_object().unwrap().clone();
    let c = reg.coerce_params("scroll", &p);
    assert_eq!(c["index"], json!(634));
    assert_eq!(c["pages"], json!(2.5));
}

// ---------------------------------------------------------------------------
// Real Chrome

/// Registry errors, navigation, tabs, scrolling, keys, page search, wait,
/// go_back, security bounce and the evaluate built-in.
#[tokio::test]
async fn navigation_tabs_scroll_keys_and_search() {
    let Some(chrome) = chrome() else { return };
    let env = Env::new(&chrome).await;
    let url = env.goto("wp2_actions.html").await;
    let r = env.ok("navigate", json!({"url": url})).await;
    assert_eq!(content(&r), format!("\u{1f517} Navigated to {url}"));

    // test_extract_action: excluded, so an honest "not found".
    let e = env.act("extract", json!({"query": "x"})).await.unwrap_err();
    assert_eq!(e.to_string(), "ValueError: Action extract not found");
    assert!(!e.to_string().contains("page_extraction_llm"));
    // A plain browser-use registry keeps it and fails without an LLM.
    let full = Registry::browser_use(&[]);
    let e = full
        .execute_action("extract", json!({"query": "x"}).as_object().unwrap().clone(), &env.ctx)
        .await
        .unwrap_err();
    assert_eq!(e.to_string(), "RuntimeError: Action extract requires page_extraction_llm but none provided.");

    // test_param_coercion / test_act_no_change_signal: invalid params are an
    // error that says in one line what is wrong and what the action takes.
    let e = env.act("click", json!({"index": "not-an-int"})).await.unwrap_err().to_string();
    assert!(e.starts_with("RuntimeError: Invalid parameters for click: index: Input should be a valid integer, unable to parse string as an integer, got 'not-an-int'. click takes: "), "{e}");
    assert!(!e.contains('\n') && !e.contains("pydantic"), "{e}");
    let e = env.act("click", json!({"index": 0})).await.unwrap_err().to_string();
    assert!(e.contains("index: Input should be greater than or equal to 1, got 0. "), "{e}");
    let e = env.act("switch", json!({"tab_id": "abc"})).await.unwrap_err().to_string();
    assert!(e.contains("tab_id: String should have at least 4 characters, got 'abc'. "), "{e}");
    let e = env.act("wait", json!({"seconds": 1, "x": 2})).await.unwrap_err().to_string();
    assert_eq!(e, "RuntimeError: Invalid parameters for wait: x: not one of its parameters. wait takes: seconds, optional");

    // test_act_no_change_signal (engine side): identical results repeat;
    // a throw has no extracted_content.
    let a = env.ok("evaluate", json!({"code": "document.title"})).await;
    let b = env.ok("evaluate", json!({"code": "document.title"})).await;
    assert_eq!(content(&a), "the actions package Actions: fixture");
    assert_eq!(a.extracted_content, b.extracted_content);
    let t = env.ok("evaluate", json!({"code": "thisIsNotDefinedAnywhere123()"})).await;
    assert!(t.extracted_content.is_none(), "{t:?}");
    assert!(t.error.as_deref().unwrap().starts_with("JavaScript Execution Failed:\nJavaScript execution error: Uncaught"), "{t:?}");
    let v = env.ok("evaluate", json!({"code": "({a: [1, true, null], b: 'x'})"})).await;
    assert_eq!(content(&v), "{\"a\": [1, true, null], \"b\": \"x\"}");

    // scroll: one page = the viewport height; fractional pages; an element.
    let r = env.ok("scroll", json!({})).await;
    let vh = env.js("innerHeight").await.as_i64().unwrap();
    assert_eq!(content(&r), format!("\u{1f50d} Scrolled down {vh}px"));
    assert_eq!(r.long_term_memory.as_deref(), Some(format!("Scrolled down {vh}px").as_str()));
    assert!(env.js("scrollY").await.as_f64().unwrap() > 0.0);
    let r = env.ok("scroll", json!({"down": false, "pages": 0.5})).await;
    assert_eq!(r.long_term_memory.as_deref(), Some("Scrolled up 0.5 pages"));
    let r = env.ok("scroll", json!({"pages": 2.5})).await;
    assert_eq!(r.long_term_memory.as_deref(), Some("Scrolled down 2.5 pages"));
    env.js("scrollTo(0, 0)").await;
    let sc = env.idx("#scroller").await;
    let r = env.ok("scroll", json!({"index": sc})).await;
    assert_eq!(r.long_term_memory.as_deref(), Some(format!("Scrolled down element {sc} {vh}px").as_str()));
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(env.js("document.getElementById('scroller').scrollTop").await.as_f64().unwrap() > 0.0);
    let r = env.ok("scroll", json!({"index": 99999})).await;
    assert_eq!(r.error.as_deref(), Some("Element index 99999 not found in browser state"));

    // find_text.
    let r = env.ok("find_text", json!({"text": "the needle paragraph"})).await;
    assert_eq!(content(&r), "Scrolled to text: the needle paragraph");
    let top = env.js("document.getElementById('far').getBoundingClientRect().top").await.as_f64().unwrap();
    assert!(top >= 0.0 && top < vh as f64, "{top}");
    let r = env.ok("find_text", json!({"text": "zz-not-here-zz"})).await;
    assert_eq!(content(&r), "Text 'zz-not-here-zz' not found or not visible on page");
    assert_eq!(r.long_term_memory.as_deref(), Some("Tried scrolling to text 'zz-not-here-zz' but it was not found"));

    // send_keys: special key, combination, text.
    env.js("window.__keys = []").await;
    let r = env.ok("send_keys", json!({"keys": "Escape"})).await;
    assert_eq!(content(&r), "Sent keys: Escape");
    env.ok("send_keys", json!({"keys": "Control+a"})).await;
    env.ok("send_keys", json!({"keys": "hI"})).await;
    let keys = env.js("window.__keys.join(',')").await;
    assert_eq!(
        keys,
        json!("Escape:Escape:true,Control:ControlLeft:true,a:KeyA:true,h:KeyH:true,i:KeyI:true")
    );

    // search_page / find_elements.
    let r = env.ok("search_page", json!({"pattern": "needle"})).await;
    assert!(content(&r).starts_with("Found 1 match for \"needle\" on page:\n\n[1] "), "{r:?}");
    assert_eq!(r.long_term_memory.as_deref(), Some("Searched page for \"needle\": 1 match found."));
    let r = env.ok("search_page", json!({"pattern": "(", "regex": true})).await;
    assert!(r.error.as_deref().unwrap().starts_with("search_page: "), "{r:?}");
    let r = env.ok("find_elements", json!({"selector": "select option", "attributes": ["value"]})).await;
    assert_eq!(
        content(&r),
        "Found 2 elements matching \"select option\":\n\n[0] <option> \"Alpha\" {value=\"a\"} (0 children)\n[1] <option> \"Beta\" {value=\"b\"} (0 children)"
    );
    assert_eq!(r.long_term_memory.as_deref(), Some("Found 2 elements matching \"select option\"."));

    // wait: the seconds asked (browser-use takes one off, so a wait of one
    // second was no wait).
    let t0 = std::time::Instant::now();
    let r = env.ok("wait", json!({"seconds": 1})).await;
    assert_eq!(content(&r), "Waited for 1 seconds");
    assert!(t0.elapsed() >= Duration::from_secs(1));

    // Tabs: open, switch back, close, close an unknown id.
    let first = env.ctx.instance.focused_target().unwrap();
    let r = env.ok("navigate", json!({"url": format!("{}/normal.html", env.base), "new_tab": true})).await;
    assert_eq!(content(&r), format!("\u{1f517}  Opened new tab with url {}/normal.html", env.base));
    let second = env.ctx.instance.focused_target().unwrap();
    assert_ne!(first, second);
    let first4 = &first[first.len() - 4..];
    let second4 = &second[second.len() - 4..];
    let r = env.ok("switch", json!({"tab_id": first4})).await;
    assert_eq!(content(&r), format!("Switched to tab #{first4}"));
    assert_eq!(env.ctx.instance.focused_target().unwrap(), first);
    let r = env.ok("close", json!({"tab_id": second4})).await;
    assert_eq!(content(&r), format!("Closed tab #{second4}"));
    let r = env.ok("close", json!({"tab_id": "zzzz"})).await;
    assert_eq!(content(&r), "Tab #zzzz closed (was already closed or invalid)");
    let e = env.act("switch", json!({"tab_id": "zzzz"})).await.unwrap_err();
    assert_eq!(e.to_string(), "BrowserError: Failed to switch to tab #zzzz: No TargetID found ending in tab_id=...zzzz");

    // go_back.
    let a = env.goto("normal.html").await;
    env.goto("upload.html").await;
    let r = env.ok("go_back", json!({})).await;
    assert_eq!(content(&r), "Navigated back");
    assert_eq!(env.focused().await.url().await.unwrap(), a);

    // Navigation failures and the security bounce.
    let r = env.ok("navigate", json!({"url": "http://127.0.0.1:1/"})).await;
    assert_eq!(r.error.as_deref(), Some("Navigation failed - site unavailable: http://127.0.0.1:1/"));
    let r = env.ok("navigate", json!({"url": "file:///etc/hostname"})).await;
    assert_eq!(
        r.error.as_deref(),
        Some("Navigation failed: only files in the working folder and the scratch folder open in the browser")
    );
    assert!(!env.focused().await.url().await.unwrap().starts_with("file:"), "the page never went there");
    let r = env.ok("search", json!({"query": "x", "engine": "yahoo"})).await;
    assert_eq!(r.error.as_deref(), Some("Unsupported search engine: yahoo. Options: duckduckgo, google, bing"));

    env.shutdown().await;
}

/// click (description, checkbox verify, occlusion fallback, select
/// shortcut, new tab, disabled, print), input, dropdowns, upload,
/// downloads.
#[tokio::test]
async fn click_input_dropdown_upload_download() {
    let Some(chrome) = chrome() else { return };
    let mut env = Env::new(&chrome).await;
    env.goto("wp2_actions.html").await;

    // test_errors: a stale index is reported, not raised.
    let r = env.ok("click", json!({"index": 99999})).await;
    assert_eq!(
        content(&r),
        "Element index 99999 not available - page may have changed. Try refreshing browser state."
    );
    let r = env.ok("input", json!({"index": 99999, "text": "hello"})).await;
    assert!(content(&r).contains("99999") && content(&r).contains("not available"), "{r:?}");

    // input: type, append, reformatting note, direct value, contenteditable.
    let name = env.idx("#name").await;
    let r = env.ok("input", json!({"index": name, "text": "hello"})).await;
    assert_eq!(content(&r), "Typed 'hello'");
    assert_eq!(r.long_term_memory.as_deref(), Some("Typed 'hello'"));
    let meta = r.metadata.clone().unwrap();
    assert!(meta.get("input_x").is_some() && meta.get("actual_value").is_none(), "{meta}");
    env.ok("input", json!({"index": name, "text": " world", "clear": false})).await;
    assert_eq!(env.js("document.getElementById('name').value").await, json!("hello world"));
    env.ok("input", json!({"index": name, "text": "again"})).await;
    assert_eq!(env.js("document.getElementById('name').value").await, json!("again"));
    let r = env.ok("input", json!({"index": name, "text": ""})).await;
    assert_eq!(content(&r), "Typed ''");
    assert_eq!(env.js("document.getElementById('name').value").await, json!(""));
    let mask = env.idx("#mask").await;
    let r = env.ok("input", json!({"index": mask, "text": "123"})).await;
    assert_eq!(
        content(&r),
        "Typed '123'\n\u{26a0}\u{fe0f} Note: the field's actual value '+123' differs from typed text '123'. The page may have reformatted or autocompleted your input."
    );
    let date = env.idx("#date").await;
    env.ok("input", json!({"index": date, "text": "2024-01-02"})).await;
    assert_eq!(env.js("document.getElementById('date').value").await, json!("2024-01-02"));
    let ce = env.idx("#ce").await;
    env.ok("input", json!({"index": ce, "text": "abc"})).await;
    assert_eq!(env.js("document.getElementById('ce').textContent").await, json!("abc"));

    // Dropdowns: click on a <select> returns its options.
    let sel = env.idx("#sel").await;
    let expected = format!(
        "Found select dropdown (Index: {sel}, Type: select, ID: sel, Name: ):\n0: text=\"Alpha\", value=\"a\" (selected)\n1: text=\"Beta\", value=\"b\"\n\nUse the exact text or value string (without quotes) in select_dropdown(index={sel}, text=...)"
    );
    let r = env.ok("click", json!({"index": sel})).await;
    assert_eq!(content(&r), expected);
    assert_eq!(r.long_term_memory.as_deref(), Some(format!("Got dropdown options for index {sel}").as_str()));
    let r = env.ok("dropdown_options", json!({"index": sel})).await;
    assert_eq!(content(&r), expected);
    let r = env.ok("select_dropdown", json!({"index": sel, "text": "Beta"})).await;
    assert_eq!(
        r.long_term_memory.as_deref(),
        Some(format!("Selected dropdown option 'Beta' at index {sel}").as_str())
    );
    assert_eq!(env.js("document.getElementById('sel').value").await, json!("b"));
    let r = env.ok("select_dropdown", json!({"index": sel, "text": "Gamma"})).await;
    assert_eq!(content(&r), "Available dropdown options  are:\n- Alpha\n- Beta");
    assert_eq!(
        r.long_term_memory.as_deref(),
        Some("Couldn't select the dropdown option as 'Gamma' is not one of the available options.")
    );
    let name_idx = env.idx("#name").await;
    let e = env.act("dropdown_options", json!({"index": name_idx})).await.unwrap_err().to_string();
    assert!(e.starts_with("BrowserError: Element and its children (depth 4) are not recognizable dropdown types (tag: INPUT"), "{e}");

    // Checkbox: description before the click, checked state after.
    let cb = env.idx("#cb").await;
    let r = env.ok("click", json!({"index": cb})).await;
    assert_eq!(content(&r), "Clicked input type=checkbox checkbox-state=unchecked id=cb");
    let meta = r.metadata.clone().unwrap();
    assert_eq!(meta["checked"], json!(true), "{meta}");
    assert!(meta["click_x"].is_number() && meta["click_y"].is_number());
    let r = env.ok("click", json!({"index": cb})).await;
    assert_eq!(content(&r), "Clicked input type=checkbox checkbox-state=checked id=cb");

    // Occluded: refused with what covers it, and not clicked; by script when
    // asked to (no coordinates then).
    let covered = env.idx("#covered").await;
    let r = env.act("click", json!({"index": covered})).await.unwrap();
    assert!(r.error.as_deref().is_some_and(|e| e.contains("is covered by") && e.contains("not clicked")), "{r:?}");
    assert_eq!(env.js("window.__coveredClicked === true").await, json!(false));
    let r = env.ok("click", json!({"index": covered, "force": true})).await;
    assert_eq!(content(&r), "Clicked button \"Covered\" id=covered");
    assert!(r.metadata.is_none(), "{r:?}");
    assert_eq!(env.js("window.__coveredClicked === true").await, json!(true));

    // Print button: a PDF in downloads instead of the dialog.
    let printer = env.idx("#printer").await;
    let r = env.ok("click", json!({"index": printer})).await;
    let meta = r.metadata.clone().unwrap();
    assert_eq!(meta["pdf_generated"], json!(true), "{meta}");
    assert!(content(&r).starts_with("Not pressed") && content(&r).contains(".pdf"), "{r:?}");
    let pdf = PathBuf::from(meta["path"].as_str().unwrap());
    let stem = stale_title_stem(&env.base, "wp2_actions.html");
    assert_eq!(pdf, meccha_sys::path::canonicalize(env.data_dir.join("downloads")).unwrap().join(format!("{stem}.pdf")));
    assert!(std::fs::read(&pdf).unwrap().starts_with(b"%PDF-"));
    assert!(env.downloaded_files().contains(&pdf.display().to_string()));

    // A link opening a new tab: the agent follows it.
    let first = env.ctx.instance.focused_target().unwrap();
    let link = env.idx("#newtab").await;
    let r = env.ok("click", json!({"index": link})).await;
    let now = env.ctx.instance.focused_target().unwrap();
    assert_ne!(now, first);
    assert_eq!(
        content(&r),
        format!("Clicked a \"open in a new tab\" id=newtab. Automatically switched to new tab (tab_id: {}).", &now[now.len() - 4..])
    );
    env.ok("close", json!({"tab_id": &now[now.len() - 4..]})).await;
    assert_eq!(env.ctx.instance.focused_target().unwrap(), first);

    // test_upload: a path outside the data dir, authorized by
    // available_file_paths (the contract widens it); a label finds its input.
    let outside = tempfile::tempdir().unwrap();
    let payload = outside.path().join("xxe.svg");
    std::fs::write(&payload, "<svg/>").unwrap();
    let payload_s = meccha_sys::path::canonicalize(&payload).unwrap().display().to_string();
    let r = env.ok("upload_file", json!({"index": 1, "path": payload_s})).await;
    assert!(r.error.as_deref().unwrap().starts_with(&format!("File path {payload_s} is not available.")), "{r:?}");
    env.ctx.available_file_paths = vec![payload_s.clone()];
    let label = env.idx("#upload-label").await;
    let r = env.ok("upload_file", json!({"index": label, "path": payload_s})).await;
    assert_eq!(content(&r), format!("Successfully uploaded file to index {label}"));
    assert_eq!(r.long_term_memory.as_deref(), Some(format!("Uploaded file {payload_s} to element {label}").as_str()));
    assert_eq!(env.js("document.getElementById('file-in-label').files.length").await, json!(1));
    let empty = meccha_sys::path::canonicalize(outside.path()).unwrap().join("empty.txt");
    std::fs::write(&empty, "").unwrap();
    env.ctx.available_file_paths.push(empty.display().to_string());
    let r = env.ok("upload_file", json!({"index": label, "path": empty.display().to_string()})).await;
    assert_eq!(
        r.error.as_deref(),
        Some(format!("File {} is empty (0 bytes). The file may not have been saved correctly.", empty.display()).as_str())
    );
    env.goto("upload.html").await;
    let fi = env.idx("#file-input").await;
    let r = env.ok("upload_file", json!({"index": fi, "path": payload_s})).await;
    assert!(r.error.is_none() && !format!("{r:?}").contains("is not available"), "{r:?}");
    assert_eq!(env.js("document.getElementById('file-input').files[0].name").await, json!("xxe.svg"));
    let r = env.ok("click", json!({"index": fi})).await;
    assert_eq!(
        r.error.as_deref(),
        Some(format!("Index {fi} - has an element which opens file upload dialog. To upload files please use a specific function to upload files").as_str())
    );

    // test_downloads (click side): the click waits for the download.
    env.goto("download.html").await;
    let dl = env.idx("#dl-link").await;
    let r = env.ok("click", json!({"index": dl})).await;
    let meta = r.metadata.clone().unwrap();
    let d = &meta["download"];
    assert_eq!(d["file_name"], json!("meccha-download-test.txt"), "{meta}");
    assert_eq!(d["file_size"], json!(b"meccha-download-test".len()));
    assert_eq!(d["file_type"], json!("txt"));
    let path = d["path"].as_str().unwrap().to_string();
    assert!(path.ends_with("meccha-download-test.txt"));
    assert_eq!(std::fs::read(&path).unwrap(), b"meccha-download-test");
    assert!(env.downloaded_files().contains(&path));

    // A disabled control is refused with the reason; `force` still clicks it
    // (test_click_disabled_ack, engine side).
    env.goto("widget.html").await;
    let dis = env.idx("#disabled-btn").await;
    let r = env.act("click", json!({"index": dis})).await.unwrap();
    assert!(r.error.as_deref().is_some_and(|e| e.contains("is disabled") && e.contains("not clicked")), "{r:?}");
    let r = env.ok("click", json!({"index": dis, "force": true})).await;
    assert_eq!(content(&r), "Clicked button \"DISABLED BUTTON\" id=disabled-btn");
    assert!(r.error.is_none());
    let plain = env.idx("#plain-btn").await;
    let r = env.ok("click", json!({"index": plain})).await;
    assert_eq!(content(&r), "Clicked button \"PLAIN BUTTON\" id=plain-btn");
    let got = env.js("window.__meccha.filter(e => e.target === 'plain').map(e => e.type + ':' + e.isTrusted).join(',')").await;
    assert_eq!(got, json!("mousemove:true,pointerdown:true,mousedown:true,pointerup:true,mouseup:true"));

    env.shutdown().await;
}

/// save_as_pdf, screenshot, the file-system actions and done.
#[tokio::test]
async fn files_pdf_screenshot_done() {
    let Some(chrome) = chrome() else { return };
    let mut env = Env::new(&chrome).await;
    env.goto("widget.html").await;
    let files = env.data_dir.join("files");

    // test_save_as_pdf.
    let r = env.ok("save_as_pdf", json!({})).await;
    let ltm = r.long_term_memory.clone().unwrap();
    let path = PathBuf::from(ltm.split("Full path: ").nth(1).unwrap());
    assert!(path.starts_with(&files), "{path:?}");
    let bytes = std::fs::read(&path).unwrap();
    assert!(bytes.starts_with(b"%PDF-"));
    let name = path.file_name().unwrap().to_string_lossy().to_string();
    assert_eq!(name, format!("{}.pdf", stale_title_stem(&env.base, "widget.html")));
    let size = bytes.len();
    let with_commas = {
        let s = size.to_string();
        let mut o = String::new();
        for (i, c) in s.chars().enumerate() {
            if i > 0 && (s.len() - i) % 3 == 0 {
                o.push(',');
            }
            o.push(c);
        }
        o
    };
    assert_eq!(content(&r), format!("Saved page as PDF: {name} ({with_commas} bytes)"));
    assert_eq!(r.attachments, vec![path.display().to_string()]);
    let r = env.ok("save_as_pdf", json!({"file_name": "issue66-probe.pdf"})).await;
    let p2 = PathBuf::from(r.long_term_memory.clone().unwrap().split("Full path: ").nth(1).unwrap());
    assert_eq!(p2.file_name().unwrap(), "issue66-probe.pdf");
    assert!(std::fs::read(&p2).unwrap().starts_with(b"%PDF-"));
    let r = env.ok("save_as_pdf", json!({"file_name": "issue66-probe"})).await;
    assert!(content(&r).starts_with("Saved page as PDF: issue66-probe (1).pdf ("), "{r:?}");
    let e = env.act("save_as_pdf", json!({"scale": 3})).await.unwrap_err().to_string();
    assert!(e.contains("scale: Input should be less than or equal to 2, got 3. "), "{e}");

    // read_file of Chrome's PDF (external path): ToUnicode text.
    env.ctx.available_file_paths = vec![p2.display().to_string()];
    let r = env.ok("read_file", json!({"file_name": p2.display().to_string()})).await;
    assert!(content(&r).contains("PLAIN BUTTON"), "{r:?}");

    // screenshot (browser-use built-in).
    let r = env.ok("screenshot", json!({"file_name": "shot"})).await;
    assert_eq!(content(&r), "Screenshot saved to shot.png");
    let shot = PathBuf::from(&r.attachments[0]);
    assert!(std::fs::read(&shot).unwrap().starts_with(b"\x89PNG"));
    let r = env.ok("screenshot", json!({})).await;
    assert_eq!(content(&r), "Requested screenshot for next observation");
    assert_eq!(r.metadata, Some(json!({"include_screenshot": true})));

    // write / append / replace / read.
    let r = env.ok("write_file", json!({"file_name": "notes.md", "content": "# Title\nhello"})).await;
    assert_eq!(content(&r), "Data written to file notes.md successfully.");
    env.ok("write_file", json!({"file_name": "notes.md", "content": "more", "append": true})).await;
    let r = env.ok("replace_file", json!({"file_name": "notes.md", "old_str": "hello", "new_str": "world"})).await;
    assert_eq!(content(&r), "Successfully replaced all occurrences of \"hello\" with \"world\" in file notes.md");
    let r = env.ok("read_file", json!({"file_name": "notes.md"})).await;
    assert_eq!(content(&r), "Read from file notes.md.\n<content>\n# Title\nworld\nmore\n\n</content>");
    let on_disk = std::fs::read_to_string(files.join("browseruse_agent_data/notes.md")).unwrap();
    assert_eq!(on_disk, "# Title\nworld\nmore\n");
    let r = env.ok("write_file", json!({"file_name": "report.pdf", "content": "# Report\n\nSome **bold** text."})).await;
    assert_eq!(content(&r), "Data written to file report.pdf successfully.");
    let pdf = std::fs::read(files.join("browseruse_agent_data/report.pdf")).unwrap();
    assert!(pdf.starts_with(b"%PDF-"));
    let r = env.ok("write_file", json!({"file_name": "bad.exe", "content": "x"})).await;
    assert!(content(&r).starts_with("Error: ") && content(&r).contains("'bad.exe'"), "{r:?}");
    let r = env.ok("read_file", json!({"file_name": "missing.md"})).await;
    assert_eq!(content(&r), "File 'missing.md' not found.");

    // done with attachments.
    let r = env.ok("done", json!({"text": "all done", "files_to_display": ["notes.md"]})).await;
    assert_eq!(r.is_done, Some(true));
    assert_eq!(r.success, Some(true));
    assert_eq!(content(&r), "all done\n\nAttachments:\n\nnotes.md:\n# Title\nworld\nmore\n");
    assert_eq!(r.long_term_memory.as_deref(), Some("Task completed: True - all done"));
    assert_eq!(r.attachments, vec![files.join("browseruse_agent_data").join("notes.md").display().to_string()]);

    env.shutdown().await;
}

/// The navigations that waited for the page since the last call: whether
/// each saw its `load` (false: its 3 or 8 s budget ran out).
fn navigations(events: &mut tokio::sync::broadcast::Receiver<BrowserEvent>) -> Vec<bool> {
    std::iter::from_fn(|| events.try_recv().ok())
        .filter_map(|e| match e {
            BrowserEvent::NavigationComplete { loaded, .. } => Some(loaded),
            _ => None,
        })
        .collect()
}

/// Open items 2 and 4 against real Chrome: box-model number types, and
/// `navigate` returning at `load` (the contract's HAR-shadowed wait is not
/// reproduced; see nav::REPRODUCE_HAR_LIFECYCLE_SHADOWING).
#[tokio::test]
async fn open_items_box_model_and_navigate_latency() {
    let Some(chrome) = chrome() else { return };
    let env = Env::new(&chrome).await;
    let t0 = Instant::now();
    let mut events = env.ctx.instance.events();
    env.goto("wp2_actions.html").await;
    eprintln!("OPEN ITEM 4: navigate to a local page returned after {:?}", t0.elapsed());
    assert_eq!(navigations(&mut events), [true], "ended by `load`, not by its budget");

    let page = env.focused().await;
    let name = env.idx("#name").await;
    let b = page.send("DOM.getBoxModel", json!({"backendNodeId": name})).await.unwrap();
    let content = b["model"]["content"].as_array().unwrap().clone();
    let kinds: Vec<&str> = content.iter().map(|v| if v.is_i64() { "int" } else { "float" }).collect();
    eprintln!("OPEN ITEM 2: DOM.getBoxModel content {:?} -> {kinds:?}; width {}", content, b["model"]["width"]);
    env.js("document.getElementById('name').style.marginLeft = '0.5px'").await;
    let b = page.send("DOM.getBoxModel", json!({"backendNodeId": name})).await.unwrap();
    eprintln!("OPEN ITEM 2: fractional offset content {}", b["model"]["content"]);
    let q = page.send("DOM.getContentQuads", json!({"backendNodeId": name})).await.unwrap();
    eprintln!("OPEN ITEM 2: DOM.getContentQuads {}", q["quads"][0]);
    // Whole-pixel values arrive as JSON integers.
    assert!(content.iter().any(Value::is_i64), "{content:?}");
    env.shutdown().await;

    // With HAR recording (the contract's default) navigation still returns at
    // `load`: the library's lifecycle-handler shadowing, which made every
    // cross-document navigation run out its 3-8 s budget, is not
    // reproduced (nav::REPRODUCE_HAR_LIFECYCLE_SHADOWING).
    let env = Env::start(&chrome, true).await;
    let mut events = env.ctx.instance.events();
    let t0 = Instant::now();
    env.goto("wp2_actions.html").await;
    let first = t0.elapsed();
    let t1 = Instant::now();
    env.goto("normal.html").await;
    let second = t1.elapsed();
    eprintln!("OPEN ITEM 4: with HAR: from about:blank {first:?}, same host {second:?}");
    assert_eq!(navigations(&mut events), [true, true], "ended by `load`, not by their budget");
    // A same-document navigation (no loaderId) waits for no event at all.
    let url = format!("{}/normal.html#frag", env.base);
    env.ok("navigate", json!({"url": url})).await;
    assert_eq!(navigations(&mut events), [false; 0]);
    env.shutdown().await;
}

/// The actions over the dom package's real index (`DomState`, browser-use's cached
/// selector map): the click description and the file-input search read
/// the enhanced tree.
#[tokio::test]
async fn actions_over_the_wp1_index() {
    use meccha_browser::dom::selector_map::{get_browser_state_summary, DomState};
    let Some(chrome) = chrome() else { return };
    let mut env = Env::new(&chrome).await;
    env.goto("wp2_actions.html").await;
    let dom = env.ctx.state.ext::<DomState>();
    env.ctx.index = dom.clone();
    let build = |env: &Env| {
        let (state, inst) = (env.ctx.state.clone(), env.ctx.instance.clone());
        async move { get_browser_state_summary(&state, &inst).await.unwrap() }
    };
    let summary = build(&env).await;
    let by_id = |id: &str| -> u64 {
        dom.engine_items()
            .into_iter()
            .find(|(_, n)| n.attr("id") == Some(id))
            .map(|(i, _)| i)
            .unwrap_or_else(|| panic!("no index for #{id} in:\n{}", summary.text))
    };
    // (`#covered` sits under an overlay: paint-order filtering drops it.)
    let (cb, sel, label) = (by_id("cb"), by_id("sel"), by_id("upload-label"));
    // browser-use 0.13 keys its selector map by backend node id.
    assert_eq!(sel, dom.engine_node(sel).unwrap().backend_node_id as u64);

    // The select shortcut names the selector-map index.
    let r = env.ok("click", json!({"index": sel})).await;
    assert!(content(&r).starts_with(&format!("Found select dropdown (Index: {sel}, Type: select, ID: sel, Name: ):")), "{r:?}");

    // get_click_description from the snapshot (AX `checked`, children text).
    let r = env.ok("click", json!({"index": cb})).await;
    assert_eq!(content(&r), "Clicked input type=checkbox checkbox-state=unchecked id=cb");

    // find_file_input_near_element over the tree: the label's own input.
    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("a.txt");
    std::fs::write(&f, "hello").unwrap();
    env.ctx.available_file_paths = vec![f.display().to_string()];
    let r = env.ok("upload_file", json!({"index": label, "path": f.display().to_string()})).await;
    assert_eq!(content(&r), format!("Successfully uploaded file to index {label}"));
    assert_eq!(env.js("document.getElementById('file-in-label').files.length").await, json!(1));
    env.shutdown().await;
}
