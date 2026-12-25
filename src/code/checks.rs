//! Post-edit checks for Write, Edit, MultiEdit and every code tool that
//! writes.
//!
//! 1. Placeholder guard, before writing: new text that brings in a
//!    `// ... rest of code unchanged` style placeholder the old text did not
//!    have is refused (the placeholder would replace real code).
//! 2. Whitespace tolerance for Edit/MultiEdit (see [`super::lenient`]).
//! 3. Formatting, after writing, when `code.formatOnWrite` is on: the
//!    project's formatter on that file only, fed on stdin.
//! 4. Diagnostics: the language server's problems for the file before and
//!    after; only errors the edit introduced are reported, in the edited
//!    file and in files it broke. With no server, a fast syntax check
//!    (rustfmt's parser, Python's ast, gofmt, bash -n, node --check, JSON,
//!    or bracket balance) stands in. A file nothing could check prints
//!    nothing, so the model is never told a file is clean when it was not
//!    checked.
//!
//! Results end the tool output:
//! ```text
//! Checks: 1 new error via rust-analyzer
//! src/foo.rs:42:9 error[E0308] mismatched types
//! ```

use super::lsp::{self, servers, LspClient};
use super::{language_of, rel, settings, FileChange};
use crate::tools::{fs_tools, ToolContext, ToolOutcome};
use futures_util::future::BoxFuture;
use regex::Regex;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

/// Problems listed per file.
const MAX_PER_FILE: usize = 10;

/// Write, Edit, MultiEdit and NotebookEdit, with the checks around them.
pub fn edit_tool<'a>(ctx: &'a ToolContext, name: &'a str, input: &'a Value) -> BoxFuture<'a, ToolOutcome> {
    Box::pin(edit_tool_unboxed(ctx, name, input))
}

async fn edit_tool_unboxed(ctx: &ToolContext, name: &str, input: &Value) -> ToolOutcome {
    if name == "NotebookEdit" {
        return fs_tools::notebook_edit(ctx, input);
    }
    let code = settings(ctx);
    let mut input = input.clone();
    let path = input.get("file_path").and_then(Value::as_str).filter(|p| !p.trim().is_empty()).map(|raw| crate::config::resolve_user_path(raw, &ctx.cwd));
    let old_text = path.as_ref().and_then(|p| crate::code::read_to_string(p).ok());
    let source = path.as_deref().and_then(language_of).is_some_and(super::is_source_language);
    if code.placeholder_guard() && source {
        if let Some(found) = introduced_placeholder(name, &input, old_text.as_deref()) {
            let field = if name == "Write" { "content" } else { "new_string" };
            return ToolOutcome::err(format!(
                "Refused: {field} contains a placeholder (`{found}`) that is not in the file. Files are written literally, so it would replace the real code. Write the complete text, or Edit only the lines that change."
            ));
        }
    }
    let mut notes = Vec::new();
    if code.whitespace_tolerant_edit() {
        if let Some(old_text) = &old_text {
            notes = tolerate_whitespace(name, &mut input, old_text);
        }
    }
    let before = match &path {
        Some(path) => Before::capture(ctx, &[FileChange { path: path.clone(), old: old_text.clone(), new: None }]).await,
        None => Before::default(),
    };
    let mut outcome = match name {
        "Write" => fs_tools::write_file(ctx, &input),
        "Edit" => fs_tools::edit_file(ctx, &input),
        _ => fs_tools::multi_edit_file(ctx, &input),
    };
    if outcome.is_error {
        return outcome;
    }
    for note in notes {
        outcome.output.push('\n');
        outcome.output.push_str(&note);
    }
    let report = before.finish(ctx).await;
    if !report.is_empty() {
        outcome.output.push('\n');
        outcome.output.push_str(&report);
    }
    outcome
}

/// The `(old, new)` pair the edit tool applies when `old` matches `content`
/// as it stands: exactly, or with `\r\n` line endings in a CRLF file (Read
/// shows plain newlines; the edit tool translates). `None` otherwise.
fn exact_form(content: &str, old: &str, new: &str) -> Option<(String, String)> {
    if content.contains(old) {
        return Some((old.to_string(), new.to_string()));
    }
    if content.contains("\r\n") && old.contains('\n') && !old.contains("\r\n") {
        let crlf = |s: &str| s.replace("\r\n", "\n").replace('\n', "\r\n");
        let old_crlf = crlf(old);
        if content.contains(&old_crlf) {
            return Some((old_crlf, crlf(new)));
        }
    }
    None
}

/// A whitespace-tolerant match in a CRLF file keeps its line endings.
fn keep_crlf(mut rw: super::lenient::Rewrite) -> super::lenient::Rewrite {
    if rw.old.contains("\r\n") && !rw.new.contains("\r\n") {
        rw.new = rw.new.replace('\n', "\r\n");
    }
    rw
}

