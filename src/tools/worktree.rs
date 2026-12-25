//! Worktree isolation for ordinary subagents, the `Worktree` tool that
//! reviews and merges their work, and `BestOf`: several isolated attempts
//! at one task, with a check command picking the winner.
//!
//! `Agent(isolation="worktree")` snapshots the workspace as it is now
//! (uncommitted changes included, through a temporary index, so the user's
//! own index and branches are untouched), checks the snapshot out as a git
//! worktree in `<repo>/.meccha/worktrees/<id>` on branch
//! `meccha/agent/<id>`, and runs the subagent there. Its edits stay out of
//! the workspace until `Worktree(action=merge)` applies them as a patch on
//! top of whatever the workspace has become.

use super::{ToolContext, ToolOutcome};
use crate::provider::ToolDef;
use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Command;

const DIFF_CAP: usize = 40_000;

fn git_in(dir: &Path, args: &[&str], envs: &[(&str, &str)]) -> Result<String, String> {
    let mut cmd = Command::new("git");
    cmd.args(["-c", "core.fsmonitor=false"]).args(args).current_dir(dir).env("GIT_TERMINAL_PROMPT", "0");
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let out = cmd.output().map_err(|e| format!("git: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim_end().to_string())
    } else {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        Err(format!("git {}: {}", args.first().unwrap_or(&""), if err.is_empty() { String::from_utf8_lossy(&out.stdout).trim().to_string() } else { err }))
    }
}

fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    git_in(dir, args, &[])
}

const IDENTITY: &[(&str, &str)] = &[
    ("GIT_AUTHOR_NAME", "Meccha"),
    ("GIT_AUTHOR_EMAIL", "meccha@localhost"),
    ("GIT_COMMITTER_NAME", "Meccha"),
    ("GIT_COMMITTER_EMAIL", "meccha@localhost"),
];

/// One isolated worktree, recorded next to it as `<id>.json`.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Isolated {
    pub id: String,
    /// The snapshot commit the work started from.
    pub base: String,
    pub branch: String,
    pub path: PathBuf,
    /// The repository top level the worktree belongs to.
    pub repo: PathBuf,
    /// The caller's directory relative to `repo` (the agent starts there).
    pub subdir: String,
    pub description: String,
    pub owner: String,
}

fn toplevel(cwd: &Path) -> Option<PathBuf> {
    git(cwd, &["rev-parse", "--show-toplevel"]).ok().map(PathBuf::from).map(|p| std::fs::canonicalize(&p).unwrap_or(p))
}

fn store_dir(repo: &Path) -> PathBuf {
    repo.join(".meccha").join("worktrees")
}

fn save(entry: &Isolated) {
    let path = store_dir(&entry.repo).join(format!("{}.json", entry.id));
    if let Ok(text) = serde_json::to_string_pretty(entry) {
        let _ = std::fs::write(path, text);
    }
}

