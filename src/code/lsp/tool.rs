//! The `Lsp` tool: definition, references, hover, symbols, implementations,
//! call hierarchy, rename and diagnostics from the project's language
//! server, with text-search answers (marked as such) when none is
//! installed.

use super::servers::{self, Lookup};
use super::{FileCache, LspClient};
use crate::code::outline::{self, Symbol};
use crate::code::transport::{path_to_uri, uri_to_path};
use crate::code::{int_arg, language_of, rel, settings, str_arg, FileChange};
use crate::provider::ToolDef;
use crate::tools::{ToolContext, ToolOutcome};
use futures_util::future::BoxFuture;
use regex::Regex;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub fn tool_def() -> ToolDef {
    ToolDef::new(
        "Lsp",
        "Code intelligence from the project's language server (rust-analyzer, pyright, typescript-language-server, gopls, clangd and others, detected automatically): go to definition, find references, callers and callees, hover docs and types, file and workspace symbols, implementations, project-wide rename, and current diagnostics. Name the target by symbol (\"parse_config\", \"Config::load\", \"Store.add\") with an optional file_path, or by file_path + line + column (1-based). Prefer it over Grep for 'where is X defined / used / called': results are exact, not text matches. When no server is installed it answers from a text search and says so. rename edits every file through the normal write path (undoable) and reports any errors it caused.",
        json!({
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["definition", "references", "hover", "symbols", "workspace_symbols", "implementations", "type_definition", "incoming_calls", "outgoing_calls", "rename", "diagnostics", "restart"]},
                "file_path": {"type": "string", "description": "File the symbol or position is in (required for symbols; optional with symbol)."},
                "symbol": {"type": "string", "description": "Symbol name, optionally qualified: name, Type::method or Class.method."},
                "line": {"type": "integer", "minimum": 1, "description": "1-based line (with column, or to pick among same-named symbols)."},
                "column": {"type": "integer", "minimum": 1, "description": "1-based character column on line."},
                "query": {"type": "string", "description": "workspace_symbols: text to search symbol names for."},
                "new_name": {"type": "string", "description": "rename: the new name."},
                "include_body": {"type": "boolean", "description": "definition: also return the full source of the definition."},
                "max_results": {"type": "integer", "minimum": 1, "maximum": 500, "description": "Most results to list (default 50)."}
            },
            "required": ["action"]
        }),
    )
}

/// The target a positional action works on.
struct Target {
    path: PathBuf,
    text: String,
    /// 0-based line and character column.
    line: usize,
    col: usize,
    name: String,
}

pub fn run<'a>(ctx: &'a ToolContext, input: &'a Value) -> BoxFuture<'a, ToolOutcome> {
    Box::pin(run_unboxed(ctx, input))
}

async fn run_unboxed(ctx: &ToolContext, input: &Value) -> ToolOutcome {
    let Some(action) = str_arg(input, "action") else {
        return ToolOutcome::err("Lsp requires 'action' (definition, references, hover, symbols, workspace_symbols, implementations, type_definition, incoming_calls, outgoing_calls, rename, diagnostics, restart).");
    };
    let file = str_arg(input, "file_path").map(|raw| crate::config::resolve_user_path(raw, &ctx.cwd));
    if let Some(file) = &file {
        if !file.exists() {
            return ToolOutcome::err(format!("{} does not exist.", rel(ctx, file)));
        }
    }
    let max = int_arg(input, "max_results", 50, 1, 500) as usize;
    match action {
        "restart" => restart(ctx, file.as_deref()).await,
        "diagnostics" => diagnostics(ctx, file.as_deref(), max).await,
        "symbols" => {
            let Some(file) = file else { return ToolOutcome::err("symbols needs file_path (use workspace_symbols with query to search the project).") };
            symbols(ctx, &file).await
        }
        "workspace_symbols" => {
            let Some(query) = str_arg(input, "query").or_else(|| str_arg(input, "symbol")) else { return ToolOutcome::err("workspace_symbols needs 'query'.") };
            workspace_symbols(ctx, file.as_deref(), query, max).await
        }
        "definition" | "references" | "hover" | "implementations" | "type_definition" | "incoming_calls" | "outgoing_calls" | "rename" => {
            let target = match target(ctx, input, file.as_deref()).await {
                Ok(t) => t,
                Err(message) => return ToolOutcome::err(message),
            };
            let lookup = servers::client_for(settings(ctx), &ctx.cwd, &target.path, servers::Start::Ask(ctx)).await;
            let client = match lookup {
                Lookup::Ready(client) => client,
                other => return fallback(ctx, action, &target, input, max, &why_no_server(other)).await,
            };
            client.refresh_open();
            client.sync(&target.path, &target.text);
            match action {
                "rename" => rename(ctx, &client, &target, input).await,
                "hover" => hover(&client, &target).await,
                "incoming_calls" | "outgoing_calls" => calls(ctx, &client, &target, action == "incoming_calls", max).await,
                "references" => references(ctx, &client, &target, max).await,
                _ => locations(ctx, &client, &target, action, input.get("include_body").and_then(Value::as_bool).unwrap_or(false), max).await,
            }
        }
        other => ToolOutcome::err(format!("Unknown Lsp action '{other}'.")),
    }
}

fn plural(n: usize, noun: &str) -> String {
    format!("{n} {noun}{}", if n == 1 { "" } else { "s" })
}

fn why_no_server(lookup: Lookup) -> String {
    match lookup {
        Lookup::Missing { hint } => hint,
        Lookup::Failed { reason } => reason,
        Lookup::NotRunning { name } => format!("{name} is not running"),
        Lookup::None | Lookup::Ready(_) => "no language server handles this file type".into(),
    }
}

fn indexing_note(client: &LspClient) -> String {
    match client.indexing() {
        Some(what) => format!(" (status: {} is still indexing: {what}; results may be incomplete, try again shortly)", client.name),
        None => String::new(),
    }
}

