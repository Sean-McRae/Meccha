//! `TestImpact`: which tests a change most likely affects, why, and the
//! exact command to run them; with `run`, runs them and reports pass/fail
//! per test, flagging a test that passed earlier and fails now as a
//! REGRESSION.
//!
//! Selection is deterministic and model-free: tests in the changed file,
//! naming conventions (`foo.py` ↔ `test_foo.py`, `x.ts` ↔ `x.test.ts`,
//! `foo.go` ↔ `foo_test.go`, `src/foo.rs` ↔ `tests/foo*.rs`), test code that
//! uses a changed symbol or imports the changed module, git co-change
//! history, and tests that failed earlier this session.
//!
//! The harness side ([`verification_note`]): before a turn ends with edits
//! to source files and no test run after the last edit, a one-time note
//! lists the affected tests and their command.
//!
//! One step further out, the code map's reference graph
//! (`memory::codemap`) finds the non-test code that uses a changed symbol;
//! tests using that code are selected too, ranked below direct users.

use super::outline;
use super::{int_arg, language_of, rel};
use crate::provider::ToolDef;
use crate::tools::{AppState, ToolContext, ToolOutcome};
use regex::Regex;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

pub fn tool_def() -> ToolDef {
    ToolDef::new(
        "TestImpact",
        "Find the tests most likely affected by your changes, ranked, with the reason for each and the exact command to run them (cargo test, pytest, go test, vitest/jest, node --test). Defaults to the files you changed this session (else the git working-tree changes). With run=true it runs them and reports pass/fail per test; a test that passed earlier this session and fails now is flagged REGRESSION. baseline=true (with run) first runs them on the code as it was before this session's edits, in a temporary git worktree, so every failure is known to be new or old. Run it before saying a change is done.",
        json!({
            "type": "object",
            "properties": {
                "files": {"type": "array", "items": {"type": "string"}, "description": "Changed files to check (default: this session's edits, else git changes)."},
                "run": {"type": "boolean", "description": "Run the selected tests (default false: list them)."},
                "baseline": {"type": "boolean", "description": "With run: also run them on the pre-edit code first (git worktree; slower)."},
                "max_tests": {"type": "integer", "minimum": 1, "maximum": 200, "description": "Most test files to select (default 30)."},
                "timeout": {"type": "integer", "minimum": 10, "maximum": 3600, "description": "Seconds per command when running (default 600)."}
            }
        }),
    )
}

// ---------------------------------------------------------------------------
// Session results
// ---------------------------------------------------------------------------

/// Per session: test id → passed, from TestImpact runs and test commands
/// seen in Bash output.
fn results() -> &'static Mutex<HashMap<String, HashMap<String, bool>>> {
    static RESULTS: OnceLock<Mutex<HashMap<String, HashMap<String, bool>>>> = OnceLock::new();
    RESULTS.get_or_init(Default::default)
}

/// Per-test outcomes in test output: cargo/libtest, pytest -rA, go -v,
/// TAP (node --test), unittest -v.
pub fn parse_results(output: &str) -> Vec<(String, bool)> {
    static PATTERNS: OnceLock<Vec<(Regex, bool)>> = OnceLock::new();
    let patterns = PATTERNS.get_or_init(|| {
        vec![
            (Regex::new(r"^test (\S+) \.\.\. ok\b").unwrap(), true),
            (Regex::new(r"^test (\S+) \.\.\. FAILED\b").unwrap(), false),
            (Regex::new(r"^PASSED (\S+)").unwrap(), true),
            (Regex::new(r"^(?:FAILED|ERROR) (\S+?)(?: - .*)?$").unwrap(), false),
            (Regex::new(r"^\s*--- PASS: (\S+)").unwrap(), true),
            (Regex::new(r"^\s*--- FAIL: (\S+)").unwrap(), false),
            (Regex::new(r"^\s*ok \d+ - (.+?)(?: #.*)?$").unwrap(), true),
            (Regex::new(r"^\s*not ok \d+ - (.+?)(?: #.*)?$").unwrap(), false),
            (Regex::new(r"^(\w+) \(([\w.]+)\)(?: \.\.\.)? ok$").unwrap(), true),
            (Regex::new(r"^(\w+) \(([\w.]+)\)(?: \.\.\.)? (?:FAIL|ERROR)$").unwrap(), false),
            (Regex::new(r"^\s*(?:✓|√) (.+?)(?: \(\d+\s*m?s\))?$").unwrap(), true),
            (Regex::new(r"^\s*(?:✗|×|✕) (.+?)(?: \(\d+\s*m?s\))?$").unwrap(), false),
        ]
    });
    let mut out: Vec<(String, bool)> = Vec::new();
    for line in output.lines() {
        let line = line.trim_end();
        for (re, passed) in patterns {
            if let Some(c) = re.captures(line) {
                let name = match c.get(2) {
                    Some(class) => format!("{}.{}", class.as_str(), &c[1]),
                    None => c[1].to_string(),
                };
                out.push((name, *passed));
                break;
            }
        }
    }
    out
}

/// Record outcomes for the session; returns (test, was) for tests whose
/// result changed.
fn record(session: &str, outcomes: &[(String, bool)]) -> Vec<(String, bool, bool)> {
    let mut all = results().lock().unwrap();
    let known = all.entry(session.to_string()).or_default();
    let mut changed = Vec::new();
    for (name, passed) in outcomes {
        if let Some(was) = known.insert(name.clone(), *passed) {
            if was != *passed {
                changed.push((name.clone(), was, *passed));
            }
        }
    }
    changed
}

/// Fold test results visible in this session's Bash output into the store.
fn absorb_observations(state: &AppState, session: &str) {
    let outcomes: Vec<(String, bool)> = {
        let log = state.observations.lock().unwrap();
        log.iter()
            .filter(|o| o.tool == "Bash" && o.command.as_deref().is_some_and(crate::evidence::is_test_command))
            .flat_map(|o| parse_results(&o.excerpt))
            .collect()
    };
    let mut all = results().lock().unwrap();
    let known = all.entry(session.to_string()).or_default();
    for (name, passed) in outcomes {
        known.entry(name).or_insert(passed);
    }
}

fn failed_earlier(session: &str) -> HashSet<String> {
    results().lock().unwrap().get(session).map(|m| m.iter().filter(|(_, p)| !**p).map(|(n, _)| n.clone()).collect()).unwrap_or_default()
}

// ---------------------------------------------------------------------------
// Test discovery
// ---------------------------------------------------------------------------

