//! Code intelligence: post-edit checks, language servers (`Lsp`), debug
//! adapters (`Debug`), test-impact selection, ranked code search,
//! symbol-level and structural edits, patch-format edits, model-facing
//! checkpoints, and locked-dependency source lookup.
//!
//! Everything a tool needs lives in this module. The rest of Meccha calls
//! a handful of functions, all from one place each:
//! - [`tool_defs`] adds the schemas to the built-in catalog,
//! - [`handles`] / [`dispatch`] run a call,
//! - [`offered`] decides which tools a model sees up front (most load on
//!   demand through ToolSearch),
//! - [`is_read_only_call`] / [`edit_targets`] classify calls for permissions,
//! - [`checks::edit_tool`] wraps Write/Edit/MultiEdit/NotebookEdit.
//!
//! Every tool degrades instead of failing: with no language server,
//! debugger or ast-grep installed, the answer comes from a fallback engine
//! and says which engine answered.

pub mod astgrep;
pub mod checkpoint;
pub mod checks;
pub mod dap;
pub mod dep_source;
pub mod lenient;
pub mod lsp;
pub mod outline;
pub mod patch;
pub mod search;
pub mod symbol_edit;
pub mod test_impact;
pub mod transport;

use crate::provider::ToolDef;
use crate::tools::{ToolContext, ToolOutcome};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// The code-intelligence tools, in catalog order.
pub const TOOL_NAMES: &[&str] = &[
    "Lsp",
    "CodeSearch",
    "SymbolEdit",
    "AstGrep",
    "TestImpact",
    "Debug",
    "ApplyPatch",
    "Checkpoint",
    "DepSource",
];

pub fn handles(name: &str) -> bool {
    TOOL_NAMES.contains(&name)
}

/// Schemas for every code tool (deferred ones included: ToolSearch and
/// argument validation read the full catalog).
pub fn tool_defs() -> Vec<ToolDef> {
    vec![
        lsp::tool::tool_def(),
        search::tool_def(),
        symbol_edit::tool_def(),
        astgrep::tool_def(),
        test_impact::tool_def(),
        dap::tool_def(),
        patch::tool_def(),
        checkpoint::tool_def(),
        dep_source::tool_def(),
    ]
}

/// One line per deferred tool, appended to ToolSearch's description so a
/// model knows they exist without paying for their schemas.
pub fn catalog_note() -> &'static str {
    " Deferred built-in tools (load with select:Name when needed): Lsp (go to definition, references, callers, hover, symbols, rename and diagnostics from the project's language server), CodeSearch (ranked search for code by meaning or identifiers, returns matching functions), SymbolEdit (replace, insert or delete a whole function/class by name), AstGrep (structural search and rewrite with code patterns like `$A.unwrap()`), TestImpact (which tests a change affects, and run them), Debug (breakpoints, stepping and variables via a debug adapter), ApplyPatch (multi-file `*** Begin Patch` edits), Checkpoint (list, diff and restore your own earlier edits), DepSource (the on-disk source of the exact locked version of a dependency)."
}

/// Whether `name` is in the tool list a model sees. Code tools are deferred
/// (loaded through ToolSearch) unless loaded already, named explicitly in an
/// agent's tool allow-list, or, for ApplyPatch, the model's edit format.
/// In `editFormat: "patch"` mode Edit and MultiEdit give way to ApplyPatch.
/// Every other tool is unaffected.
pub fn offered(name: &str, model: &str, settings: &CodeSettings, loaded: &HashSet<String>, allowed: &Option<Vec<String>>) -> bool {
    let patch = settings.edit_format_for(model);
    if matches!(name, "Edit" | "MultiEdit") {
        return patch != EditFormat::PatchOnly;
    }
    if !handles(name) {
        return true;
    }
    if name == "ApplyPatch" && patch != EditFormat::Edit {
        return true;
    }
    loaded.contains(name) || allowed.as_ref().is_some_and(|list| list.iter().any(|entry| entry == name))
}