/// Resolve the call's position: line+column, a symbol name (in file_path
/// or the workspace), or a line alone (its definition's name, or its first
/// identifier).
async fn target(ctx: &ToolContext, input: &Value, file: Option<&Path>) -> Result<Target, String> {
    let line = input.get("line").and_then(Value::as_u64).map(|l| l.max(1) as usize - 1);
    let column = input.get("column").and_then(Value::as_u64).map(|c| c.max(1) as usize - 1);
    let symbol = str_arg(input, "symbol");
    let Some(path) = file.map(Path::to_path_buf) else {
        let Some(symbol) = symbol else { return Err("Give symbol, or file_path with line and column.".into()) };
        return find_in_workspace(ctx, symbol).await;
    };
    let text = crate::code::read_to_string(&path).map_err(|err| format!("Cannot read {}: {err}", rel(ctx, &path)))?;
    let lines: Vec<&str> = text.lines().collect();
    if let (Some(line), Some(col)) = (line, column) {
        let line_text = lines.get(line).ok_or_else(|| format!("{} has {} lines; line {} is past the end.", rel(ctx, &path), lines.len(), line + 1))?;
        let name = word_at(line_text, col).unwrap_or_default();
        return Ok(Target { path, text: text.clone(), line, col, name });
    }
    if let Some(symbol) = symbol {
        let symbols = file_symbols(ctx, &path, &text).await.0;
        let mut found: Vec<&Symbol> = outline::find(&symbols, symbol);
        if let Some(line) = line {
            found.sort_by_key(|s| s.line.abs_diff(line));
            found.truncate(1);
        }
        return match found.as_slice() {
            [one] => Ok(Target { path: path.clone(), text: text.clone(), line: one.line, col: one.column, name: one.name.clone() }),
            [] => {
                // Not defined in this file: its first use here.
                let short = symbol.rsplit(['.', ':']).next().unwrap_or(symbol);
                let re = Regex::new(&format!(r"\b{}\b", regex::escape(short))).map_err(|e| e.to_string())?;
                let masked = outline::mask(language_of(&path).unwrap_or(""), &text);
                for (i, l) in masked.lines().enumerate() {
                    if let Some(m) = re.find(l) {
                        return Ok(Target { path: path.clone(), text: text.clone(), line: i, col: l[..m.start()].chars().count(), name: short.to_string() });
                    }
                }
                Err(format!("`{symbol}` does not appear in {}. Leave out file_path to search the workspace.", rel(ctx, &path)))
            }
            many => Err(format!(
                "`{symbol}` names {} symbols in {}; pass line to pick one:\n{}",
                many.len(),
                rel(ctx, &path),
                many.iter().map(|s| format!("{}:{}  {} {}", rel(ctx, &path), s.line + 1, s.kind, s.qualified())).collect::<Vec<_>>().join("\n")
            )),
        };
    }
    if let Some(line) = line {
        let line_text = lines.get(line).ok_or_else(|| format!("{} has {} lines.", rel(ctx, &path), lines.len()))?;
        let symbols = file_symbols(ctx, &path, &text).await.0;
        if let Some(def) = symbols.iter().find(|s| s.line == line) {
            return Ok(Target { path: path.clone(), text: text.clone(), line, col: def.column, name: def.name.clone() });
        }
        let masked = outline::mask(language_of(&path).unwrap_or(""), &text);
        let masked_line = masked.lines().nth(line).unwrap_or(line_text);
        let ident = Regex::new(r"[A-Za-z_][A-Za-z0-9_]*").unwrap();
        const SKIP: &[&str] = &["let", "const", "var", "fn", "def", "pub", "return", "if", "else", "for", "while", "mut", "async", "await", "function", "class", "struct", "impl", "use", "import", "from", "self", "this"];
        if let Some(m) = ident.find_iter(masked_line).find(|m| !SKIP.contains(&m.as_str())) {
            return Ok(Target { path: path.clone(), text: text.clone(), line, col: masked_line[..m.start()].chars().count(), name: m.as_str().to_string() });
        }
        return Err(format!("No identifier on line {} of {}; pass column or symbol.", line + 1, rel(ctx, &path)));
    }
    Err("Give symbol, or line and column, with file_path.".into())
}

fn word_at(line: &str, col: usize) -> Option<String> {
    let chars: Vec<char> = line.chars().collect();
    let is_word = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    let col = col.min(chars.len().saturating_sub(1));
    if chars.is_empty() || !is_word(chars[col]) {
        return None;
    }
    let start = (0..=col).rev().take_while(|&i| is_word(chars[i])).last().unwrap_or(col);
    let end = (col..chars.len()).take_while(|&i| is_word(chars[i])).last().unwrap_or(col);
    Some(chars[start..=end].iter().collect())
}

/// A symbol defined somewhere in the workspace: by the language server's
/// workspace symbols when one runs, else by outlines of files that mention
/// it.
async fn find_in_workspace(ctx: &ToolContext, symbol: &str) -> Result<Target, String> {
    let short = symbol.rsplit(['.', ':']).next().unwrap_or(symbol).trim_end_matches("()");
    let container = symbol.trim_end_matches(short).trim_end_matches(['.', ':']);
    let container = container.rsplit(['.', ':']).next().unwrap_or("");
    if let Some(client) = workspace_client(ctx).await {
        if let Ok(result) = client.request("workspace/symbol", json!({"query": short})).await {
            let mut hits: Vec<(PathBuf, usize, usize, String)> = Vec::new();
            let mut cache = FileCache::default();
            for item in result.as_array().cloned().unwrap_or_default() {
                if item.get("name").and_then(Value::as_str).map(|n| n.trim_end_matches("()")) != Some(short) {
                    continue;
                }
                let item_container = item.get("containerName").and_then(Value::as_str).unwrap_or("");
                if !container.is_empty() && !item_container.ends_with(container) {
                    continue;
                }
                let Some(path) = item.pointer("/location/uri").and_then(Value::as_str).and_then(uri_to_path) else { continue };
                let Some(range) = item.pointer("/location/range") else { continue };
                let (line, col) = client.start_of(&path, range, &mut cache);
                hits.push((path, line, col, item_container.to_string()));
            }
            match hits.len() {
                1 => {
                    let (path, line, col, _) = hits.remove(0);
                    let text = crate::code::read_to_string(&path).map_err(|e| e.to_string())?;
                    return Ok(Target { path, text, line, col, name: short.to_string() });
                }
                0 => {}
                n => {
                    let listed: Vec<String> = hits.iter().take(20).map(|(p, l, _, c)| format!("{}:{}  {}{}", rel(ctx, p), l + 1, if c.is_empty() { String::new() } else { format!("{c}::") }, short)).collect();
                    return Err(format!("`{symbol}` matches {n} symbols; pass file_path (and line) to pick one:\n{}", listed.join("\n")));
                }
            }
        }
    }
    let defs = text_definitions(ctx, short, None, 20);
    let defs: Vec<_> = defs.into_iter().filter(|(_, s)| container.is_empty() || s.container.as_deref() == Some(container)).collect();
    match defs.as_slice() {
        [(path, s)] => {
            let text = crate::code::read_to_string(path).map_err(|e| e.to_string())?;
            Ok(Target { path: path.clone(), text, line: s.line, col: s.column, name: s.name.clone() })
        }
        [] => Err(format!("No definition of `{symbol}` was found in the workspace. Check the name, or pass file_path with line and column.")),
        many => Err(format!(
            "`{symbol}` is defined {} times; pass file_path (and line) to pick one:\n{}",
            many.len(),
            many.iter().map(|(p, s)| format!("{}:{}  {} {}", rel(ctx, p), s.line + 1, s.kind, s.qualified())).collect::<Vec<_>>().join("\n")
        )),
    }
}