/// A test file by its path alone.
pub fn is_test_path(path: &Path) -> bool {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("").to_ascii_lowercase();
    let in_test_dir = path.components().any(|c| matches!(c.as_os_str().to_str(), Some("tests" | "test" | "__tests__" | "spec" | "testing")));
    let stem = name.split('.').next().unwrap_or("");
    name.ends_with("_test.go")
        || name.contains(".test.")
        || name.contains(".spec.")
        || name.contains("_spec.")
        || (name.ends_with(".py") && (stem.starts_with("test_") || stem.ends_with("_test")))
        || name.ends_with("test.java")
        || name.ends_with("tests.cs")
        || name.ends_with("test.kt")
        || name.ends_with("_test.rb")
        || name.ends_with("_spec.rb")
        || (in_test_dir && language_of(path).is_some_and(super::is_source_language))
}

/// Whether `text` holds tests (Rust `#[test]`, Python `def test_`, Go
/// `func Test`, JS `it(`/`test(`).
fn has_tests(lang: &str, text: &str) -> bool {
    match lang {
        "rust" => text.contains("#[test]") || text.contains("::test]") || text.contains("#[cfg(test)]"),
        "python" => text.contains("def test") || text.contains("unittest"),
        "go" => text.contains("func Test"),
        "javascript" | "typescript" | "javascriptreact" | "typescriptreact" => text.contains("it(") || text.contains("test(") || text.contains("describe("),
        _ => true,
    }
}

/// Test function names in a test file (empty when they cannot be told).
fn test_functions(lang: &str, text: &str) -> Vec<(String, usize, usize)> {
    let Some(o) = outline::outline(Path::new(&format!("x.{}", ext_for(lang))), text) else { return Vec::new() };
    let lines: Vec<&str> = text.lines().collect();
    o.symbols
        .into_iter()
        .filter(|s| matches!(s.kind, "function" | "method"))
        .filter(|s| match lang {
            "rust" => (s.start..s.line).any(|i| lines.get(i).is_some_and(|l| l.contains("test]") || l.contains("test("))),
            "python" => s.name.starts_with("test"),
            "go" => s.name.starts_with("Test"),
            _ => false,
        })
        .map(|s| (s.name, s.line, s.end))
        .collect()
}

fn ext_for(lang: &str) -> &'static str {
    match lang {
        "rust" => "rs",
        "python" => "py",
        "go" => "go",
        "typescript" => "ts",
        "typescriptreact" => "tsx",
        "javascriptreact" => "jsx",
        "javascript" => "js",
        "java" => "java",
        _ => "txt",
    }
}

/// The stem a file is named for: `test_foo.py`, `foo_test.go`,
/// `foo.test.ts`, `foo.spec.js`, `foo_spec.rb` → `foo`.
fn subject_stem(path: &Path) -> String {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("").to_ascii_lowercase();
    let base = name.split('.').next().unwrap_or("").to_string();
    let base = base.strip_prefix("test_").map(str::to_string).unwrap_or(base);
    for suffix in ["_test", "_tests", "_spec", "test", "tests"] {
        if base.len() > suffix.len() + 1 {
            if let Some(stripped) = base.strip_suffix(suffix) {
                return stripped.trim_end_matches(['_', '-']).to_string();
            }
        }
    }
    base
}

/// Names a changed file's code is imported or referred to by (module
/// name, crate path, relative import).
fn import_names(root: &Path, path: &Path) -> Vec<String> {
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("").to_string();
    let mut out = Vec::new();
    if !matches!(stem.as_str(), "mod" | "lib" | "main" | "index" | "__init__") && stem.len() > 2 {
        out.push(stem.clone());
    } else if let Some(parent) = path.parent().and_then(|p| p.file_name()).and_then(|n| n.to_str()) {
        out.push(parent.to_string());
    }
    if let Ok(relative) = path.strip_prefix(root) {
        let dotted: Vec<String> = relative.with_extension("").components().filter_map(|c| c.as_os_str().to_str().map(str::to_string)).filter(|c| c != "src" && c != "__init__" && c != "mod").collect();
        if dotted.len() > 1 {
            out.push(dotted.join("."));
            out.push(dotted.join("::"));
        }
    }
    out
}

/// Changed line ranges (1-based, inclusive) of `path`: against its first
/// checkpoint this session, else `git diff HEAD`.
async fn changed_lines(state: &AppState, cwd: &Path, path: &Path) -> Option<Vec<(usize, usize)>> {
    let current = crate::code::read_to_string(path).unwrap_or_default();
    let original: Option<String> = {
        let checkpoints = state.checkpoints.lock().unwrap();
        checkpoints.iter().find(|c| c.path == path).map(|c| c.backup.as_ref().and_then(|b| crate::code::read_to_string(b).ok()).unwrap_or_default())
    };
    let original = match original {
        Some(text) => text,
        None => {
            let git = super::find_executable("git")?;
            let relative = path.strip_prefix(cwd).ok()?.to_string_lossy().into_owned();
            let (code, out, _) = super::run_program(&git, &["show".into(), format!("HEAD:{relative}")], cwd, None, Duration::from_secs(10)).await?;
            if code != 0 {
                String::new()
            } else {
                out
            }
        }
    };
    let diff = similar::TextDiff::from_lines(&original, &current);
    let mut ranges = Vec::new();
    for op in diff.ops() {
        if matches!(op.tag(), similar::DiffTag::Equal) {
            continue;
        }
        let new = op.new_range();
        ranges.push((new.start + 1, new.end.max(new.start + 1)));
    }
    Some(ranges)
}

/// Symbols the change touched (by name); all of the file's when the
/// changed lines are unknown.
async fn changed_symbols(state: &AppState, cwd: &Path, path: &Path) -> Vec<String> {
    let Ok(text) = crate::code::read_to_string(path) else { return Vec::new() };
    let Some(o) = outline::outline(path, &text) else { return Vec::new() };
    let ranges = changed_lines(state, cwd, path).await;
    let mut names: BTreeSet<String> = BTreeSet::new();
    // Test code itself is not a subject: skip test modules and what is in them.
    let test_scopes: Vec<(usize, usize)> = o.symbols.iter().filter(|s| s.kind == "module" && s.name.contains("test")).map(|s| (s.start, s.end)).collect();
    for s in &o.symbols {
        if matches!(s.kind, "impl" | "module") || s.name.len() < 3 || s.name.to_ascii_lowercase().starts_with("test") || test_scopes.iter().any(|(a, b)| *a <= s.line && s.line <= *b) {
            continue;
        }
        let touched = match &ranges {
            Some(ranges) => ranges.iter().any(|(a, b)| s.start < *b && *a <= s.end + 1),
            None => true,
        };
        // A container counts only through its own changed members.
        let has_children = o.symbols.iter().any(|c| c.line > s.line && c.end <= s.end && c.start >= s.start);
        if touched && (!has_children || ranges.as_ref().is_some_and(|r| r.iter().any(|(a, _)| *a == s.line + 1))) {
            names.insert(s.name.clone());
        }
    }
    names.into_iter().take(40).collect()
}