/// Rewrite Edit/MultiEdit input whose old_string misses only by
/// whitespace; returns the notes to add to the result.
fn tolerate_whitespace(name: &str, input: &mut Value, old_text: &str) -> Vec<String> {
    let mut notes = Vec::new();
    match name {
        "Edit" => {
            let old = input.get("old_string").and_then(Value::as_str).unwrap_or("");
            let new = input.get("new_string").and_then(Value::as_str).unwrap_or("");
            let replace_all = input.get("replace_all").and_then(Value::as_bool).unwrap_or(false);
            if !old.is_empty() && !replace_all && exact_form(old_text, old, new).is_none() {
                if let Some(rw) = super::lenient::rewrite(old_text, old, new).map(keep_crlf) {
                    notes.push(rw.note());
                    input["old_string"] = Value::String(rw.old);
                    input["new_string"] = Value::String(rw.new);
                }
            }
        }
        "MultiEdit" => {
            let mut content = old_text.to_string();
            let Some(edits) = input.get_mut("edits").and_then(Value::as_array_mut) else { return notes };
            for (index, edit) in edits.iter_mut().enumerate() {
                let old = edit.get("old_string").and_then(Value::as_str).unwrap_or("").to_string();
                let new = edit.get("new_string").and_then(Value::as_str).unwrap_or("").to_string();
                let replace_all = edit.get("replace_all").and_then(Value::as_bool).unwrap_or(false);
                if old.is_empty() {
                    break;
                }
                if let Some((old, new)) = exact_form(&content, &old, &new) {
                    content = if replace_all { content.replace(&old, &new) } else { content.replacen(&old, &new, 1) };
                    continue;
                }
                if replace_all {
                    break;
                }
                let Some(rw) = super::lenient::rewrite(&content, &old, &new).map(keep_crlf) else { break };
                notes.push(format!("Edit {}: {}", index + 1, rw.note()));
                content = content.replacen(&rw.old, &rw.new, 1);
                edit["old_string"] = Value::String(rw.old);
                edit["new_string"] = Value::String(rw.new);
            }
        }
        _ => {}
    }
    notes
}

/// A placeholder in the new text of a Write/Edit/MultiEdit call that the
/// text it replaces does not have.
pub fn introduced_placeholder(name: &str, input: &Value, file: Option<&str>) -> Option<String> {
    let pairs: Vec<(String, String)> = match name {
        "Write" => vec![(file.unwrap_or("").to_string(), input.get("content").and_then(Value::as_str).unwrap_or("").to_string())],
        "Edit" => vec![(
            input.get("old_string").and_then(Value::as_str).unwrap_or("").to_string(),
            input.get("new_string").and_then(Value::as_str).unwrap_or("").to_string(),
        )],
        "MultiEdit" => input
            .get("edits")
            .and_then(Value::as_array)
            .map(|edits| {
                edits
                    .iter()
                    .map(|e| (e.get("old_string").and_then(Value::as_str).unwrap_or("").to_string(), e.get("new_string").and_then(Value::as_str).unwrap_or("").to_string()))
                    .collect()
            })
            .unwrap_or_default(),
        _ => Vec::new(),
    };
    pairs.iter().find_map(|(old, new)| introduced(old, new))
}

/// The first placeholder `new` has more often than `old`.
pub fn introduced(old: &str, new: &str) -> Option<String> {
    let found = placeholders(new);
    if found.is_empty() {
        return None;
    }
    let mut before: HashMap<String, usize> = HashMap::new();
    for (key, _) in placeholders(old) {
        *before.entry(key).or_default() += 1;
    }
    let mut seen: HashMap<&str, usize> = HashMap::new();
    for (key, line) in &found {
        let count = seen.entry(key.as_str()).or_default();
        *count += 1;
        if *count > before.get(key).copied().unwrap_or(0) {
            return Some(line.clone());
        }
    }
    None
}

/// Placeholder lines in `text`: (normalized phrase, the line as written).
pub fn placeholders(text: &str) -> Vec<(String, String)> {
    text.lines().filter_map(|line| placeholder_key(line).map(|key| (key, line.trim().to_string()))).collect()
}

fn phrase_patterns() -> &'static [Regex] {
    static RES: OnceLock<Vec<Regex>> = OnceLock::new();
    RES.get_or_init(|| {
        const NOUN: &str = r"(?:code|file|files|function|functions|method|methods|class|classes|implementation|implementations|module|components?|body|logic|content|contents|tests?|imports|fields|properties|cases|lines|definitions|styles|config|configuration|html|markup|template|code base)";
        const TAIL: &str = r"(?:\s+(?:is\s+|are\s+|remains?\s+|stays?\s+|goes\s+|go\s+|was\s+)?(?:unchanged|the same|as before|as is|omitted|elided|here|preserved|untouched|not shown|continues?|follows?|same as before)(?:\s+here)?)?";
        [
            format!(r"^(?:\.\.\.\s*)?(?:the\s+)?(?:rest|remainder)\s+of\s+(?:the\s+|this\s+|your\s+)?(?:\w+\s+)?{NOUN}?{TAIL}$"),
            format!(r"^(?:\.\.\.\s*)?(?:all\s+|the\s+)?(?:existing|unchanged|previous|other|remaining|original|same|old|more)\s+(?:\w+\s+)?{NOUN}{TAIL}$"),
            r"^(?:the\s+)?(?:code|implementation|everything else|everything|rest|other code|remaining code)\s+(?:is\s+|remains\s+|stays\s+)?(?:unchanged|the same|as before|omitted)$".to_string(),
            format!(r"^(?:keep|leave)\s+(?:the\s+)?(?:existing|rest of the|remaining|other|original)\s+{NOUN}(?:\s+(?:as is|unchanged|here|intact))?$"),
            r"^(?:unchanged|same as before|as before|no changes?(?: below| above)?)$".to_string(),
        ]
        .iter()
        .map(|p| Regex::new(p).expect("placeholder pattern"))
        .collect()
    })
}