fn load_all(repo: &Path) -> Vec<Isolated> {
    let mut out: Vec<Isolated> = std::fs::read_dir(store_dir(repo))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .filter_map(|e| std::fs::read_to_string(e.path()).ok())
        .filter_map(|t| serde_json::from_str(&t).ok())
        .collect();
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

fn load(ctx: &ToolContext, id: &str) -> Result<Isolated, String> {
    let repo = toplevel(&ctx.cwd).ok_or("this workspace is not a git repository")?;
    load_all(&repo).into_iter().find(|e| e.id == id).ok_or_else(|| {
        let ids: Vec<String> = load_all(&repo).into_iter().map(|e| e.id).collect();
        if ids.is_empty() { format!("No isolated worktree '{id}'; there are none.") } else { format!("No isolated worktree '{id}'. Known: {}.", ids.join(", ")) }
    })
}

/// Keep the worktrees out of the user's `git status` and searches.
fn exclude(repo: &Path) {
    let ignored = Command::new("git").args(["check-ignore", "-q", ".meccha/worktrees/"]).current_dir(repo).status().map(|s| s.success()).unwrap_or(false);
    if ignored {
        return;
    }
    let Ok(common) = git(repo, &["rev-parse", "--git-common-dir"]) else { return };
    let common = if Path::new(&common).is_absolute() { PathBuf::from(common) } else { repo.join(common) };
    let file = common.join("info").join("exclude");
    let current = std::fs::read_to_string(&file).unwrap_or_default();
    if !current.lines().any(|l| l.trim() == ".meccha/worktrees/") {
        let _ = std::fs::create_dir_all(file.parent().unwrap_or(&common));
        let sep = if current.is_empty() || current.ends_with('\n') { "" } else { "\n" };
        let _ = std::fs::write(&file, format!("{current}{sep}# Meccha's isolated agent worktrees\n.meccha/worktrees/\n"));
    }
}

/// A commit holding the workspace as it is now, uncommitted and untracked
/// (not ignored) files included. The user's index is not touched.
fn snapshot(repo: &Path, label: &str) -> Result<String, String> {
    let head = git(repo, &["rev-parse", "--verify", "--quiet", "HEAD"]).ok();
    let index = std::env::temp_dir().join(format!("meccha-index-{}", uuid::Uuid::new_v4().simple()));
    let index_text = index.to_string_lossy().to_string();
    let env = [("GIT_INDEX_FILE", index_text.as_str())];
    let result = (|| {
        if head.is_some() {
            git_in(repo, &["read-tree", "HEAD"], &env)?;
        }
        // `.meccha/` (worktrees included) is kept out by `exclude`.
        git_in(repo, &["add", "-A"], &env)?;
        let tree = git_in(repo, &["write-tree"], &env)?;
        if let Some(head) = &head {
            if git(repo, &["rev-parse", &format!("{head}^{{tree}}")]).ok().as_deref() == Some(tree.as_str()) {
                return Ok(head.clone());
            }
        }
        let mut args = vec!["commit-tree", tree.as_str(), "-m", label];
        if let Some(head) = &head {
            args.extend(["-p", head.as_str()]);
        }
        let mut envs: Vec<(&str, &str)> = IDENTITY.to_vec();
        envs.extend(env);
        git_in(repo, &args, &envs)
    })();
    let _ = std::fs::remove_file(&index);
    result
}

fn create(ctx: &ToolContext, base: Option<&str>, description: &str) -> Result<Isolated, String> {
    let repo = toplevel(&ctx.cwd).ok_or("isolation=worktree needs a git repository; this workspace is not one. Run the agent without isolation.")?;
    let cwd = std::fs::canonicalize(&ctx.cwd).unwrap_or(ctx.cwd.clone());
    let subdir = cwd.strip_prefix(&repo).map(|p| p.to_string_lossy().to_string()).unwrap_or_default();
    let id = format!("wt-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
    exclude(&repo);
    let base = match base {
        Some(b) => b.to_string(),
        None => snapshot(&repo, &format!("meccha: workspace snapshot for {id}"))?,
    };
    std::fs::create_dir_all(store_dir(&repo)).map_err(|e| format!("cannot create {}: {e}", store_dir(&repo).display()))?;
    let path = store_dir(&repo).join(&id);
    let branch = format!("meccha/agent/{id}");
    git(&repo, &["worktree", "add", "-q", "-b", &branch, &path.to_string_lossy(), &base])?;
    let entry = Isolated { id, base, branch, path, repo, subdir, description: description.to_string(), owner: ctx.session_id.clone() };
    save(&entry);
    Ok(entry)
}

/// Commit what the agent left, so diffs and merges see all of it.
fn settle(entry: &Isolated) -> Result<(), String> {
    git(&entry.path, &["add", "-A"])?;
    if !git(&entry.path, &["diff", "--cached", "--name-only"])?.is_empty() {
        let mut envs: Vec<(&str, &str)> = Vec::new();
        if git(&entry.path, &["config", "user.email"]).unwrap_or_default().is_empty() {
            envs.extend(IDENTITY);
        }
        git_in(&entry.path, &["commit", "-q", "--no-verify", "-m", &format!("meccha: work of {}", entry.id)], &envs)?;
    }
    Ok(())
}

/// (files changed, lines added + removed, `--stat` text).
fn stat(entry: &Isolated) -> (usize, usize, String) {
    let numstat = git(&entry.repo, &["diff", "--numstat", &entry.base, &entry.branch]).unwrap_or_default();
    let mut files = 0;
    let mut lines = 0;
    for line in numstat.lines() {
        let mut cols = line.split('\t');
        let a = cols.next().and_then(|n| n.parse::<usize>().ok()).unwrap_or(0);
        let d = cols.next().and_then(|n| n.parse::<usize>().ok()).unwrap_or(0);
        files += 1;
        lines += a + d;
    }
    let text = git(&entry.repo, &["diff", "--stat=100", &entry.base, &entry.branch]).unwrap_or_default();
    (files, lines, text)
}

fn remove(entry: &Isolated) {
    let _ = git(&entry.repo, &["worktree", "remove", "--force", &entry.path.to_string_lossy()]);
    let _ = git(&entry.repo, &["branch", "-D", "-q", &entry.branch]);
    let _ = std::fs::remove_file(store_dir(&entry.repo).join(format!("{}.json", entry.id)));
    if entry.path.exists() {
        let _ = std::fs::remove_dir_all(&entry.path);
        let _ = git(&entry.repo, &["worktree", "prune"]);
    }
}

/// Apply the worktree's changes to the workspace as a patch.
fn apply(entry: &Isolated) -> Result<String, String> {
    let patch = git(&entry.repo, &["diff", "--binary", "--full-index", &entry.base, &entry.branch])?;
    if patch.trim().is_empty() {
        return Ok("no changes to apply".into());
    }
    let file = std::env::temp_dir().join(format!("meccha-{}.patch", entry.id));
    std::fs::write(&file, format!("{patch}\n")).map_err(|e| e.to_string())?;
    let file_text = file.to_string_lossy().to_string();
    let plain = git(&entry.repo, &["apply", "--whitespace=nowarn", &file_text]);
    let result = match plain {
        Ok(_) => Ok("applied cleanly".to_string()),
        Err(first) => match git(&entry.repo, &["apply", "--3way", "--whitespace=nowarn", &file_text]) {
            Ok(_) => Ok("applied with a three-way merge".to_string()),
            Err(second) => {
                let conflicted = git(&entry.repo, &["diff", "--name-only", "--diff-filter=U"]).unwrap_or_default();
                if conflicted.trim().is_empty() {
                    Err(format!("the changes do not apply to the workspace as it is now: {first}; {second}"))
                } else {
                    Err(format!("applied with conflicts in: {}. Resolve the <<<<<<< markers in those files.", conflicted.lines().collect::<Vec<_>>().join(", ")))
                }
            }
        },
    };
    let _ = std::fs::remove_file(&file);
    result
}

fn worker_ctx(ctx: &ToolContext, entry: &Isolated) -> ToolContext {
    let cwd = if entry.subdir.is_empty() { entry.path.clone() } else { entry.path.join(&entry.subdir) };
    let mut wctx = ctx.clone();
    wctx.runtime = std::sync::Arc::new(ctx.runtime.with_cwd(cwd.clone(), Vec::new()));
    wctx.cwd = cwd;
    wctx
}

fn isolation_note(entry: &Isolated) -> String {
    format!(
        "\n\n[You are working in an isolated git worktree at {} (branch {}), a copy of the workspace as it was when you started. Edit files here freely; nothing reaches the main workspace until the caller merges your work. Do not commit, switch branches or remove the worktree.]",
        entry.path.display(),
        entry.branch
    )
}

pub fn wants_isolation(input: &Value) -> bool {
    input.get("isolation").and_then(|v| v.as_str()).is_some_and(|v| v.eq_ignore_ascii_case("worktree"))
}

/// `Agent` with `isolation: "worktree"`.
pub fn run_isolated<'a>(ctx: &'a ToolContext, input: &'a Value) -> BoxFuture<'a, ToolOutcome> {
    Box::pin(run_isolated_unboxed(ctx, input))
}

async fn run_isolated_unboxed(ctx: &ToolContext, input: &Value) -> ToolOutcome {
    if input.get("resume").and_then(|v| v.as_str()).is_some_and(|r| !r.trim().is_empty()) {
        return ToolOutcome::err("isolation=worktree starts a new agent; to continue one, resume it without isolation (it keeps working in its worktree).");
    }
    let description = input.get("description").and_then(|v| v.as_str()).unwrap_or("isolated agent");
    let entry = match create(ctx, None, description) {
        Ok(e) => e,
        Err(err) => return ToolOutcome::err(err),
    };
    let wctx = worker_ctx(ctx, &entry);
    let mut sub = input.clone();
    if let Some(map) = sub.as_object_mut() {
        map.remove("isolation");
        let prompt = map.get("prompt").and_then(|v| v.as_str()).unwrap_or("").to_string();
        map.insert("prompt".into(), Value::String(format!("{prompt}{}", isolation_note(&entry))));
    }
    let background = input.get("run_in_background").and_then(|v| v.as_bool()).unwrap_or(false);
    let result = crate::agent::run_subagent_boxed(&wctx, &sub).await;
    let text = match result {
        Ok(t) => t,
        Err(err) => {
            remove(&entry);
            return ToolOutcome::err(format!("Subagent failed: {err:#}"));
        }
    };
    if background {
        return ToolOutcome::ok(format!("{text}\n[isolated worktree {} at {}; when the report arrives, review with Worktree(action=\"diff\", id=\"{}\") and merge or discard it]", entry.id, entry.path.display(), entry.id));
    }
    ToolOutcome::ok(format!("{text}\n\n{}", summarize(&entry)))
}

/// What an isolated agent changed, and what to do with it. Removes the
/// worktree when it changed nothing.
fn summarize(entry: &Isolated) -> String {
    if let Err(err) = settle(entry) {
        return format!("[worktree {}: could not record the agent's changes: {err}]", entry.id);
    }
    let (files, lines, text) = stat(entry);
    if files == 0 {
        remove(entry);
        return format!("[worktree {}: the agent changed no files; the worktree was removed]", entry.id);
    }
    format!(
        "[worktree {}: {files} file(s), {lines} line(s) changed, not yet in the workspace]\n{text}\nReview with Worktree(action=\"diff\", id=\"{}\"), then Worktree(action=\"merge\", id=\"{}\") to apply it (optionally with check=\"<test command>\" run in the worktree first) or Worktree(action=\"discard\", id=\"{}\").",
        entry.id, entry.id, entry.id, entry.id
    )
}

pub fn worktree_tool_def() -> ToolDef {
    ToolDef::new(
        "Worktree",
        "Review and land the work of isolated subagents (Agent with isolation=\"worktree\", or BestOf attempts). list shows them with their change size; diff shows one's changes against the snapshot it started from; merge applies its changes to the workspace as a patch (three-way when the workspace moved on; check runs a command in the worktree first and merges only if it passes); discard deletes the worktree and its branch.",
        json!({
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["list", "diff", "merge", "discard"]},
                "id": {"type": "string", "description": "Worktree id (wt-…)."},
                "check": {"type": "string", "description": "merge: a command (tests, build) that must pass in the worktree before merging."},
                "stat": {"type": "boolean", "description": "diff: only the per-file summary."},
                "keep": {"type": "boolean", "description": "merge: keep the worktree after merging (default: remove it)."}
            },
            "required": ["action"]
        }),
    )
}