/// Git co-change: for each file, the set of recent commits that touched it.
async fn co_changes(cwd: &Path) -> HashMap<PathBuf, HashSet<usize>> {
    type Commits = HashMap<PathBuf, HashSet<usize>>;
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, (std::time::Instant, Commits)>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Some((at, map)) = cache.lock().unwrap().get(cwd) {
        if at.elapsed() < Duration::from_secs(600) {
            return map.clone();
        }
    }
    let mut map: HashMap<PathBuf, HashSet<usize>> = HashMap::new();
    let Some(git) = super::find_executable("git") else { return map };
    let Some((0, top, _)) = super::run_program(&git, &["rev-parse".into(), "--show-toplevel".into()], cwd, None, Duration::from_secs(10)).await else { return map };
    let top = PathBuf::from(top.trim());
    let args: Vec<String> = ["log", "--no-merges", "-n", "500", "--name-only", "--format=%x1e"].iter().map(|s| s.to_string()).collect();
    if let Some((0, out, _)) = super::run_program(&git, &args, cwd, None, Duration::from_secs(20)).await {
        for (i, commit) in out.split('\u{1e}').enumerate() {
            let files: Vec<&str> = commit.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
            // Sweeping commits (formatting, renames) say nothing about coupling.
            if files.len() > 50 {
                continue;
            }
            for file in files {
                map.entry(top.join(file)).or_default().insert(i);
            }
        }
    }
    cache.lock().unwrap().insert(cwd.to_path_buf(), (std::time::Instant::now(), map.clone()));
    map
}

/// A selected test file.
#[derive(Clone, Debug)]
pub struct Selected {
    pub file: PathBuf,
    pub lang: &'static str,
    /// Specific tests in it, when known (else the whole file).
    pub names: BTreeSet<String>,
    pub score: f64,
    pub reasons: Vec<String>,
}

/// The changed source files to check: given, else this session's edits,
/// else git's working-tree changes.
async fn changed_files(ctx_cwd: &Path, state: &AppState, given: Option<Vec<PathBuf>>) -> Vec<PathBuf> {
    if let Some(given) = given {
        return given;
    }
    let mut files: Vec<PathBuf> = state.edited_files.lock().unwrap().iter().cloned().collect();
    if files.is_empty() {
        if let Some(git) = super::find_executable("git") {
            if let Some((0, out, _)) = super::run_program(&git, &["-c".into(), "core.fsmonitor=false".into(), "status".into(), "--porcelain".into(), "--untracked-files=all".into()], ctx_cwd, None, Duration::from_secs(10)).await {
                if let Some((0, top, _)) = super::run_program(&git, &["rev-parse".into(), "--show-toplevel".into()], ctx_cwd, None, Duration::from_secs(10)).await {
                    let top = PathBuf::from(top.trim());
                    for line in out.lines() {
                        let path = line.get(3..).unwrap_or("").rsplit(" -> ").next().unwrap_or("").trim_matches('"');
                        if !path.is_empty() {
                            files.push(top.join(path));
                        }
                    }
                }
            }
        }
    }
    files.sort();
    files.dedup();
    files
}

/// Non-test definitions that use one of `symbols` (changed in `source`):
/// files the code map's reference graph says mention a symbol, then the
/// definition enclosing each mention. `(caller, symbol)`, at most 20.
fn callers(cwd: &Path, tags: &BTreeMap<String, crate::memory::codemap::FileTags>, source: &Path, symbols: &[String]) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    if symbols.is_empty() {
        return out;
    }
    for (relative, file) in tags {
        let path = cwd.join(relative);
        if path == source || is_test_path(&path) || !symbols.iter().any(|s| file.refs.contains_key(s)) {
            continue;
        }
        let (Some(lang), Ok(text)) = (language_of(&path), crate::code::read_to_string(&path)) else { continue };
        let Some(found) = outline::outline(&path, &text) else { continue };
        let masked = outline::mask(lang, &text);
        for symbol in symbols.iter().filter(|s| file.refs.contains_key(*s)) {
            let Ok(re) = Regex::new(&format!(r"\b{}\b", regex::escape(symbol))) else { continue };
            for (index, line) in masked.lines().enumerate() {
                if !re.is_match(line) {
                    continue;
                }
                let Some(enclosing) = outline::enclosing(&found.symbols, index) else { continue };
                if enclosing.line == index || symbols.contains(&enclosing.name) || matches!(enclosing.kind, "module" | "impl") {
                    continue;
                }
                if !out.iter().any(|(c, _)| *c == enclosing.name) {
                    out.push((enclosing.name.clone(), symbol.clone()));
                }
                if out.len() >= 20 {
                    return out;
                }
            }
        }
    }
    out
}

