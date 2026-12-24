//! Code intelligence: post-edit checks, language servers (`Lsp`), debug
//! adapters (`Debug`), test-impact selection, ranked code search,
//! symbol-level and structural edits, patch-format edits, model-facing
//! checkpoints, and locked-dependency source lookup.
//!
//! Everything a tool needs lives in this module. The rest of Meccha calls
//! a handful of functions, all from one place each:
//! - the tools are `ExtTool` entries in `tools::registry::EXT_TOOLS`
//!   (schema, handler, [`access`], catalog line), so they are deferred
//!   behind ToolSearch by the session's tier like every extension tool,
//! - [`access`] / [`edit_targets`] classify calls for permissions,
//! - [`checks::edit_tool`] wraps Write/Edit/MultiEdit/NotebookEdit.
//!
//! Programs these tools start (language servers, debug adapters, test
//! commands, formatters that load project code) are judged as the command
//! line they run ([`authorize_run`], [`may_run`]); files they find to
//! change while running pass the protected-path check ([`guard_protected`]).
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

use crate::tools::ToolContext;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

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

/// How the permission engine decides a call (`tools::registry::Access`).
/// Lookups only read. A Debug launch is decided as the command that runs
/// the program; TestImpact's runs are decided per test command when they
/// are known ([`authorize_run`]); other writes and debugger actions ask.
pub fn access(name: &str, input: &Value) -> crate::tools::registry::Access {
    use crate::tools::registry::Access;
    let action = input.get("action").and_then(Value::as_str).unwrap_or("");
    if name == "Debug" && action == "launch" {
        if let Some(command) = dap::launch_command(input) {
            return Access::Like("Bash".into(), serde_json::json!({"command": command}));
        }
    }
    if name == "TestImpact" || is_read_only_call(name, input) {
        return Access::ReadOnly;
    }
    Access::Ask
}

/// `text` as one shell word.
pub fn shell_word(text: &str) -> String {
    if !text.is_empty() && text.chars().all(|c| c.is_ascii_alphanumeric() || "-_./=:,+@%".contains(c)) {
        text.to_string()
    } else {
        format!("'{}'", text.replace('\'', "'\\''"))
    }
}

/// A program and its arguments as a shell command line, for permission
/// checks and messages.
pub fn command_line(program: &Path, args: &[String]) -> String {
    std::iter::once(program.display().to_string()).chain(args.iter().cloned()).map(|w| shell_word(&w)).collect::<Vec<_>>().join(" ")
}

/// Whether `command` may run now without asking anyone: what the
/// permission engine decides for it as a Bash command. For programs that
/// start on their own (a language server for post-edit diagnostics, a
/// formatter that loads project code), which are skipped otherwise.
pub fn may_run(ctx: &ToolContext, command: &str) -> bool {
    matches!(ctx.permissions.check("Bash", &serde_json::json!({"command": command})), crate::permissions::Decision::Allow)
}

/// Decide `command` as the Bash command it is, asking the user when the
/// engine asks and someone can answer. `Err` says why it may not run.
pub fn authorize_run(ctx: &ToolContext, command: &str) -> Result<(), String> {
    use crate::permissions::Decision;
    use crate::ui::PermissionChoice;
    let input = serde_json::json!({"command": command});
    match ctx.permissions.check("Bash", &input) {
        Decision::Allow => Ok(()),
        Decision::Deny(reason) => Err(format!("`{command}` is not allowed: {reason}")),
        Decision::Ask(reason) => {
            if !ctx.interactive {
                return Err(format!("`{command}` needs approval ({reason}) and this session cannot ask"));
            }
            if let Some(tx) = &ctx.event_tx {
                let _ = tx.send(crate::agent::AgentEvent::PromptActive(true));
            }
            let choice = ctx.prompter.ask_permission("Bash", &input, &reason);
            if let Some(tx) = &ctx.event_tx {
                let _ = tx.send(crate::agent::AgentEvent::PromptActive(false));
            }
            match choice {
                PermissionChoice::Allow => Ok(()),
                PermissionChoice::AllowAlways => {
                    ctx.permissions.remember_session("Bash", &input);
                    Ok(())
                }
                _ => Err(format!("the user declined `{command}`")),
            }
        }
    }
}