pub fn worktree_access(input: &Value) -> super::registry::Access {
    match input.get("action").and_then(|v| v.as_str()).unwrap_or("") {
        "list" | "diff" => super::registry::Access::ReadOnly,
        _ => super::registry::Access::Ask,
    }
}

/// Run `check` in the worktree through the normal Bash checks. Returns
/// (passed, output tail).
async fn run_check(ctx: &ToolContext, entry: &Isolated, check: &str) -> (bool, String) {
    let wctx = worker_ctx(ctx, entry);
    let out = super::registry::guarded_call(&wctx, "Bash", &json!({"command": check, "timeout": 600000, "description": "check an isolated attempt"})).await;
    let tail: Vec<&str> = out.output.lines().rev().take(25).collect::<Vec<_>>().into_iter().rev().collect();
    // Bash treats some exit-1s as benign (grep found nothing); a check
    // passes on exit 0 only.
    let code = out.output.lines().rev().find_map(|l| l.trim().strip_prefix("Exit code: ").and_then(|c| c.trim().parse::<i32>().ok()));
    (!out.is_error && code == Some(0), tail.join("\n"))
}

pub fn worktree_tool<'a>(ctx: &'a ToolContext, input: &'a Value) -> BoxFuture<'a, ToolOutcome> {
    Box::pin(worktree_tool_unboxed(ctx, input))
}

