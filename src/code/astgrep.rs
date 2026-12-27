//! `AstGrep`: structural search and rewrite with code-shaped patterns and
//! metavariables (`$A.unwrap()`, `console.log($$$ARGS)`, `if err != nil {
//! return $E }`), matching code regardless of whitespace, line breaks and
//! comments.
//!
//! Engines, best first: the ast-grep library (cargo feature `ast-grep`,
//! tree-sitter, needs a C toolchain to build), the `ast-grep` command-line
//! tool when installed, and a built-in token matcher that needs nothing:
//! balanced-bracket aware, comment and whitespace blind, but approximate
//! (it sees tokens, not syntax nodes), which the output says.
//!
//! Rewrites are a dry run (diffs) unless `dry_run` is false; applied ones go
//! through the normal write path (checkpointed, undoable) and the post-edit
//! checks.

use super::{apply_changes, int_arg, language_of, rel, str_arg, FileChange};
use crate::provider::ToolDef;
use crate::tools::{ToolContext, ToolOutcome};
use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

pub fn tool_def() -> ToolDef {
    ToolDef::new(
        "AstGrep",
        "Structural code search and rewrite. Write the pattern as code with metavariables: $A matches one expression or node, $$$A any sequence (arguments, statements), $_ matches without capturing; a metavariable used twice must match the same code. Matching ignores whitespace, line breaks and comments. Examples: pattern `$X.unwrap()` rewrite `$X?`; pattern `console.log($$$ARGS)`; pattern `assertEquals($A, $B)` rewrite `assertThat($A).isEqualTo($B)`. With rewrite it shows the diffs (dry run) unless dry_run is false, which applies them through normal undoable writes and reports errors they introduce. Use it for codemods and finding code shapes Grep cannot express.",
        json!({
            "type": "object",
            "properties": {
                "pattern": {"type": "string", "description": "Code pattern with $METAVARS."},
                "rewrite": {"type": "string", "description": "Replacement; may use the pattern's metavariables."},
                "path": {"type": "string", "description": "File or directory (default: the workspace)."},
                "lang": {"type": "string", "description": "Language when it cannot be told from file extensions (rust, python, typescript, ...); limits the search to it."},
                "dry_run": {"type": "boolean", "description": "With rewrite: false applies the changes (default true: show diffs only)."},
                "max_results": {"type": "integer", "minimum": 1, "maximum": 1000, "description": "Most matches to list (default 50)."}
            },
            "required": ["pattern"]
        }),
    )
}

/// One match in a file (byte range of the file's text).
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub start: usize,
    pub end: usize,
    /// The rewritten text for this match, when rewriting.
    pub replacement: Option<String>,
}

// ---------------------------------------------------------------------------
// Built-in token matcher
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    /// Literal token text.
    Lit(String),
    /// `$NAME` (one node), `$_` (unnamed).
    One(Option<String>),
    /// `$$$NAME` / `$$$` (any sequence).
    Many(Option<String>),
}

#[derive(Clone, Debug)]
struct Token {
    text: String,
    start: usize,
    end: usize,
}

const PUNCT3: &[&str] = &["...", "===", "!==", "<<=", ">>=", "**=", "..="];
const PUNCT2: &[&str] = &["::", "->", "=>", "==", "!=", "<=", ">=", "&&", "||", "+=", "-=", "*=", "/=", "%=", "|=", "&=", "^=", "<<", ">>", "..", "?.", "??", "**", "++", "--", ":="];

