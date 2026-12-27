//! A fake language server for tests: this test binary run again with
//! `MECCHA_FAKE_LSP=1` (see [`fake_lsp_server_main`]). It indexes `.rs`
//! files under its root (open documents win), resolves `fn NAME`
//! definitions and word references, renames, lists symbols, traces callers,
//! and publishes an error for every line containing `ERROR_HERE`, plus an
//! error in other files calling `old_api(` once a file defines `fn new_api`.

use crate::code::transport::{path_to_uri, read_message, uri_to_path, write_message};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::BufReader;
use std::path::{Path, PathBuf};

#[test]
fn fake_lsp_server_main() {
    if std::env::var("MECCHA_FAKE_LSP").is_err() {
        return;
    }
    serve();
    std::process::exit(0);
}

/// Settings that make `.rs` files under `marker`'s directory use the fake.
pub(crate) fn fake_settings(marker: &str) -> crate::code::CodeSettings {
    let exe = std::env::current_exe().unwrap().to_string_lossy().into_owned();
    serde_json::from_value(json!({
        "startServers": true,
        "lsp": {
            "fake-lsp": {
                "command": [exe, "code::lsp::tests::fake_lsp_server_main", "--exact", "--nocapture", "--test-threads=1"],
                "extensions": ["rs"],
                "rootMarkers": [marker],
                "env": {"MECCHA_FAKE_LSP": "1"}
            }
        }
    }))
    .unwrap()
}

/// A tool context whose settings use the fake server.
pub(crate) fn fake_context(dir: &Path) -> crate::tools::ToolContext {
    std::fs::write(dir.join("fake.root"), "").unwrap();
    let mut ctx = crate::tools::tests::test_context(dir);
    std::sync::Arc::get_mut(&mut ctx.runtime).expect("sole runtime").loaded.settings.code = fake_settings("fake.root");
    ctx
}

struct Server {
    root: PathBuf,
    open: BTreeMap<PathBuf, String>,
}

impl Server {
    fn files(&self) -> BTreeMap<PathBuf, String> {
        let mut all = BTreeMap::new();
        for path in crate::code::walk_files(&self.root, 1_000, |p| p.extension().is_some_and(|e| e == "rs")) {
            if let Ok(text) = std::fs::read_to_string(&path) {
                all.insert(path, text);
            }
        }
        for (path, text) in &self.open {
            all.insert(path.clone(), text.clone());
        }
        all
    }

    fn text(&self, path: &Path) -> String {
        self.open.get(path).cloned().or_else(|| std::fs::read_to_string(path).ok()).unwrap_or_default()
    }
}

fn word_at(text: &str, line: usize, character: usize) -> String {
    let l: Vec<char> = text.lines().nth(line).unwrap_or("").chars().collect();
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let mut start = character.min(l.len());
    while start > 0 && is_word(l[start - 1]) {
        start -= 1;
    }
    let mut end = character.min(l.len());
    while end < l.len() && is_word(l[end]) {
        end += 1;
    }
    l[start..end].iter().collect()
}

fn range(line: usize, start: usize, end: usize) -> Value {
    json!({"start": {"line": line, "character": start}, "end": {"line": line, "character": end}})
}

/// Every word-boundary occurrence of `word`: (line, column).
fn occurrences(text: &str, word: &str) -> Vec<(usize, usize)> {
    let re = regex::Regex::new(&format!(r"\b{}\b", regex::escape(word))).unwrap();
    text.lines().enumerate().flat_map(|(i, l)| re.find_iter(l).map(move |m| (i, m.start())).collect::<Vec<_>>()).collect()
}

/// `fn NAME` definitions: (name, line, column, end line).
fn functions(text: &str) -> Vec<(String, usize, usize, usize)> {
    let re = regex::Regex::new(r"fn\s+([A-Za-z_]\w*)").unwrap();
    let lines: Vec<&str> = text.lines().collect();
    let mut out = Vec::new();
    for (i, l) in lines.iter().enumerate() {
        if let Some(c) = re.captures(l) {
            let m = c.get(1).unwrap();
            let indent = l.len() - l.trim_start().len();
            let end = if l.trim_end().ends_with('}') { i } else { (i + 1..lines.len()).find(|&j| lines[j].trim() == "}" && lines[j].len() - lines[j].trim_start().len() == indent).unwrap_or(i) };
            out.push((m.as_str().to_string(), i, m.start(), end));
        }
    }
    out
}