async fn worktree_tool_unboxed(ctx: &ToolContext, input: &Value) -> ToolOutcome {
    let action = input.get("action").and_then(|v| v.as_str()).unwrap_or("");
    if action == "list" {
        let Some(repo) = toplevel(&ctx.cwd) else {
            return ToolOutcome::ok("No isolated worktrees (this workspace is not a git repository).");
        };
        let all = load_all(&repo);
        if all.is_empty() {
            return ToolOutcome::ok("No isolated worktrees.");
        }
        let lines: Vec<String> = all
            .iter()
            .map(|e| {
                let _ = settle(e);
                let (files, lines, _) = stat(e);
                format!("- {} · {} · {files} file(s), {lines} line(s) changed · {}", e.id, e.description, e.path.display())
            })
            .collect();
        return ToolOutcome::ok(format!("Isolated worktrees:\n{}", lines.join("\n")));
    }
    let id = input.get("id").and_then(|v| v.as_str()).unwrap_or("").trim();
    let entry = match load(ctx, id) {
        Ok(e) => e,
        Err(err) => return ToolOutcome::err(err),
    };
    match action {
        "diff" => {
            if let Err(err) = settle(&entry) {
                return ToolOutcome::err(err);
            }
            let (files, lines, stat_text) = stat(&entry);
            if files == 0 {
                return ToolOutcome::ok(format!("{}: no changes.", entry.id));
            }
            if input.get("stat").and_then(|v| v.as_bool()).unwrap_or(false) {
                return ToolOutcome::ok(format!("{} ({files} file(s), {lines} line(s)):\n{stat_text}", entry.id));
            }
            let diff = git(&entry.repo, &["diff", &entry.base, &entry.branch]).unwrap_or_default();
            ToolOutcome::ok(format!("{} ({files} file(s), {lines} line(s)):\n{}", entry.id, super::truncate_text(&diff, DIFF_CAP)))
        }
        "merge" => {
            if let Err(err) = settle(&entry) {
                return ToolOutcome::err(err);
            }
            if let Some(check) = input.get("check").and_then(|v| v.as_str()).filter(|c| !c.trim().is_empty()) {
                let (passed, tail) = run_check(ctx, &entry, check).await;
                if !passed {
                    return ToolOutcome::err(format!("Not merged: the check failed in {}.\n{tail}", entry.id));
                }
            }
            match apply(&entry) {
                Ok(how) => {
                    let (files, _, stat_text) = stat(&entry);
                    let keep = input.get("keep").and_then(|v| v.as_bool()).unwrap_or(false);
                    if !keep {
                        remove(&entry);
                    }
                    ToolOutcome::ok(format!("Merged {} into the workspace ({how}; {files} file(s), uncommitted):\n{stat_text}{}", entry.id, if keep { "\nThe worktree is kept." } else { "\nThe worktree was removed." }))
                }
                Err(err) => ToolOutcome::err(format!("Could not merge {}: {err}. The worktree is kept at {}.", entry.id, entry.path.display())),
            }
        }
        "discard" => {
            remove(&entry);
            ToolOutcome::ok(format!("Discarded {} and its branch {}.", entry.id, entry.branch))
        }
        other => ToolOutcome::err(format!("Unknown Worktree action '{other}'. Use list, diff, merge or discard.")),
    }
}