/// Tokens of `text`: identifiers and numbers, whole string literals,
/// operators and brackets; whitespace and comments (by `lang`) dropped.
fn tokenize(lang: &str, text: &str) -> Vec<Token> {
    let b = text.as_bytes();
    let hash_comments = matches!(lang, "python" | "ruby" | "shell" | "bash" | "yaml" | "toml" | "perl" | "r" | "elixir" | "makefile" | "dockerfile" | "nim");
    let dash_comments = matches!(lang, "lua" | "sql" | "haskell" | "elm");
    let slash_comments = !hash_comments || matches!(lang, "php");
    let backtick = matches!(lang, "javascript" | "typescript" | "javascriptreact" | "typescriptreact" | "go" | "markdown");
    let rust = lang == "rust";
    let python = lang == "python";
    let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_' || c == b'$' || c >= 0x80;
    let starts = |i: usize, s: &str| b[i..].starts_with(s.as_bytes());
    let line_end = |i: usize| b[i..].iter().position(|&c| c == b'\n').map(|p| i + p).unwrap_or(b.len());
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if (slash_comments && starts(i, "//")) || (hash_comments && c == b'#') || (dash_comments && starts(i, "--")) {
            i = line_end(i);
            continue;
        }
        if slash_comments && starts(i, "/*") {
            i = b[i + 2..].windows(2).position(|w| w == b"*/").map(|p| i + 2 + p + 2).unwrap_or(b.len());
            continue;
        }
        // String literals, with their prefixes (r"", b"", f"", r#""#).
        let mut j = i;
        while j < b.len() && j - i < 3 && b[j].is_ascii_alphabetic() && (python || rust) {
            j += 1;
        }
        let prefixed = j > i && j < b.len() && (b[j] == b'"' || (python && b[j] == b'\'') || (rust && b[j] == b'#' && b[i..j].contains(&b'r')));
        let q = if prefixed { j } else { i };
        if prefixed || c == b'"' || c == b'\'' || (backtick && c == b'`') {
            let quote = b[q];
            // Rust raw strings: r#"…"#.
            if rust && b[i..q].contains(&b'r') {
                let hashes = b[q..].iter().take_while(|&&h| h == b'#').count();
                let open = q + hashes;
                if b.get(open) == Some(&b'"') {
                    let close: Vec<u8> = std::iter::once(b'"').chain(std::iter::repeat_n(b'#', hashes)).collect();
                    let stop = b[open + 1..].windows(close.len()).position(|w| w == close.as_slice()).map(|p| open + 1 + p + close.len()).unwrap_or(b.len());
                    out.push(Token { text: text[i..stop].to_string(), start: i, end: stop });
                    i = stop;
                    continue;
                }
            }
            // Rust: 'a' and '\n' are chars; 'a alone is a lifetime.
            if rust && quote == b'\'' && !prefixed {
                let is_char = (b.get(i + 1) == Some(&b'\\')) || text[i + 1..].chars().nth(1) == Some('\'');
                if !is_char {
                    let mut k = i + 1;
                    while k < b.len() && word(b[k]) {
                        k += 1;
                    }
                    out.push(Token { text: text[i..k].to_string(), start: i, end: k });
                    i = k;
                    continue;
                }
            }
            let triple = python && b[q..].starts_with(&[quote, quote, quote]);
            let mut k = q + if triple { 3 } else { 1 };
            loop {
                if k >= b.len() {
                    break;
                }
                if b[k] == b'\\' {
                    k += 2;
                    continue;
                }
                if triple {
                    if b[k..].starts_with(&[quote, quote, quote]) {
                        k += 3;
                        break;
                    }
                } else if b[k] == quote {
                    k += 1;
                    break;
                } else if b[k] == b'\n' && quote != b'`' {
                    break;
                }
                k += 1;
            }
            let k = k.min(b.len());
            out.push(Token { text: text[i..k].to_string(), start: i, end: k });
            i = k;
            continue;
        }
        if word(c) {
            let start = i;
            while i < b.len() && word(b[i]) {
                i += 1;
            }
            out.push(Token { text: text[start..i].to_string(), start, end: i });
            continue;
        }
        let rest = &text[i..];
        let len = PUNCT3.iter().chain(PUNCT2).find(|p| rest.starts_with(**p)).map(|p| p.len()).unwrap_or_else(|| rest.chars().next().map(char::len_utf8).unwrap_or(1));
        out.push(Token { text: text[i..i + len].to_string(), start: i, end: i + len });
        i += len;
    }
    out
}