fn publish(out: &mut impl std::io::Write, server: &Server, path: &Path) {
    let text = server.text(path);
    let mut diags: Vec<Value> = Vec::new();
    for (i, l) in text.lines().enumerate() {
        if let Some(col) = l.find("ERROR_HERE") {
            diags.push(json!({"range": range(i, col, col + 10), "severity": 1, "code": "E1", "source": "fake", "message": "fake error: ERROR_HERE is not allowed"}));
        }
    }
    write_message(out, &json!({"jsonrpc": "2.0", "method": "textDocument/publishDiagnostics", "params": {"uri": path_to_uri(path), "version": Value::Null, "diagnostics": diags}})).unwrap();
    // A file defining new_api breaks callers of old_api elsewhere.
    if text.contains("fn new_api") {
        for (other, other_text) in server.files() {
            if other.as_path() == path {
                continue;
            }
            let broken: Vec<Value> = occurrences(&other_text, "old_api")
                .into_iter()
                .map(|(l, c)| json!({"range": range(l, c, c + 7), "severity": 1, "message": "cannot find function `old_api`"}))
                .collect();
            if !broken.is_empty() {
                write_message(out, &json!({"jsonrpc": "2.0", "method": "textDocument/publishDiagnostics", "params": {"uri": path_to_uri(&other), "diagnostics": broken}})).unwrap();
            }
        }
    }
}