/// Rank the tests affected by `changed`.
pub async fn select(cwd: &Path, state: &AppState, session: &str, changed: &[PathBuf], max: usize) -> Vec<Selected> {
    absorb_observations(state, session);
    let changed: Vec<PathBuf> = changed.iter().filter(|p| language_of(p).is_some_and(super::is_source_language)).cloned().collect();
    if changed.is_empty() {
        return Vec::new();
    }
    let langs: HashSet<&str> = changed.iter().filter_map(|p| language_of(p)).collect();
    let root = cwd.to_path_buf();
    let candidates: Vec<(PathBuf, &'static str, String)> = tokio::task::spawn_blocking(move || {
        super::walk_files(&root, 30_000, |p| language_of(p).is_some_and(|l| langs.iter().any(|c| super::same_family(c, l))))
            .into_iter()
            .filter_map(|p| {
                let lang = language_of(&p)?;
                let named = is_test_path(&p);
                if !named && lang != "rust" {
                    return None;
                }
                let text = crate::code::read_to_string(&p).ok()?;
                has_tests(lang, &text).then_some((p, lang, text))
            })
            .collect()
    })
    .await
    .unwrap_or_default();
    let tags = {
        let root = cwd.to_path_buf();
        tokio::task::spawn_blocking(move || crate::memory::codemap::scan(&root)).await.unwrap_or_default()
    };
    let co = co_changes(cwd).await;
    let failed = failed_earlier(session);
    let mut by_file: BTreeMap<PathBuf, Selected> = BTreeMap::new();
    for source in &changed {
        let source_lang = language_of(source).unwrap_or("");
        let stem = source.file_stem().and_then(|s| s.to_str()).unwrap_or("").to_ascii_lowercase();
        let symbols = changed_symbols(state, cwd, source).await;
        let symbol_res: Vec<(String, Regex)> = symbols.iter().filter_map(|s| Regex::new(&format!(r"\b{}\b", regex::escape(s))).ok().map(|r| (s.clone(), r))).collect();
        let indirect: Vec<(String, String, Regex)> = callers(cwd, &tags, source, &symbols).into_iter().filter_map(|(caller, via)| Regex::new(&format!(r"\b{}\b", regex::escape(&caller))).ok().map(|r| (caller, via, r))).collect();
        let imports = import_names(cwd, source);
        let source_commits = co.get(source);
        let shown_source = source.strip_prefix(cwd).unwrap_or(source).display().to_string();
        for (test, lang, text) in &candidates {
            if !super::same_family(source_lang, lang) {
                continue;
            }
            let mut score = 0.0;
            let mut reasons = Vec::new();
            let mut names = BTreeSet::new();
            let tests = test_functions(lang, text);
            if test == source {
                score += 12.0;
                reasons.push("tests in the changed file".to_string());
            } else {
                let test_stem = subject_stem(test);
                let same_dir = test.parent() == source.parent();
                let named = !stem.is_empty() && (test_stem == stem || (test_stem.starts_with(&stem) && test_stem.len() <= stem.len() + 8));
                if named && (same_dir || is_test_path(test)) {
                    score += 6.0;
                    reasons.push(format!("named for {shown_source}"));
                }
                // Changed symbols used by the test code.
                let masked = outline::mask(lang, text);
                let mut used = Vec::new();
                for (name, re) in &symbol_res {
                    if re.is_match(&masked) {
                        used.push(name.clone());
                        for (test_name, start, end) in &tests {
                            let body: String = masked.lines().skip(*start).take(end + 1 - start).collect::<Vec<_>>().join("\n");
                            if re.is_match(&body) {
                                names.insert(test_name.clone());
                            }
                        }
                    }
                }
                let through: Vec<&(String, String, Regex)> = if used.is_empty() { indirect.iter().filter(|(_, _, re)| re.is_match(&masked)).collect() } else { Vec::new() };
                if !used.is_empty() {
                    score += 3.0 + used.len().min(5) as f64;
                    used.truncate(4);
                    reasons.push(format!("uses {}", used.join(", ")));
                } else if !through.is_empty() {
                    score += 1.5;
                    let shown: Vec<String> = through.iter().take(3).map(|(caller, via, _)| format!("{caller} (which uses {via})")).collect();
                    reasons.push(format!("uses {}", shown.join(", ")));
                } else if imports.iter().any(|i| masked.contains(i.as_str())) && source_lang != "rust" {
                    score += 2.0;
                    reasons.push(format!("imports {shown_source}"));
                }
                // Go tests share a package with the code in their directory.
                if *lang == "go" && same_dir && score == 0.0 {
                    score += 2.0;
                    reasons.push("same Go package".to_string());
                }
            }
            if let (Some(a), Some(b)) = (source_commits, co.get(test)) {
                let both = a.intersection(b).count();
                if both >= 2 {
                    let jaccard = both as f64 / a.union(b).count() as f64;
                    if jaccard >= 0.1 {
                        score += 5.0 * jaccard;
                        reasons.push(format!("changed together in {both} recent commits"));
                    }
                }
            }
            if score == 0.0 {
                continue;
            }
            let entry = by_file.entry(test.clone()).or_insert_with(|| Selected { file: test.clone(), lang, names: BTreeSet::new(), score: 0.0, reasons: Vec::new() });
            entry.score += score;
            entry.names.extend(names);
            for reason in reasons {
                if !entry.reasons.contains(&reason) {
                    entry.reasons.push(reason);
                }
            }
        }
    }
    // Tests that failed earlier this session.
    for entry in by_file.values_mut() {
        let tests = candidates.iter().find(|(p, _, _)| *p == entry.file).map(|(_, l, t)| test_functions(l, t)).unwrap_or_default();
        let hit: Vec<String> = tests.iter().filter(|(n, _, _)| failed.iter().any(|f| f == n || f.ends_with(&format!("::{n}")) || f.ends_with(&format!(".{n}")))).map(|(n, _, _)| n.clone()).collect();
        if !hit.is_empty() {
            entry.score += 4.0;
            entry.reasons.push(format!("failed earlier this session: {}", hit.join(", ")));
            entry.names.extend(hit);
        }
    }
    let mut out: Vec<Selected> = by_file.into_values().collect();
    out.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal).then(a.file.cmp(&b.file)));
    out.truncate(max);
    out
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

/// A command to run some selected tests.
#[derive(Clone, Debug, PartialEq)]
pub struct TestCommand {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    /// Test files it covers.
    pub files: Vec<PathBuf>,
}

impl TestCommand {
    pub fn display(&self, root: &Path) -> String {
        let quoted: Vec<String> = std::iter::once(self.program.clone()).chain(self.args.iter().map(|a| shell_quote(a))).collect();
        let joined = quoted.join(" ");
        if self.cwd == root {
            joined
        } else {
            format!("cd {} && {joined}", shell_quote(&self.cwd.strip_prefix(root).unwrap_or(&self.cwd).display().to_string()))
        }
    }
}

fn shell_quote(arg: &str) -> String {
    if !arg.is_empty() && arg.chars().all(|c| c.is_alphanumeric() || "-_./:=@+,".contains(c)) {
        arg.to_string()
    } else {
        format!("'{}'", arg.replace('\'', "'\\''"))
    }
}

/// The nearest ancestor of `path` (inclusive) containing `marker`, not
/// above `root`.
fn nearest(path: &Path, root: &Path, marker: &str) -> Option<PathBuf> {
    let mut dir = if path.is_dir() { Some(path) } else { path.parent() };
    while let Some(d) = dir {
        if d.join(marker).exists() {
            return Some(d.to_path_buf());
        }
        if d == root {
            break;
        }
        dir = d.parent();
    }
    None
}

/// `[package] name` of a Cargo manifest (None for a virtual workspace).
fn cargo_package(manifest_dir: &Path) -> Option<String> {
    let text = crate::code::read_to_string(manifest_dir.join("Cargo.toml")).ok()?;
    let mut in_package = false;
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            in_package = line == "[package]";
            continue;
        }
        if in_package {
            if let Some(value) = line.strip_prefix("name").map(str::trim_start).and_then(|r| r.strip_prefix('=')) {
                return Some(value.trim().trim_matches(['"', '\'']).to_string());
            }
        }
    }
    None
}

