//! `SymbolEdit`: replace, insert before/after, or delete a whole symbol
//! (function, method, class, struct, impl block, ...) by name, with no
//! old_string to reproduce. The symbol's range comes from the running
//! language server's document symbols, else the outline; new text is
//! re-indented to the symbol's indentation, then written through the normal
//! write path and checked like any edit.

use super::outline::{self, Symbol};
use super::{apply_changes, rel, str_arg, FileChange};
use crate::provider::ToolDef;
use crate::tools::{ToolContext, ToolOutcome};
use futures_util::future::BoxFuture;
use serde_json::{json, Value};

pub fn tool_def() -> ToolDef {
    ToolDef::new(
        "SymbolEdit",
        "Edit a whole symbol by name instead of by exact text: replace a function/method/class/struct/impl (signature and body), insert new code before or after one, or delete one. Name it as \"name\", \"Type::method\" or \"Class.method\". The new text is re-indented to the symbol's indentation, so its own indentation does not have to match. When text starts at the signature, the symbol's existing doc comment and attributes/decorators are kept; start text with them to replace those too. Use it for whole-symbol rewrites, new methods and deletions; use Edit for small changes inside a symbol. Same-named symbols are listed so you can pass line.",
        json!({
            "type": "object",
            "properties": {
                "file_path": {"type": "string"},
                "symbol": {"type": "string", "description": "name, Type::method or Class.method"},
                "action": {"type": "string", "enum": ["replace", "insert_before", "insert_after", "delete"]},
                "text": {"type": "string", "description": "The new code (replace, insert_before, insert_after)."},
                "line": {"type": "integer", "minimum": 1, "description": "Pick among same-named symbols: the one nearest this line."}
            },
            "required": ["file_path", "symbol", "action"]
        }),
    )
}

/// Leading whitespace of a line.
fn lead(line: &str) -> &str {
    &line[..line.len() - line.trim_start().len()]
}

/// `text` re-indented so its least-indented line sits at `indent`.
pub fn indent_to(text: &str, indent: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let base = lines.iter().filter(|l| !l.trim().is_empty()).map(|l| lead(l).chars().count()).min().unwrap_or(0);
    lines
        .iter()
        .map(|l| if l.trim().is_empty() { String::new() } else { format!("{indent}{}", l.chars().skip(base).collect::<String>()) })
        .collect::<Vec<_>>()
        .join("\n")
}

fn starts_with_preamble(text: &str) -> bool {
    let first = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    ["///", "//", "/*", "#[", "@", "#", "--", "<!--", "\"\"\""].iter().any(|p| first.starts_with(p))
}

pub fn run<'a>(ctx: &'a ToolContext, input: &'a Value) -> BoxFuture<'a, ToolOutcome> {
    Box::pin(run_unboxed(ctx, input))
}