/// Run a code tool.
pub async fn dispatch(ctx: &ToolContext, name: &str, input: &Value) -> ToolOutcome {
    match name {
        "Lsp" => lsp::tool::run(ctx, input).await,
        "CodeSearch" => search::run(ctx, input).await,
        "SymbolEdit" => symbol_edit::run(ctx, input).await,
        "AstGrep" => astgrep::run(ctx, input).await,
        "TestImpact" => test_impact::run(ctx, input).await,
        "Debug" => dap::run(ctx, input).await,
        "ApplyPatch" => patch::run(ctx, input).await,
        "Checkpoint" => checkpoint::run(ctx, input).await,
        "DepSource" => dep_source::run(ctx, input).await,
        other => ToolOutcome::err(format!("Unknown code tool '{other}'.")),
    }
}

/// Calls that only read: allowed without approval and in plan mode.
pub fn is_read_only_call(name: &str, input: &Value) -> bool {
    let action = input.get("action").and_then(Value::as_str).unwrap_or("");
    match name {
        "Lsp" => !matches!(action, "rename"),
        "CodeSearch" | "DepSource" => true,
        "AstGrep" => input.get("rewrite").and_then(Value::as_str).is_none() || input.get("dry_run").and_then(Value::as_bool).unwrap_or(true),
        "TestImpact" => !input.get("run").and_then(Value::as_bool).unwrap_or(false),
        "Checkpoint" => matches!(action, "list" | "diff" | ""),
        // Inspecting a session that was approved when launched; eval and
        // stepping run the program's code.
        "Debug" => matches!(action, "stack" | "vars" | "output" | "status"),
        _ => false,
    }
}

/// The files a writing call changes, when they are known before it runs,
/// so accept-edits mode can allow edits inside the workspace. `None` for
/// calls that do not write or whose targets are not known up front.
pub fn edit_targets(name: &str, input: &Value, cwd: &Path) -> Option<Vec<PathBuf>> {
    let path = |key: &str| input.get(key).and_then(Value::as_str).filter(|s| !s.trim().is_empty()).map(|raw| crate::config::resolve_user_path(raw, cwd));
    match name {
        "SymbolEdit" => path("file_path").map(|p| vec![p]),
        "ApplyPatch" => {
            let text = input.get("patch").and_then(Value::as_str)?;
            let parsed = patch::parse(text).ok()?;
            Some(parsed.iter().flat_map(|h| h.paths()).map(|p| crate::config::resolve_user_path(&p, cwd)).collect())
        }
        "AstGrep" if !is_read_only_call(name, input) => Some(vec![path("path").unwrap_or_else(|| cwd.to_path_buf())]),
        "Lsp" if !is_read_only_call(name, input) => None,
        _ => None,
    }
}

/// How a model edits files.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditFormat {
    /// Edit and MultiEdit; ApplyPatch on demand.
    Edit,
    /// ApplyPatch offered up front beside Edit and MultiEdit.
    PatchToo,
    /// ApplyPatch instead of Edit and MultiEdit.
    PatchOnly,
}

/// Model families trained on the `*** Begin Patch` format.
pub fn trained_on_patch(model: &str) -> bool {
    let m = model.to_ascii_lowercase();
    let base = m.rsplit('/').next().unwrap_or(&m);
    base.contains("codex") || base.starts_with("gpt-5") || base.starts_with("gpt-4.1") || base.starts_with("gpt-oss") || base.starts_with("o3") || base.starts_with("o4")
}