/// The normalized phrase when `line` is an omission placeholder.
fn placeholder_key(line: &str) -> Option<String> {
    let mut text = line.trim().to_string();
    if text.is_empty() {
        return None;
    }
    let mut commented = false;
    for (open, close) in [("<!--", "-->"), ("{/*", "*/}"), ("/*", "*/"), ("(*", "*)")] {
        if let Some(rest) = text.strip_prefix(open) {
            text = rest.strip_suffix(close).unwrap_or(rest).trim().to_string();
            commented = true;
            break;
        }
    }
    if !commented {
        for marker in ["//", "#", "--", ";;", "%", "'", "*"] {
            if let Some(rest) = text.strip_prefix(marker) {
                // `#` before `[`/`!`/`include` is an attribute or directive.
                if marker == "#" && (rest.starts_with('[') || rest.starts_with('!') || rest.starts_with("include")) {
                    return None;
                }
                text = rest.trim_start_matches(marker).trim().to_string();
                commented = true;
                break;
            }
        }
    }
    let lower = text.to_lowercase().replace('…', "...");
    let lower = lower.trim_matches(|c: char| matches!(c, '(' | ')' | '[' | ']' | '{' | '}' | '<' | '>')).trim().to_string();
    let dots = lower.contains("...");
    let phrase: String = lower.replace("...", " ").split_whitespace().collect::<Vec<_>>().join(" ");
    let phrase = phrase.trim_matches(|c: char| matches!(c, '.' | ',' | ':' | ';' | '-' | '=' | '*' | '/' | '(' | ')' | '[' | ']')).trim().to_string();
    if phrase.is_empty() {
        // `// ...`, `# …`, `/* ... */`: a comment that is only an ellipsis.
        return (commented && dots).then(|| "...".to_string());
    }
    if !commented && !dots {
        return None;
    }
    let strong = ["unchanged", "the same", "as before", "omitted", "rest of", "remainder of", "elided", "not shown"].iter().any(|w| phrase.contains(w));
    if !dots && !strong {
        return None;
    }
    phrase_patterns().iter().any(|re| re.is_match(&phrase)).then_some(phrase)
}

/// What the checks need from before a write.
#[derive(Default)]
pub struct Before {
    entries: Vec<Entry>,
}

struct Entry {
    path: PathBuf,
    lang: &'static str,
    old: Option<String>,
    lsp: Option<LspBefore>,
}

struct LspBefore {
    client: Arc<LspClient>,
    /// Keys of the file's diagnostics before; `None` when the server had
    /// not answered in time.
    keys: Option<HashSet<String>>,
    /// Other files' diagnostics before, to find files the edit broke.
    others: HashMap<PathBuf, HashSet<String>>,
    mark: lsp::Mark,
}

impl Before {
    /// Record each file's problems before `changes` are written (their
    /// `old` text is what is on disk now).
    pub async fn capture(ctx: &ToolContext, changes: &[FileChange]) -> Before {
        let code = settings(ctx);
        if !code.diagnostics() && !code.format_on_write() {
            return Before::default();
        }
        let mut entries = Vec::new();
        for change in changes {
            let Some(lang) = language_of(&change.path) else { continue };
            if lang == "markdown" || lang == "yaml" || lang == "toml" {
                continue;
            }
            let mut lsp_before = None;
            if code.diagnostics() && super::is_source_language(lang) {
                if let servers::Lookup::Ready(client) = servers::client_for(code, &ctx.cwd, &change.path, if code.start_servers() { servers::Start::IfAllowed(ctx) } else { servers::Start::Never }).await {
                    client.refresh_open();
                    let keys = match &change.old {
                        Some(text) => client.diagnostics_for(&change.path, text).await.map(|d| lsp::keys_of(&d, text)),
                        None => Some(HashSet::new()),
                    };
                    let mut others = HashMap::new();
                    for (path, items) in client.all_diagnostics() {
                        if path != change.path {
                            let text = crate::code::read_to_string(&path).unwrap_or_default();
                            others.insert(path, lsp::keys_of(&items, &text));
                        }
                    }
                    let mark = client.mark(None);
                    lsp_before = Some(LspBefore { client, keys, others, mark });
                }
            }
            entries.push(Entry { path: change.path.clone(), lang, old: change.old.clone(), lsp: lsp_before });
        }
        Before { entries }
    }