/// A running (or startable) client for the workspace's main language.
async fn workspace_client(ctx: &ToolContext) -> Option<Arc<LspClient>> {
    let running = servers::running();
    if let Some(client) = running.iter().find(|c| ctx.cwd.starts_with(&c.root) || c.root.starts_with(&ctx.cwd)) {
        client.refresh_open();
        return Some(client.clone());
    }
    let file = representative_file(&ctx.cwd)?;
    match servers::client_for(settings(ctx), &ctx.cwd, &file, servers::Start::Ask(ctx)).await {
        Lookup::Ready(client) => {
            client.sync_from_disk(&file);
            Some(client)
        }
        _ => None,
    }
}

/// The first file of the workspace's most common source language.
fn representative_file(cwd: &Path) -> Option<PathBuf> {
    let files = crate::code::walk_files(cwd, 3_000, |p| language_of(p).is_some_and(crate::code::is_source_language));
    let mut counts: BTreeMap<&'static str, (usize, PathBuf)> = BTreeMap::new();
    for file in &files {
        let lang = language_of(file).unwrap_or("");
        let entry = counts.entry(lang).or_insert((0, file.clone()));
        entry.0 += 1;
    }
    counts.into_values().max_by_key(|(n, _)| *n).map(|(_, p)| p)
}

/// The symbols of a file: from its language server when one is running,
/// else the outline. Second value: the engine.
pub(crate) async fn file_symbols(ctx: &ToolContext, path: &Path, text: &str) -> (Vec<Symbol>, String) {
    if let Lookup::Ready(client) = servers::client_for(settings(ctx), &ctx.cwd, path, servers::Start::Never).await {
        client.sync(path, text);
        if let Ok(result) = client.request("textDocument/documentSymbol", json!({"textDocument": {"uri": path_to_uri(path)}})).await {
            let mut out = Vec::new();
            let heuristic = outline::outline(path, text).map(|o| o.symbols).unwrap_or_default();
            flatten_symbols(&client, text, &heuristic, result.as_array().map(Vec::as_slice).unwrap_or(&[]), None, &mut out);
            if !out.is_empty() {
                return (out, client.name.clone());
            }
        }
    }
    match outline::outline(path, text) {
        Some(o) => (o.symbols, o.engine.to_string()),
        None => (Vec::new(), "no outline".into()),
    }
}

fn kind_name(kind: u64) -> &'static str {
    match kind {
        2 => "module",
        3 => "namespace",
        5 => "class",
        6 => "method",
        8 => "field",
        9 => "constructor",
        10 => "enum",
        11 => "interface",
        12 => "function",
        13 => "variable",
        14 => "constant",
        22 => "enum member",
        23 => "struct",
        26 => "type parameter",
        19 => "object",
        _ => "symbol",
    }
}

/// The server's symbols as outline symbols; `heuristic` (the outline's own
/// symbols) supplies the doc-comment start a server range leaves out.
fn flatten_symbols(client: &LspClient, text: &str, heuristic: &[Symbol], items: &[Value], container: Option<&str>, out: &mut Vec<Symbol>) {
    let lines: Vec<&str> = text.lines().collect();
    for item in items {
        let name = item.get("name").and_then(Value::as_str).unwrap_or("").to_string();
        let kind = kind_name(item.get("kind").and_then(Value::as_u64).unwrap_or(0));
        // DocumentSymbol (range + selectionRange) or SymbolInformation (location).
        let range = item.get("range").or_else(|| item.pointer("/location/range"));
        let selection = item.get("selectionRange").or(range);
        let (Some(range), Some(selection)) = (range, selection) else { continue };
        let start = range.pointer("/start/line").and_then(Value::as_u64).unwrap_or(0) as usize;
        let end = range.pointer("/end/line").and_then(Value::as_u64).unwrap_or(start as u64) as usize;
        let line = selection.pointer("/start/line").and_then(Value::as_u64).unwrap_or(start as u64) as usize;
        let units = selection.pointer("/start/character").and_then(Value::as_u64).unwrap_or(0) as u32;
        let column = lines.get(line).map(|l| client.encoding().from_lsp(l, units)).unwrap_or(0);
        let item_container = container.map(str::to_string).or_else(|| item.get("containerName").and_then(Value::as_str).filter(|c| !c.is_empty()).map(str::to_string));
        // Include the doc comment and attributes above, as the outline does.
        let start = heuristic.iter().find(|s| s.line == line).map(|s| s.start.min(start)).unwrap_or(start);
        out.push(Symbol { name: name.clone(), kind, container: item_container, start, line, column, end, signature: lines.get(line).map(|l| l.trim().to_string()).unwrap_or_default() });
        if let Some(children) = item.get("children").and_then(Value::as_array) {
            flatten_symbols(client, text, heuristic, children, Some(&name), out);
        }
    }
}

/// Source line `line` (0-based) of `path`, trimmed and cut for listing.
fn snippet(cache: &mut FileCache, path: &Path, line: usize) -> String {
    let text = cache.line(path, line).unwrap_or_default();
    crate::tools::truncate_text(text.trim(), 160)
}

/// (path, line, col, end line) of a Location or LocationLink.
fn location_of(client: &LspClient, value: &Value, cache: &mut FileCache) -> Option<(PathBuf, usize, usize, usize)> {
    let uri = value.get("uri").or_else(|| value.get("targetUri")).and_then(Value::as_str)?;
    let path = uri_to_path(uri)?;
    let range = value.get("targetSelectionRange").or_else(|| value.get("range"))?;
    let full = value.get("targetRange").unwrap_or(range);
    let (line, col) = client.start_of(&path, range, cache);
    let end = full.pointer("/end/line").and_then(Value::as_u64).unwrap_or(line as u64) as usize;
    Some((path, line, col, end))
}