fn serve() {
    let stdin = std::io::stdin();
    let mut reader = BufReader::new(stdin.lock());
    let mut out = std::io::stdout();
    let mut server = Server { root: PathBuf::from("."), open: BTreeMap::new() };
    while let Ok(Some(message)) = read_message(&mut reader) {
        let method = message.get("method").and_then(Value::as_str).unwrap_or("").to_string();
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        let id = message.get("id").cloned();
        let doc_path = || params.pointer("/textDocument/uri").and_then(Value::as_str).and_then(uri_to_path);
        let pos = || (params.pointer("/position/line").and_then(Value::as_u64).unwrap_or(0) as usize, params.pointer("/position/character").and_then(Value::as_u64).unwrap_or(0) as usize);
        let result: Option<Value> = match method.as_str() {
            "initialize" => {
                server.root = params.get("rootUri").and_then(Value::as_str).and_then(uri_to_path).unwrap_or_default();
                Some(json!({"capabilities": {
                    "positionEncoding": "utf-16",
                    "textDocumentSync": 1,
                    "definitionProvider": true,
                    "referencesProvider": true,
                    "hoverProvider": true,
                    "documentSymbolProvider": true,
                    "workspaceSymbolProvider": true,
                    "renameProvider": true,
                    "callHierarchyProvider": true,
                    "implementationProvider": true
                }, "serverInfo": {"name": "fake"}}))
            }
            "shutdown" => Some(Value::Null),
            "exit" => return,
            "textDocument/didOpen" | "textDocument/didChange" => {
                let path = doc_path().unwrap();
                let text = params.pointer("/textDocument/text").or_else(|| params.pointer("/contentChanges/0/text")).and_then(Value::as_str).unwrap_or("").to_string();
                server.open.insert(path.clone(), text);
                publish(&mut out, &server, &path);
                None
            }
            "textDocument/definition" | "textDocument/implementation" => {
                let path = doc_path().unwrap();
                let (line, ch) = pos();
                let word = word_at(&server.text(&path), line, ch);
                let mut found = Vec::new();
                for (file, text) in server.files() {
                    for (name, l, c, _) in functions(&text) {
                        if name == word {
                            found.push(json!({"uri": path_to_uri(&file), "range": range(l, c, c + name.len())}));
                        }
                    }
                }
                Some(Value::Array(found))
            }
            "textDocument/references" => {
                let path = doc_path().unwrap();
                let (line, ch) = pos();
                let word = word_at(&server.text(&path), line, ch);
                let mut found = Vec::new();
                for (file, text) in server.files() {
                    for (l, c) in occurrences(&text, &word) {
                        found.push(json!({"uri": path_to_uri(&file), "range": range(l, c, c + word.len())}));
                    }
                }
                Some(Value::Array(found))
            }
            "textDocument/hover" => {
                let path = doc_path().unwrap();
                let (line, ch) = pos();
                let word = word_at(&server.text(&path), line, ch);
                Some(json!({"contents": {"kind": "markdown", "value": format!("```rust\nfn {word}()\n```\nFake docs.")}}))
            }
            "textDocument/documentSymbol" => {
                let path = doc_path().unwrap();
                let symbols: Vec<Value> = functions(&server.text(&path))
                    .into_iter()
                    .map(|(name, l, c, end)| json!({"name": name, "kind": 12, "range": {"start": {"line": l, "character": 0}, "end": {"line": end, "character": 1}}, "selectionRange": range(l, c, c + name.len())}))
                    .collect();
                Some(Value::Array(symbols))
            }
            "workspace/symbol" => {
                let query = params.get("query").and_then(Value::as_str).unwrap_or("").to_string();
                let mut found = Vec::new();
                for (file, text) in server.files() {
                    for (name, l, c, _) in functions(&text) {
                        if name.contains(&query) {
                            found.push(json!({"name": name, "kind": 12, "location": {"uri": path_to_uri(&file), "range": range(l, c, c + name.len())}}));
                        }
                    }
                }
                Some(Value::Array(found))
            }
            "textDocument/rename" => {
                let path = doc_path().unwrap();
                let (line, ch) = pos();
                let word = word_at(&server.text(&path), line, ch);
                let new_name = params.get("newName").and_then(Value::as_str).unwrap_or("x");
                let mut changes = serde_json::Map::new();
                for (file, text) in server.files() {
                    let edits: Vec<Value> = occurrences(&text, &word).into_iter().map(|(l, c)| json!({"range": range(l, c, c + word.len()), "newText": new_name})).collect();
                    if !edits.is_empty() {
                        changes.insert(path_to_uri(&file), Value::Array(edits));
                    }
                }
                Some(json!({"changes": changes}))
            }
            "textDocument/prepareCallHierarchy" => {
                let path = doc_path().unwrap();
                let (line, ch) = pos();
                let word = word_at(&server.text(&path), line, ch);
                let mut items = Vec::new();
                for (file, text) in server.files() {
                    for (name, l, c, end) in functions(&text) {
                        if name == word {
                            items.push(json!({"name": name, "kind": 12, "uri": path_to_uri(&file), "range": {"start": {"line": l, "character": 0}, "end": {"line": end, "character": 1}}, "selectionRange": range(l, c, c + name.len())}));
                        }
                    }
                }
                Some(Value::Array(items))
            }
            "callHierarchy/incomingCalls" => {
                let target = params.pointer("/item/name").and_then(Value::as_str).unwrap_or("").to_string();
                let mut calls = Vec::new();
                for (file, text) in server.files() {
                    let lines: Vec<&str> = text.lines().collect();
                    for (name, l, c, end) in functions(&text) {
                        let sites: Vec<Value> = (l + 1..=end.min(lines.len().saturating_sub(1)))
                            .filter_map(|i| lines[i].find(&format!("{target}(")).map(|col| range(i, col, col + target.len())))
                            .collect();
                        if !sites.is_empty() {
                            calls.push(json!({"from": {"name": name, "kind": 12, "uri": path_to_uri(&file), "range": range(l, 0, 1), "selectionRange": range(l, c, c + name.len())}, "fromRanges": sites}));
                        }
                    }
                }
                Some(Value::Array(calls))
            }
            _ => {
                if id.is_some() {
                    Some(Value::Null)
                } else {
                    None
                }
            }
        };
        if let (Some(id), Some(result)) = (id, result) {
            write_message(&mut out, &json!({"jsonrpc": "2.0", "id": id, "result": result})).unwrap();
        }
    }
}