/// Commands for the selection, one per tool and project.
pub fn commands(root: &Path, selected: &[Selected]) -> Vec<TestCommand> {
    // Per project: (targets or packages, test filters, files).
    type Group = (BTreeSet<String>, BTreeSet<String>, Vec<PathBuf>);
    let mut cargo: BTreeMap<PathBuf, Group> = BTreeMap::new();
    let mut pytest: BTreeMap<PathBuf, (Vec<String>, Vec<PathBuf>)> = BTreeMap::new();
    let mut go: BTreeMap<PathBuf, Group> = BTreeMap::new();
    let mut js: BTreeMap<(PathBuf, &'static str), Vec<PathBuf>> = BTreeMap::new();
    for s in selected {
        match s.lang {
            "rust" => {
                let Some(dir) = nearest(&s.file, root, "Cargo.toml") else { continue };
                let entry = cargo.entry(dir.clone()).or_default();
                entry.2.push(s.file.clone());
                let relative = s.file.strip_prefix(&dir).unwrap_or(&s.file);
                let parts: Vec<String> = relative.with_extension("").components().filter_map(|c| c.as_os_str().to_str().map(str::to_string)).collect();
                if parts.first().map(String::as_str) == Some("tests") && parts.len() == 2 {
                    entry.0.insert(format!("--test={}", parts[1]));
                    for name in &s.names {
                        entry.1.insert(name.clone());
                    }
                } else if parts.first().map(String::as_str) == Some("src") {
                    let has_lib = dir.join("src/lib.rs").exists();
                    entry.0.insert(if has_lib { "--lib".to_string() } else { "--bins".to_string() });
                    let module: Vec<&str> = parts[1..].iter().map(String::as_str).filter(|p| !matches!(*p, "lib" | "main" | "mod")).collect();
                    let prefix = if module.is_empty() { String::new() } else { format!("{}::", module.join("::")) };
                    if s.names.is_empty() {
                        if !prefix.is_empty() {
                            entry.1.insert(prefix);
                        }
                    } else {
                        for name in &s.names {
                            entry.1.insert(format!("{prefix}{name}"));
                        }
                    }
                } else {
                    entry.0.insert("--tests".to_string());
                }
            }
            "python" => {
                let dir = nearest(&s.file, root, "pyproject.toml").or_else(|| nearest(&s.file, root, "setup.cfg")).or_else(|| nearest(&s.file, root, "pytest.ini")).unwrap_or_else(|| root.to_path_buf());
                let relative = s.file.strip_prefix(&dir).unwrap_or(&s.file).display().to_string();
                let entry = pytest.entry(dir).or_default();
                entry.1.push(s.file.clone());
                entry.0.push(relative);
            }
            "go" => {
                let Some(module) = nearest(&s.file, root, "go.mod") else { continue };
                let entry = go.entry(module.clone()).or_default();
                let dir = s.file.parent().unwrap_or(&module);
                let pkg = dir.strip_prefix(&module).map(|p| if p.as_os_str().is_empty() { "./".to_string() } else { format!("./{}", p.display()) }).unwrap_or_else(|_| "./...".into());
                entry.0.insert(pkg);
                entry.1.extend(s.names.iter().cloned());
                entry.2.push(s.file.clone());
            }
            "javascript" | "typescript" | "javascriptreact" | "typescriptreact" => {
                let dir = nearest(&s.file, root, "package.json").unwrap_or_else(|| root.to_path_buf());
                let manifest = crate::code::read_to_string(dir.join("package.json")).unwrap_or_default();
                let text = crate::code::read_to_string(&s.file).unwrap_or_default();
                let runner = if manifest.contains("\"vitest\"") {
                    "vitest"
                } else if manifest.contains("\"jest\"") || manifest.contains("\"ts-jest\"") {
                    "jest"
                } else if manifest.contains("\"mocha\"") {
                    "mocha"
                } else if text.contains("node:test") {
                    "node"
                } else {
                    "npm"
                };
                js.entry((dir, runner)).or_default().push(s.file.clone());
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    for (dir, (targets, filters, files)) in cargo {
        let mut args = vec!["test".to_string()];
        if let Some(pkg) = cargo_package(&dir) {
            args.push("-p".into());
            args.push(pkg);
        }
        args.extend(targets);
        if !filters.is_empty() {
            args.push("--".into());
            args.extend(filters);
        }
        out.push(TestCommand { program: "cargo".into(), args, cwd: dir, files });
    }
    for (dir, (paths, files)) in pytest {
        let mut args: Vec<String> = vec!["-m".into(), "pytest".into(), "-q".into(), "-rA".into()];
        args.extend(paths);
        let python = if super::find_executable("python3").is_some() { "python3" } else { "python" };
        out.push(TestCommand { program: python.into(), args, cwd: dir, files });
    }
    for (module, (pkgs, names, files)) in go {
        let mut args = vec!["test".to_string(), "-v".to_string()];
        args.extend(pkgs);
        if !names.is_empty() {
            args.push("-run".into());
            args.push(format!("^({})$", names.into_iter().collect::<Vec<_>>().join("|")));
        }
        out.push(TestCommand { program: "go".into(), args, cwd: module, files });
    }
    for ((dir, runner), files) in js {
        let relative: Vec<String> = files.iter().map(|f| f.strip_prefix(&dir).unwrap_or(f).display().to_string()).collect();
        let (program, mut args): (&str, Vec<String>) = match runner {
            "vitest" => ("npx", vec!["vitest".into(), "run".into()]),
            "jest" => ("npx", vec!["jest".into()]),
            "mocha" => ("npx", vec!["mocha".into()]),
            "node" => ("node", vec!["--test".into()]),
            _ => ("npm", vec!["test".into(), "--".into()]),
        };
        args.extend(relative);
        out.push(TestCommand { program: program.into(), args, cwd: dir, files });
    }
    out
}

// ---------------------------------------------------------------------------
// The tool
// ---------------------------------------------------------------------------

pub async fn run(ctx: &ToolContext, input: &Value) -> ToolOutcome {
    let given: Option<Vec<PathBuf>> = input.get("files").and_then(Value::as_array).map(|items| items.iter().filter_map(Value::as_str).map(|p| crate::config::resolve_user_path(p, &ctx.cwd)).collect());
    let max = int_arg(input, "max_tests", 30, 1, 200) as usize;
    let changed = changed_files(&ctx.cwd, &ctx.state, given).await;
    let sources: Vec<&PathBuf> = changed.iter().filter(|p| language_of(p).is_some_and(super::is_source_language)).collect();
    if sources.is_empty() {
        return ToolOutcome::ok(if changed.is_empty() { "No changed files: nothing to select tests for. Pass files to check specific ones.".to_string() } else { "No changed source files (only docs or config): no tests are selected by code impact.".to_string() });
    }
    let selected = select(&ctx.cwd, &ctx.state, &ctx.session_id, &changed, max).await;
    let changed_list = sources.iter().take(8).map(|p| rel(ctx, p)).collect::<Vec<_>>().join(", ");
    if selected.is_empty() {
        return ToolOutcome::ok(format!("No tests found that exercise {changed_list}: none are named for them, use their changed symbols, or change with them in git history. Consider adding one, or run the full suite."));
    }
    let cmds = commands(&ctx.cwd, &selected);
    let mut out = format!("{} test file{} likely affected by changes to {changed_list}:", selected.len(), if selected.len() == 1 { "" } else { "s" });
    for s in &selected {
        let names = if s.names.is_empty() { String::new() } else { format!(" [{}]", s.names.iter().take(6).cloned().collect::<Vec<_>>().join(", ")) };
        out.push_str(&format!("\n{}{names}: {}", rel(ctx, &s.file), s.reasons.join("; ")));
    }
    if cmds.is_empty() {
        out.push_str("\nNo test runner was recognized for these files; run them with the project's test command.");
        return ToolOutcome::ok(out);
    }
    out.push_str("\nRun with:");
    for c in &cmds {
        out.push_str(&format!("\n  {}", c.display(&ctx.cwd)));
    }
    if !input.get("run").and_then(Value::as_bool).unwrap_or(false) {
        return ToolOutcome::ok(out);
    }
    // Each test command is decided as the Bash command it is: running
    // tests runs the project's code.
    for c in &cmds {
        if let Err(reason) = super::authorize_run(ctx, &c.display(&ctx.cwd)) {
            out.push_str(&format!("\nNot run: {reason}. Run the commands above with Bash instead."));
            return ToolOutcome::ok(out);
        }
    }
    let timeout = Duration::from_secs(int_arg(input, "timeout", 600, 10, 3600));
    let baseline_dir = if input.get("baseline").and_then(Value::as_bool).unwrap_or(false) {
        match Baseline::create(ctx).await {
            Ok(b) => Some(b),
            Err(err) => {
                out.push_str(&format!("\nBaseline skipped: {err}."));
                None
            }
        }
    } else {
        None
    };
    let mut baseline: HashMap<String, bool> = HashMap::new();
    if let Some(b) = &baseline_dir {
        for c in &cmds {
            let mut c = c.clone();
            c.cwd = b.dir.join(c.cwd.strip_prefix(&ctx.cwd).unwrap_or(Path::new("")));
            if let Ok((_, stdout, stderr)) = execute(&c, &b.env, timeout).await {
                baseline.extend(parse_results(&format!("{stdout}\n{stderr}")));
            }
        }
        b.remove().await;
        out.push_str(&format!("\nBaseline (pre-edit code): {} passed, {} failed.", baseline.values().filter(|p| **p).count(), baseline.values().filter(|p| !**p).count()));
    }
    let (mut passed, mut failed, mut regressions) = (0, 0, 0);
    for c in &cmds {
        out.push_str(&format!("\n\n$ {}", c.display(&ctx.cwd)));
        let started = std::time::Instant::now();
        let result = execute(c, &[], timeout).await;
        let (code, stdout, stderr) = match result {
            Ok(r) => r,
            Err(super::RunError::TimedOut) => {
                out.push_str(&format!("\nTimed out after {}s and was stopped. Run it with Bash run_in_background, or raise timeout.", timeout.as_secs()));
                failed += 1;
                continue;
            }
            Err(super::RunError::NotStarted(err)) => {
                out.push_str(&format!("\nCould not start {}: {err}.", c.program));
                continue;
            }
        };
        let combined = format!("{stdout}\n{stderr}");
        let outcomes = parse_results(&combined);
        let changes = record(&ctx.session_id, &outcomes);
        let ok = outcomes.iter().filter(|(_, p)| *p).count();
        let bad: Vec<&(String, bool)> = outcomes.iter().filter(|(_, p)| !*p).collect();
        passed += ok;
        failed += bad.len();
        out.push_str(&format!("\nExit code {code} in {:.1}s: {ok} passed, {} failed.", started.elapsed().as_secs_f64(), bad.len()));
        for (name, _) in bad.iter().take(30) {
            let was_passing = baseline.get(name).copied().or_else(|| changes.iter().find(|(n, was, _)| n == name && *was).map(|_| true));
            let flag = match was_passing {
                Some(true) => {
                    regressions += 1;
                    "REGRESSION (passed before) "
                }
                Some(false) => "(failed before too) ",
                None => "",
            };
            out.push_str(&format!("\n  FAILED {flag}{name}"));
        }
        for (name, was, now) in &changes {
            if !was && *now {
                out.push_str(&format!("\n  FIXED {name} (failed earlier this session)"));
            }
        }
        if outcomes.is_empty() || (code != 0 && bad.is_empty()) {
            // No per-test lines (build error, unknown reporter): the tail says why.
            let tail: Vec<&str> = combined.lines().filter(|l| !l.trim().is_empty()).collect();
            let start = tail.len().saturating_sub(25);
            out.push_str(&format!("\nOutput (last lines):\n{}", tail[start..].join("\n")));
            if code != 0 {
                failed += 1;
            }
        }
    }
    out.push_str(&format!("\n\nTest run: {passed} passed, {failed} failed{}.", if regressions > 0 { format!(", {regressions} REGRESSION{}", if regressions == 1 { "" } else { "S" }) } else { String::new() }));
    ToolOutcome::ok(out)
}

async fn execute(c: &TestCommand, env: &[(String, String)], timeout: Duration) -> Result<(i32, String, String), super::RunError> {
    let program = super::find_executable(&c.program).ok_or_else(|| super::RunError::NotStarted(format!("{} is not installed", c.program)))?;
    super::run_program_env(&program, &c.args, &c.cwd, None, env, timeout).await
}

/// The workspace as it was before this session's edits, in a temporary
/// git worktree: HEAD, plus uncommitted changes, with each file this
/// session edited put back to its first checkpoint.
struct Baseline {
    dir: PathBuf,
    git: PathBuf,
    repo: PathBuf,
    env: Vec<(String, String)>,
}

impl Baseline {
    async fn create(ctx: &ToolContext) -> Result<Baseline, String> {
        let git = super::find_executable("git").ok_or("git is not installed")?;
        let run = |args: Vec<String>, cwd: PathBuf| {
            let git = git.clone();
            async move { super::run_program(&git, &args, &cwd, None, Duration::from_secs(60)).await }
        };
        let top = match run(vec!["rev-parse".into(), "--show-toplevel".into()], ctx.cwd.clone()).await {
            Some((0, out, _)) => PathBuf::from(out.trim()),
            _ => return Err("not a git repository".into()),
        };
        if ctx.cwd != top {
            return Err("the workspace is not the repository root".into());
        }
        let dir = ctx.session_dir.join(format!("test-baseline-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        match run(vec!["worktree".into(), "add".into(), "--detach".into(), "--quiet".into(), dir.display().to_string(), "HEAD".into()], top.clone()).await {
            Some((0, _, _)) => {}
            Some((_, _, err)) => return Err(format!("git worktree add failed: {}", err.trim())),
            None => return Err("git worktree add did not finish".into()),
        }
        let baseline = Baseline { dir: dir.clone(), git: git.clone(), repo: top.clone(), env: Vec::new() };
        // Uncommitted changes as they are now…
        if let Some((0, status, _)) = run(vec!["status".into(), "--porcelain".into(), "--untracked-files=all".into()], top.clone()).await {
            for line in status.lines() {
                let path = line.get(3..).unwrap_or("").rsplit(" -> ").next().unwrap_or("").trim_matches('"');
                if path.is_empty() {
                    continue;
                }
                let from = top.join(path);
                let to = dir.join(path);
                if from.is_file() {
                    if let Some(parent) = to.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    let _ = std::fs::copy(&from, &to);
                } else if !from.exists() {
                    let _ = std::fs::remove_file(&to);
                }
            }
        }
        // …then this session's edits undone.
        let originals: Vec<(PathBuf, Option<PathBuf>, bool)> = {
            let checkpoints = ctx.state.checkpoints.lock().unwrap();
            let mut seen = HashSet::new();
            checkpoints.iter().filter(|c| seen.insert(c.path.clone())).map(|c| (c.path.clone(), c.backup.clone(), c.existed)).collect()
        };
        for (path, backup, existed) in originals {
            let Ok(relative) = path.strip_prefix(&top) else { continue };
            let to = dir.join(relative);
            match (existed, backup) {
                (true, Some(backup)) => {
                    if let Some(parent) = to.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    let _ = std::fs::copy(&backup, &to);
                }
                _ => {
                    let _ = std::fs::remove_file(&to);
                }
            }
        }
        // Rust: a separate build directory, so the real one is untouched.
        let mut baseline = baseline;
        if top.join("Cargo.toml").exists() {
            baseline.env.push(("CARGO_TARGET_DIR".into(), ctx.session_dir.join("test-baseline-target").display().to_string()));
        }
        Ok(baseline)
    }

    async fn remove(&self) {
        let args: Vec<String> = vec!["worktree".into(), "remove".into(), "--force".into(), self.dir.display().to_string()];
        let _ = super::run_program(&self.git, &args, &self.repo, None, Duration::from_secs(60)).await;
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

// ---------------------------------------------------------------------------
// Harness: the before-done verification note
// ---------------------------------------------------------------------------

/// Tools that change files.
fn is_edit(o: &crate::evidence::Observation) -> bool {
    matches!(o.tool.as_str(), "Write" | "Edit" | "MultiEdit" | "NotebookEdit" | "SymbolEdit" | "ApplyPatch")
        // A rename or rewrite (their lookups and dry runs report no checks).
        || (matches!(o.tool.as_str(), "Lsp" | "AstGrep") && o.excerpt.contains("Checks: "))
}

/// At the end of a turn that edited source files with no test run since
/// the last edit: a `<verification>` note naming the affected tests and
/// how to run them. `None` when tests ran, nothing relevant changed, or
/// no tests are affected.
pub async fn verification_note(state: &AppState, cwd: &Path, session: &str, settings: &super::CodeSettings) -> Option<String> {
    if !settings.verify_affected_tests() {
        return None;
    }
    let edited: Vec<PathBuf> = state.edited_this_turn_snapshot().into_iter().filter(|p| language_of(p).is_some_and(super::is_source_language) && !is_test_path(p)).collect();
    if edited.is_empty() {
        return None;
    }
    {
        let log = state.observations.lock().unwrap();
        let entries: Vec<_> = log.iter().collect();
        let last_edit = entries.iter().rposition(|o| is_edit(o) && !o.is_error)?;
        let tested = entries[last_edit + 1..].iter().any(|o| {
            (o.tool == "Bash" && o.command.as_deref().is_some_and(crate::evidence::is_test_command)) || (o.tool == "TestImpact" && o.excerpt.contains("Test run:"))
        });
        if tested {
            return None;
        }
    }
    let selected = select(cwd, state, session, &edited, 12).await;
    if selected.is_empty() {
        return None;
    }
    let cmds = commands(cwd, &selected);
    let shown = |p: &Path| p.strip_prefix(cwd).unwrap_or(p).display().to_string();
    let mut note = format!(
        "<verification>\nYou changed {} this turn and no tests have run since. Tests most likely affected:",
        edited.iter().take(6).map(|p| shown(p)).collect::<Vec<_>>().join(", ")
    );
    for s in selected.iter().take(8) {
        note.push_str(&format!("\n- {} ({})", shown(&s.file), s.reasons.join("; ")));
    }
    if !cmds.is_empty() {
        note.push_str("\nRun them (TestImpact with run=true, or):");
        for c in &cmds {
            note.push_str(&format!("\n  {}", c.display(cwd)));
        }
    }
    note.push_str("\nIf they cannot run here, say so in your answer instead.\n</verification>");
    Some(note)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::tests::test_context;

    #[test]
    fn parses_per_test_results_from_common_runners() {
        let out = "test code::a::works ... ok\ntest code::b::breaks ... FAILED\nPASSED tests/test_x.py::test_one\nFAILED tests/test_x.py::test_two - assert 1 == 2\n--- PASS: TestThing (0.00s)\n    --- FAIL: TestOther/sub (0.01s)\nok 1 - adds\nnot ok 2 - subtracts\ntest_m (pkg.tests.T) ... ok\n";
        let got = parse_results(out);
        assert_eq!(
            got,
            vec![
                ("code::a::works".into(), true),
                ("code::b::breaks".into(), false),
                ("tests/test_x.py::test_one".into(), true),
                ("tests/test_x.py::test_two".into(), false),
                ("TestThing".into(), true),
                ("TestOther/sub".into(), false),
                ("adds".into(), true),
                ("subtracts".into(), false),
                ("pkg.tests.T.test_m".into(), true),
            ]
        );
    }

    #[test]
    fn test_paths_and_stems() {
        for p in ["tests/test_api.py", "pkg/api_test.go", "src/api.test.ts", "web/api.spec.js", "tests/api.rs", "spec/api_spec.rb"] {
            assert!(is_test_path(Path::new(p)), "{p}");
        }
        for p in ["src/api.rs", "api.py", "src/contest.ts"] {
            assert!(!is_test_path(Path::new(p)), "{p}");
        }
        assert_eq!(subject_stem(Path::new("tests/test_api.py")), "api");
        assert_eq!(subject_stem(Path::new("api_test.go")), "api");
        assert_eq!(subject_stem(Path::new("api.test.ts")), "api");
        assert_eq!(subject_stem(Path::new("tests/api.rs")), "api");
    }

    #[tokio::test]
    async fn selects_by_name_use_and_same_file_and_builds_commands() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let ctx = test_context(&root);
        let w = |p: &str, t: &str| {
            let path = root.join(p);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, t).unwrap();
        };
        w("Cargo.toml", "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n");
        w("src/lib.rs", "pub mod pricing;\npub mod other;\n");
        w("src/pricing.rs", "pub fn total(items: &[u32]) -> u32 {\n    items.iter().sum()\n}\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn sums() {\n        assert_eq!(super::total(&[1, 2]), 3);\n    }\n}\n");
        w("src/other.rs", "pub fn unrelated() {}\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn other_works() {}\n}\n");
        w("tests/pricing.rs", "#[test]\nfn integration_total() {\n    assert_eq!(demo::pricing::total(&[]), 0);\n}\n");
        w("tests/cli.rs", "#[test]\nfn cli_runs() {\n    let _ = demo::other::unrelated();\n}\n");
        w("app/cart.py", "def checkout(cart):\n    return sum(cart)\n");
        w("app/tests/test_cart.py", "from app.cart import checkout\n\ndef test_checkout():\n    assert checkout([1]) == 1\n\ndef test_unrelated():\n    pass\n");
        // Reached only through the code map: the test uses code that uses checkout.
        w("app/orders.py", "from app.cart import checkout\n\ndef place_order(cart):\n    return checkout(cart)\n");
        w("app/tests/test_orders.py", "from app.orders import place_order\n\ndef test_place():\n    assert place_order([2]) == 2\n");
        let changed = vec![root.join("src/pricing.rs"), root.join("app/cart.py")];
        let selected = select(&root, &ctx.state, "s1", &changed, 30).await;
        let files: Vec<String> = selected.iter().map(|s| s.file.strip_prefix(&root).unwrap().display().to_string()).collect();
        assert!(files.contains(&"src/pricing.rs".to_string()) && files.contains(&"tests/pricing.rs".to_string()) && files.contains(&"app/tests/test_cart.py".to_string()), "{files:?}");
        assert!(!files.contains(&"tests/cli.rs".to_string()) && !files.contains(&"src/other.rs".to_string()), "{files:?}");
        assert_eq!(files[0], "src/pricing.rs", "{selected:?}");
        let py = selected.iter().find(|s| s.lang == "python").unwrap();
        assert!(py.names.contains("test_checkout") && !py.names.contains("test_unrelated"), "{py:?}");
        assert!(py.reasons.iter().any(|r| r.contains("named for app/cart.py")) && py.reasons.iter().any(|r| r.contains("uses checkout")), "{py:?}");
        let orders = selected.iter().find(|s| s.file.ends_with("app/tests/test_orders.py")).unwrap_or_else(|| panic!("{files:?}"));
        assert!(orders.reasons.iter().any(|r| r == "uses place_order (which uses checkout)") && orders.score < py.score, "{orders:?}");
        let cmds = commands(&root, &selected);
        let shown: Vec<String> = cmds.iter().map(|c| c.display(&root)).collect();
        assert!(shown.contains(&"cargo test -p demo --lib --test=pricing -- integration_total pricing::".to_string()), "{shown:?}");
        assert!(shown.iter().any(|c| c.ends_with("-m pytest -q -rA app/tests/test_cart.py app/tests/test_orders.py")), "{shown:?}");
    }

    #[tokio::test]
    async fn runs_tests_and_flags_regressions() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let ctx = test_context(&root);
        // node --test needs no install and prints per-test TAP lines.
        let Some(_) = crate::code::find_executable("node") else {
            eprintln!("skipping: no node");
            return;
        };
        std::fs::write(root.join("calc.js"), "exports.add = (a, b) => a + b;\n").unwrap();
        std::fs::write(root.join("calc.test.js"), "const test = require('node:test');\nconst assert = require('node:assert');\nconst { add } = require('./calc');\ntest('adds', () => assert.strictEqual(add(1, 2), 3));\n").unwrap();
        let out = run(&ctx, &json!({"files": ["calc.js"], "run": true})).await;
        assert!(out.output.contains("calc.test.js") && out.output.contains("node --test calc.test.js"), "{}", out.output);
        assert!(out.output.contains("Test run: 1 passed, 0 failed."), "{}", out.output);
        std::fs::write(root.join("calc.js"), "exports.add = (a, b) => a - b;\n").unwrap();
        let out = run(&ctx, &json!({"files": ["calc.js"], "run": true})).await;
        assert!(out.output.contains("FAILED REGRESSION (passed before) adds"), "{}", out.output);
        assert!(out.output.contains("1 REGRESSION."), "{}", out.output);
    }

    #[tokio::test]
    async fn verification_note_only_when_tests_did_not_run_after_the_edit() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let ctx = test_context(&root);
        std::fs::write(root.join("cart.py"), "def checkout(c):\n    return 1\n").unwrap();
        std::fs::write(root.join("test_cart.py"), "from cart import checkout\n\ndef test_checkout():\n    assert checkout([])\n").unwrap();
        let settings = crate::code::CodeSettings::default();
        let observe = |tool: &str, input: Value, output: &str| {
            let o = crate::evidence::observe("c", tool, &input, output, false, &root, &|_| false);
            ctx.state.observations.lock().unwrap().record(o);
        };
        assert!(verification_note(&ctx.state, &root, "s", &settings).await.is_none(), "no edits yet");
        ctx.state.mark_edited(&root.join("cart.py"));
        observe("Edit", json!({"file_path": "cart.py"}), "Updated cart.py");
        let note = verification_note(&ctx.state, &root, "s", &settings).await.expect("a note");
        assert!(note.contains("test_cart.py (named for cart.py; uses checkout)") && note.contains("-m pytest -q -rA test_cart.py"), "{note}");
        observe("Bash", json!({"command": "python3 -m pytest -q"}), "1 passed\nExit code: 0");
        assert!(verification_note(&ctx.state, &root, "s", &settings).await.is_none(), "tests ran after the edit");
        let off: crate::code::CodeSettings = serde_json::from_value(json!({"verifyAffectedTests": false})).unwrap();
        observe("Edit", json!({"file_path": "cart.py"}), "Updated cart.py");
        assert!(verification_note(&ctx.state, &root, "s", &off).await.is_none());
    }
}