    /// Format (if on) and check every file now on disk; the report to add
    /// to the tool's result ("" when nothing was checked).
    pub fn finish<'a>(self, ctx: &'a ToolContext) -> BoxFuture<'a, String> {
        Box::pin(self.finish_unboxed(ctx))
    }

    async fn finish_unboxed(self, ctx: &ToolContext) -> String {
        let code = settings(ctx);
        let mut notes: Vec<String> = Vec::new();
        let mut engines: Vec<String> = Vec::new();
        let mut problems: Vec<(String, Vec<String>)> = Vec::new();
        let mut checked = 0usize;
        let mut errors = 0usize;
        for entry in self.entries {
            let Ok(mut text) = crate::code::read_to_string(&entry.path) else { continue };
            if code.format_on_write() {
                if let Some((tool, formatted)) = format(ctx, &entry.path, entry.lang, &text).await {
                    if formatted != text && std::fs::write(&entry.path, &formatted).is_ok() {
                        let (added, removed) = super::change_counts(&text, &formatted);
                        notes.push(format!("Formatted {} with {tool} (+{added} −{removed}); Read it before the next exact Edit.", rel(ctx, &entry.path)));
                        text = formatted;
                    }
                }
            }
            if !code.diagnostics() || (!super::is_source_language(entry.lang) && entry.lang != "json") {
                continue;
            }
            let shown = rel(ctx, &entry.path);
            if let Some(before) = entry.lsp {
                let client = &before.client;
                let Some(after) = client.diagnostics_after_change(&entry.path, &text).await else { continue };
                checked += 1;
                push_engine(&mut engines, &client.name);
                let lines: Vec<&str> = text.lines().collect();
                let changed = changed_lines(entry.old.as_deref().unwrap_or(""), &text);
                let new_errors: Vec<String> = after
                    .iter()
                    .filter(|d| lsp::is_error(d))
                    .filter(|d| {
                        let line = d.range.start.line as usize;
                        let key = lsp::diagnostic_key(d, lines.get(line).copied().unwrap_or(""));
                        match &before.keys {
                            Some(keys) => !keys.contains(&key),
                            None => changed.contains(&line),
                        }
                    })
                    .map(|d| lsp::format_diagnostic(&shown, d, lines.get(d.range.start.line as usize).copied(), client.encoding()))
                    .collect();
                errors += new_errors.len();
                if !new_errors.is_empty() {
                    problems.push((shown.clone(), new_errors));
                }
                // Files the edit broke (callers of a changed function).
                for other in client.published_since(before.mark) {
                    if other == entry.path {
                        continue;
                    }
                    let other_text = crate::code::read_to_string(&other).unwrap_or_default();
                    let other_lines: Vec<&str> = other_text.lines().collect();
                    let old_keys = before.others.get(&other).cloned().unwrap_or_default();
                    let shown_other = rel(ctx, &other);
                    let broke: Vec<String> = client
                        .diagnostics(&other)
                        .unwrap_or_default()
                        .iter()
                        .filter(|d| lsp::is_error(d))
                        .filter(|d| !old_keys.contains(&lsp::diagnostic_key(d, other_lines.get(d.range.start.line as usize).copied().unwrap_or(""))))
                        .map(|d| lsp::format_diagnostic(&shown_other, d, other_lines.get(d.range.start.line as usize).copied(), client.encoding()))
                        .collect();
                    errors += broke.len();
                    if !broke.is_empty() {
                        problems.push((shown_other, broke));
                    }
                }
                continue;
            }
            // No language server: a syntax check.
            let Some((engine, after)) = syntax_problems(entry.lang, &entry.path, &text).await else { continue };
            checked += 1;
            push_engine(&mut engines, &engine);
            if after.is_empty() {
                continue;
            }
            let before_problems = match &entry.old {
                Some(old) => syntax_problems(entry.lang, &entry.path, old).await.map(|(_, p)| p).unwrap_or_default(),
                None => Vec::new(),
            };
            // Bracket balance: any problem counts only on a balanced file.
            let introduced: Vec<&Problem> = if engine == "bracket check" {
                if before_problems.is_empty() { after.iter().collect() } else { Vec::new() }
            } else {
                let old_keys: HashSet<String> = before_problems.iter().map(|p| p.key()).collect();
                after.iter().filter(|p| !old_keys.contains(&p.key())).collect()
            };
            errors += introduced.len();
            if !introduced.is_empty() {
                problems.push((shown.clone(), introduced.iter().map(|p| format!("{shown}:{}:{} error {}", p.line, p.column, p.message)).collect()));
            }
        }
        let mut out = notes;
        if checked > 0 {
            let via = engines.join(", ");
            if errors == 0 {
                out.push(format!("Checks: no new problems via {via}"));
            } else {
                let files = problems.len();
                let noun = if errors == 1 { "error" } else { "errors" };
                let place = if files > 1 { format!(" in {files} files") } else { String::new() };
                out.push(format!("Checks: {errors} new {noun}{place} via {via}"));
                for (_, items) in &problems {
                    for item in items.iter().take(MAX_PER_FILE) {
                        out.push(item.clone());
                    }
                    if items.len() > MAX_PER_FILE {
                        out.push(format!("(+{} more in this file)", items.len() - MAX_PER_FILE));
                    }
                }
            }
        }
        out.join("\n")
    }
}