use crate::tools::execute_tool;

fn write(dir: &Path, rel: &str, text: &str) {
    let path = dir.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

#[tokio::test]
async fn edits_report_only_the_errors_they_introduce_via_the_server() {
    let dir = tempfile::tempdir().unwrap();
    let root = meccha_sys::path::canonicalize(&dir.path()).unwrap();
    let ctx = fake_context(&root);
    write(&root, "src/lib.rs", "fn a() {\n    let x = ERROR_HERE;\n}\n\nfn b() {\n    one();\n}\n");
    // The existing error is not reported; the new one is.
    let out = execute_tool(&ctx, "Edit", &json!({"file_path": "src/lib.rs", "old_string": "    one();", "new_string": "    ERROR_HERE();"})).await;
    assert!(!out.is_error, "{}", out.output);
    assert!(out.output.contains("Checks: 1 new error via fake-lsp"), "{}", out.output);
    assert!(out.output.contains("src/lib.rs:6:5 error[E1] fake error"), "{}", out.output);
    assert!(!out.output.contains("src/lib.rs:2:"), "{}", out.output);
    // An edit elsewhere introduces nothing, though errors remain.
    let out = execute_tool(&ctx, "Edit", &json!({"file_path": "src/lib.rs", "old_string": "fn b()", "new_string": "fn b2()"})).await;
    assert!(out.output.contains("Checks: no new problems via fake-lsp"), "{}", out.output);
    // A change that breaks another file's callers is reported there.
    write(&root, "src/user.rs", "fn user() {\n    old_api();\n}\n");
    let out = execute_tool(&ctx, "Write", &json!({"file_path": "src/api.rs", "content": "fn new_api() {}\n"})).await;
    assert!(!out.is_error, "{}", out.output);
    assert!(out.output.contains("src/user.rs:2:5 error cannot find function `old_api`"), "{}", out.output);
    crate::code::lsp::servers::stop(Some(&root.join("src/lib.rs"))).await;
}

#[tokio::test]
async fn lsp_tool_navigates_renames_and_reports() {
    let dir = tempfile::tempdir().unwrap();
    let root = meccha_sys::path::canonicalize(&dir.path()).unwrap();
    let ctx = fake_context(&root);
    write(&root, "src/lib.rs", "fn helper(x: u32) -> u32 {\n    x + 1\n}\n\nfn main_loop() {\n    let y = helper(2);\n}\n");
    write(&root, "src/other.rs", "fn other() {\n    helper(3);\n}\n");
    let def = execute_tool(&ctx, "Lsp", &json!({"action": "definition", "symbol": "helper"})).await;
    assert!(!def.is_error, "{}", def.output);
    assert!(def.output.contains("via fake-lsp") && def.output.contains("src/lib.rs:1:4  fn helper(x: u32) -> u32 {"), "{}", def.output);
    let body = execute_tool(&ctx, "Lsp", &json!({"action": "definition", "file_path": "src/other.rs", "line": 2, "column": 6, "include_body": true})).await;
    assert!(body.output.contains("     2\t    x + 1"), "{}", body.output);
    let refs = execute_tool(&ctx, "Lsp", &json!({"action": "references", "file_path": "src/lib.rs", "symbol": "helper"})).await;
    assert!(refs.output.contains("3 references to `helper` in 2 files via fake-lsp"), "{}", refs.output);
    let hover = execute_tool(&ctx, "Lsp", &json!({"action": "hover", "file_path": "src/lib.rs", "symbol": "helper"})).await;
    assert!(hover.output.contains("Fake docs."), "{}", hover.output);
    let symbols = execute_tool(&ctx, "Lsp", &json!({"action": "symbols", "file_path": "src/lib.rs"})).await;
    assert!(symbols.output.contains("function helper  1–3") && symbols.output.contains("function main_loop  5–7"), "{}", symbols.output);
    let callers = execute_tool(&ctx, "Lsp", &json!({"action": "incoming_calls", "file_path": "src/lib.rs", "symbol": "helper"})).await;
    assert!(callers.output.contains("main_loop  src/lib.rs:5") && callers.output.contains("other  src/other.rs:1"), "{}", callers.output);
    let ws = execute_tool(&ctx, "Lsp", &json!({"action": "workspace_symbols", "query": "help"})).await;
    assert!(ws.output.contains("src/lib.rs:1  function helper"), "{}", ws.output);
    // Rename edits both files through the write path (undoable) and checks them.
    let renamed = execute_tool(&ctx, "Lsp", &json!({"action": "rename", "file_path": "src/lib.rs", "symbol": "helper", "new_name": "assist"})).await;
    assert!(!renamed.is_error, "{}", renamed.output);
    assert!(renamed.output.contains("3 edits in 2 files"), "{}", renamed.output);
    assert!(std::fs::read_to_string(root.join("src/other.rs")).unwrap().contains("assist(3)"));
    assert!(renamed.output.contains("Checks: no new problems via fake-lsp"), "{}", renamed.output);
    crate::tools::rewind_checkpoints(&ctx, 2).unwrap();
    assert!(std::fs::read_to_string(root.join("src/other.rs")).unwrap().contains("helper(3)"));
    // Diagnostics for a file, and an ambiguous symbol is listed.
    write(&root, "src/bad.rs", "fn bad() {\n    ERROR_HERE;\n}\n");
    let diags = execute_tool(&ctx, "Lsp", &json!({"action": "diagnostics", "file_path": "src/bad.rs"})).await;
    assert!(diags.output.contains("1 problem in src/bad.rs (1 error) via fake-lsp") && diags.output.contains("src/bad.rs:2:5 error[E1]"), "{}", diags.output);
    write(&root, "src/dup.rs", "fn helper() {}\n");
    let ambiguous = execute_tool(&ctx, "Lsp", &json!({"action": "definition", "symbol": "helper"})).await;
    assert!(ambiguous.is_error && ambiguous.output.contains("matches 2 symbols"), "{}", ambiguous.output);
    let restarted = execute_tool(&ctx, "Lsp", &json!({"action": "restart", "file_path": "src/lib.rs"})).await;
    assert!(restarted.output.contains("Stopped fake-lsp") && restarted.output.contains("Started fake-lsp"), "{}", restarted.output);
    crate::code::lsp::servers::stop(Some(&root.join("src/lib.rs"))).await;
}

#[tokio::test]
async fn without_a_server_lsp_answers_from_text_search_and_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let root = meccha_sys::path::canonicalize(&dir.path()).unwrap();
    // No Python server, whatever this machine has installed.
    let mut ctx = crate::tools::tests::test_context(&root);
    std::sync::Arc::get_mut(&mut ctx.runtime).unwrap().loaded.settings.code =
        serde_json::from_value(json!({"lsp": {"basedpyright": {"disabled": true}, "pyright": {"disabled": true}, "pylsp": {"disabled": true}}})).unwrap();
    write(&root, "app/main.py", "from util import helper\n\ndef run():\n    # helper in a comment\n    return helper(1)\n");
    write(&root, "app/util.py", "def helper(x):\n    \"\"\"Add one.\"\"\"\n    return x + 1\n");
    let def = execute_tool(&ctx, "Lsp", &json!({"action": "definition", "symbol": "helper", "include_body": true})).await;
    assert!(!def.is_error, "{}", def.output);
    assert!(def.output.contains("via text search") && def.output.contains("app/util.py:1:5  function helper") && def.output.contains("return x + 1"), "{}", def.output);
    let refs = execute_tool(&ctx, "Lsp", &json!({"action": "references", "file_path": "app/util.py", "symbol": "helper"})).await;
    // The comment does not count.
    assert!(refs.output.contains("3 matches of `helper`"), "{}", refs.output);
    let callers = execute_tool(&ctx, "Lsp", &json!({"action": "incoming_calls", "file_path": "app/util.py", "symbol": "helper"})).await;
    assert!(callers.output.contains("run  app/main.py:3"), "{}", callers.output);
    let rename = execute_tool(&ctx, "Lsp", &json!({"action": "rename", "file_path": "app/util.py", "symbol": "helper", "new_name": "x"})).await;
    assert!(rename.is_error && rename.output.contains("needs a language server"), "{}", rename.output);
    let symbols = execute_tool(&ctx, "Lsp", &json!({"action": "symbols", "file_path": "app/main.py"})).await;
    assert!(symbols.output.contains("function run  3–5") && symbols.output.contains("heuristic outline"), "{}", symbols.output);
}