pub fn best_of_def() -> ToolDef {
    ToolDef::new(
        "BestOf",
        "Make several independent attempts at one task and keep the best: each attempt is a subagent in its own isolated worktree (all from the same snapshot of the workspace), the check command (tests, a build, a benchmark script; exit 0 = pass) judges each, and the winner — a passing attempt, the smallest change by default — is merged into the workspace. Use it for tasks where approaches can fail differently (a tricky bug, a flaky optimization). The other attempts are discarded; when none passes, all are kept for review with Worktree.",
        json!({
            "type": "object",
            "properties": {
                "prompt": {"type": "string", "description": "The task, self-contained, as for Agent."},
                "check": {"type": "string", "description": "Command run in each attempt's worktree; exit 0 means the attempt passes."},
                "n": {"type": "integer", "minimum": 2, "maximum": 4, "description": "Number of attempts (default 2)."},
                "select": {"type": "string", "enum": ["smallest_diff", "first_pass"], "description": "Among passing attempts: the smallest change (default) or the first to finish."},
                "subagent_type": {"type": "string", "description": "Agent type for the attempts (default general-purpose)."},
                "apply": {"type": "boolean", "description": "Merge the winner into the workspace (default true); false keeps it as a worktree."},
                "description": {"type": "string", "description": "Short description of the task."}
            },
            "required": ["prompt", "check"]
        }),
    )
}

