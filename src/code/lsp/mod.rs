//! A language-server client: JSON-RPC over stdio ([`crate::code::transport`]),
//! document sync, diagnostics with the Crush-style wait (a publication
//! after the change, then 300 ms of quiet; 1 s for a warm server, 3 s for a
//! cold one), work-done progress (indexing), and the requests the `Lsp`
//! tool and post-edit checks use. Positions are converted between the
//! server's encoding (UTF-8/16/32) and character columns.

pub mod servers;
pub mod tool;

use crate::code::transport::{path_to_uri, uri_to_path, Rpc, RpcError, Spawn};
use lsp_types::{Diagnostic, DiagnosticSeverity};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long a request may take.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
/// Quiet time that ends a diagnostics wait.
const SETTLE: Duration = Duration::from_millis(300);
/// How long a warm server gets to publish an edited file's diagnostics.
pub const WARM_WAIT: Duration = Duration::from_secs(1);
/// How long a cold server (one that has published nothing yet) gets.
pub const COLD_WAIT: Duration = Duration::from_secs(3);
/// Documents kept open per server.
const MAX_OPEN: usize = 200;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Encoding {
    Utf8,
    Utf16,
    Utf32,
}

impl Encoding {
    /// The server's column for character column `col` of `line`.
    pub fn to_lsp(self, line: &str, col: usize) -> u32 {
        let prefix = line.chars().take(col);
        (match self {
            Encoding::Utf8 => prefix.map(char::len_utf8).sum::<usize>(),
            Encoding::Utf16 => prefix.map(char::len_utf16).sum::<usize>(),
            Encoding::Utf32 => prefix.count(),
        }) as u32
    }

    /// The character column for the server's column `units` of `line`.
    pub fn from_lsp(self, line: &str, units: u32) -> usize {
        let mut used = 0usize;
        for (index, c) in line.chars().enumerate() {
            if used >= units as usize {
                return index;
            }
            used += match self {
                Encoding::Utf8 => c.len_utf8(),
                Encoding::Utf16 => c.len_utf16(),
                Encoding::Utf32 => 1,
            };
        }
        line.chars().count()
    }
}

#[derive(Default)]
struct Publication {
    count: u64,
    version: Option<i64>,
    items: Vec<Diagnostic>,
    /// The publication counter when this one arrived.
    at_total: u64,
}

#[derive(Default)]
struct DiagState {
    files: HashMap<PathBuf, Publication>,
    total: u64,
    /// Active work-done progress (token → title): the server is indexing.
    progress: HashMap<String, String>,
}

struct Doc {
    version: i64,
    text: String,
    used: Instant,
}

/// What the server had published when a change began.
#[derive(Clone, Copy, Debug)]
pub struct Mark {
    file: u64,
    total: u64,
}

pub struct LspClient {
    pub name: String,
    pub root: PathBuf,
    rpc: Rpc,
    capabilities: Value,
    encoding: Encoding,
    docs: Mutex<HashMap<PathBuf, Doc>>,
    diag: Arc<Mutex<DiagState>>,
    published: tokio::sync::watch::Receiver<u64>,
    /// Publications by the time `initialized` was sent.
    start_total: u64,
}

fn language_id(path: &Path) -> &'static str {
    match crate::code::language_of(path) {
        Some("shellscript") => "shellscript",
        Some(lang) => lang,
        None => "plaintext",
    }
}