fn pattern_tokens(lang: &str, pattern: &str) -> Vec<Tok> {
    let tokens = tokenize(lang, pattern);
    let mut out = Vec::new();
    let mut i = 0;
    while i < tokens.len() {
        let t = &tokens[i].text;
        // `$$$NAME` tokenizes as one word (`$` is a word character).
        if let Some(name) = t.strip_prefix("$$$") {
            out.push(Tok::Many((!name.is_empty() && name != "_").then(|| name.to_string())));
        } else if let Some(name) = t.strip_prefix('$').filter(|n| !n.is_empty() && n.chars().next().is_some_and(|c| c.is_ascii_uppercase() || c == '_')) {
            out.push(Tok::One((name != "_").then(|| name.to_string())));
        } else {
            out.push(Tok::Lit(t.clone()));
        }
        i += 1;
    }
    out
}

fn opener(t: &str) -> Option<&'static str> {
    match t {
        "(" => Some(")"),
        "[" => Some("]"),
        "{" => Some("}"),
        _ => None,
    }
}

fn is_closer(t: &str) -> bool {
    matches!(t, ")" | "]" | "}")
}

/// Ends of balanced spans starting at `from`, shortest first; `single`
/// limits them to what one expression can be (no top-level separators,
/// assignments or statement keywords).
fn spans(tokens: &[Token], text: &str, from: usize, single: bool) -> Vec<usize> {
    const CONTINUES: &[&str] = &[".", "?.", "::", "+", "-", "*", "/", "%", "&&", "||", "?", ":", "|", "&", "^", "==", "!=", "<", ">", "<=", ">=", "->", "=>", "..", "??", "**", "<<", ">>", "and", "or", "not", "in", "is", "as"];
    const STATEMENT: &[&str] = &["let", "const", "var", "return", "if", "for", "while", "fn", "def", "class", "import", "pub", "use", "func", "else", "elif", "match", "switch", "case"];
    let mut out = Vec::new();
    let mut depth: Vec<&str> = Vec::new();
    let mut i = from;
    if single && tokens.get(from).is_some_and(|t| STATEMENT.contains(&t.text.as_str()) || is_closer(&t.text)) {
        return out;
    }
    while i < tokens.len() {
        let t = tokens[i].text.as_str();
        // One expression does not run on past a line break at its top
        // level unless the line continues it (`x\n    .unwrap()`, a
        // trailing operator).
        if single && depth.is_empty() && i > from {
            let prev = tokens[i - 1].text.as_str();
            let gap = &text[tokens[i - 1].end..tokens[i].start];
            if gap.contains('\n') && !CONTINUES.contains(&t) && !CONTINUES.contains(&prev) && !is_closer(t) {
                break;
            }
        }
        if let Some(close) = opener(t) {
            depth.push(close);
        } else if is_closer(t) {
            match depth.last() {
                Some(close) if *close == t => {
                    depth.pop();
                }
                _ => break,
            }
        } else if depth.is_empty() && single && (matches!(t, "," | ";" | "=" | "+=" | "-=" | "*=" | "/=" | ":=" | "=>" | "|=" | "&=") || STATEMENT.contains(&t)) {
            break;
        }
        i += 1;
        if depth.is_empty() {
            out.push(i);
        }
        if out.len() > 400 {
            break;
        }
    }
    out
}