/// Settings under `"code"` in settings.json.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CodeSettings {
    /// Run the project's formatter on files Meccha edits (default false).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format_on_write: Option<bool>,
    /// Report problems an edit introduced (default true).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diagnostics: Option<bool>,
    /// Start a language server on the first edit of a file it serves
    /// (default true; off in unit tests).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_servers: Option<bool>,
    /// Apply an Edit whose old_string matches exactly one span of whole
    /// lines up to whitespace (default true).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub whitespace_tolerant_edit: Option<bool>,
    /// Refuse new text that introduces "rest of code unchanged" placeholders
    /// (default true).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placeholder_guard: Option<bool>,
    /// "auto" (default), "edit" or "patch".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edit_format: Option<String>,
    /// Before a turn ends with untested source edits, list the tests they
    /// affect once (default true).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verify_affected_tests: Option<bool>,
    /// Language servers: overrides of the built-in table or extra servers.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub lsp: HashMap<String, lsp::servers::ServerConfig>,
    /// Debug adapters by language.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub debug_adapters: HashMap<String, dap::AdapterConfig>,
    /// A local OpenAI-compatible embeddings endpoint for semantic
    /// CodeSearch (used only in builds with the `embeddings` feature).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub embeddings: Option<search::EmbeddingsConfig>,
}

impl CodeSettings {
    pub fn merge(&mut self, other: CodeSettings) {
        macro_rules! take {
            ($($field:ident),*) => { $( if other.$field.is_some() { self.$field = other.$field; } )* };
        }
        take!(format_on_write, diagnostics, start_servers, whitespace_tolerant_edit, placeholder_guard, edit_format, verify_affected_tests, embeddings);
        self.lsp.extend(other.lsp);
        self.debug_adapters.extend(other.debug_adapters);
    }

    pub fn format_on_write(&self) -> bool {
        self.format_on_write.unwrap_or(false)
    }
    pub fn diagnostics(&self) -> bool {
        self.diagnostics.unwrap_or(true)
    }
    pub fn start_servers(&self) -> bool {
        self.start_servers.unwrap_or(!cfg!(test))
    }
    pub fn whitespace_tolerant_edit(&self) -> bool {
        self.whitespace_tolerant_edit.unwrap_or(true)
    }
    pub fn placeholder_guard(&self) -> bool {
        self.placeholder_guard.unwrap_or(true)
    }
    pub fn verify_affected_tests(&self) -> bool {
        self.verify_affected_tests.unwrap_or(true)
    }
    pub fn edit_format_for(&self, model: &str) -> EditFormat {
        match self.edit_format.as_deref().map(str::trim).unwrap_or("auto") {
            "edit" => EditFormat::Edit,
            "patch" => EditFormat::PatchOnly,
            _ if trained_on_patch(model) => EditFormat::PatchToo,
            _ => EditFormat::Edit,
        }
    }
}

pub fn settings(ctx: &ToolContext) -> &CodeSettings {
    &ctx.runtime.loaded.settings.code
}

/// The language a file is written in, from its extension or name.
pub fn language_of(path: &Path) -> Option<&'static str> {
    let name = path.file_name()?.to_str()?.to_ascii_lowercase();
    if matches!(name.as_str(), "makefile" | "dockerfile") {
        return None;
    }
    let ext = name.rsplit_once('.').map(|(_, e)| e)?;
    Some(match ext {
        "rs" => "rust",
        "py" | "pyi" => "python",
        "ts" | "mts" | "cts" => "typescript",
        "tsx" => "typescriptreact",
        "js" | "mjs" | "cjs" => "javascript",
        "jsx" => "javascriptreact",
        "go" => "go",
        "c" | "h" => "c",
        "cc" | "cpp" | "cxx" | "hpp" | "hh" | "hxx" | "ipp" => "cpp",
        "java" => "java",
        "kt" | "kts" => "kotlin",
        "cs" => "csharp",
        "rb" => "ruby",
        "php" => "php",
        "swift" => "swift",
        "lua" => "lua",
        "zig" => "zig",
        "scala" => "scala",
        "dart" => "dart",
        "sh" | "bash" | "zsh" => "shellscript",
        "json" => "json",
        "toml" => "toml",
        "yaml" | "yml" => "yaml",
        "md" | "markdown" => "markdown",
        _ => return None,
    })
}

/// Languages whose files are program source (not data or prose).
pub fn is_source_language(lang: &str) -> bool {
    !matches!(lang, "json" | "toml" | "yaml" | "markdown")
}