impl LspClient {
    /// Start `spec` for the project at `root` and initialize it.
    pub async fn start(spec: &servers::ServerSpec, program: &Path, root: &Path) -> Result<LspClient, String> {
        let diag = Arc::new(Mutex::new(DiagState::default()));
        let (tx, rx) = tokio::sync::watch::channel(0u64);
        let settings = spec.settings.clone().unwrap_or(Value::Null);
        let root_uri = path_to_uri(root);
        let folder_name = root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "root".into());
        let folders = json!([{"uri": root_uri, "name": folder_name}]);
        let on_request = {
            let settings = settings.clone();
            let folders = folders.clone();
            Box::new(move |method: &str, params: &Value| -> Result<Value, (i64, String)> {
                match method {
                    "workspace/configuration" => {
                        let items = params.get("items").and_then(Value::as_array).cloned().unwrap_or_default();
                        Ok(Value::Array(items.iter().map(|item| config_section(&settings, item.get("section").and_then(Value::as_str))).collect()))
                    }
                    "workspace/workspaceFolders" => Ok(folders.clone()),
                    "workspace/applyEdit" => Ok(json!({"applied": false, "failureReason": "Meccha applies edits itself"})),
                    "window/workDoneProgress/create" | "client/registerCapability" | "client/unregisterCapability" | "window/showMessageRequest" | "window/showDocument" => Ok(Value::Null),
                    m if m.ends_with("/refresh") => Ok(Value::Null),
                    _ => Err((-32601, format!("{method} is not supported"))),
                }
            }) as crate::code::transport::RequestHandler
        };
        let on_notification = {
            let diag = diag.clone();
            Box::new(move |method: &str, params: &Value| match method {
                "textDocument/publishDiagnostics" => {
                    let Some(path) = params.get("uri").and_then(Value::as_str).and_then(uri_to_path) else { return };
                    let items: Vec<Diagnostic> = params.get("diagnostics").and_then(|d| serde_json::from_value(d.clone()).ok()).unwrap_or_default();
                    let total = {
                        let mut state = diag.lock().unwrap();
                        state.total += 1;
                        let total = state.total;
                        let entry = state.files.entry(path).or_default();
                        entry.count += 1;
                        entry.version = params.get("version").and_then(Value::as_i64);
                        entry.items = items;
                        entry.at_total = total;
                        total
                    };
                    let _ = tx.send(total);
                }
                "$/progress" => {
                    let token = match params.get("token") {
                        Some(Value::String(s)) => s.clone(),
                        Some(other) => other.to_string(),
                        None => return,
                    };
                    let value = params.get("value").cloned().unwrap_or(Value::Null);
                    let mut state = diag.lock().unwrap();
                    match value.get("kind").and_then(Value::as_str) {
                        Some("begin") => {
                            let title = value.get("title").and_then(Value::as_str).unwrap_or("working").to_string();
                            state.progress.insert(token, title);
                        }
                        Some("end") => {
                            state.progress.remove(&token);
                        }
                        _ => {}
                    }
                }
                _ => {}
            }) as crate::code::transport::NotificationHandler
        };
        let rpc = Rpc::spawn(&Spawn { program: program.to_path_buf(), args: spec.args.clone(), cwd: root.to_path_buf(), env: spec.env.clone() }, on_request, on_notification)
            .map_err(|err| format!("cannot start {}: {err}", spec.name))?;
        let params = json!({
            "processId": std::process::id(),
            "clientInfo": {"name": "meccha", "version": env!("CARGO_PKG_VERSION")},
            "rootUri": root_uri,
            "rootPath": root.to_string_lossy(),
            "workspaceFolders": folders,
            "initializationOptions": spec.init_options.clone().unwrap_or(Value::Null),
            "capabilities": client_capabilities(),
        });
        let init = match rpc.request("initialize", params, Duration::from_secs(30)).await {
            Ok(result) => result,
            Err(err) => {
                let tail = rpc.stderr_tail();
                rpc.kill();
                let detail = if tail.is_empty() { String::new() } else { format!(": {}", crate::code::transport::last_lines(&tail, 3)) };
                return Err(format!("{} did not initialize ({err}){detail}", spec.name));
            }
        };
        let capabilities = init.get("capabilities").cloned().unwrap_or(Value::Null);
        let encoding = match capabilities.get("positionEncoding").and_then(Value::as_str) {
            Some("utf-8") => Encoding::Utf8,
            Some("utf-32") => Encoding::Utf32,
            _ => Encoding::Utf16,
        };
        let _ = rpc.notify("initialized", json!({}));
        if !settings.is_null() {
            let _ = rpc.notify("workspace/didChangeConfiguration", json!({"settings": settings}));
        }
        let start_total = diag.lock().unwrap().total;
        Ok(LspClient {
            name: spec.name.clone(),
            root: root.to_path_buf(),
            rpc,
            capabilities,
            encoding,
            docs: Mutex::new(HashMap::new()),
            diag,
            published: rx,
            start_total,
        })
    }

    pub fn is_alive(&self) -> bool {
        self.rpc.is_alive()
    }

    pub fn stderr_tail(&self) -> String {
        self.rpc.stderr_tail()
    }

    pub fn encoding(&self) -> Encoding {
        self.encoding
    }

    /// Whether the server advertises `capability` (e.g. `renameProvider`).
    pub fn supports(&self, capability: &str) -> bool {
        match self.capabilities.get(capability) {
            None | Some(Value::Null) | Some(Value::Bool(false)) => false,
            Some(_) => true,
        }
    }

    /// The server is still loading the workspace (work-done progress open).
    pub fn indexing(&self) -> Option<String> {
        self.diag.lock().unwrap().progress.values().next().cloned()
    }

    pub async fn request(&self, method: &str, params: Value) -> Result<Value, RpcError> {
        self.rpc.request(method, params, REQUEST_TIMEOUT).await
    }

    pub async fn shutdown(&self) {
        let _ = self.rpc.request("shutdown", Value::Null, Duration::from_secs(2)).await;
        let _ = self.rpc.notify("exit", Value::Null);
        tokio::time::sleep(Duration::from_millis(50)).await;
        self.rpc.kill();
    }

    /// Make the server's copy of `path` equal `text`: open it, or send the
    /// whole new text when it changed. Returns the document version.
    pub fn sync(&self, path: &Path, text: &str) -> i64 {
        let uri = path_to_uri(path);
        let mut docs = self.docs.lock().unwrap();
        if let Some(doc) = docs.get_mut(path) {
            doc.used = Instant::now();
            if doc.text == text {
                return doc.version;
            }
            doc.version += 1;
            doc.text = text.to_string();
            let _ = self.rpc.notify("textDocument/didChange", json!({"textDocument": {"uri": uri, "version": doc.version}, "contentChanges": [{"text": text}]}));
            return doc.version;
        }
        if docs.len() >= MAX_OPEN {
            if let Some(oldest) = docs.iter().min_by_key(|(_, d)| d.used).map(|(p, _)| p.clone()) {
                docs.remove(&oldest);
                let _ = self.rpc.notify("textDocument/didClose", json!({"textDocument": {"uri": path_to_uri(&oldest)}}));
            }
        }
        let _ = self.rpc.notify("textDocument/didOpen", json!({"textDocument": {"uri": uri, "languageId": language_id(path), "version": 1, "text": text}}));
        docs.insert(path.to_path_buf(), Doc { version: 1, text: text.to_string(), used: Instant::now() });
        1
    }

    /// Sync `path` from disk.
    pub fn sync_from_disk(&self, path: &Path) -> Option<i64> {
        let text = crate::code::read_to_string(path).ok()?;
        Some(self.sync(path, &text))
    }

    pub fn did_save(&self, path: &Path) {
        let text = self.docs.lock().unwrap().get(path).map(|d| d.text.clone());
        let include_text = self.capabilities.pointer("/textDocumentSync/save/includeText").and_then(Value::as_bool).unwrap_or(false);
        let mut params = json!({"textDocument": {"uri": path_to_uri(path)}});
        if include_text {
            params["text"] = json!(text.unwrap_or_default());
        }
        let _ = self.rpc.notify("textDocument/didSave", params);
    }

    /// Re-send open documents changed on disk since they were sent (by
    /// Bash, a checkpoint restore, another tool) and close deleted ones, so
    /// answers reflect the files as they are.
    pub fn refresh_open(&self) {
        let open: Vec<(PathBuf, String)> = self.docs.lock().unwrap().iter().map(|(p, d)| (p.clone(), d.text.clone())).collect();
        for (path, sent) in open {
            match crate::code::read_to_string(&path) {
                Ok(text) if text != sent => {
                    self.sync(&path, &text);
                }
                Ok(_) => {}
                Err(_) if !path.exists() => {
                    self.docs.lock().unwrap().remove(&path);
                    let _ = self.rpc.notify("textDocument/didClose", json!({"textDocument": {"uri": path_to_uri(&path)}}));
                }
                Err(_) => {}
            }
        }
    }

    pub fn is_open(&self, path: &Path) -> bool {
        self.docs.lock().unwrap().contains_key(path)
    }

    /// What has been published so far, for `path` (or every file).
    pub fn mark(&self, path: Option<&Path>) -> Mark {
        let state = self.diag.lock().unwrap();
        let file = match path {
            Some(p) => state.files.get(p).map(|p| p.count).unwrap_or(0),
            None => state.total,
        };
        Mark { total: state.total, file }
    }

    /// The server's current diagnostics for `path`, if it published any.
    pub fn diagnostics(&self, path: &Path) -> Option<Vec<Diagnostic>> {
        self.diag.lock().unwrap().files.get(path).map(|p| p.items.clone())
    }

    /// Every file's current diagnostics.
    pub fn all_diagnostics(&self) -> Vec<(PathBuf, Vec<Diagnostic>)> {
        let state = self.diag.lock().unwrap();
        let mut out: Vec<(PathBuf, Vec<Diagnostic>)> = state.files.iter().filter(|(_, p)| !p.items.is_empty()).map(|(k, p)| (k.clone(), p.items.clone())).collect();
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    /// Files whose diagnostics were published after `mark`.
    pub fn published_since(&self, mark: Mark) -> Vec<PathBuf> {
        let state = self.diag.lock().unwrap();
        let mut out: Vec<PathBuf> = state.files.iter().filter(|(_, p)| p.at_total > mark.total).map(|(k, _)| k.clone()).collect();
        out.sort();
        out
    }

    fn cold(&self, mark: Mark) -> bool {
        mark.total <= self.start_total && !self.supports("diagnosticProvider")
    }

    /// Wait for `path`'s diagnostics for `version` (or later) past `mark`,
    /// then for publications to pause. Returns false when a cold server ran
    /// out of time before publishing them (nothing is known yet).
    pub async fn wait_for_file(&self, path: &Path, mark: Mark, version: i64) -> bool {
        let cold = self.cold(mark);
        let give_up = if cold { COLD_WAIT } else { WARM_WAIT };
        let deadline = Instant::now() + give_up;
        let mut rx = self.published.clone();
        loop {
            {
                let state = self.diag.lock().unwrap();
                if let Some(p) = state.files.get(path) {
                    if p.count > mark.file && p.version.is_none_or(|v| v >= version) {
                        break;
                    }
                }
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return !cold;
            }
            match tokio::time::timeout(left, rx.changed()).await {
                Ok(Ok(())) => continue,
                Ok(Err(_)) => return false,
                Err(_) => return !cold,
            }
        }
        self.settle().await;
        true
    }

    /// Return once no file has been published for [`SETTLE`] (at most 2 s).
    async fn settle(&self) {
        let mut rx = self.published.clone();
        let stop = Instant::now() + Duration::from_secs(2);
        loop {
            let left = stop.saturating_duration_since(Instant::now()).min(SETTLE);
            if left.is_zero() {
                return;
            }
            match tokio::time::timeout(left, rx.changed()).await {
                Ok(Ok(())) => continue,
                _ => return,
            }
        }
    }

    /// Diagnostics for `path` holding `text`, pulled when the server
    /// supports it, otherwise waited for. `None` when nothing came in time.
    pub async fn diagnostics_for(&self, path: &Path, text: &str) -> Option<Vec<Diagnostic>> {
        let mark = self.mark(Some(path));
        let already = self.is_open(path) && self.docs.lock().unwrap().get(path).is_some_and(|d| d.text == text);
        let version = self.sync(path, text);
        if self.supports("diagnosticProvider") {
            if let Ok(report) = self.request("textDocument/diagnostic", json!({"textDocument": {"uri": path_to_uri(path)}})).await {
                if let Some(items) = report.get("items").and_then(|i| serde_json::from_value::<Vec<Diagnostic>>(i.clone()).ok()) {
                    let mut items = items;
                    // Pushed ones (a build check) count too.
                    for pushed in self.diagnostics(path).unwrap_or_default() {
                        if !items.contains(&pushed) {
                            items.push(pushed);
                        }
                    }
                    return Some(items);
                }
            }
        }
        if already {
            if let Some(items) = self.diagnostics(path) {
                return Some(items);
            }
        }
        if self.wait_for_file(path, mark, version).await {
            Some(self.diagnostics(path).unwrap_or_default())
        } else {
            None
        }
    }

    /// Tell the server `path` now holds `text` and was saved, and return
    /// its diagnostics after the change (`None`: none came in time).
    pub async fn diagnostics_after_change(&self, path: &Path, text: &str) -> Option<Vec<Diagnostic>> {
        let mark = self.mark(Some(path));
        let version = self.sync(path, text);
        self.did_save(path);
        if self.supports("diagnosticProvider") {
            return self.diagnostics_for(path, text).await;
        }
        if self.wait_for_file(path, mark, version).await {
            Some(self.diagnostics(path).unwrap_or_default())
        } else {
            None
        }
    }

    /// `(line, character)` in the server's encoding for a character column.
    pub fn position(&self, text: &str, line: usize, col: usize) -> Value {
        let line_text = text.lines().nth(line).unwrap_or("");
        json!({"line": line, "character": self.encoding.to_lsp(line_text, col)})
    }

    /// A server range's start as (line, character column), reading the
    /// file to convert the column.
    pub fn start_of(&self, path: &Path, range: &Value, cache: &mut FileCache) -> (usize, usize) {
        let line = range.pointer("/start/line").and_then(Value::as_u64).unwrap_or(0) as usize;
        let units = range.pointer("/start/character").and_then(Value::as_u64).unwrap_or(0) as u32;
        let col = cache.line(path, line).map(|l| self.encoding.from_lsp(&l, units)).unwrap_or(units as usize);
        (line, col)
    }
}