fn push_engine(engines: &mut Vec<String>, name: &str) {
    if !engines.iter().any(|e| e == name) {
        engines.push(name.to_string());
    }
}

/// 0-based lines of `new` that differ from `old`.
fn changed_lines(old: &str, new: &str) -> HashSet<usize> {
    let diff = similar::TextDiff::from_lines(old, new);
    let mut out = HashSet::new();
    for change in diff.iter_all_changes() {
        if change.tag() == similar::ChangeTag::Insert {
            if let Some(index) = change.new_index() {
                out.insert(index);
            }
        }
    }
    out
}

/// A syntax problem (1-based line and column).
#[derive(Clone, Debug, PartialEq)]
pub struct Problem {
    pub line: usize,
    pub column: usize,
    pub message: String,
}

impl Problem {
    /// Identity across an edit: the message without numbers.
    fn key(&self) -> String {
        self.message.chars().filter(|c| !c.is_ascii_digit()).collect()
    }
}

/// Syntax problems in `text` (the contents of `path`) and the engine that
/// found them; `None` when nothing can check this language here.
pub fn syntax_problems<'a>(lang: &'a str, path: &'a Path, text: &'a str) -> BoxFuture<'a, Option<(String, Vec<Problem>)>> {
    Box::pin(syntax_problems_unboxed(lang, path, text))
}