/// Refuse changes to protected files (Meccha's control plane, files other
/// programs run on their own) that a call found while running, so the
/// permission engine could not see them first: AstGrep rewrites, Lsp
/// renames, Checkpoint restores. Bypass mode and the user's rules or
/// grants naming the file let them through, as for Edit.
/// Files the call named up front ([`edit_targets`]) were judged before it
/// ran and are not asked about again.
pub fn guard_protected(ctx: &ToolContext, tool: &str, input: &Value, paths: &[&Path]) -> Result<(), String> {
    let judged = edit_targets(tool, input, &ctx.cwd).unwrap_or_default();
    let refused: Vec<String> = paths.iter().filter(|p| !judged.iter().any(|j| j == *p)).filter_map(|p| ctx.permissions.protected_write(p)).collect();
    if refused.is_empty() {
        return Ok(());
    }
    Err(format!(
        "Nothing was changed: {}. Change protected files with Edit, one at a time, so the user can approve each; narrow this call to leave them out.",
        refused.join("; ")
    ))
}

/// The files a writing call changes, when they are known before it runs,
/// so accept-edits mode can allow edits inside the workspace. `None` for
/// calls that do not write or whose targets are not known up front.
pub fn edit_targets(name: &str, input: &Value, cwd: &Path) -> Option<Vec<PathBuf>> {
    let path = |key: &str| input.get(key).and_then(Value::as_str).filter(|s| !s.trim().is_empty()).map(|raw| crate::config::resolve_user_path(raw, cwd));
    let patch_targets = |text: &str| -> Option<Vec<PathBuf>> {
        let parsed = patch::parse(text).ok()?;
        Some(parsed.iter().flat_map(|h| h.paths()).map(|p| crate::config::resolve_user_path(&p, cwd)).collect())
    };
    match name {
        "SymbolEdit" => path("file_path").map(|p| vec![p]),
        // `apply_patch <<'EOF'` in Bash is an ApplyPatch.
        "Bash" => patch_targets(patch::from_shell_command(input.get("command").and_then(Value::as_str)?)?),
        "ApplyPatch" => patch_targets(input.get("patch").and_then(Value::as_str)?),
        "Checkpoint" if input.get("action").and_then(Value::as_str) == Some("restore") && input.get("name").is_none() => path("file_path").map(|p| vec![p]),
        "AstGrep" if !is_read_only_call(name, input) => Some(vec![path("path").unwrap_or_else(|| cwd.to_path_buf())]),
        "Lsp" if !is_read_only_call(name, input) => None,
        _ => None,
    }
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
        take!(format_on_write, diagnostics, start_servers, whitespace_tolerant_edit, placeholder_guard, verify_affected_tests, embeddings);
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

/// `std::fs::read_to_string` for files a tool reads: anything but a
/// regular file (a FIFO, a device) is an error instead of a read that never
/// ends or never stops growing.
pub fn read_to_string(path: impl AsRef<Path>) -> std::io::Result<String> {
    let path = path.as_ref();
    if !std::fs::metadata(path)?.is_file() {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, format!("{} is not a regular file", path.display())));
    }
    std::fs::read_to_string(path)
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

    const TOOLS: &[&str] = &["Lsp", "CodeSearch", "SymbolEdit", "AstGrep", "TestImpact", "Debug", "ApplyPatch", "Checkpoint", "DepSource"];

    fn tier(name: &str) -> crate::models::tier::TierSpec {
        crate::models::table::builtin().tiers.iter().find(|t| t.name == name).unwrap().clone()
    }

    /// One deferral path: the code tools are registry extension tools, so
    /// the tier defers them behind ToolSearch and `select:` loads them;
    /// the model table loads ApplyPatch up front for patch-trained models.
    #[test]
    fn code_tools_load_through_the_registry_and_the_model_table() {
        use crate::tools::registry;
        use std::collections::HashSet;
        let all = crate::tools::builtin_tool_defs();
        for name in TOOLS {
            assert!(registry::find(name).is_some(), "{name} is not registered");
            assert_eq!(all.iter().filter(|d| d.name == *name).count(), 1, "{name} listed once");
        }
        let models = crate::models::Registry::new(&Default::default());
        let settings = registry::ToolSettings::default();
        let names = |model: &str, loaded: &HashSet<String>| -> Vec<String> {
            let profile = registry::profile_for(&settings, &models, model);
            registry::offered_defs(all.clone(), &profile, &tier("standard"), loaded, false, true).into_iter().map(|d| d.name).collect()
        };
        let plain = names("qwen3-coder-30b", &HashSet::new());
        assert!(TOOLS.iter().all(|t| !plain.iter().any(|n| n == t)), "{plain:?}");
        let search = registry::offered_defs(all.clone(), &registry::profile_for(&settings, &models, "qwen3-coder-30b"), &tier("standard"), &HashSet::new(), false, true)
            .into_iter()
            .find(|d| d.name == "ToolSearch")
            .unwrap();
        assert!(search.description.contains("\n- Lsp — ") && search.description.contains("\n- DepSource — "), "{}", search.description);
        assert!(names("qwen3-coder-30b", &["Lsp".to_string()].into()).iter().any(|n| n == "Lsp"));
        for model in ["gpt-5.1-codex", "openai/gpt-oss-120b"] {
            let up_front = names(model, &HashSet::new());
            assert!(up_front.iter().any(|n| n == "ApplyPatch") && up_front.iter().any(|n| n == "Edit"), "{model}: {up_front:?}");
        }
        // A subagent without ToolSearch gets the code tools its list names.
        let explore: Vec<String> = registry::offered_defs(all.iter().filter(|d| ["Read", "CodeSearch", "Lsp"].contains(&d.name.as_str())).cloned().collect(), &registry::profile_for(&settings, &models, "m"), &tier("standard"), &HashSet::new(), false, false)
            .into_iter()
            .map(|d| d.name)
            .collect();
        assert_eq!(explore, ["Read", "Lsp", "CodeSearch"]);
    }

    /// Writes to protected files ask even in accept-edits mode when the
    /// call names them, and are refused when a call finds them running.
    #[tokio::test]
    async fn protected_files_are_checked_before_and_while_code_tools_write() {
        use crate::permissions::{Decision, PermissionEngine};
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let engine = PermissionEngine::new(root.clone(), vec![], crate::config::PermissionMode::AcceptEdits, false, &Default::default(), &[], &[]);
        let decide = |tool: &str, input: Value| engine.check(tool, &input);
        assert!(matches!(decide("SymbolEdit", json!({"file_path": "src/a.rs", "symbol": "f", "action": "delete"})), Decision::Allow));
        assert!(matches!(decide("SymbolEdit", json!({"file_path": "AGENTS.md", "symbol": "f", "action": "delete"})), Decision::Ask(r) if r.contains("protected")));
        let patch = "*** Begin Patch\n*** Update File: .meccha/settings.json\n@@\n-a\n+b\n*** End Patch";
        assert!(matches!(decide("ApplyPatch", json!({"patch": patch})), Decision::Ask(r) if r.contains("protected")));
        assert!(matches!(decide("Bash", json!({"command": format!("apply_patch <<'EOF'\n{patch}\nEOF")})), Decision::Ask(r) if r.contains("protected")));
        // Found while running: an AstGrep rewrite over the folder.
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/a.py"), "x = old()\n").unwrap();
        std::fs::write(root.join("AGENTS.md"), "x = old()\n").unwrap();
        let mut ctx = crate::tools::tests::test_context(&root);
        ctx.permissions = std::sync::Arc::new(engine);
        let input = json!({"pattern": "old()", "rewrite": "new()", "dry_run": false, "lang": "python"});
        let refused = guard_protected(&ctx, "AstGrep", &input, &[root.join("src/a.py").as_path(), root.join("AGENTS.md").as_path()]).unwrap_err();
        assert!(refused.starts_with("Nothing was changed: AGENTS.md is protected"), "{refused}");
        assert!(guard_protected(&ctx, "AstGrep", &input, &[root.join("src/a.py").as_path()]).is_ok());
        // Named by the call: judged before it ran, not asked again.
        let named = json!({"action": "restore", "file_path": "AGENTS.md"});
        assert!(guard_protected(&ctx, "Checkpoint", &named, &[root.join("AGENTS.md").as_path()]).is_ok());
        // Bypass mode is a true bypass.
        ctx.permissions.set_mode(crate::config::PermissionMode::BypassPermissions);
        assert!(guard_protected(&ctx, "AstGrep", &input, &[root.join("AGENTS.md").as_path()]).is_ok());
    }

    #[test]
    fn programs_are_judged_as_the_command_they_run() {
        use crate::tools::registry::Access;
        let like = |input: Value| match access("Debug", &input) {
            Access::Like(tool, value) => format!("{tool}: {}", value["command"].as_str().unwrap()),
            _ => "not a command".into(),
        };
        assert_eq!(like(json!({"action": "launch", "program": "app.py", "args": ["--n", "two words"]})), "Bash: python3 app.py --n 'two words'");
        assert_eq!(like(json!({"action": "launch", "program": "./target/debug/app"})), "Bash: ./target/debug/app");
        assert!(matches!(access("Debug", &json!({"action": "attach", "pid": 4})), Access::Ask));
        assert!(matches!(access("Debug", &json!({"action": "stack"})), Access::ReadOnly));
        // Test runs are decided per command when TestImpact knows them.
        assert!(matches!(access("TestImpact", &json!({"run": true})), Access::ReadOnly));
        assert!(matches!(access("SymbolEdit", &json!({"file_path": "a.rs"})), Access::Ask));
        assert_eq!(command_line(Path::new("/usr/bin/rust-analyzer"), &[]), "/usr/bin/rust-analyzer");
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = crate::tools::tests::test_context(dir.path());
        assert!(may_run(&ctx, "pyright-langserver --stdio"), "bypass mode allows");
        let engine = crate::permissions::PermissionEngine::new(dir.path().to_path_buf(), vec![], crate::config::PermissionMode::Default, false, &Default::default(), &[], &[]);
        ctx.permissions = std::sync::Arc::new(engine);
        assert!(!may_run(&ctx, "pyright-langserver --stdio"));
        let refused = authorize_run(&ctx, "pyright-langserver --stdio").unwrap_err();
        assert!(refused.contains("cannot ask"), "{refused}");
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
        let shell = format!("apply_patch <<'EOF'\n{patch}\nEOF");
        assert_eq!(edit_targets("Bash", &json!({"command": shell}), cwd).unwrap().len(), 2);
        assert!(edit_targets("Bash", &json!({"command": "ls"}), cwd).is_none());
        assert_eq!(edit_targets("Checkpoint", &json!({"action": "restore", "file_path": "x.rs"}), cwd).unwrap(), vec![PathBuf::from("/w/x.rs")]);
    }

    #[test]
    fn settings_merge_and_parse_camel_case() {
        let mut base: CodeSettings = serde_json::from_value(json!({"formatOnWrite": true, "lsp": {"rust-analyzer": {"disabled": true}}})).unwrap();
        let other: CodeSettings = serde_json::from_value(json!({"diagnostics": false})).unwrap();
        base.merge(other);
        assert!(base.format_on_write());
        assert!(!base.diagnostics());
        assert!(base.lsp["rust-analyzer"].disabled);
    }
}