/// Match `pattern` at token `at`; returns the end token and captures.
fn match_at(tokens: &[Token], text: &str, pattern: &[Tok], at: usize, captures: &mut HashMap<String, (usize, usize)>) -> Option<usize> {
    let Some((first, rest)) = pattern.split_first() else { return Some(at) };
    match first {
        Tok::Lit(lit) => {
            let token = tokens.get(at)?;
            if token.text == *lit {
                match_at(tokens, text, rest, at + 1, captures)
            } else {
                None
            }
        }
        Tok::One(name) | Tok::Many(name) => {
            let many = matches!(first, Tok::Many(_));
            let mut ends = if many { std::iter::once(at).chain(spans(tokens, text, at, false)).collect() } else { spans(tokens, text, at, true) };
            // A `$$$` stops at the closing bracket or separator that follows it.
            if many {
                ends.retain(|&e| e == at || !tokens[at..e].iter().any(|t| t.text == ";") || rest.iter().any(|p| matches!(p, Tok::Lit(l) if l == ";")));
            }
            for end in ends {
                let span_text = if end > at { &text[tokens[at].start..tokens[end - 1].end] } else { "" };
                if let Some(name) = name {
                    if let Some(&(s, e)) = captures.get(name) {
                        // The same metavariable must match the same code.
                        if squash(&text[s..e]) != squash(span_text) {
                            continue;
                        }
                        if let Some(done) = match_at(tokens, text, rest, end, captures) {
                            return Some(done);
                        }
                        continue;
                    }
                    let byte_span = if end > at { (tokens[at].start, tokens[end - 1].end) } else { (tokens.get(at).map(|t| t.start).unwrap_or(text.len()), tokens.get(at).map(|t| t.start).unwrap_or(text.len())) };
                    captures.insert(name.clone(), byte_span);
                    if let Some(done) = match_at(tokens, text, rest, end, captures) {
                        return Some(done);
                    }
                    captures.remove(name);
                } else if let Some(done) = match_at(tokens, text, rest, end, captures) {
                    return Some(done);
                }
            }
            None
        }
    }
}

fn squash(s: &str) -> String {
    s.split_whitespace().collect()
}

/// Substitute captures into a rewrite template.
fn render(template: &str, text: &str, captures: &HashMap<String, (usize, usize)>) -> String {
    let re = regex::Regex::new(r"\$\$\$([A-Z_][A-Z0-9_]*)|\$([A-Z_][A-Z0-9_]*)").unwrap();
    re.replace_all(template, |c: &regex::Captures| {
        let name = c.get(1).or_else(|| c.get(2)).unwrap().as_str();
        match captures.get(name) {
            Some(&(s, e)) => text[s..e].to_string(),
            None => c[0].to_string(),
        }
    })
    .into_owned()
}