fn as_list(value: Value) -> Vec<Value> {
    match value {
        Value::Array(items) => items,
        Value::Null => Vec::new(),
        other => vec![other],
    }
}

async fn locations(ctx: &ToolContext, client: &LspClient, t: &Target, action: &str, include_body: bool, max: usize) -> ToolOutcome {
    let method = match action {
        "implementations" => "textDocument/implementation",
        "type_definition" => "textDocument/typeDefinition",
        _ => "textDocument/definition",
    };
    let params = json!({"textDocument": {"uri": path_to_uri(&t.path)}, "position": client.position(&t.text, t.line, t.col)});
    let result = match client.request(method, params).await {
        Ok(v) => v,
        Err(err) => return ToolOutcome::err(format!("{} could not answer {action} for `{}`: {err}{}", client.name, t.name, indexing_note(client))),
    };
    let mut cache = FileCache::default();
    let found: Vec<(PathBuf, usize, usize, usize)> = as_list(result).iter().filter_map(|v| location_of(client, v, &mut cache)).collect();
    let what = action.replace('_', " ");
    if found.is_empty() {
        return ToolOutcome::ok(format!("No {what} found for `{}` at {}:{}:{} via {}{}.", t.name, rel(ctx, &t.path), t.line + 1, t.col + 1, client.name, indexing_note(client)));
    }
    let mut out = format!("{} {what}{} of `{}` via {}{}:", found.len(), if found.len() == 1 { "" } else { "s" }, t.name, client.name, indexing_note(client));
    for (path, line, col, end) in found.iter().take(max) {
        out.push_str(&format!("\n{}:{}:{}  {}", rel(ctx, path), line + 1, col + 1, snippet(&mut cache, path, *line)));
        if include_body {
            out.push_str(&body_of(ctx, path, *line, *end).await);
        }
    }
    if found.len() > max {
        out.push_str(&format!("\n(+{} more)", found.len() - max));
    }
    ToolOutcome::ok(out)
}

/// The full source of the definition at `line` (its outline range, or up
/// to `end`), numbered, at most 200 lines.
async fn body_of(ctx: &ToolContext, path: &Path, line: usize, end: usize) -> String {
    let Ok(text) = crate::code::read_to_string(path) else { return String::new() };
    let (symbols, _) = file_symbols(ctx, path, &text).await;
    let (start, stop) = match symbols.iter().find(|s| s.line == line).or_else(|| outline::enclosing(&symbols, line)) {
        Some(s) => (s.start, s.end),
        None => (line, end.max(line)),
    };
    let lines: Vec<&str> = text.lines().collect();
    let stop = stop.min(lines.len().saturating_sub(1)).min(start + 199);
    let mut out = String::from("\n");
    for (i, l) in lines.iter().enumerate().take(stop + 1).skip(start) {
        out.push_str(&format!("{:>6}\t{l}\n", i + 1));
    }
    out.trim_end().to_string()
}

async fn references(ctx: &ToolContext, client: &LspClient, t: &Target, max: usize) -> ToolOutcome {
    let params = json!({"textDocument": {"uri": path_to_uri(&t.path)}, "position": client.position(&t.text, t.line, t.col), "context": {"includeDeclaration": true}});
    let result = match client.request("textDocument/references", params).await {
        Ok(v) => v,
        Err(err) => return ToolOutcome::err(format!("{} could not find references to `{}`: {err}{}", client.name, t.name, indexing_note(client))),
    };
    let mut cache = FileCache::default();
    let found: Vec<(PathBuf, usize, usize, usize)> = as_list(result).iter().filter_map(|v| location_of(client, v, &mut cache)).collect();
    if found.is_empty() {
        return ToolOutcome::ok(format!("No references to `{}` found via {}{}.", t.name, client.name, indexing_note(client)));
    }
    ToolOutcome::ok(group_by_file(ctx, &format!("references to `{}`", t.name), &format!("via {}{}", client.name, indexing_note(client)), &found, max, &mut cache))
}

fn group_by_file(ctx: &ToolContext, what: &str, via: &str, found: &[(PathBuf, usize, usize, usize)], max: usize, cache: &mut FileCache) -> String {
    let mut by_file: BTreeMap<String, Vec<(usize, usize, PathBuf)>> = BTreeMap::new();
    for (path, line, col, _) in found {
        by_file.entry(rel(ctx, path)).or_default().push((*line, *col, path.clone()));
    }
    let mut out = format!("{} {what} in {} file{} {via}:", found.len(), by_file.len(), if by_file.len() == 1 { "" } else { "s" });
    let mut shown = 0;
    for (file, mut hits) in by_file {
        if shown >= max {
            break;
        }
        hits.sort();
        hits.dedup_by_key(|h| (h.0, h.1));
        out.push_str(&format!("\n{file}"));
        for (line, col, path) in hits {
            if shown >= max {
                break;
            }
            out.push_str(&format!("\n  {}:{}  {}", line + 1, col + 1, snippet(cache, &path, line)));
            shown += 1;
        }
    }
    if found.len() > shown {
        out.push_str(&format!("\n(+{} more; raise max_results to see them)", found.len() - shown));
    }
    out
}

async fn hover(client: &LspClient, t: &Target) -> ToolOutcome {
    let params = json!({"textDocument": {"uri": path_to_uri(&t.path)}, "position": client.position(&t.text, t.line, t.col)});
    let result = match client.request("textDocument/hover", params).await {
        Ok(v) => v,
        Err(err) => return ToolOutcome::err(format!("{} could not hover `{}`: {err}", client.name, t.name)),
    };
    fn text_of(v: &Value) -> String {
        match v {
            Value::String(s) => s.clone(),
            Value::Array(items) => items.iter().map(text_of).collect::<Vec<_>>().join("\n\n"),
            Value::Object(map) => match (map.get("language"), map.get("value")) {
                (Some(lang), Some(value)) => format!("```{}\n{}\n```", lang.as_str().unwrap_or(""), value.as_str().unwrap_or("")),
                (None, Some(value)) => value.as_str().unwrap_or("").to_string(),
                _ => String::new(),
            },
            _ => String::new(),
        }
    }
    let text = result.get("contents").map(text_of).unwrap_or_default();
    if text.trim().is_empty() {
        return ToolOutcome::ok(format!("No hover information for `{}` via {}{}.", t.name, client.name, indexing_note(client)));
    }
    ToolOutcome::ok(format!("`{}` via {}:\n{}", t.name, client.name, crate::tools::truncate_text(text.trim(), 4_000)))
}