/// File lines read once per call, for converting positions and showing
/// context.
#[derive(Default)]
pub struct FileCache {
    files: HashMap<PathBuf, Option<Vec<String>>>,
}

impl FileCache {
    pub fn line(&mut self, path: &Path, line: usize) -> Option<String> {
        let lines = self.files.entry(path.to_path_buf()).or_insert_with(|| crate::code::read_to_string(path).ok().map(|t| t.lines().map(str::to_string).collect()));
        lines.as_ref()?.get(line).cloned()
    }

    pub fn lines(&mut self, path: &Path) -> Option<&Vec<String>> {
        self.files.entry(path.to_path_buf()).or_insert_with(|| crate::code::read_to_string(path).ok().map(|t| t.lines().map(str::to_string).collect())).as_ref()
    }
}

/// The value for a `workspace/configuration` item: the section of the
/// server's settings (`"rust-analyzer.cargo"` → settings.rust-analyzer.cargo
/// or settings.cargo), or null.
fn config_section(settings: &Value, section: Option<&str>) -> Value {
    let Some(section) = section else { return settings.clone() };
    let walk = |root: &Value, parts: &[&str]| -> Option<Value> {
        let mut node = root;
        for part in parts {
            node = node.get(*part)?;
        }
        Some(node.clone())
    };
    let parts: Vec<&str> = section.split('.').collect();
    walk(settings, &parts).or_else(|| walk(settings, &parts[1..])).unwrap_or(Value::Null)
}