async fn syntax_problems_unboxed(lang: &str, path: &Path, text: &str) -> Option<(String, Vec<Problem>)> {
    let dir = path.parent().filter(|d| d.is_dir()).map(Path::to_path_buf).unwrap_or_else(std::env::temp_dir);
    let timeout = Duration::from_secs(10);
    match lang {
        "json" => {
            let problems = match serde_json::from_str::<Value>(text) {
                Ok(_) => Vec::new(),
                Err(err) => vec![Problem { line: err.line(), column: err.column(), message: err.to_string().split(" at line").next().unwrap_or("").to_string() }],
            };
            return Some(("JSON parser".into(), problems));
        }
        "rust" => {
            if let Some(rustfmt) = super::find_executable("rustfmt") {
                let args = vec!["--edition".to_string(), cargo_edition(path), "--emit".into(), "stdout".into()];
                if let Some((code, _, stderr)) = super::run_program(&rustfmt, &args, &dir, Some(text), timeout).await {
                    if code == 0 {
                        return Some(("rustfmt parser".into(), Vec::new()));
                    }
                    let problems = rustc_style_errors(&stderr);
                    if !problems.is_empty() {
                        return Some(("rustfmt parser".into(), problems));
                    }
                }
            }
        }
        "python" => {
            let python = super::find_executable("python3").or_else(|| super::find_executable("python"));
            if let Some(python) = python {
                let script = "import ast,sys\ntry:\n    ast.parse(sys.stdin.read())\nexcept SyntaxError as e:\n    print(f'{e.lineno}:{e.offset}:{e.msg}')\n    sys.exit(1)\n";
                // -I: nothing from the file's folder (a planted `ast.py`) is imported.
                if let Some((code, stdout, _)) = super::run_program(&python, &["-I".into(), "-c".into(), script.into()], &dir, Some(text), timeout).await {
                    let problems = if code == 0 { Vec::new() } else { parse_line_col_message(&stdout) };
                    if code == 0 || !problems.is_empty() {
                        return Some(("Python parser".into(), problems));
                    }
                }
            }
        }
        "go" => {
            if let Some(gofmt) = super::find_executable("gofmt") {
                if let Some((code, _, stderr)) = super::run_program(&gofmt, &["-e".into()], &dir, Some(text), timeout).await {
                    let problems: Vec<Problem> = if code == 0 {
                        Vec::new()
                    } else {
                        stderr.lines().filter_map(|l| l.strip_prefix("<standard input>:")).flat_map(parse_line_col_message).collect()
                    };
                    if code == 0 || !problems.is_empty() {
                        return Some(("gofmt".into(), problems));
                    }
                }
            }
        }
        "shellscript" if path.extension().is_some_and(|e| e != "zsh") => {
            if let Some(bash) = super::find_executable("bash") {
                if let Some((code, _, stderr)) = super::run_program(&bash, &["-n".into()], &dir, Some(text), timeout).await {
                    static LINE: OnceLock<Regex> = OnceLock::new();
                    let re = LINE.get_or_init(|| Regex::new(r"line (\d+): (.*)").unwrap());
                    let problems: Vec<Problem> = stderr.lines().filter_map(|l| re.captures(l)).map(|c| Problem { line: c[1].parse().unwrap_or(1), column: 1, message: c[2].trim().to_string() }).collect();
                    if code == 0 || !problems.is_empty() {
                        return Some(("bash -n".into(), problems));
                    }
                }
            }
        }
        "javascript" => {
            if let Some(node) = super::find_executable("node") {
                // The copy that is checked stands apart from the project, whose
                // package.json says whether a .js file is a module. So it may be
                // either: wrong is what is wrong both ways.
                let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("js");
                static MODULE: OnceLock<Regex> = OnceLock::new();
                let module = MODULE.get_or_init(|| Regex::new(r#"(?m)^\s*(import[\s{*"']|export[\s{*])"#).unwrap()).is_match(text);
                let ways: &[&str] = match (ext, module) {
                    ("mjs" | "cjs", _) => &[],
                    (_, true) => &["mjs", "cjs"],
                    (_, false) => &["cjs", "mjs"],
                };
                let ways = if ways.is_empty() { vec![ext] } else { ways.to_vec() };
                let mut first: Option<Problem> = None;
                for way in ways {
                    let probe = std::env::temp_dir().join(format!("meccha-check-{}-{}.{way}", std::process::id(), uuid::Uuid::new_v4().simple()));
                    if std::fs::write(&probe, text).is_err() {
                        break;
                    }
                    let result = super::run_program(&node, &["--check".into(), probe.to_string_lossy().into_owned()], &dir, None, timeout).await;
                    let _ = std::fs::remove_file(&probe);
                    let Some((code, _, stderr)) = result else { break };
                    if code == 0 {
                        return Some(("node --check".into(), Vec::new()));
                    }
                    let line = stderr.lines().next().and_then(|l| l.rsplit(':').next()).and_then(|n| n.trim().parse().ok()).unwrap_or(1);
                    if let Some(message) = stderr.lines().find(|l| l.starts_with("SyntaxError")) {
                        first.get_or_insert(Problem { line, column: 1, message: message.trim().to_string() });
                    }
                }
                if let Some(problem) = first {
                    return Some(("node --check".into(), vec![problem]));
                }
            }
        }
        _ => {}
    }
    if matches!(lang, "rust" | "c" | "cpp" | "java" | "kotlin" | "csharp" | "go" | "javascript" | "javascriptreact" | "typescript" | "typescriptreact" | "swift" | "scala" | "dart" | "php" | "zig") {
        return Some(("bracket check".into(), bracket_problems(lang, text)));
    }
    None
}

/// `error: message` followed by ` --> <stdin>:L:C` (rustc/rustfmt).
fn rustc_style_errors(stderr: &str) -> Vec<Problem> {
    let mut out = Vec::new();
    let mut message: Option<String> = None;
    for line in stderr.lines() {
        if let Some(rest) = line.strip_prefix("error: ").or_else(|| line.strip_prefix("error[")) {
            message = Some(rest.trim().to_string());
        } else if let Some(at) = line.trim_start().strip_prefix("--> ") {
            let mut parts = at.rsplitn(3, ':');
            let col = parts.next().and_then(|c| c.trim().parse().ok()).unwrap_or(1);
            let ln = parts.next().and_then(|l| l.trim().parse().ok()).unwrap_or(1);
            if let Some(message) = message.take() {
                out.push(Problem { line: ln, column: col, message });
            }
        }
    }
    out
}

/// `L:C:message` lines.
fn parse_line_col_message(text: &str) -> Vec<Problem> {
    text.lines()
        .filter_map(|l| {
            let mut parts = l.trim().splitn(3, ':');
            let line = parts.next()?.trim().parse().ok()?;
            let column = parts.next()?.trim().parse().unwrap_or(1);
            Some(Problem { line, column, message: parts.next().unwrap_or("syntax error").trim().to_string() })
        })
        .collect()
}

/// The first delimiter problem in `text`: an unexpected or mismatched
/// closer, or an opener never closed. Comments and strings do not count.
pub fn bracket_problems(lang: &str, text: &str) -> Vec<Problem> {
    let masked = super::outline::mask(lang, text);
    let mut stack: Vec<(char, usize, usize)> = Vec::new();
    for (line_no, line) in masked.lines().enumerate() {
        for (col, c) in line.chars().enumerate() {
            match c {
                '(' | '[' | '{' => stack.push((c, line_no + 1, col + 1)),
                ')' | ']' | '}' => {
                    let want = match c {
                        ')' => '(',
                        ']' => '[',
                        _ => '{',
                    };
                    match stack.pop() {
                        Some((open, _, _)) if open == want => {}
                        Some((open, l, _)) => {
                            return vec![Problem { line: line_no + 1, column: col + 1, message: format!("`{c}` does not close `{open}` opened at line {l}") }];
                        }
                        None => return vec![Problem { line: line_no + 1, column: col + 1, message: format!("unexpected closing `{c}`") }],
                    }
                }
                _ => {}
            }
        }
    }
    match stack.pop() {
        Some((open, line, column)) => vec![Problem { line, column, message: format!("`{open}` is never closed") }],
        None => Vec::new(),
    }
}

/// The edition in the nearest Cargo.toml (default 2021).
fn cargo_edition(path: &Path) -> String {
    let mut dir = path.parent();
    while let Some(d) = dir {
        if let Ok(text) = crate::code::read_to_string(d.join("Cargo.toml")) {
            static EDITION: OnceLock<Regex> = OnceLock::new();
            let re = EDITION.get_or_init(|| Regex::new(r#"(?m)^\s*edition\s*=\s*"(\d{4})""#).unwrap());
            if let Some(c) = re.captures(&text) {
                return c[1].to_string();
            }
        }
        dir = d.parent();
    }
    "2021".into()
}

fn upward(path: &Path, names: &[&str]) -> Option<PathBuf> {
    let mut dir = path.parent();
    while let Some(d) = dir {
        for name in names {
            let candidate = d.join(name);
            if candidate.exists() {
                return Some(candidate);
            }
        }
        dir = d.parent();
    }
    None
}

/// The project's formatter for `path`, run on `text` via stdin: (tool,
/// formatted text). `None` when there is none or it failed. Prettier runs
/// the project's code (a binary in node_modules, a JavaScript config), so
/// it runs only when its command would be allowed without asking.
pub async fn format(ctx: &crate::tools::ToolContext, path: &Path, lang: &str, text: &str) -> Option<(String, String)> {
    let dir = path.parent()?.to_path_buf();
    let file = path.to_string_lossy().into_owned();
    let timeout = Duration::from_secs(10);
    let attempts: Vec<(PathBuf, Vec<String>, &str)> = match lang {
        "rust" => super::find_executable("rustfmt").map(|p| (p, vec!["--edition".into(), cargo_edition(path), "--emit".into(), "stdout".into()], "rustfmt")).into_iter().collect(),
        "python" => [
            super::find_executable("ruff").map(|p| (p, vec!["format".into(), "--stdin-filename".into(), file.clone(), "-".into()], "ruff format")),
            super::find_executable("black").map(|p| (p, vec!["-q".into(), "--stdin-filename".into(), file.clone(), "-".into()], "black")),
        ]
        .into_iter()
        .flatten()
        .collect(),
        "go" => super::find_executable("gofmt").map(|p| (p, vec![], "gofmt")).into_iter().collect(),
        "zig" => super::find_executable("zig").map(|p| (p, vec!["fmt".into(), "--stdin".into()], "zig fmt")).into_iter().collect(),
        "c" | "cpp" => {
            if upward(path, &[".clang-format", "_clang-format"]).is_some() {
                super::find_executable("clang-format").map(|p| (p, vec![format!("--assume-filename={file}")], "clang-format")).into_iter().collect()
            } else {
                Vec::new()
            }
        }
        "javascript" | "javascriptreact" | "typescript" | "typescriptreact" | "json" => {
            let local = upward(path, &["node_modules/.bin/prettier"]);
            let configured = upward(path, &[".prettierrc", ".prettierrc.json", ".prettierrc.js", ".prettierrc.cjs", ".prettierrc.yaml", ".prettierrc.yml", "prettier.config.js", "prettier.config.cjs", "prettier.config.mjs"]).is_some();
            local
                .or_else(|| if configured { super::find_executable("prettier") } else { None })
                .map(|p| (p, vec!["--stdin-filepath".into(), file.clone()], "prettier"))
                .into_iter()
                .collect()
        }
        _ => Vec::new(),
    };
    for (program, args, tool) in attempts {
        if tool == "prettier" && !super::may_run(ctx, &super::command_line(&program, &args)) {
            continue;
        }
        if let Some((0, out, _)) = super::run_program(&program, &args, &dir, Some(text), timeout).await {
            if !out.trim().is_empty() {
                return Some((tool.to_string(), out));
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::tests::test_context;
    use serde_json::json;

    #[test]
    fn placeholders_are_recognized_in_any_comment_syntax() {
        for line in [
            "// ... rest of code unchanged",
            "    // rest of the code remains the same",
            "# ... existing code ...",
            "/* ... */",
            "<!-- rest of file unchanged -->",
            "{/* ... other components ... */}",
            "-- … remaining methods …",
            "// …",
            "(rest of methods ...)",
            "// Existing code here...",
            "# unchanged",
        ] {
            assert!(placeholder_key(line).is_some(), "{line}");
        }
        for line in [
            "...",
            "    ...",
            "// TODO: handle the rest of the input",
            "let rest = args[1..].to_vec();",
            "# existing code",
            "#[derive(Debug)]",
            "// This keeps the existing behaviour for callers.",
            "print('...')",
            "x = foo(...)",
            "// see the rest of the docs at https://x",
        ] {
            assert!(placeholder_key(line).is_none(), "{line}");
        }
    }

    #[test]
    fn only_placeholders_the_old_text_lacked_are_introduced() {
        assert!(introduced("fn a() {\n    one();\n}\n", "fn a() {\n    // ... rest of code\n}\n").is_some());
        // Already there (a stub the file has): not introduced.
        let old = "fn a() {\n    // ... rest of code\n}\n";
        assert!(introduced(old, old).is_none());
        assert!(introduced(old, &format!("{old}// ... rest of code\n")).is_some());
    }

    #[tokio::test]
    async fn edits_refuse_placeholders_and_apply_whitespace_equivalent_matches() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = test_context(dir.path());
        std::fs::write(dir.path().join("a.rs"), "fn main() {\n    let x = 1;\n    println!(\"{x}\");\n}\n").unwrap();
        let lazy = crate::tools::execute_tool(&ctx, "Edit", &json!({"file_path": "a.rs", "old_string": "    let x = 1;\n    println!(\"{x}\");", "new_string": "    let x = 2;\n    // ... rest of code unchanged"})).await;
        assert!(lazy.is_error && lazy.output.contains("placeholder"), "{}", lazy.output);
        let write = crate::tools::execute_tool(&ctx, "Write", &json!({"file_path": "b.py", "content": "def f():\n    # ... existing code ...\n"})).await;
        assert!(write.is_error, "{}", write.output);
        // Markdown may talk about placeholders.
        let docs = crate::tools::execute_tool(&ctx, "Write", &json!({"file_path": "notes.md", "content": "// ... rest of code\n"})).await;
        assert!(!docs.is_error, "{}", docs.output);

        let tolerant = crate::tools::execute_tool(&ctx, "Edit", &json!({"file_path": "a.rs", "old_string": "let x = 1;\nprintln!(\"{x}\");", "new_string": "let x = 2;\nprintln!(\"{x}\");"})).await;
        assert!(!tolerant.is_error, "{}", tolerant.output);
        assert!(tolerant.output.contains("whitespace-equivalent lines 2–3"), "{}", tolerant.output);
        assert_eq!(crate::code::read_to_string(dir.path().join("a.rs")).unwrap(), "fn main() {\n    let x = 2;\n    println!(\"{x}\");\n}\n");
        // The syntax check reports a bracket the edit broke, and only that.
        let broken = crate::tools::execute_tool(&ctx, "Edit", &json!({"file_path": "a.rs", "old_string": "    let x = 2;\n", "new_string": "    let x = (2;\n"})).await;
        assert!(!broken.is_error, "{}", broken.output);
        assert!(broken.output.contains("Checks: 1 new error via"), "{}", broken.output);
        assert!(broken.output.contains("a.rs:2:"), "{}", broken.output);
        let fixed = crate::tools::execute_tool(&ctx, "Edit", &json!({"file_path": "a.rs", "old_string": "(2;", "new_string": "2;"})).await;
        assert!(fixed.output.contains("Checks: no new problems via"), "{}", fixed.output);
    }

    #[tokio::test]
    async fn syntax_fallbacks_report_only_new_problems() {
        let path = Path::new("/tmp/x.json");
        let (engine, problems) = syntax_problems("json", path, "{\"a\": 1,}").await.unwrap();
        assert_eq!(engine, "JSON parser");
        assert_eq!(problems.len(), 1);
        assert!(bracket_problems("rust", "fn a() { let s = \"}\"; }").is_empty());
        assert_eq!(bracket_problems("rust", "fn a() {\n  x(1;\n}")[0].line, 3);
        assert!(bracket_problems("typescript", "const a = `${b}`;\nfunction f() {\n")[0].message.contains("never closed"));
        assert!(syntax_problems("markdown", Path::new("a.md"), "x").await.is_none());
    }

    #[tokio::test]
    async fn a_script_and_a_module_are_both_javascript() {
        if crate::code::find_executable("node").is_none() {
            return;
        }
        let of = |name: &'static str, text: &'static str| async move { syntax_problems("javascript", Path::new(name), text).await.unwrap().1 };
        for good in ["export const a = 1;\n", "import {a} from './a.js';\nconst b = await a;\n", "const fs = require('fs');\nwith (Math) { max(1, 2); }\n", "let a = 1;\nawait a;\n"] {
            assert!(of("a.js", good).await.is_empty(), "{good}");
        }
        // Wrong both ways: the message that fits how it is written.
        let bad = of("a.js", "export const a = 1;\nconst b = ;\n").await;
        assert!(bad.len() == 1 && bad[0].line == 2 && bad[0].message.contains("Unexpected token ';'"), "{:?}", bad.iter().map(|p| &p.message).collect::<Vec<_>>());
        assert_eq!(of("a.js", "let a = 1;\nlet b = (;\n").await[0].line, 2);
        assert_eq!(of("a.cjs", "export const a = 1;\n").await.len(), 1);
    }

    #[tokio::test]
    async fn multi_edit_tolerates_whitespace_per_edit() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = test_context(dir.path());
        std::fs::write(dir.path().join("m.py"), "def f():\n    a = 1\n    b = 2\n").unwrap();
        let out = crate::tools::execute_tool(&ctx, "MultiEdit", &json!({"file_path": "m.py", "edits": [{"old_string": "a = 1", "new_string": "a = 10"}, {"old_string": "b = 2", "new_string": "b = 20"}]})).await;
        assert!(!out.is_error, "{}", out.output);
        assert_eq!(crate::code::read_to_string(dir.path().join("m.py")).unwrap(), "def f():\n    a = 10\n    b = 20\n");
        let out = crate::tools::execute_tool(&ctx, "MultiEdit", &json!({"file_path": "m.py", "edits": [{"old_string": "def f():\na = 10", "new_string": "def g():\na = 11"}]})).await;
        assert!(!out.is_error, "{}", out.output);
        assert!(out.output.contains("Edit 1: Note"), "{}", out.output);
        assert_eq!(crate::code::read_to_string(dir.path().join("m.py")).unwrap(), "def g():\n    a = 11\n    b = 20\n");
    }
}