async fn calls(ctx: &ToolContext, client: &LspClient, t: &Target, incoming: bool, max: usize) -> ToolOutcome {
    let params = json!({"textDocument": {"uri": path_to_uri(&t.path)}, "position": client.position(&t.text, t.line, t.col)});
    let items = match client.request("textDocument/prepareCallHierarchy", params).await {
        Ok(v) => as_list(v),
        Err(err) => return ToolOutcome::err(format!("{} has no call hierarchy for `{}`: {err}", client.name, t.name)),
    };
    let Some(item) = items.into_iter().next() else {
        return ToolOutcome::ok(format!("`{}` is not a function {} can trace calls for.", t.name, client.name));
    };
    let method = if incoming { "callHierarchy/incomingCalls" } else { "callHierarchy/outgoingCalls" };
    let result = match client.request(method, json!({"item": item})).await {
        Ok(v) => as_list(v),
        Err(err) => return ToolOutcome::err(format!("{} could not list calls: {err}", client.name)),
    };
    let mut cache = FileCache::default();
    let key = if incoming { "from" } else { "to" };
    let mut rows = Vec::new();
    for call in &result {
        let Some(other) = call.get(key) else { continue };
        let name = other.get("name").and_then(Value::as_str).unwrap_or("?");
        let Some(path) = other.get("uri").and_then(Value::as_str).and_then(uri_to_path) else { continue };
        let range = other.get("selectionRange").or_else(|| other.get("range")).cloned().unwrap_or(Value::Null);
        let (line, _) = client.start_of(&path, &range, &mut cache);
        // Where the calls are: in the caller (incoming) or in this function (outgoing).
        let site_path = if incoming { path.clone() } else { t.path.clone() };
        let sites: Vec<String> = call
            .get("fromRanges")
            .and_then(Value::as_array)
            .map(|ranges| ranges.iter().take(3).map(|r| format!("{}", client.start_of(&site_path, r, &mut cache).0 + 1)).collect())
            .unwrap_or_default();
        rows.push(format!("{name}  {}:{}{}", rel(ctx, &path), line + 1, if sites.is_empty() { String::new() } else { format!("  (calls at {} line {})", rel(ctx, &site_path), sites.join(", ")) }));
    }
    let what = if incoming { "callers of" } else { "calls made by" };
    if rows.is_empty() {
        return ToolOutcome::ok(format!("No {what} `{}` found via {}{}.", t.name, client.name, indexing_note(client)));
    }
    let total = rows.len();
    rows.truncate(max);
    ToolOutcome::ok(format!("{total} {what} `{}` via {}:\n{}", t.name, client.name, rows.join("\n")))
}

/// Apply a WorkspaceEdit's text edits to a file's text. Ranges are in the
/// server's encoding.
fn apply_text_edits(client: &LspClient, text: &str, edits: &[Value]) -> Result<String, String> {
    let line_starts: Vec<usize> = std::iter::once(0).chain(text.match_indices('\n').map(|(i, _)| i + 1)).collect();
    let lines: Vec<&str> = text.split('\n').collect();
    let offset = |pos: &Value| -> Result<usize, String> {
        let line = pos.get("line").and_then(Value::as_u64).ok_or("edit without a line")? as usize;
        let units = pos.get("character").and_then(Value::as_u64).unwrap_or(0) as u32;
        if line >= line_starts.len() {
            return Ok(text.len());
        }
        let line_text = lines.get(line).copied().unwrap_or("");
        let col = client.encoding().from_lsp(line_text, units);
        let bytes: usize = line_text.chars().take(col).map(char::len_utf8).sum();
        Ok(line_starts[line] + bytes)
    };
    let mut spans: Vec<(usize, usize, String)> = Vec::new();
    for edit in edits {
        let range = edit.get("range").ok_or("edit without a range")?;
        let start = offset(range.get("start").ok_or("no start")?)?;
        let end = offset(range.get("end").ok_or("no end")?)?;
        let new_text = edit.get("newText").and_then(Value::as_str).unwrap_or("").to_string();
        spans.push((start, end.max(start), new_text));
    }
    spans.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)));
    let mut out = text.to_string();
    for (start, end, new_text) in spans {
        if end > out.len() || !out.is_char_boundary(start) || !out.is_char_boundary(end) {
            return Err("an edit falls outside the file".into());
        }
        out.replace_range(start..end, &new_text);
    }
    Ok(out)
}