/// All non-overlapping matches of `pattern` in `text`.
pub fn builtin_matches(lang: &str, text: &str, pattern: &str, rewrite: Option<&str>) -> Result<Vec<Found>, String> {
    let pat = pattern_tokens(lang, pattern);
    if pat.is_empty() {
        return Err("The pattern is empty.".into());
    }
    if pat.iter().all(|t| !matches!(t, Tok::Lit(_))) {
        return Err("The pattern needs at least one literal token besides metavariables.".into());
    }
    let tokens = tokenize(lang, text);
    let mut out = Vec::new();
    let mut i = 0;
    while i < tokens.len() {
        // A match does not start mid-chain (after `.` or `::`).
        let after_access = i > 0 && matches!(tokens[i - 1].text.as_str(), "." | "::" | "?." | "->");
        let mut captures = HashMap::new();
        if !after_access {
            if let Some(end) = match_at(&tokens, text, &pat, i, &mut captures).filter(|&end| end > i) {
                let (start, stop) = (tokens[i].start, tokens[end - 1].end);
                out.push(Found { start, end: stop, replacement: rewrite.map(|r| render(r, text, &captures)) });
                i = end;
                continue;
            }
        }
        i += 1;
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// The ast-grep CLI
// ---------------------------------------------------------------------------

/// The ast-grep executable, when installed (`sg` is often another program).
fn cli() -> Option<PathBuf> {
    static CLI: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    CLI.get_or_init(|| {
        for name in ["ast-grep", "sg"] {
            let Some(path) = super::find_executable(name) else { continue };
            let out = std::process::Command::new(&path).arg("--version").stdin(std::process::Stdio::null()).output().ok()?;
            if out.status.success() && String::from_utf8_lossy(&out.stdout).to_ascii_lowercase().contains("ast-grep") {
                return Some(path);
            }
        }
        None
    })
    .clone()
}

/// ast-grep's `--json=compact` output → matches per file.
pub fn parse_cli_json(json_text: &str) -> Result<BTreeMap<PathBuf, Vec<Found>>, String> {
    let items: Vec<Value> = serde_json::from_str(json_text).map_err(|e| format!("unreadable ast-grep output: {e}"))?;
    let mut out: BTreeMap<PathBuf, Vec<Found>> = BTreeMap::new();
    for item in items {
        let Some(file) = item.get("file").and_then(Value::as_str) else { continue };
        let (Some(start), Some(end)) = (item.pointer("/range/byteOffset/start").and_then(Value::as_u64), item.pointer("/range/byteOffset/end").and_then(Value::as_u64)) else { continue };
        // A rewrite may replace a wider span than the match.
        let (start, end) = match (item.pointer("/replacementOffsets/start").and_then(Value::as_u64), item.pointer("/replacementOffsets/end").and_then(Value::as_u64)) {
            (Some(s), Some(e)) => (s, e),
            _ => (start, end),
        };
        let replacement = item.get("replacement").and_then(Value::as_str).map(str::to_string);
        out.entry(PathBuf::from(file)).or_default().push(Found { start: start as usize, end: end as usize, replacement });
    }
    Ok(out)
}

async fn cli_matches(program: &Path, cwd: &Path, scope: &Path, pattern: &str, rewrite: Option<&str>, lang: Option<&str>) -> Result<BTreeMap<PathBuf, Vec<Found>>, String> {
    let mut args = vec!["run".to_string(), "--pattern".into(), pattern.into(), "--json=compact".into()];
    if let Some(r) = rewrite {
        args.push("--rewrite".into());
        args.push(r.into());
    }
    if let Some(l) = lang {
        args.push("--lang".into());
        args.push(l.into());
    }
    args.push(scope.display().to_string());
    match super::run_program(program, &args, cwd, None, std::time::Duration::from_secs(120)).await {
        Some((_, stdout, stderr)) => {
            if stdout.trim().is_empty() {
                return if stderr.trim().is_empty() { Ok(BTreeMap::new()) } else { Err(stderr.trim().to_string()) };
            }
            let parsed = parse_cli_json(&stdout)?;
            Ok(parsed.into_iter().map(|(p, f)| (if p.is_absolute() { p } else { cwd.join(p) }, f)).collect())
        }
        None => Err("ast-grep did not finish in 120s".into()),
    }
}

// ---------------------------------------------------------------------------
// The ast-grep library (feature `ast-grep`)
// ---------------------------------------------------------------------------

#[cfg(feature = "ast-grep")]
mod library {
    use super::Found;
    use ast_grep_core::{Language, Pattern};
    use ast_grep_language::SupportLang;
    use std::path::Path;
    use std::str::FromStr;

    /// The tree-sitter language for a file or a `lang` name.
    pub fn language(path: &Path, lang: Option<&str>) -> Option<SupportLang> {
        match lang {
            Some(name) => SupportLang::from_str(name).ok(),
            None => SupportLang::from_path(path),
        }
    }

    pub fn matches(lang: SupportLang, text: &str, pattern: &str, rewrite: Option<&str>) -> Result<Vec<Found>, String> {
        let pattern = Pattern::try_new(pattern, lang).map_err(|e| e.to_string())?;
        let root = lang.ast_grep(text);
        let mut out = Vec::new();
        for m in root.root().find_all(&pattern) {
            let range = m.get_node().range();
            match rewrite {
                Some(template) => {
                    let edit = m.replace_by(template);
                    out.push(Found {
                        start: edit.position,
                        end: edit.position + edit.deleted_length,
                        replacement: Some(String::from_utf8_lossy(&edit.inserted_text).into_owned()),
                    });
                }
                None => out.push(Found { start: range.start, end: range.end, replacement: None }),
            }
        }
        Ok(out)
    }

    #[cfg(test)]
    #[test]
    fn library_matches_syntax_nodes() {
        let lang = language(Path::new("a.rs"), None).unwrap();
        let found = matches(lang, "fn f() { let a = foo.bar().unwrap(); }", "$X.unwrap()", Some("$X?")).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].replacement.as_deref(), Some("foo.bar()?"));
    }
}

// ---------------------------------------------------------------------------
// The tool
// ---------------------------------------------------------------------------

/// Lines (1-based) a byte offset falls on.
fn line_of(text: &str, offset: usize) -> usize {
    text[..offset.min(text.len())].matches('\n').count() + 1
}