/// Starting a server runs a program, decided as its command line: where
/// the engine would ask and nobody can answer, it is not started, the Lsp
/// call answers from text search and says why, and an edit's checks fall
/// back to the syntax check without asking.
#[tokio::test]
async fn servers_start_only_when_their_command_may_run() {
    let dir = tempfile::tempdir().unwrap();
    let root = meccha_sys::path::canonicalize(&dir.path()).unwrap();
    let mut ctx = fake_context(&root);
    ctx.permissions = std::sync::Arc::new(crate::permissions::PermissionEngine::new(root.clone(), vec![], crate::config::PermissionMode::AcceptEdits, false, &Default::default(), &[], &[]));
    write(&root, "src/lib.rs", "fn helper(x: u32) -> u32 {\n    x + 1\n}\n");
    let def = execute_tool(&ctx, "Lsp", &json!({"action": "definition", "symbol": "helper"})).await;
    assert!(def.output.contains("fake-lsp was not started") && def.output.contains("this session cannot ask") && def.output.contains("via text search"), "{}", def.output);
    let edit = execute_tool(&ctx, "Edit", &json!({"file_path": "src/lib.rs", "old_string": "x + 1", "new_string": "x + 2"})).await;
    assert!(!edit.is_error && !edit.output.contains("fake-lsp"), "{}", edit.output);
    assert!(crate::code::lsp::servers::running().iter().all(|c| !c.root.starts_with(&root)));
}