struct Attempt {
    entry: Isolated,
    report: String,
    failed: bool,
    passed: bool,
    check_tail: String,
    lines: usize,
    files: usize,
    finished: std::time::Instant,
}

pub fn best_of<'a>(ctx: &'a ToolContext, input: &'a Value) -> BoxFuture<'a, ToolOutcome> {
    Box::pin(best_of_unboxed(ctx, input))
}

async fn best_of_unboxed(ctx: &ToolContext, input: &Value) -> ToolOutcome {
    let Some(prompt) = input.get("prompt").and_then(|v| v.as_str()).filter(|p| !p.trim().is_empty()) else {
        return ToolOutcome::err("BestOf needs `prompt`.");
    };
    let Some(check) = input.get("check").and_then(|v| v.as_str()).filter(|c| !c.trim().is_empty()) else {
        return ToolOutcome::err("BestOf needs `check`: a command that passes (exit 0) for a good attempt.");
    };
    let n = input.get("n").and_then(|v| v.as_u64()).unwrap_or(2).clamp(2, 4) as usize;
    let description = input.get("description").and_then(|v| v.as_str()).unwrap_or("best-of attempt");
    let agent_type = input.get("subagent_type").and_then(|v| v.as_str()).unwrap_or("general-purpose");
    let Some(repo) = toplevel(&ctx.cwd) else {
        return ToolOutcome::err("BestOf needs a git repository (each attempt runs in its own worktree); this workspace is not one.");
    };
    exclude(&repo);
    let base = match snapshot(&repo, "meccha: workspace snapshot for BestOf") {
        Ok(b) => b,
        Err(err) => return ToolOutcome::err(err),
    };
    let mut entries = Vec::new();
    for i in 0..n {
        match create(ctx, Some(&base), &format!("{description} (attempt {})", i + 1)) {
            Ok(e) => entries.push(e),
            Err(err) => {
                entries.iter().for_each(remove);
                return ToolOutcome::err(err);
            }
        }
    }
    let runs = entries.iter().enumerate().map(|(i, entry)| {
        let wctx = worker_ctx(ctx, entry);
        let sub = json!({
            "description": format!("{description} #{}", i + 1),
            "subagent_type": agent_type,
            "prompt": format!("{prompt}\n\n[Attempt {} of {n}: other agents are trying the same task independently; take your own best approach. Your work is judged by running `{check}` in your worktree, so run it yourself before you finish.]{}", i + 1, isolation_note(entry)),
        });
        let entry = entry.clone();
        async move {
            let result = crate::agent::run_subagent_boxed(&wctx, &sub).await;
            let finished = std::time::Instant::now();
            let (report, failed) = match result {
                Ok(t) => (t, false),
                Err(e) => (format!("failed: {e:#}"), true),
            };
            let _ = settle(&entry);
            let (files, lines, _) = stat(&entry);
            let (passed, check_tail) = if failed || files == 0 { (false, if files == 0 { "no changes".to_string() } else { String::new() }) } else { run_check(&wctx, &entry, check).await };
            Attempt { entry, report, failed, passed, check_tail, lines, files, finished }
        }
    });
    let attempts: Vec<Attempt> = futures_util::future::join_all(runs).await;
    let select = input.get("select").and_then(|v| v.as_str()).unwrap_or("smallest_diff");
    let winner = attempts
        .iter()
        .enumerate()
        .filter(|(_, a)| a.passed)
        .min_by(|(_, a), (_, b)| if select == "first_pass" { a.finished.cmp(&b.finished) } else { a.lines.cmp(&b.lines).then(a.finished.cmp(&b.finished)) })
        .map(|(i, _)| i);
    let mut out = String::new();
    for (i, a) in attempts.iter().enumerate() {
        let verdict = if a.failed { "agent failed" } else if a.passed { "check passed" } else { "check failed" };
        let first_line = a.report.lines().find(|l| !l.trim().is_empty()).unwrap_or("").chars().take(200).collect::<String>();
        out.push_str(&format!("\nAttempt {} ({}): {verdict}; {} file(s), {} line(s){}\n  {first_line}\n", i + 1, a.entry.id, a.files, a.lines, if Some(i) == winner { " ← winner" } else { "" }));
        if !a.passed && !a.check_tail.is_empty() {
            out.push_str(&format!("  check output (end):\n{}\n", a.check_tail.lines().map(|l| format!("    {l}")).collect::<Vec<_>>().join("\n")));
        }
    }
    let Some(w) = winner else {
        return ToolOutcome::err(format!(
            "No attempt passed `{check}`. All {n} worktrees are kept for review (Worktree action=diff / merge / discard).{out}"
        ));
    };
    for (i, a) in attempts.iter().enumerate() {
        if i != w {
            remove(&a.entry);
        }
    }
    let win = &attempts[w];
    let apply_it = input.get("apply").and_then(|v| v.as_bool()).unwrap_or(true);
    let landed = if apply_it {
        match apply(&win.entry) {
            Ok(how) => {
                remove(&win.entry);
                format!("The winner, attempt {}, was merged into the workspace ({how}, uncommitted).", w + 1)
            }
            Err(err) => format!("The winner, attempt {} ({}), could not be merged: {err}. Its worktree is kept.", w + 1, win.entry.id),
        }
    } else {
        format!("The winner is kept as worktree {}: Worktree(action=\"merge\", id=\"{}\") applies it.", win.entry.id, win.entry.id)
    };
    ToolOutcome::ok(format!("{landed}\n{out}\nWinner's report:\n{}", super::truncate_text(&win.report, 8_000)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock_server::{MockServer, Reply};

    fn repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let run = |args: &[&str]| assert!(Command::new("git").args(args).current_dir(dir.path()).envs(IDENTITY.iter().copied()).output().unwrap().status.success(), "git {args:?}");
        run(&["init", "-q", "-b", "main"]);
        std::fs::write(dir.path().join("lib.txt"), "one\ntwo\n").unwrap();
        run(&["add", "-A"]);
        run(&["commit", "-q", "-m", "init"]);
        dir
    }

    #[test]
    fn snapshots_carry_uncommitted_work_without_touching_the_index() {
        let dir = repo();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        std::fs::write(root.join("lib.txt"), "one\ntwo\nthree\n").unwrap();
        std::fs::write(root.join("new.txt"), "fresh\n").unwrap();
        let snap = snapshot(&root, "snap").unwrap();
        assert_eq!(git(&root, &["show", &format!("{snap}:new.txt")]).unwrap(), "fresh");
        assert!(git(&root, &["diff", "--cached", "--name-only"]).unwrap().is_empty(), "the user's index is untouched");
        assert_eq!(git(&root, &["rev-parse", "HEAD"]).unwrap(), git(&root, &["rev-parse", &format!("{snap}^")]).unwrap());
    }

    #[tokio::test]
    async fn an_isolated_agent_edits_its_worktree_and_merge_lands_it() {
        let dir = repo();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        // The subagent writes a file; the mock serves the parent and the child.
        let server = MockServer::start(vec![
            Reply::Tool { name: "Agent".into(), input: json!({"description": "add notes", "subagent_type": "general-purpose", "prompt": "write notes.txt", "isolation": "worktree"}) },
            Reply::Tool { name: "Write".into(), input: json!({"file_path": "notes.txt", "content": "from the worktree\n"}) },
            Reply::Text("wrote notes.txt".into()),
            Reply::Text("the agent is done".into()),
        ])
        .await;
        let runtime = crate::tools::tests::test_runtime(&root, &server.url, 100_000, 10);
        let mut agent = crate::agent::test_agent(runtime, &root, "wt-agent-test");
        let result = agent.run_turn("delegate the notes in isolation", &None).await;
        let results: Vec<String> = server.bodies.lock().unwrap().iter().filter_map(|b| b["messages"].as_array()?.last().map(|m| m["content"].to_string())).collect();
        assert_eq!(result.result, "the agent is done", "{results:#?}");
        assert!(!root.join("notes.txt").exists(), "the workspace is untouched until merge");
        let reply_to_parent = server.bodies.lock().unwrap().last().unwrap().to_string();
        assert!(reply_to_parent.contains("1 file(s)") && reply_to_parent.contains("not yet in the workspace"), "{reply_to_parent}");
        let ctx = crate::tools::tests::test_context(&root);
        let listed = worktree_tool(&ctx, &json!({"action": "list"})).await;
        let id = listed.output.split_whitespace().find(|w| w.starts_with("wt-")).expect(&listed.output).to_string();
        let diff = worktree_tool(&ctx, &json!({"action": "diff", "id": id})).await;
        assert!(diff.output.contains("+from the worktree"), "{}", diff.output);
        // The workspace moved on meanwhile: the merge still applies.
        std::fs::write(root.join("lib.txt"), "one\ntwo\nmain edit\n").unwrap();
        let refused = worktree_tool(&ctx, &json!({"action": "merge", "id": id, "check": "test -f missing.txt"})).await;
        assert!(refused.is_error && refused.output.contains("check failed"), "{}", refused.output);
        let merged = worktree_tool(&ctx, &json!({"action": "merge", "id": id, "check": "test -f notes.txt"})).await;
        assert!(!merged.is_error, "{}", merged.output);
        assert_eq!(std::fs::read_to_string(root.join("notes.txt")).unwrap(), "from the worktree\n");
        assert_eq!(std::fs::read_to_string(root.join("lib.txt")).unwrap(), "one\ntwo\nmain edit\n");
        assert!(load_all(&root).is_empty() && !git(&root, &["branch", "--list", "meccha/agent/*"]).unwrap().contains("meccha"));
        let status = git(&root, &["status", "--porcelain"]).unwrap();
        assert!(!status.contains(".meccha/"), "worktrees stay out of git status: {status}");
    }

    #[tokio::test]
    async fn best_of_keeps_the_passing_attempt() {
        let dir = repo();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        // Two attempts run concurrently: each gets its own script by its
        // prompt. Attempt 1 writes ok.txt (passes), attempt 2 bad.txt.
        let server = MockServer::start(vec![Reply::Text("done".into())]).await;
        *server.router.lock().unwrap() = Some(Box::new(|body: &Value| {
            let text = body.to_string();
            let answered = body["messages"].as_array().and_then(|m| m.last()).is_some_and(|m| m["content"].to_string().contains("\"tool_result\""));
            if answered {
                return Some(Reply::Text("done".into()));
            }
            let file = if text.contains("Attempt 1 of 2") { "ok.txt" } else if text.contains("Attempt 2 of 2") { "bad.txt" } else { return None };
            Some(Reply::Tool { name: "Write".into(), input: json!({"file_path": file, "content": "x\n"}) })
        }));
        let runtime = crate::tools::tests::test_runtime(&root, &server.url, 100_000, 10);
        let mut ctx = crate::tools::tests::test_context(&root);
        ctx.runtime = runtime;
        let out = best_of(&ctx, &json!({"prompt": "make ok.txt", "check": "test -f ok.txt", "n": 2})).await;
        assert!(!out.is_error, "{}", out.output);
        assert!(out.output.contains("Attempt 1 (") && out.output.contains("check passed") && out.output.contains("← winner") && out.output.contains("merged into the workspace"), "{}", out.output);
        assert!(out.output.contains("Attempt 2 (") && out.output.contains("check failed"), "{}", out.output);
        assert_eq!(std::fs::read_to_string(root.join("ok.txt")).unwrap(), "x\n");
        let results: Vec<String> = server.bodies.lock().unwrap().iter().filter_map(|b| b["messages"].as_array()?.last().map(|m| m["content"].to_string())).collect();
        assert!(!root.join("bad.txt").exists(), "{}\n{results:#?}", out.output);
        assert!(load_all(&root).is_empty(), "losers and the merged winner are cleaned up");
    }

    #[tokio::test]
    async fn outside_git_isolation_says_why() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = crate::tools::tests::test_context(dir.path());
        let out = run_isolated(&ctx, &json!({"description": "x", "subagent_type": "general-purpose", "prompt": "p", "isolation": "worktree"})).await;
        assert!(out.is_error && out.output.contains("git repository"), "{}", out.output);
    }
}