/// One file's new state, written through [`apply_changes`].
#[derive(Clone, Debug)]
pub struct FileChange {
    pub path: PathBuf,
    /// The text before (None: the file is created).
    pub old: Option<String>,
    /// The text after (None: the file is deleted).
    pub new: Option<String>,
}

/// Write `changes` the way Edit and Write do: organization scopes, no
/// secret files, a checkpoint per file (so /undo and Checkpoint restore
/// them), then the write. Checks everything before writing anything.
pub fn apply_changes(ctx: &ToolContext, changes: &[FileChange]) -> Result<(), String> {
    for change in changes {
        if crate::tools::fs_tools::blocked_secret_file(&change.path) {
            return Err(format!("Refused: {} is a secrets file.", crate::tools::fs_tools::rel_display(&ctx.cwd, &change.path)));
        }
        if let Some(refused) = crate::org::check_write(&ctx.state, &ctx.session_id, &change.path) {
            return Err(refused);
        }
        if change.path.is_dir() {
            return Err(format!("{} is a directory.", crate::tools::fs_tools::rel_display(&ctx.cwd, &change.path)));
        }
    }
    for change in changes {
        crate::tools::checkpoint_file(ctx, &change.path).map_err(|err| format!("Cannot create checkpoint for {}: {err}", change.path.display()))?;
        match &change.new {
            Some(text) => {
                if let Some(parent) = change.path.parent() {
                    std::fs::create_dir_all(parent).map_err(|err| format!("Cannot create {}: {err}", parent.display()))?;
                }
                std::fs::write(&change.path, text).map_err(|err| format!("Cannot write {}: {err}", change.path.display()))?;
                ctx.state.read_files.lock().unwrap().insert(change.path.clone());
            }
            None => {
                if change.path.exists() {
                    std::fs::remove_file(&change.path).map_err(|err| format!("Cannot delete {}: {err}", change.path.display()))?;
                }
            }
        }
        ctx.state.mark_edited(&change.path);
    }
    Ok(())
}

/// A unified diff of one file's change, capped at `cap` chars.
pub fn unified_diff(old: &str, new: &str, cap: usize) -> String {
    let diff = similar::TextDiff::from_lines(old, new);
    let text = diff.unified_diff().header("before", "after").to_string();
    crate::tools::truncate_text(text.trim_end(), cap)
}

/// `(+added −removed)` line counts of a change.
pub fn change_counts(old: &str, new: &str) -> (usize, usize) {
    let diff = similar::TextDiff::from_lines(old, new);
    let mut added = 0;
    let mut removed = 0;
    for change in diff.iter_all_changes() {
        match change.tag() {
            similar::ChangeTag::Insert => added += 1,
            similar::ChangeTag::Delete => removed += 1,
            similar::ChangeTag::Equal => {}
        }
    }
    (added, removed)
}

/// Shorthand for paths in results.
pub fn rel(ctx: &ToolContext, path: &Path) -> String {
    crate::tools::fs_tools::rel_display(&ctx.cwd, path)
}