async fn run_unboxed(ctx: &ToolContext, input: &Value) -> ToolOutcome {
    let Some(raw) = str_arg(input, "file_path") else { return ToolOutcome::err("SymbolEdit requires 'file_path'.") };
    let Some(query) = str_arg(input, "symbol") else { return ToolOutcome::err("SymbolEdit requires 'symbol' (name, Type::method or Class.method).") };
    let action = str_arg(input, "action").unwrap_or("");
    if !matches!(action, "replace" | "insert_before" | "insert_after" | "delete") {
        return ToolOutcome::err("SymbolEdit 'action' must be replace, insert_before, insert_after or delete.");
    }
    let text = input.get("text").and_then(Value::as_str).unwrap_or("");
    if action != "delete" && text.trim().is_empty() {
        return ToolOutcome::err(format!("SymbolEdit {action} needs 'text'."));
    }
    let path = crate::config::resolve_user_path(raw, &ctx.cwd);
    let Ok(old) = crate::code::read_to_string(&path) else { return ToolOutcome::err(format!("Cannot read {}.", rel(ctx, &path))) };
    let (symbols, engine) = super::lsp::tool::file_symbols(ctx, &path, &old).await;
    if symbols.is_empty() {
        return ToolOutcome::err(format!("No symbols could be found in {} ({engine}); use Edit.", rel(ctx, &path)));
    }
    let mut found: Vec<&Symbol> = outline::find(&symbols, query);
    if let Some(line) = input.get("line").and_then(Value::as_u64) {
        let line = (line.max(1) - 1) as usize;
        found.sort_by_key(|s| s.line.abs_diff(line));
        found.truncate(1);
    }
    // An impl block and its type share a name: prefer the type itself.
    if found.len() > 1 && !query.contains("::") && !query.contains('.') {
        let non_impl: Vec<&Symbol> = found.iter().copied().filter(|s| s.kind != "impl").collect();
        if non_impl.len() == 1 {
            found = non_impl;
        }
    }
    let symbol = match found.as_slice() {
        [one] => (*one).clone(),
        [] => {
            let close: Vec<String> = symbols.iter().filter(|s| s.name.to_lowercase().contains(&query.rsplit([':', '.']).next().unwrap_or(query).to_lowercase())).take(10).map(|s| format!("{} {} (line {})", s.kind, s.qualified(), s.line + 1)).collect();
            let hint = if close.is_empty() { String::new() } else { format!(" Similar: {}.", close.join(", ")) };
            return ToolOutcome::err(format!("No symbol `{query}` in {} ({engine}).{hint}", rel(ctx, &path)));
        }
        many => {
            return ToolOutcome::err(format!(
                "`{query}` names {} symbols in {}; pass line:\n{}",
                many.len(),
                rel(ctx, &path),
                many.iter().map(|s| format!("line {}: {} {}", s.line + 1, s.kind, s.qualified())).collect::<Vec<_>>().join("\n")
            ))
        }
    };
    let lines: Vec<&str> = old.lines().collect();
    if symbol.end >= lines.len() || symbol.start > symbol.line {
        return ToolOutcome::err(format!("The range found for `{query}` does not fit {}; use Edit.", rel(ctx, &path)));
    }
    let indent = lead(lines[symbol.line]).to_string();
    let new_block = indent_to(text, &indent);
    let keep_preamble = action == "replace" && !starts_with_preamble(text);
    let first = if keep_preamble { symbol.line } else { symbol.start };
    let replaced: String = lines[first..=symbol.end].join("\n");
    if super::settings(ctx).placeholder_guard() {
        let against = if action == "replace" { replaced.as_str() } else { "" };
        if let Some(found) = super::checks::introduced(against, text) {
            return ToolOutcome::err(format!("Refused: text contains a placeholder (`{found}`) that is not in the symbol. Write the complete code."));
        }
    }
    let mut out_lines: Vec<String> = Vec::new();
    let push_all = |out: &mut Vec<String>, from: &[&str]| out.extend(from.iter().map(|l| l.to_string()));
    match action {
        "replace" => {
            push_all(&mut out_lines, &lines[..first]);
            out_lines.extend(new_block.lines().map(str::to_string));
            push_all(&mut out_lines, &lines[symbol.end + 1..]);
        }
        "insert_before" => {
            push_all(&mut out_lines, &lines[..symbol.start]);
            out_lines.extend(new_block.lines().map(str::to_string));
            out_lines.push(String::new());
            push_all(&mut out_lines, &lines[symbol.start..]);
        }
        "insert_after" => {
            push_all(&mut out_lines, &lines[..=symbol.end]);
            out_lines.push(String::new());
            out_lines.extend(new_block.lines().map(str::to_string));
            push_all(&mut out_lines, &lines[symbol.end + 1..]);
        }
        _ => {
            let mut stop = symbol.end + 1;
            // Take one blank line along so no double or dangling gap is
            // left: the one after, or else the one before when the symbol
            // closes its block.
            let mut begin = symbol.start;
            let blank_before = symbol.start == 0 || lines[symbol.start - 1].trim().is_empty();
            let blank_after = lines.get(stop).is_some_and(|l| l.trim().is_empty());
            let opens_block = symbol.start > 0 && !blank_before;
            if blank_after && (blank_before || opens_block) {
                stop += 1;
            } else if blank_before && !blank_after && symbol.start > 0 {
                begin -= 1;
            }
            push_all(&mut out_lines, &lines[..begin]);
            push_all(&mut out_lines, &lines[stop.min(lines.len())..]);
        }
    }
    let mut new = out_lines.join("\n");
    if old.ends_with('\n') || old.is_empty() {
        new.push('\n');
    }
    if new == old {
        return ToolOutcome::ok(format!("`{}` already has that text; nothing changed.", symbol.qualified()));
    }
    let change = FileChange { path: path.clone(), old: Some(old.clone()), new: Some(new.clone()) };
    let before = super::checks::Before::capture(ctx, std::slice::from_ref(&change)).await;
    if let Err(err) = apply_changes(ctx, std::slice::from_ref(&change)) {
        return ToolOutcome::err(err);
    }
    let verb = match action {
        "replace" => "Replaced",
        "insert_before" => "Inserted before",
        "insert_after" => "Inserted after",
        _ => "Deleted",
    };
    let mut out = format!(
        "{verb} {} `{}` (lines {}–{}) in {} via {engine}.\n{}",
        symbol.kind,
        symbol.qualified(),
        first + 1,
        symbol.end + 1,
        rel(ctx, &path),
        super::unified_diff(&old, &new, 6_000)
    );
    let report = before.finish(ctx).await;
    if !report.is_empty() {
        out.push('\n');
        out.push_str(&report);
    }
    ToolOutcome::ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::tests::test_context;

    const SRC: &str = "use x;\n\nstruct Store {\n    items: Vec<u8>,\n}\n\nimpl Store {\n    /// Adds one.\n    #[inline]\n    fn add(&mut self, x: u8) {\n        self.items.push(x);\n    }\n\n    fn len(&self) -> usize {\n        self.items.len()\n    }\n}\n";

    #[tokio::test]
    async fn replace_keeps_docs_and_reindents() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = test_context(dir.path());
        std::fs::write(dir.path().join("s.rs"), SRC).unwrap();
        let out = run(&ctx, &json!({"file_path": "s.rs", "symbol": "Store::add", "action": "replace", "text": "fn add(&mut self, x: u8) {\n    if x > 0 {\n        self.items.push(x);\n    }\n}"})).await;
        assert!(!out.is_error, "{}", out.output);
        let text = crate::code::read_to_string(dir.path().join("s.rs")).unwrap();
        assert!(text.contains("    /// Adds one.\n    #[inline]\n    fn add(&mut self, x: u8) {\n        if x > 0 {\n            self.items.push(x);\n        }\n    }\n\n    fn len"), "{text}");
        assert!(out.output.contains("Replaced method `Store::add`"), "{}", out.output);
        assert!(out.output.contains("Checks: no new problems"), "{}", out.output);
    }

    #[tokio::test]
    async fn insert_after_delete_and_ambiguity() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = test_context(dir.path());
        std::fs::write(dir.path().join("s.rs"), SRC).unwrap();
        let out = run(&ctx, &json!({"file_path": "s.rs", "symbol": "len", "action": "insert_after", "text": "fn is_empty(&self) -> bool {\n    self.items.is_empty()\n}"})).await;
        assert!(!out.is_error, "{}", out.output);
        let text = crate::code::read_to_string(dir.path().join("s.rs")).unwrap();
        assert!(text.contains("        self.items.len()\n    }\n\n    fn is_empty(&self) -> bool {\n        self.items.is_empty()\n    }\n}\n"), "{text}");
        let out = run(&ctx, &json!({"file_path": "s.rs", "symbol": "add", "action": "delete"})).await;
        assert!(!out.is_error, "{}", out.output);
        let text = crate::code::read_to_string(dir.path().join("s.rs")).unwrap();
        assert!(!text.contains("Adds one") && text.contains("impl Store {\n    fn len"), "{text}");
        // `Store` is both a struct and an impl block: the struct wins.
        let out = run(&ctx, &json!({"file_path": "s.rs", "symbol": "Store", "action": "replace", "text": "struct Store {\n    items: Vec<u16>,\n}"})).await;
        assert!(!out.is_error, "{}", out.output);
        assert!(crate::code::read_to_string(dir.path().join("s.rs")).unwrap().contains("Vec<u16>"));
        let missing = run(&ctx, &json!({"file_path": "s.rs", "symbol": "nope", "action": "delete"})).await;
        assert!(missing.is_error && missing.output.contains("No symbol"), "{}", missing.output);
        let lazy = run(&ctx, &json!({"file_path": "s.rs", "symbol": "len", "action": "replace", "text": "fn len(&self) -> usize {\n    // ... rest of code\n}"})).await;
        assert!(lazy.is_error && lazy.output.contains("placeholder"), "{}", lazy.output);
    }

    #[tokio::test]
    async fn python_methods_by_class_dot_name() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = test_context(dir.path());
        std::fs::write(dir.path().join("m.py"), "class A:\n    @property\n    def x(self):\n        return 1\n\n    def y(self):\n        return 2\n").unwrap();
        let out = run(&ctx, &json!({"file_path": "m.py", "symbol": "A.y", "action": "replace", "text": "def y(self):\n    return 3"})).await;
        assert!(!out.is_error, "{}", out.output);
        assert_eq!(crate::code::read_to_string(dir.path().join("m.py")).unwrap(), "class A:\n    @property\n    def x(self):\n        return 1\n\n    def y(self):\n        return 3\n");
    }
}