#[test]
fn positions_convert_between_encodings() {
    let line = "let é = \"😀\"; x";
    let col = line.chars().position(|c| c == 'x').unwrap();
    assert_eq!(super::Encoding::Utf16.to_lsp(line, col), 14);
    assert_eq!(super::Encoding::Utf8.to_lsp(line, col), 17);
    assert_eq!(super::Encoding::Utf16.from_lsp(line, 14), col);
    assert_eq!(super::Encoding::Utf8.from_lsp(line, 17), col);
}

/// With a working rust-analyzer installed, a real server answers; skipped
/// (and says so) where there is none, as on machines with only the rustup
/// proxy.
#[tokio::test]
async fn real_rust_analyzer_when_installed() {
    let spec = super::servers::builtin().into_iter().find(|s| s.name == "rust-analyzer").unwrap();
    if super::servers::available(&spec).await.is_none() {
        eprintln!("skipping: rust-analyzer is not installed");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let root = meccha_sys::path::canonicalize(&dir.path()).unwrap();
    let mut ctx = crate::tools::tests::test_context(&root);
    std::sync::Arc::get_mut(&mut ctx.runtime).unwrap().loaded.settings.code = serde_json::from_value(json!({"startServers": true})).unwrap();
    write(&root, "Cargo.toml", "[package]\nname = \"ra_probe\"\nversion = \"0.1.0\"\nedition = \"2021\"\n");
    write(&root, "src/lib.rs", "pub fn helper() -> u32 {\n    1\n}\n\npub fn caller() -> u32 {\n    helper()\n}\n");
    // Indexing takes a while on a cold start: retry until it answers.
    let mut last = String::new();
    for _ in 0..60 {
        let out = execute_tool(&ctx, "Lsp", &json!({"action": "definition", "file_path": "src/lib.rs", "line": 6, "column": 5})).await;
        last = out.output.clone();
        if out.output.contains("via rust-analyzer") && out.output.contains("src/lib.rs:1:8") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    }
    crate::code::lsp::servers::stop(Some(&root.join("src/lib.rs"))).await;
    assert!(last.contains("src/lib.rs:1:8"), "{last}");
}