fn client_capabilities() -> Value {
    json!({
        "general": {"positionEncodings": ["utf-8", "utf-16"]},
        "window": {"workDoneProgress": true, "showMessage": {}},
        "workspace": {
            "configuration": true,
            "workspaceFolders": true,
            "applyEdit": false,
            "symbol": {"symbolKind": {"valueSet": (1..=26).collect::<Vec<u32>>()}},
            "workspaceEdit": {"documentChanges": true, "resourceOperations": []},
            "didChangeConfiguration": {"dynamicRegistration": false},
        },
        "textDocument": {
            "synchronization": {"didSave": true, "dynamicRegistration": false, "willSave": false},
            "publishDiagnostics": {"relatedInformation": false, "versionSupport": true},
            "diagnostic": {"dynamicRegistration": false, "relatedDocumentSupport": false},
            "definition": {"linkSupport": true},
            "declaration": {"linkSupport": true},
            "typeDefinition": {"linkSupport": true},
            "implementation": {"linkSupport": true},
            "references": {},
            "hover": {"contentFormat": ["markdown", "plaintext"]},
            "documentSymbol": {"hierarchicalDocumentSymbolSupport": true, "symbolKind": {"valueSet": (1..=26).collect::<Vec<u32>>()}},
            "rename": {"prepareSupport": true},
            "callHierarchy": {},
        },
    })
}