async fn rename(ctx: &ToolContext, client: &LspClient, t: &Target, input: &Value) -> ToolOutcome {
    let Some(new_name) = str_arg(input, "new_name") else { return ToolOutcome::err("rename needs 'new_name'.") };
    if !client.supports("renameProvider") {
        return ToolOutcome::err(format!("{} does not support rename; use AstGrep or Edit with replace_all.", client.name));
    }
    let params = json!({"textDocument": {"uri": path_to_uri(&t.path)}, "position": client.position(&t.text, t.line, t.col), "newName": new_name});
    let edit = match client.request("textDocument/rename", params).await {
        Ok(v) if !v.is_null() => v,
        Ok(_) => return ToolOutcome::err(format!("{} cannot rename `{}` here.", client.name, t.name)),
        Err(err) => return ToolOutcome::err(format!("{} refused the rename of `{}`: {err}", client.name, t.name)),
    };
    let mut per_file: BTreeMap<PathBuf, Vec<Value>> = BTreeMap::new();
    if let Some(changes) = edit.get("changes").and_then(Value::as_object) {
        for (uri, edits) in changes {
            let Some(path) = uri_to_path(uri) else { continue };
            per_file.entry(path).or_default().extend(edits.as_array().cloned().unwrap_or_default());
        }
    }
    for change in edit.get("documentChanges").and_then(Value::as_array).cloned().unwrap_or_default() {
        if change.get("kind").is_some() {
            return ToolOutcome::err(format!("{}'s rename also creates, renames or deletes files, which Lsp does not apply. Rename those files yourself, then Edit.", client.name));
        }
        let Some(path) = change.pointer("/textDocument/uri").and_then(Value::as_str).and_then(uri_to_path) else { continue };
        per_file.entry(path).or_default().extend(change.get("edits").and_then(Value::as_array).cloned().unwrap_or_default());
    }
    if per_file.is_empty() {
        return ToolOutcome::ok(format!("Nothing to rename for `{}`.", t.name));
    }
    let mut changes = Vec::new();
    for (path, edits) in &per_file {
        if !ctx.permissions.within_workspace(path) {
            return ToolOutcome::err(format!("The rename would edit {}, outside the workspace (a dependency?). Nothing was changed.", path.display()));
        }
        let old = match crate::code::read_to_string(path) {
            Ok(t) => t,
            Err(err) => return ToolOutcome::err(format!("Cannot read {}: {err}. Nothing was changed.", rel(ctx, path))),
        };
        let new = match apply_text_edits(client, &old, edits) {
            Ok(n) => n,
            Err(err) => return ToolOutcome::err(format!("Bad edit for {}: {err}. Nothing was changed.", rel(ctx, path))),
        };
        changes.push(FileChange { path: path.clone(), old: Some(old), new: Some(new) });
    }
    if let Err(err) = crate::code::guard_protected(ctx, "Lsp", input, &changes.iter().map(|c| c.path.as_path()).collect::<Vec<_>>()) {
        return ToolOutcome::err(err);
    }
    let before = crate::code::checks::Before::capture(ctx, &changes).await;
    if let Err(err) = crate::code::apply_changes(ctx, &changes) {
        return ToolOutcome::err(err);
    }
    let edits: usize = per_file.values().map(Vec::len).sum();
    let mut out = format!("Renamed `{}` to `{new_name}` via {}: {edits} edit{} in {} file{}:", t.name, client.name, if edits == 1 { "" } else { "s" }, changes.len(), if changes.len() == 1 { "" } else { "s" });
    for (path, edits) in &per_file {
        out.push_str(&format!("\n{} ({})", rel(ctx, path), edits.len()));
    }
    let report = before.finish(ctx).await;
    if !report.is_empty() {
        out.push('\n');
        out.push_str(&report);
    }
    ToolOutcome::ok(out)
}

async fn symbols(ctx: &ToolContext, path: &Path) -> ToolOutcome {
    let Ok(text) = crate::code::read_to_string(path) else { return ToolOutcome::err(format!("Cannot read {}.", rel(ctx, path))) };
    // Start the file's server so the symbols come from it.
    let _ = servers::client_for(settings(ctx), &ctx.cwd, path, servers::Start::Ask(ctx)).await;
    let (symbols, engine) = file_symbols(ctx, path, &text).await;
    if symbols.is_empty() {
        return ToolOutcome::ok(format!("No symbols found in {} ({engine}).", rel(ctx, path)));
    }
    let mut out = format!("{} ({} lines) via {engine}:", rel(ctx, path), text.lines().count());
    for s in &symbols {
        let depth = symbols.iter().filter(|o| *o != s && o.start <= s.line && s.end <= o.end && o.line != s.line).count();
        let range = if s.end > s.line { format!("{}–{}", s.line + 1, s.end + 1) } else { format!("{}", s.line + 1) };
        out.push_str(&format!("\n{}{} {}  {range}", "  ".repeat(depth), s.kind, s.name));
    }
    ToolOutcome::ok(out)
}

async fn workspace_symbols(ctx: &ToolContext, file: Option<&Path>, query: &str, max: usize) -> ToolOutcome {
    let client = match file {
        Some(file) => match servers::client_for(settings(ctx), &ctx.cwd, file, servers::Start::Ask(ctx)).await {
            Lookup::Ready(client) => Some(client),
            _ => None,
        },
        None => workspace_client(ctx).await,
    };
    if let Some(client) = client {
        if let Ok(result) = client.request("workspace/symbol", json!({"query": query})).await {
            let mut cache = FileCache::default();
            let mut rows = Vec::new();
            for item in as_list(result) {
                let name = item.get("name").and_then(Value::as_str).unwrap_or("?");
                let kind = kind_name(item.get("kind").and_then(Value::as_u64).unwrap_or(0));
                let container = item.get("containerName").and_then(Value::as_str).filter(|c| !c.is_empty()).map(|c| format!(" (in {c})")).unwrap_or_default();
                let Some(path) = item.pointer("/location/uri").and_then(Value::as_str).and_then(uri_to_path) else { continue };
                let line = item.pointer("/location/range").map(|r| client.start_of(&path, r, &mut cache).0 + 1).map(|l| format!(":{l}")).unwrap_or_default();
                rows.push(format!("{}{line}  {kind} {name}{container}", rel(ctx, &path)));
            }
            if !rows.is_empty() {
                let total = rows.len();
                rows.truncate(max);
                return ToolOutcome::ok(format!("{total} symbols matching `{query}` via {}{}:\n{}", client.name, indexing_note(&client), rows.join("\n")));
            }
        }
    }
    // Text search over outlines.
    let needle = query.to_lowercase();
    let files = crate::code::walk_files(&ctx.cwd, 20_000, |p| language_of(p).is_some_and(crate::code::is_source_language));
    let mut rows = Vec::new();
    for path in files {
        let Ok(text) = crate::code::read_to_string(&path) else { continue };
        if !text.to_lowercase().contains(&needle) {
            continue;
        }
        let Some(o) = outline::outline(&path, &text) else { continue };
        for s in o.symbols.iter().filter(|s| s.name.to_lowercase().contains(&needle)) {
            rows.push(format!("{}:{}  {} {}", rel(ctx, &path), s.line + 1, s.kind, s.qualified()));
        }
        if rows.len() > max * 4 {
            break;
        }
    }
    if rows.is_empty() {
        return ToolOutcome::ok(format!("No symbols matching `{query}` (via outlines; no language server is running)."));
    }
    let total = rows.len();
    rows.truncate(max);
    ToolOutcome::ok(format!("{total} symbols matching `{query}` via outlines (no language server is running):\n{}", rows.join("\n")))
}