fn apply_found(text: &str, found: &[Found]) -> String {
    let mut sorted: Vec<&Found> = found.iter().filter(|f| f.replacement.is_some()).collect();
    sorted.sort_by_key(|f| std::cmp::Reverse(f.start));
    let mut out = text.to_string();
    let mut limit = usize::MAX;
    for f in sorted {
        // Overlapping rewrites: the earlier one wins.
        if f.end > limit || f.end > out.len() || !out.is_char_boundary(f.start) || !out.is_char_boundary(f.end) {
            continue;
        }
        out.replace_range(f.start..f.end, f.replacement.as_deref().unwrap_or(""));
        limit = f.start;
    }
    out
}

pub fn run<'a>(ctx: &'a ToolContext, input: &'a Value) -> BoxFuture<'a, ToolOutcome> {
    Box::pin(run_unboxed(ctx, input))
}

async fn run_unboxed(ctx: &ToolContext, input: &Value) -> ToolOutcome {
    let Some(pattern) = input.get("pattern").and_then(Value::as_str).filter(|p| !p.trim().is_empty()) else {
        return ToolOutcome::err("AstGrep requires 'pattern'.");
    };
    let rewrite = input.get("rewrite").and_then(Value::as_str);
    let dry_run = input.get("dry_run").and_then(Value::as_bool).unwrap_or(true);
    let max = int_arg(input, "max_results", 50, 1, 1000) as usize;
    let lang_filter = str_arg(input, "lang").map(|l| l.to_ascii_lowercase());
    let scope = str_arg(input, "path").map(|p| crate::config::resolve_user_path(p, &ctx.cwd)).unwrap_or_else(|| ctx.cwd.clone());
    if !scope.exists() {
        return ToolOutcome::err(format!("{} does not exist.", rel(ctx, &scope)));
    }
    let unread = ctx.permissions.unread();
    let lang_matches = |path: &Path| -> bool {
        if unread.leaves_out(path) {
            return false;
        }
        let Some(lang) = language_of(path) else { return false };
        if !super::is_source_language(lang) {
            return false;
        }
        match &lang_filter {
            Some(want) => lang == want || super::same_family(lang, want) || (want == "ts" && lang.starts_with("typescript")) || (want == "js" && lang.starts_with("javascript")) || (want == "py" && lang == "python") || (want == "rs" && lang == "rust"),
            None => true,
        }
    };
    let (mut per_file, engine): (BTreeMap<PathBuf, Vec<Found>>, String) = 'engine: {
        #[cfg(feature = "ast-grep")]
        {
            let files = super::walk_files(&scope, 30_000, lang_matches);
            let mut found = BTreeMap::new();
            let mut unsupported = 0;
            for path in files {
                let Some(lang) = library::language(&path, lang_filter.as_deref()) else {
                    unsupported += 1;
                    continue;
                };
                let Ok(text) = crate::code::read_to_string(&path) else { continue };
                match library::matches(lang, &text, pattern, rewrite) {
                    Ok(hits) if !hits.is_empty() => {
                        found.insert(path, hits);
                    }
                    Ok(_) => {}
                    Err(err) => return ToolOutcome::err(format!("Invalid pattern for {}: {err}", rel(ctx, &path))),
                }
            }
            if unsupported == 0 || !found.is_empty() {
                break 'engine (found, "ast-grep".to_string());
            }
        }
        if let Some(program) = cli() {
            match cli_matches(&program, &ctx.cwd, &scope, pattern, rewrite, lang_filter.as_deref()).await {
                Ok(found) => break 'engine (found.into_iter().filter(|(p, _)| (p.starts_with(&ctx.cwd) || p.starts_with(&scope)) && !unread.leaves_out(p)).collect(), "ast-grep CLI".to_string()),
                Err(err) if err.to_ascii_lowercase().contains("pattern") => return ToolOutcome::err(format!("ast-grep rejected the pattern: {err}")),
                Err(_) => {}
            }
        }
        let files = super::walk_files(&scope, 30_000, lang_matches);
        let mut found = BTreeMap::new();
        for path in files {
            let Ok(text) = crate::code::read_to_string(&path) else { continue };
            let lang = language_of(&path).unwrap_or("");
            match builtin_matches(lang, &text, pattern, rewrite) {
                Ok(hits) if !hits.is_empty() => {
                    found.insert(path, hits);
                }
                Ok(_) => {}
                Err(err) => return ToolOutcome::err(err),
            }
        }
        (found, "the built-in token matcher (approximate: tokens, not syntax nodes; install ast-grep for exact matching)".to_string())
    };
    per_file.retain(|_, hits| !hits.is_empty());
    let total: usize = per_file.values().map(Vec::len).sum();
    if total == 0 {
        return ToolOutcome::ok(format!("No matches for `{pattern}` via {engine}."));
    }
    let Some(_) = rewrite else {
        let mut out = format!("{total} match{} in {} file{} via {engine}:", if total == 1 { "" } else { "es" }, per_file.len(), if per_file.len() == 1 { "" } else { "s" });
        let mut shown = 0;
        'files: for (path, hits) in &per_file {
            let text = crate::code::read_to_string(path).unwrap_or_default();
            for hit in hits {
                if shown >= max {
                    break 'files;
                }
                let matched = text.get(hit.start..hit.end).unwrap_or("");
                let first: String = matched.lines().next().unwrap_or("").chars().take(160).collect();
                let more = matched.lines().count().saturating_sub(1);
                out.push_str(&format!("\n{}:{}  {first}{}", rel(ctx, path), line_of(&text, hit.start), if more > 0 { format!(" [+{more} lines]") } else { String::new() }));
                shown += 1;
            }
        }
        if total > shown {
            out.push_str(&format!("\n(+{} more)", total - shown));
        }
        return ToolOutcome::ok(out);
    };
    let mut changes = Vec::new();
    for (path, hits) in &per_file {
        let Ok(old) = crate::code::read_to_string(path) else { continue };
        let new = apply_found(&old, hits);
        if new != old {
            changes.push(FileChange { path: path.clone(), old: Some(old), new: Some(new) });
        }
    }
    if changes.is_empty() {
        return ToolOutcome::ok(format!("{total} matches via {engine}, but the rewrite leaves them unchanged."));
    }
    let mut out = String::new();
    if dry_run {
        out.push_str(&format!("Dry run: {total} rewrite{} in {} file{} via {engine}. Nothing was written; call again with dry_run=false to apply.", if total == 1 { "" } else { "s" }, changes.len(), if changes.len() == 1 { "" } else { "s" }));
    } else {
        for change in &changes {
            if !ctx.permissions.within_workspace(&change.path) {
                return ToolOutcome::err(format!("{} is outside the workspace; nothing was written.", change.path.display()));
            }
        }
        if let Err(err) = super::guard_protected(ctx, "AstGrep", input, &changes.iter().map(|c| c.path.as_path()).collect::<Vec<_>>()) {
            return ToolOutcome::err(err);
        }
        let before = super::checks::Before::capture(ctx, &changes).await;
        if let Err(err) = apply_changes(ctx, &changes) {
            return ToolOutcome::err(err);
        }
        out.push_str(&format!("Rewrote {total} match{} in {} file{} via {engine}:", if total == 1 { "" } else { "es" }, changes.len(), if changes.len() == 1 { "" } else { "s" }));
        let report = before.finish(ctx).await;
        let mut budget = 10_000usize;
        for change in &changes {
            let diff = super::unified_diff(change.old.as_deref().unwrap_or(""), change.new.as_deref().unwrap_or(""), budget.max(400));
            budget = budget.saturating_sub(diff.len());
            out.push_str(&format!("\n{}\n{diff}", rel(ctx, &change.path)));
        }
        if !report.is_empty() {
            out.push('\n');
            out.push_str(&report);
        }
        return ToolOutcome::ok(out);
    }
    let mut budget = 10_000usize;
    for change in &changes {
        let diff = super::unified_diff(change.old.as_deref().unwrap_or(""), change.new.as_deref().unwrap_or(""), budget.max(400));
        budget = budget.saturating_sub(diff.len());
        out.push_str(&format!("\n{}\n{diff}", rel(ctx, &change.path)));
    }
    ToolOutcome::ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rewrite(lang: &str, text: &str, pattern: &str, template: &str) -> String {
        apply_found(text, &builtin_matches(lang, text, pattern, Some(template)).unwrap())
    }

    #[test]
    fn token_matcher_handles_chains_args_and_layout() {
        let src = "let a = foo.bar(1, 2).unwrap();\nlet b = x\n    .unwrap();\n// y.unwrap() in a comment\nlet s = \"z.unwrap()\";\n";
        assert_eq!(rewrite("rust", src, "$X.unwrap()", "$X?"), "let a = foo.bar(1, 2)?;\nlet b = x?;\n// y.unwrap() in a comment\nlet s = \"z.unwrap()\";\n");
        let js = "console.log(\"a\", b, f(c, d));\nconsole.error(x);\n";
        let found = builtin_matches("javascript", js, "console.log($$$ARGS)", Some("logger.info($$$ARGS)")).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(apply_found(js, &found), "logger.info(\"a\", b, f(c, d));\nconsole.error(x);\n");
        // Two arguments exactly; the same metavariable twice must agree.
        let py = "assertEqual(a, b)\nassertEqual(f(x, y), 3)\nassertEqual(q, q)\n";
        assert_eq!(rewrite("python", py, "assertEqual($A, $B)", "assert $A == $B"), "assert a == b\nassert f(x, y) == 3\nassert q == q\n");
        assert_eq!(builtin_matches("python", py, "assertEqual($A, $A)", None).unwrap().len(), 1);
        // A single metavariable does not swallow a statement or assignment.
        let go = "if err != nil {\n\treturn err\n}\nx = y\n";
        let hits = builtin_matches("go", go, "if $E != nil { return $E }", None).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(builtin_matches("go", go, "$A = y", None).unwrap()[0].start, go.find("x = y").unwrap());
        assert!(builtin_matches("rust", src, "$A", None).is_err());
    }

    #[test]
    fn parses_ast_grep_json() {
        let json = r#"[{"text":"a.unwrap()","range":{"byteOffset":{"start":8,"end":18},"start":{"line":0,"column":8},"end":{"line":0,"column":18}},"file":"src/x.rs","replacement":"a?","replacementOffsets":{"start":8,"end":18},"language":"Rust"}]"#;
        let parsed = parse_cli_json(json).unwrap();
        assert_eq!(parsed[&PathBuf::from("src/x.rs")], vec![Found { start: 8, end: 18, replacement: Some("a?".into()) }]);
    }

    #[tokio::test]
    async fn tool_dry_runs_then_applies_with_checks_and_undo() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = crate::tools::tests::test_context(dir.path());
        std::fs::write(dir.path().join("a.py"), "def f(x):\n    print(x)\n    print(x, 1)\n").unwrap();
        let search = run(&ctx, &json!({"pattern": "print($$$A)"})).await;
        assert!(search.output.starts_with("2 matches in 1 file via") && search.output.contains("a.py:3  print(x, 1)"), "{}", search.output);
        let dry = run(&ctx, &json!({"pattern": "print($$$A)", "rewrite": "log($$$A)"})).await;
        assert!(dry.output.contains("Dry run: 2 rewrites") && dry.output.contains("+    log(x, 1)"), "{}", dry.output);
        assert!(crate::code::read_to_string(dir.path().join("a.py")).unwrap().contains("print(x)"));
        let applied = run(&ctx, &json!({"pattern": "print($$$A)", "rewrite": "log($$$A)", "dry_run": false})).await;
        assert!(!applied.is_error, "{}", applied.output);
        assert_eq!(crate::code::read_to_string(dir.path().join("a.py")).unwrap(), "def f(x):\n    log(x)\n    log(x, 1)\n");
        assert!(applied.output.contains("Checks: no new problems"), "{}", applied.output);
        crate::tools::rewind_checkpoints(&ctx, 1).unwrap();
        assert!(crate::code::read_to_string(dir.path().join("a.py")).unwrap().contains("print(x, 1)"));
    }
}