/// A diagnostic's identity across an edit: line numbers shift, so it is
/// keyed by severity, code, message and the text of the line it is on.
pub fn diagnostic_key(d: &Diagnostic, line_text: &str) -> String {
    let code = match &d.code {
        Some(lsp_types::NumberOrString::Number(n)) => n.to_string(),
        Some(lsp_types::NumberOrString::String(s)) => s.clone(),
        None => String::new(),
    };
    format!("{:?}|{code}|{}|{}", d.severity, d.message.trim(), line_text.trim())
}

pub fn severity_word(d: &Diagnostic) -> &'static str {
    match d.severity {
        Some(DiagnosticSeverity::ERROR) | None => "error",
        Some(DiagnosticSeverity::WARNING) => "warning",
        Some(DiagnosticSeverity::INFORMATION) => "info",
        _ => "hint",
    }
}

pub fn is_error(d: &Diagnostic) -> bool {
    matches!(d.severity, Some(DiagnosticSeverity::ERROR) | None)
}

/// `src/a.rs:42:9 error[E0308] mismatched types` (first line of the message).
pub fn format_diagnostic(shown_path: &str, d: &Diagnostic, line_text: Option<&str>, encoding: Encoding) -> String {
    let line = d.range.start.line as usize;
    let col = line_text.map(|t| encoding.from_lsp(t, d.range.start.character)).unwrap_or(d.range.start.character as usize);
    let code = match &d.code {
        Some(lsp_types::NumberOrString::Number(n)) => format!("[{n}]"),
        Some(lsp_types::NumberOrString::String(s)) if !s.is_empty() => format!("[{s}]"),
        _ => String::new(),
    };
    let message = d.message.lines().next().unwrap_or("").trim();
    format!("{shown_path}:{}:{} {}{code} {message}", line + 1, col + 1, severity_word(d))
}

/// The keys of `items` for a file holding `text`.
pub fn keys_of(items: &[Diagnostic], text: &str) -> HashSet<String> {
    let lines: Vec<&str> = text.lines().collect();
    items.iter().map(|d| diagnostic_key(d, lines.get(d.range.start.line as usize).copied().unwrap_or(""))).collect()
}

#[cfg(test)]
pub(crate) mod tests;