/// An executable on PATH (with Windows' PATHEXT), or the path itself when
/// it names an existing file.
pub fn find_executable(name: &str) -> Option<PathBuf> {
    let direct = Path::new(name);
    if direct.components().count() > 1 {
        return direct.is_file().then(|| direct.to_path_buf());
    }
    let exts: Vec<String> = if cfg!(windows) {
        std::env::var("PATHEXT").unwrap_or_else(|_| ".EXE;.CMD;.BAT".into()).split(';').map(|e| e.to_ascii_lowercase()).collect()
    } else {
        vec![String::new()]
    };
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        for ext in &exts {
            let candidate = dir.join(format!("{name}{ext}"));
            if candidate.is_file() && is_executable(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).map(|m| m.permissions().mode() & 0o111 != 0).unwrap_or(false)
}

#[cfg(not(unix))]
fn is_executable(_path: &Path) -> bool {
    true
}

/// Run a program to completion with a deadline, its stdin fed from
/// `input`. Returns (exit code, stdout, stderr); `None` when it could not
/// start or ran out of time (it is killed then).
pub async fn run_program(program: &Path, args: &[String], cwd: &Path, input: Option<&str>, timeout: std::time::Duration) -> Option<(i32, String, String)> {
    run_program_env(program, args, cwd, input, &[], timeout).await.ok()
}

/// Why [`run_program_env`] produced no result.
#[derive(Debug, PartialEq, Eq)]
pub enum RunError {
    NotStarted(String),
    TimedOut,
}

/// [`run_program`] with extra environment variables; on timeout the whole
/// process group (build tools and the tests they spawn) is killed.
pub async fn run_program_env(program: &Path, args: &[String], cwd: &Path, input: Option<&str>, env: &[(String, String)], timeout: std::time::Duration) -> Result<(i32, String, String), RunError> {
    use tokio::io::AsyncWriteExt;
    let mut cmd = tokio::process::Command::new(program);
    cmd.args(args)
        .current_dir(cwd)
        .envs(env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .stdin(if input.is_some() { std::process::Stdio::piped() } else { std::process::Stdio::null() })
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    cmd.process_group(0);
    let mut child = cmd.spawn().map_err(|e| RunError::NotStarted(e.to_string()))?;
    let pid = child.id();
    if let (Some(text), Some(mut stdin)) = (input, child.stdin.take()) {
        let text = text.to_string();
        tokio::spawn(async move {
            let _ = stdin.write_all(text.as_bytes()).await;
            let _ = stdin.shutdown().await;
        });
    }
    match tokio::time::timeout(timeout, child.wait_with_output()).await {
        Ok(Ok(out)) => Ok((out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into_owned(), String::from_utf8_lossy(&out.stderr).into_owned())),
        Ok(Err(err)) => Err(RunError::NotStarted(err.to_string())),
        Err(_) => {
            #[cfg(unix)]
            if let Some(pid) = pid {
                // SAFETY: plain syscall on the child's own process group.
                unsafe {
                    libc::kill(-(pid as i32), libc::SIGKILL);
                }
            }
            #[cfg(not(unix))]
            let _ = pid;
            Err(RunError::TimedOut)
        }
    }
}

/// Directories never searched (dependencies, build output, VCS).
pub const SKIP_DIRS: &[&str] = &[
    ".git", "node_modules", "target", "dist", "build", ".next", ".venv", "venv", "__pycache__", ".mypy_cache", ".pytest_cache", ".tox", ".meccha", ".gradle", "vendor",
];

/// Largest file searched or indexed.
pub const MAX_FILE_BYTES: u64 = 1_000_000;

/// Files under `root` (honouring .gitignore, skipping [`SKIP_DIRS`] and
/// files over [`MAX_FILE_BYTES`]) for which `keep` holds, at most `limit`,
/// in a stable order.
pub fn walk_files(root: &Path, limit: usize, keep: impl Fn(&Path) -> bool) -> Vec<PathBuf> {
    if root.is_file() {
        return if keep(root) { vec![root.to_path_buf()] } else { Vec::new() };
    }
    let mut out = Vec::new();
    let walker = ignore::WalkBuilder::new(root)
        .hidden(true)
        .git_ignore(true)
        .git_global(false)
        .parents(true)
        .filter_entry(|entry| !(entry.file_type().is_some_and(|t| t.is_dir()) && entry.file_name().to_str().is_some_and(|n| SKIP_DIRS.contains(&n))))
        .sort_by_file_path(|a, b| a.cmp(b))
        .build();
    for entry in walker.flatten() {
        if out.len() >= limit {
            break;
        }
        if !entry.file_type().is_some_and(|t| t.is_file()) {
            continue;
        }
        let path = entry.path();
        if entry.metadata().map(|m| m.len() > MAX_FILE_BYTES).unwrap_or(true) || !keep(path) {
            continue;
        }
        out.push(path.to_path_buf());
    }
    out
}

/// Languages that share definitions (a `.ts` file imports `.js` code).
pub fn same_family(a: &str, b: &str) -> bool {
    fn fam(l: &str) -> &str {
        match l {
            "javascript" | "javascriptreact" | "typescript" | "typescriptreact" => "js",
            "c" | "cpp" => "c",
            other => other,
        }
    }
    fam(a) == fam(b)
}

/// Integer argument with a default and bounds.
pub fn int_arg(input: &Value, key: &str, default: u64, min: u64, max: u64) -> u64 {
    input.get(key).and_then(Value::as_u64).unwrap_or(default).clamp(min, max)
}

pub fn str_arg<'a>(input: &'a Value, key: &str) -> Option<&'a str> {
    input.get(key).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn code_tools_are_deferred_unless_loaded_allowed_or_the_edit_format() {
        let settings = CodeSettings::default();
        let none = HashSet::new();
        assert!(!offered("Lsp", "qwen3-coder", &settings, &none, &None));
        assert!(offered("Read", "qwen3-coder", &settings, &none, &None));
        let loaded: HashSet<String> = ["Lsp".to_string()].into();
        assert!(offered("Lsp", "qwen3-coder", &settings, &loaded, &None));
        assert!(offered("CodeSearch", "m", &settings, &none, &Some(vec!["CodeSearch".into()])));
        // Patch-trained families get ApplyPatch up front, beside Edit.
        assert!(offered("ApplyPatch", "openai/gpt-5.1-codex", &settings, &none, &None));
        assert!(!offered("ApplyPatch", "claude-sonnet", &settings, &none, &None));
        assert!(offered("Edit", "gpt-5", &settings, &none, &None));
        let patch_only = CodeSettings { edit_format: Some("patch".into()), ..Default::default() };
        assert!(!offered("Edit", "any", &patch_only, &none, &None));
        assert!(!offered("MultiEdit", "any", &patch_only, &none, &None));
        assert!(offered("ApplyPatch", "any", &patch_only, &none, &None));
    }

    #[test]
    fn calls_are_classified_for_permissions() {
        assert!(is_read_only_call("Lsp", &json!({"action": "references"})));
        assert!(!is_read_only_call("Lsp", &json!({"action": "rename"})));
        assert!(is_read_only_call("AstGrep", &json!({"pattern": "$A"})));
        assert!(is_read_only_call("AstGrep", &json!({"pattern": "$A", "rewrite": "$A"})));
        assert!(!is_read_only_call("AstGrep", &json!({"pattern": "$A", "rewrite": "$A", "dry_run": false})));
        assert!(!is_read_only_call("TestImpact", &json!({"run": true})));
        assert!(!is_read_only_call("Checkpoint", &json!({"action": "restore"})));
        assert!(is_read_only_call("Debug", &json!({"action": "stack"})));
        assert!(!is_read_only_call("Debug", &json!({"action": "eval", "expression": "f()"})));
        assert!(!is_read_only_call("Debug", &json!({"action": "launch"})));
        let cwd = Path::new("/w");
        let patch = "*** Begin Patch\n*** Add File: a.txt\n+x\n*** Update File: src/b.rs\n@@\n-a\n+b\n*** End Patch";
        assert_eq!(edit_targets("ApplyPatch", &json!({"patch": patch}), cwd).unwrap(), vec![PathBuf::from("/w/a.txt"), PathBuf::from("/w/src/b.rs")]);
        assert_eq!(edit_targets("SymbolEdit", &json!({"file_path": "x.rs"}), cwd).unwrap(), vec![PathBuf::from("/w/x.rs")]);
    }

    #[test]
    fn settings_merge_and_parse_camel_case() {
        let mut base: CodeSettings = serde_json::from_value(json!({"formatOnWrite": true, "lsp": {"rust-analyzer": {"disabled": true}}})).unwrap();
        let other: CodeSettings = serde_json::from_value(json!({"diagnostics": false, "editFormat": "patch"})).unwrap();
        base.merge(other);
        assert!(base.format_on_write());
        assert!(!base.diagnostics());
        assert_eq!(base.edit_format_for("x"), EditFormat::PatchOnly);
        assert!(base.lsp["rust-analyzer"].disabled);
    }
}