async fn diagnostics(ctx: &ToolContext, file: Option<&Path>, max: usize) -> ToolOutcome {
    let Some(path) = file else {
        let mut clients = servers::running();
        if clients.is_empty() {
            if let Some(client) = workspace_client(ctx).await {
                clients.push(client);
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            }
        }
        if clients.is_empty() {
            return ToolOutcome::ok("No language server is running for this workspace, so there are no workspace diagnostics. Pass file_path to check one file, or run the project's build/lint command.");
        }
        let mut rows = Vec::new();
        let mut errors = 0;
        let mut engines = Vec::new();
        for client in &clients {
            engines.push(format!("{}{}", client.name, indexing_note(client)));
            for (path, items) in client.all_diagnostics() {
                if !path.starts_with(&ctx.cwd) {
                    continue;
                }
                let text = crate::code::read_to_string(&path).unwrap_or_default();
                let lines: Vec<&str> = text.lines().collect();
                let mut items = items;
                items.sort_by_key(|d| (!super::is_error(d), d.range.start.line));
                for d in &items {
                    errors += usize::from(super::is_error(d));
                    rows.push(super::format_diagnostic(&rel(ctx, &path), d, lines.get(d.range.start.line as usize).copied(), client.encoding()));
                }
            }
        }
        if rows.is_empty() {
            return ToolOutcome::ok(format!("No diagnostics published via {} (servers report files they have checked; pass file_path to check one).", engines.join(", ")));
        }
        let total = rows.len();
        rows.truncate(max);
        return ToolOutcome::ok(format!("{} ({}) via {}:\n{}{}", plural(total, "diagnostic"), plural(errors, "error"), engines.join(", "), rows.join("\n"), if total > max { format!("\n(+{} more)", total - max) } else { String::new() }));
    };
    let Ok(text) = crate::code::read_to_string(path) else { return ToolOutcome::err(format!("Cannot read {}.", rel(ctx, path))) };
    let shown = rel(ctx, path);
    match servers::client_for(settings(ctx), &ctx.cwd, path, servers::Start::Ask(ctx)).await {
        Lookup::Ready(client) => {
            let Some(mut items) = client.diagnostics_for(path, &text).await else {
                return ToolOutcome::ok(format!("{} has not reported on {shown} yet{}; try again shortly.", client.name, indexing_note(&client)));
            };
            if items.is_empty() {
                return ToolOutcome::ok(format!("No problems in {shown} via {}{}.", client.name, indexing_note(&client)));
            }
            items.sort_by_key(|d| (!super::is_error(d), d.range.start.line));
            let lines: Vec<&str> = text.lines().collect();
            let errors = items.iter().filter(|d| super::is_error(d)).count();
            let total = items.len();
            let rows: Vec<String> = items.iter().take(max).map(|d| super::format_diagnostic(&shown, d, lines.get(d.range.start.line as usize).copied(), client.encoding())).collect();
            ToolOutcome::ok(format!("{} in {shown} ({}) via {}:\n{}", plural(total, "problem"), plural(errors, "error"), client.name, rows.join("\n")))
        }
        other => {
            let why = why_no_server(other);
            let lang = language_of(path).unwrap_or("");
            match crate::code::checks::syntax_problems(lang, path, &text).await {
                Some((engine, problems)) if problems.is_empty() => ToolOutcome::ok(format!("No syntax problems in {shown} via {engine} ({why}; only syntax was checked).")),
                Some((engine, problems)) => ToolOutcome::ok(format!(
                    "{} syntax problem(s) in {shown} via {engine} ({why}; only syntax was checked):\n{}",
                    problems.len(),
                    problems.iter().map(|p| format!("{shown}:{}:{} error {}", p.line, p.column, p.message)).collect::<Vec<_>>().join("\n")
                )),
                None => ToolOutcome::ok(format!("Cannot check {shown}: {why}, and no syntax checker handles it. Run the project's build or lint command.")),
            }
        }
    }
}

async fn restart(ctx: &ToolContext, file: Option<&Path>) -> ToolOutcome {
    let stopped = servers::stop(file).await;
    let mut out = if stopped.is_empty() { "No language server was running.".to_string() } else { format!("Stopped {}.", stopped.join(", ")) };
    if let Some(file) = file {
        match servers::client_for(settings(ctx), &ctx.cwd, file, servers::Start::Ask(ctx)).await {
            Lookup::Ready(client) => {
                client.sync_from_disk(file);
                let root = rel(ctx, &client.root);
                out.push_str(&format!(" Started {} for {}.", client.name, if root.is_empty() { "the workspace".to_string() } else { root }));
            }
            other => out.push_str(&format!(" No server started: {}.", why_no_server(other))),
        }
    }
    ToolOutcome::ok(out)
}

/// Definitions named `name` across the workspace by outline, same language
/// family as `like` when given.
fn text_definitions(ctx: &ToolContext, name: &str, like: Option<&str>, limit: usize) -> Vec<(PathBuf, Symbol)> {
    let files = crate::code::walk_files(&ctx.cwd, 20_000, |p| language_of(p).is_some_and(|l| crate::code::is_source_language(l) && like.is_none_or(|w| crate::code::same_family(l, w))));
    let mut out = Vec::new();
    for path in files {
        let Ok(text) = crate::code::read_to_string(&path) else { continue };
        if !text.contains(name) {
            continue;
        }
        let Some(o) = outline::outline(&path, &text) else { continue };
        for s in o.symbols.into_iter().filter(|s| s.name == name && s.kind != "impl") {
            out.push((path.clone(), s));
        }
        if out.len() >= limit {
            break;
        }
    }
    out
}

/// Word-boundary matches of `name` in same-family files, comments and
/// strings excluded: (path, line, col, line).
fn text_references(ctx: &ToolContext, name: &str, like: &str, limit: usize) -> Vec<(PathBuf, usize, usize, usize)> {
    let Ok(re) = Regex::new(&format!(r"\b{}\b", regex::escape(name))) else { return Vec::new() };
    let files = crate::code::walk_files(&ctx.cwd, 20_000, |p| language_of(p).is_some_and(|l| crate::code::same_family(l, like)));
    let mut out = Vec::new();
    for path in files {
        let Ok(text) = crate::code::read_to_string(&path) else { continue };
        if !text.contains(name) {
            continue;
        }
        let masked = outline::mask(language_of(&path).unwrap_or(""), &text);
        for (i, line) in masked.lines().enumerate() {
            for m in re.find_iter(line) {
                out.push((path.clone(), i, line[..m.start()].chars().count(), i));
                if out.len() >= limit {
                    return out;
                }
            }
        }
    }
    out
}

/// Answers without a language server.
async fn fallback(ctx: &ToolContext, action: &str, t: &Target, input: &Value, max: usize, why: &str) -> ToolOutcome {
    let lang = language_of(&t.path).unwrap_or("");
    let via = format!("via text search (no language server: {why})");
    let mut cache = FileCache::default();
    match action {
        "rename" => ToolOutcome::err(format!("rename needs a language server ({why}). Use AstGrep with a rewrite, or Edit with replace_all, and check each use.")),
        "definition" | "type_definition" | "hover" => {
            let defs = text_definitions(ctx, &t.name, Some(lang), 20);
            if defs.is_empty() {
                return ToolOutcome::ok(format!("No definition of `{}` found {via}.", t.name));
            }
            let include_body = input.get("include_body").and_then(Value::as_bool).unwrap_or(false) || action == "hover";
            let mut out = format!("{} definition{} of `{}` {via}:", defs.len(), if defs.len() == 1 { "" } else { "s" }, t.name);
            for (path, s) in defs.iter().take(max) {
                out.push_str(&format!("\n{}:{}:{}  {} {}", rel(ctx, path), s.line + 1, s.column + 1, s.kind, s.qualified()));
                if include_body {
                    let text = crate::code::read_to_string(path).unwrap_or_default();
                    let lines: Vec<&str> = text.lines().collect();
                    // Hover: the doc comment and signature; definition: all of it.
                    let stop = if action == "hover" { s.line } else { s.end.min(s.start + 199) };
                    for (i, l) in lines.iter().enumerate().take(stop + 1).skip(s.start) {
                        out.push_str(&format!("\n{:>6}\t{l}", i + 1));
                    }
                }
            }
            ToolOutcome::ok(out)
        }
        "references" => {
            let found = text_references(ctx, &t.name, lang, 2_000);
            if found.is_empty() {
                return ToolOutcome::ok(format!("No uses of `{}` found {via}.", t.name));
            }
            ToolOutcome::ok(group_by_file(ctx, &format!("matches of `{}`", t.name), &format!("{via}; same-named symbols elsewhere are included"), &found, max, &mut cache))
        }
        "implementations" => {
            let name = regex::escape(&t.name);
            let Ok(re) = Regex::new(&format!(r"\bimpl\b[^{{;]*\b{name}\b[^{{;]*\bfor\b|\bimplements\s+[\w\s,.<>]*\b{name}\b|\bextends\s+{name}\b|\bclass\s+\w+\s*\([^)]*\b{name}\b|:\s*(?:public\s+)?{name}\b")) else {
                return ToolOutcome::err("bad name");
            };
            let files = crate::code::walk_files(&ctx.cwd, 20_000, |p| language_of(p).is_some_and(|l| crate::code::same_family(l, lang)));
            let mut found = Vec::new();
            for path in files {
                let Ok(text) = crate::code::read_to_string(&path) else { continue };
                for (i, line) in outline::mask(lang, &text).lines().enumerate() {
                    if re.is_match(line) {
                        found.push((path.clone(), i, 0, i));
                    }
                }
            }
            if found.is_empty() {
                return ToolOutcome::ok(format!("No implementations of `{}` found {via}.", t.name));
            }
            ToolOutcome::ok(group_by_file(ctx, &format!("implementations of `{}`", t.name), &via, &found, max, &mut cache))
        }
        "incoming_calls" => {
            let found = text_references(ctx, &t.name, lang, 5_000);
            let mut callers: BTreeMap<(String, usize), (String, Vec<usize>)> = BTreeMap::new();
            let mut outlines: BTreeMap<PathBuf, Vec<Symbol>> = BTreeMap::new();
            for (path, line, col, _) in &found {
                let text_line = cache.line(path, *line).unwrap_or_default();
                let after: String = text_line.chars().skip(col + t.name.chars().count()).collect();
                if !after.trim_start().starts_with('(') && !after.starts_with("!(") {
                    continue;
                }
                let symbols = outlines.entry(path.clone()).or_insert_with(|| crate::code::read_to_string(path).ok().and_then(|text| outline::outline(path, &text)).map(|o| o.symbols).unwrap_or_default());
                let Some(caller) = outline::enclosing(symbols, *line).filter(|s| s.line != *line) else { continue };
                callers.entry((rel(ctx, path), caller.line)).or_insert_with(|| (caller.qualified(), Vec::new())).1.push(line + 1);
            }
            if callers.is_empty() {
                return ToolOutcome::ok(format!("No callers of `{}` found {via}.", t.name));
            }
            let rows: Vec<String> = callers.iter().take(max).map(|((file, line), (name, sites))| format!("{name}  {file}:{}  (calls at line {})", line + 1, sites.iter().map(|s| s.to_string()).collect::<Vec<_>>().join(", "))).collect();
            ToolOutcome::ok(format!("{} callers of `{}` {via}:\n{}", callers.len(), t.name, rows.join("\n")))
        }
        "outgoing_calls" => {
            let Some(o) = outline::outline(&t.path, &t.text) else { return ToolOutcome::ok(format!("No outline for {} {via}.", rel(ctx, &t.path))) };
            let Some(def) = o.symbols.iter().find(|s| s.line == t.line).or_else(|| outline::enclosing(&o.symbols, t.line)) else {
                return ToolOutcome::ok(format!("`{}` is not a definition in {} {via}.", t.name, rel(ctx, &t.path)));
            };
            let masked = outline::mask(lang, &t.text);
            let call = Regex::new(r"([A-Za-z_][A-Za-z0-9_]*)\s*!?\(").unwrap();
            const NOT_CALLS: &[&str] = &["if", "for", "while", "match", "switch", "return", "fn", "def", "function", "catch", "elif", "and", "or", "not", "in", "sizeof", "typeof"];
            let mut seen: BTreeMap<String, usize> = BTreeMap::new();
            for (i, line) in masked.lines().enumerate().take(def.end + 1).skip(def.line + 1) {
                for c in call.captures_iter(line) {
                    let name = c[1].to_string();
                    if !NOT_CALLS.contains(&name.as_str()) && name != def.name {
                        seen.entry(name).or_insert(i + 1);
                    }
                }
            }
            if seen.is_empty() {
                return ToolOutcome::ok(format!("`{}` calls nothing {via}.", def.name));
            }
            let rows: Vec<String> = seen.iter().take(max).map(|(name, line)| format!("{name}  (first call at {}:{line})", rel(ctx, &t.path))).collect();
            ToolOutcome::ok(format!("{} names called by `{}` {via}:\n{}", seen.len(), def.name, rows.join("\n")))
        }
        _ => ToolOutcome::err(format!("Unknown action {action}")),
    }
}
