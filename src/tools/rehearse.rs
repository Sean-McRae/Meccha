//! `Rehearse`: a command on a copy of the work folder, and what it would
//! change there. The real folder is left as it is.
//!
//! The copy is made by the file system itself where it can (files that share
//! their blocks until one of them changes), else the ordinary way, by several
//! hands at once. Git's store of commits is not copied but lent: the copy
//! finds the real one's objects and writes its own. The command sees the
//! copy's path where it names the real folder.
//!
//! A copy holds files and nothing else. Whatever the command does elsewhere
//! (another folder, the network, a database server, a container) it would do
//! for real, so a command that is known to do such a thing is not run, and
//! where the system has a sandbox the rehearsal is held inside its copy with
//! the network closed. Without one that cannot be promised: the result says
//! so, and the real folder is compared as well.
//!
//! Who may run the command may rehearse it, nobody else: the permission
//! engine decides this call as the command itself.

use super::sandbox::{self, Policy, Resolved, SandboxSettings, Tty};
use super::shell::{self, GroupGuard, KeptStream};
use super::{ToolContext, ToolOutcome};
use crate::provider::ToolDef;
use crate::security::rewind::{self, git};
use crate::shell::reach::Act;
use futures_util::future::BoxFuture;
use meccha_sys::proc::SpawnGroup as _;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::fs::Metadata;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant, SystemTime};

pub const TOOL: &str = "Rehearse";

/// How long the copy may take when the call does not say.
const COPY_SECONDS: u64 = 30;
/// Room that stays free on the disk.
const KEEP_FREE: u64 = 512 * 1024 * 1024;
/// A larger file is copied in parts of this size, to be able to stop.
const PART: u64 = 64 * 1024 * 1024;
/// Names shown of each kind of change, and characters of differences.
const SHOWN: usize = 40;
const DIFFS: usize = 6_000;
/// Files up to this size are compared line by line.
const TEXT: u64 = 2 * 1024 * 1024;

pub fn tool_def() -> ToolDef {
    ToolDef::new(
        TOOL,
        "Run a command on a copy of the work folder and see what it would change: files created, changed and deleted, with the differences, and branches, commits and staged changes in git. The real folder stays as it is and the copy is thrown away. For when you are not sure what a command that cannot be taken back will do. Only files are copied: what a command does in other folders, over the network, in a database server, a container or another program is not rehearsed, and the result says what held it back from there. It needs the same permission as the command.",
        json!({
            "type": "object",
            "properties": {
                "command": {"type": "string", "description": "The command, as you would give it to Bash."},
                "description": {"type": "string", "description": "Short human-readable description of what the command does."},
                "timeout": {"type": "integer", "minimum": 1000, "maximum": 3600000, "description": "How long it may run, in milliseconds (120000 unless given)."},
                "copy_seconds": {"type": "integer", "minimum": 1, "description": "How long making the copy may take (30 unless given). Large folders need more."}
            },
            "required": ["command"]
        }),
    )
}

pub fn access(input: &Value) -> super::registry::Access {
    super::registry::Access::Like("Bash".into(), json!({"command": input.get("command").and_then(Value::as_str).unwrap_or("")}))
}

pub fn run<'a>(ctx: &'a ToolContext, input: &'a Value) -> BoxFuture<'a, ToolOutcome> {
    Box::pin(run_unboxed(ctx, input))
}

async fn run_unboxed(ctx: &ToolContext, input: &Value) -> ToolOutcome {
    let Some(command) = input.get("command").and_then(Value::as_str).filter(|c| !c.trim().is_empty()) else {
        return ToolOutcome::err("Rehearse needs the 'command'.");
    };
    let not = |why: String| ToolOutcome::err(format!("Not rehearsed, and nothing was run: {why}"));
    if !ctx.cwd.is_dir() {
        return not(format!("the working folder {} is not there.", meccha_sys::path::shown(&ctx.cwd)));
    }
    let root = root_of(&ctx.cwd);
    if crate::config::is_home_or_above(&root) {
        return not("the working folder is the home folder or a whole disk, which is not copied. Rehearsing works in the folder of a project.".into());
    }
    if let Some(why) = goes_elsewhere(command, &ctx.cwd, &root) {
        return not(why);
    }
    let patience = Duration::from_secs(input.get("copy_seconds").and_then(Value::as_u64).unwrap_or(COPY_SECONDS).max(1));
    let made = {
        let (ctx, root) = (ctx.clone(), root.clone());
        tokio::task::spawn_blocking(move || Twin::of(&ctx, &root, patience)).await
    };
    let copy = match made {
        Ok(Ok(copy)) => copy,
        Ok(Err(why)) => return not(why),
        Err(why) => return not(format!("the copying broke off: {why}")),
    };
    let cwd = copy.work.join(ctx.cwd.strip_prefix(&root).unwrap_or(Path::new("")));
    let there = copy.put_in(command, &root);
    // A spelling of the real folder that was not seen would lead back to it.
    if let Some(place) = written_outside(&there, &cwd, &copy.work) {
        return not(format!("it writes to {}, which the copy does not stand in for. Name it from the working folder (a relative path).", meccha_sys::path::shown(place)));
    }
    let policy = confined(ctx, &copy);
    // Nothing holds it inside the copy: then the real folder is watched, and
    // what reached it can be taken back like the changes of any command.
    let watched = policy.is_none() && crate::security::settings().rewind_bash_on();
    let look = |after: bool| {
        let (ctx, call) = (ctx.clone(), json!({"command": command}));
        tokio::task::spawn_blocking(move || if after { rewind::after_bash(&ctx) } else { rewind::before_bash(&ctx, &call); 0 })
    };
    if watched {
        let _ = look(false).await;
    }
    let mut out = match perform(ctx, input, command, &there, &cwd, &copy, policy.as_ref()).await {
        Ok(out) => out,
        Err(why) => return not(why),
    };
    let reached = if watched { look(true).await.unwrap_or(0) } else { 0 };
    out.output = copy.take_out(&out.output, &root);
    // Only what is known: a look at a large folder does not see everything.
    let real = match (&policy, watched, reached) {
        (Some(_), ..) => " The real folder is as it was.",
        (None, true, 0) => " No change was seen in the real folder.",
        (None, true, _) => "",
        (None, false, _) => " Whether anything changed in the real folder was not looked at: undoing commands is switched off.",
    };
    let (ctx2, root2) = (ctx.clone(), root.clone());
    let head = format!("Rehearsed on a copy of {} ({} files, {}, copied in {:.1} s).{}", meccha_sys::path::shown(&root), super::thousands(copy.files), rewind::size(copy.bytes), copy.took.as_secs_f32(), real);
    let found = tokio::task::spawn_blocking(move || copy.take_out(&copy.changes(&ctx2, &root2), &root2)).await.unwrap_or_else(|why| format!("What it changed could not be seen: {why}"));
    let mut text = format!("{head}\n\n{}\n\n{found}", out.output.trim_end());
    if reached > 0 {
        let list = ctx.state.checkpoints.lock().unwrap();
        let names: Vec<String> = list.iter().rev().filter(|c| !c.aside).take(reached.min(8)).map(|c| crate::code::rel(ctx, &c.path)).collect();
        text.push_str(&format!("\n\nWhile it ran, {reached} thing{} changed in the real folder too ({}): the command reached it, or somebody else is at work there. Checkpoint with action restore and count {reached} takes that back.", if reached == 1 { "" } else { "s" }, names.join(", ")));
    }
    text.push_str("\n\n");
    text.push_str(match &policy {
        Some(_) => "What this does not show: a sandbox kept it from writing anywhere else, and the network was closed. Whatever it would do outside this folder, over the network, or through another program (a database server, a container, a service) is not rehearsed and may turn out differently; a program that was already running may have been reached.",
        None => "What this does not show: this system has no sandbox, so only the files of this folder were a copy. Whatever the command does outside of it, over the network, or through another program (a database server, a container, a service) is not rehearsed, and if it did such a thing, that was real.",
    });
    ToolOutcome { output: text, is_error: out.is_error, image: None }
}

/// The folder that is copied: the whole repository the working folder is in,
/// so that git works there, else the working folder.
fn root_of(cwd: &Path) -> PathBuf {
    git::Repo::of(cwd).map(|repo| repo.top).filter(|top| !crate::config::is_home_or_above(top)).unwrap_or_else(|| cwd.to_path_buf())
}

/// Programs that act through something a copy of files does not hold.
const THROUGH_OTHERS: &[&str] = &[
    "docker", "docker-compose", "podman", "kubectl", "oc", "helm", "psql", "createdb", "dropdb", "pg_restore", "mysql", "mysqladmin", "mariadb", "redis-cli", "mongosh", "mongo", "mongorestore", "sqlcmd", "kill", "ssh", "scp", "sftp",
];

/// Why a copy of `root` would not stand in for what `command` does, as far
/// as that is known before it runs.
fn goes_elsewhere(command: &str, cwd: &Path, root: &Path) -> Option<String> {
    let advice = "A copy of the folder does not stand in for that: it would happen for real. Rehearse the rest without it, or look for the program's own way to try it (many have a dry run).";
    let real = crate::security::paths::resolve_real(root);
    let inside = |path: &Path| path.starts_with(root) || path.starts_with(&real);
    if let Some(effect) = crate::permissions::external_effect("Bash", &json!({"command": command}), cwd, &inside) {
        return Some(format!("the command {effect}. {advice}"));
    }
    let readable = meccha_sys::shell::readable(command);
    for step in &crate::shell::reach::reach(readable.as_deref().unwrap_or(command), cwd).steps {
        let program = step.program.trim_end_matches(".exe");
        let other = THROUGH_OTHERS.contains(&program) || crate::permissions::acts_on_the_machine(program) && !matches!(program, "cmd" | "powershell" | "pwsh");
        if other {
            return Some(format!("`{program}` acts on this computer or through another program, not only on files here. {advice}"));
        }
    }
    written_outside(command, cwd, root).map(|place| format!("it writes to {}, outside the folder that is copied ({}). {advice}", meccha_sys::path::shown(place), meccha_sys::path::shown(root)))
}

/// A place outside `root` that `command` says it changes.
fn written_outside(command: &str, cwd: &Path, root: &Path) -> Option<PathBuf> {
    let real = crate::security::paths::resolve_real(root);
    let devices = [PathBuf::from("/dev"), meccha_sys::path::native("/dev/x").parent().map(PathBuf::from).unwrap_or_default()];
    let outside = |path: &PathBuf| !path.starts_with(root) && !path.starts_with(&real) && !devices.iter().any(|d| path.starts_with(d)) && !path.file_name().is_some_and(|n| n.eq_ignore_ascii_case("nul"));
    let readable = meccha_sys::shell::readable(command);
    crate::shell::reach::reach(readable.as_deref().unwrap_or(command), cwd).steps.iter().find_map(|step| {
        let places = step.touches().into_iter().filter(|(act, _)| *act != Act::Read).flat_map(|(_, place)| {
            let sure = place.sure;
            place.paths.into_iter().chain(place.contents).map(move |path| (sure, path))
        });
        // What only looks like a path in a program's text may be none.
        let there = |path: &PathBuf| path.exists() || path.parent().is_some_and(|dir| dir.parent().is_some() && dir.exists());
        let named = places.into_iter().find(|(sure, path)| outside(path) && (*sure || there(path))).map(|(_, path)| path);
        // Any other program works in the folder it is started in.
        named.or_else(|| {
            let reads = step.program.is_empty() || step.certain().is_some_and(|words| crate::shell::is_read_only(&crate::shell::quoted(&words)));
            step.dirs.paths.iter().filter(|_| !reads).find(|dir| outside(dir)).cloned()
        })
    })
}

/// The sandbox that holds a rehearsal inside its copy, where there is one.
fn confined(ctx: &ToolContext, copy: &Twin) -> Option<Policy> {
    // A test of the library is not the program that applies it.
    if cfg!(all(test, target_os = "linux")) {
        return None;
    }
    let chosen = ctx.permissions.sandbox().map(|policy| match policy.backend {
        sandbox::Backend::Bwrap(_) => "bwrap",
        sandbox::Backend::Landlock { .. } => "landlock",
        sandbox::Backend::Seatbelt => "seatbelt",
    });
    let settings = SandboxSettings { mode: Some("workspace-write".into()), network: Some("off".into()), backend: chosen.map(String::from), ..Default::default() };
    match sandbox::resolve(&settings, &copy.work, &[]) {
        Resolved::Active(mut policy) => {
            policy.writable = vec![copy.work.clone(), copy.temp.clone()];
            Some(policy)
        }
        _ => None,
    }
}

/// Run `there` (the command as the copy has it) and wait for its end.
async fn perform(ctx: &ToolContext, input: &Value, command: &str, there: &str, cwd: &Path, copy: &Twin, policy: Option<&Policy>) -> Result<ToolOutcome, String> {
    let argv = {
        let now = ctx.runtime.now();
        let own: Vec<&Path> = now.plugins.iter().filter_map(|p| p.bin.as_deref()).collect();
        meccha_sys::shell::run(&format!("{}{there}", meccha_sys::shell::also_on_path(&own)))
    };
    let mut wrapped = sandbox::wrap(policy, &argv, Tty::No, None);
    crate::scope::fence::around(ctx, Some(command), &mut wrapped);
    let files = ["stdout", "stderr"].map(|name| copy.top.join(name));
    let open = |path: &PathBuf| std::fs::File::create(path).map_err(|e| format!("no place for its output: {e}"));
    let (stdout, stderr) = (open(&files[0])?, open(&files[1])?);
    let mut run = tokio::process::Command::new(&wrapped.program);
    run.args(&wrapped.args)
        .envs(wrapped.env.iter().cloned())
        .current_dir(cwd)
        .env("MECCHA", "1")
        .env("MECCHA_SESSION_ID", &ctx.session_id)
        .envs([crate::security::daemon_guard::rights(&ctx.session_id, ctx.permissions.current_mode())])
        .envs(crate::security::shell_env(command, &ctx.cwd))
        .envs(super::stops::env(ctx, command))
        .envs(["TMPDIR", "TMP", "TEMP"].map(|name| (name, &copy.temp)))
        // Git goes no further up than the copy, where somebody else's is.
        .env("GIT_CEILING_DIRECTORIES", &copy.top)
        .env_remove("OLDPWD")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::from(stdout))
        .stderr(std::process::Stdio::from(stderr))
        .kill_on_drop(true);
    for name in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_COMMON_DIR", "GIT_OBJECT_DIRECTORY"] {
        run.env_remove(name);
    }
    if policy.is_none() {
        // Nothing closes the network here. Git and whatever goes by the
        // usual settings stay away from it at least.
        run.env("GIT_ALLOW_PROTOCOL", "none");
        run.envs(["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "http_proxy", "https_proxy", "all_proxy"].map(|name| (name, "http://127.0.0.1:9")));
        run.envs([("NO_PROXY", ""), ("no_proxy", "")]);
    }
    let mut child = run.spawn_group().map_err(|e| format!("{} could not be started: {e}", meccha_sys::shell::name()))?;
    let pid = child.id();
    // What it leaves running would go on in a copy that is thrown away.
    let mut group = GroupGuard::new(pid);
    let given = shell::timeout_in_ms(input.get("timeout").and_then(Value::as_u64).unwrap_or(120_000)).clamp(1_000, 3_600_000);
    let ended = tokio::time::timeout(Duration::from_millis(given), child.wait()).await;
    if let (Ok(_), Some(pid)) = (&ended, pid) {
        shell::forget_group(pid as i32);
        group.finished = !meccha_sys::proc::group_alive(pid as i32);
    }
    drop(group);
    let mut kept = Vec::new();
    let mut texts = Vec::new();
    for (name, path) in ["stdout", "stderr"].into_iter().zip(&files) {
        let (text, cut) = shell::read_bounded(path);
        texts.push(text);
        if cut {
            let to = ctx.session_dir.join("tool-output").join(format!("rehearse-{}.{name}", uuid::Uuid::new_v4().simple()));
            let _ = std::fs::create_dir_all(to.parent().unwrap_or(Path::new(".")));
            if let Ok(bytes) = std::fs::copy(path, &to) {
                kept.push(KeptStream { name, path: to, bytes });
            }
        }
    }
    let code = match &ended {
        Ok(Ok(status)) => status.code(),
        Ok(Err(why)) => return Err(format!("it could not be waited for: {why}")),
        Err(_) => None,
    };
    let mut out = shell::format_process_output(ctx, command, &texts[0], &texts[1], code, &kept);
    if ended.is_err() {
        let _ = child.start_kill();
        let _ = child.wait().await;
        out.output = format!("It was stopped after {} seconds (timeout), so this is not all it does.\n\n{}", given / 1000, out.output);
    }
    Ok(out)
}

/// A file or link of the copy as it was before the command.
struct Was {
    len: u64,
    modified: Option<SystemTime>,
    mode: Option<u32>,
    link: Option<PathBuf>,
}

impl Was {
    fn of(path: &Path, meta: &Metadata) -> Was {
        let link = meta.is_symlink().then(|| std::fs::read_link(path).unwrap_or_default());
        Was { len: meta.len(), modified: meta.modified().ok(), mode: meccha_sys::fs::mode(path).filter(|_| link.is_none()), link }
    }

    fn is(&self, other: &Was) -> bool {
        self.link == other.link && self.mode == other.mode && (self.link.is_some() || self.len == other.len && self.modified == other.modified)
    }
}

/// What lies in a folder, by path from it.
#[derive(Default)]
struct Listed {
    files: BTreeMap<PathBuf, Was>,
    dirs: HashSet<PathBuf>,
}

fn listed(work: &Path) -> Listed {
    let mut out = Listed::default();
    let own_git = work.join(".git");
    for entry in walkdir::WalkDir::new(work).min_depth(1).into_iter().filter_entry(|e| e.path() != own_git).flatten() {
        let Ok(rel) = entry.path().strip_prefix(work).map(PathBuf::from) else { continue };
        if entry.file_type().is_dir() {
            out.dirs.insert(rel);
        } else if let Ok(meta) = entry.path().symlink_metadata() {
            out.files.insert(rel, Was::of(entry.path(), &meta));
        }
    }
    out
}

/// A copy of a folder, which goes when this does.
struct Twin {
    /// Holds the copy itself, its own temporary folder and the output.
    top: PathBuf,
    work: PathBuf,
    temp: PathBuf,
    before: Listed,
    repo: Option<(git::Repo, git::State, String)>,
    left_out: Vec<String>,
    files: usize,
    bytes: u64,
    took: Duration,
}

impl Drop for Twin {
    fn drop(&mut self) {
        let top = std::mem::take(&mut self.top);
        std::thread::spawn(move || throw_away(&top));
    }
}

/// Copies of a Meccha that ended in the middle of one.
fn clear_old(base: &Path) {
    let old = |e: &std::fs::DirEntry| e.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|age| age > Duration::from_secs(24 * 3600)));
    let left: Vec<PathBuf> = std::fs::read_dir(base).into_iter().flatten().flatten().filter(|e| e.file_name().to_string_lossy().starts_with("rehearse-") && old(e)).map(|e| e.path()).collect();
    if !left.is_empty() {
        std::thread::spawn(move || left.iter().for_each(|top| throw_away(top)));
    }
}

fn throw_away(top: &Path) {
    for _ in 0..20 {
        if meccha_sys::fs::remove_dir_all(top).is_ok() || !top.exists() {
            return;
        }
        // Folders nobody may write in, or a program that is just ending.
        #[cfg(unix)]
        for dir in walkdir::WalkDir::new(top).into_iter().flatten().filter(|e| e.file_type().is_dir()) {
            use std::os::unix::fs::PermissionsExt as _;
            let _ = std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700));
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// Is `path` git's own folder of some repository?
fn is_git(path: &Path) -> bool {
    path.file_name().is_some_and(|n| n == ".git") && path.join("HEAD").is_file() && path.join("objects").is_dir()
}

impl Twin {
    fn of(ctx: &ToolContext, root: &Path, patience: Duration) -> Result<Twin, String> {
        let began = Instant::now();
        let here = ctx.session_dir.join("rehearse");
        // Programs on Windows still stumble over long paths.
        let base = if cfg!(windows) || here.starts_with(root) { std::env::temp_dir() } else { here };
        let top = base.join(format!("rehearse-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]));
        let text = |e: std::io::Error| format!("no copy could be made: {e}");
        std::fs::create_dir_all(&base).map_err(text)?;
        clear_old(&base);
        let made = if cfg!(windows) { std::fs::create_dir(&top) } else { meccha_sys::fs::mkdir_private(&top) };
        made.map_err(text)?;
        let top = meccha_sys::path::canonicalize(&top).map_err(text)?;
        let mut copy = Twin { work: top.join("copy"), temp: top.join("temp"), top, before: Listed::default(), repo: None, left_out: Vec::new(), files: 0, bytes: 0, took: Duration::ZERO };
        for dir in [&copy.work, &copy.temp] {
            std::fs::create_dir(dir).map_err(text)?;
        }
        let gits = copy.fill(ctx, root, began, patience)?;
        for rel in &gits {
            lend_objects(&root.join(rel).join("objects"), &copy.work.join(rel)).map_err(text)?;
        }
        copy.give_git(root).map_err(text)?;
        copy.repo = git::Repo::of(&copy.work).filter(|repo| repo.top == copy.work).and_then(|repo| {
            let state = git::State::read(&repo)?;
            let staged = repo.staged_now();
            Some((repo, state, staged))
        });
        copy.before = listed(&copy.work);
        copy.took = began.elapsed();
        Ok(copy)
    }

    /// Copy what is in `root`; returns git's folders in it, whose objects
    /// were passed over.
    fn fill(&mut self, ctx: &ToolContext, root: &Path, began: Instant, patience: Duration) -> Result<Vec<PathBuf>, String> {
        let until = began + patience;
        let (mut files, mut gits, mut private): (Vec<(PathBuf, Metadata)>, Vec<PathBuf>, Vec<String>) = Default::default();
        let (session, config, top) = (ctx.session_dir.clone(), ctx.config_dir.clone(), self.top.clone());
        let skipped = |path: &Path| {
            path == session || path == config || path == top
                || path.ends_with(".meccha/worktrees")
                || path.file_name().is_some_and(|n| n == "objects") && path.parent().is_some_and(is_git)
                || path == root.join(".git") && path.is_file()
        };
        let (mut all, mut unread) = (true, Vec::new());
        for entry in walkdir::WalkDir::new(root).min_depth(1).into_iter().filter_entry(|e| !skipped(e.path())) {
            if Instant::now() > until {
                all = false;
                break;
            }
            let entry = match entry {
                Ok(entry) => entry,
                Err(why) => {
                    unread.extend(why.path().map(|path| path.strip_prefix(root).unwrap_or(path).display().to_string()));
                    continue;
                }
            };
            let (path, rel) = (entry.path(), entry.path().strip_prefix(root).unwrap_or(entry.path()).to_path_buf());
            if entry.file_type().is_dir() {
                std::fs::create_dir_all(self.work.join(&rel)).map_err(|e| format!("no copy could be made: {e}"))?;
                if is_git(path) {
                    gits.push(rel);
                }
                continue;
            }
            // A lock in git's folder is somebody's work of this moment.
            if path.extension().is_some_and(|e| e == "lock") && gits.iter().any(|git| rel.starts_with(git)) {
                continue;
            }
            if crate::security::egress::private_place(&path.to_string_lossy()) {
                private.push(rel.display().to_string());
                continue;
            }
            if let Ok(meta) = entry.metadata().or_else(|_| path.symlink_metadata().map_err(|e| e.to_string())) {
                if meta.is_file() || meta.is_symlink() {
                    self.bytes += meta.len();
                    files.push((rel, meta));
                }
            }
        }
        self.files = files.len();
        let (next, done, stop, full) = (AtomicUsize::new(0), AtomicU64::new(0), AtomicBool::new(!all), AtomicBool::new(false));
        let failed: std::sync::Mutex<Vec<String>> = Default::default();
        let late = || stop.load(Ordering::Relaxed) || Instant::now() > until;
        let hands = std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(2, 8);
        std::thread::scope(|scope| {
            for _ in 0..hands {
                scope.spawn(|| loop {
                    let at = next.fetch_add(1, Ordering::Relaxed);
                    let Some((rel, meta)) = files.get(at) else { return };
                    if late() {
                        stop.store(true, Ordering::Relaxed);
                        return;
                    }
                    if (at % 64 == 0 || meta.len() > PART / 4) && meccha_sys::fs::free_bytes(&self.work).is_some_and(|free| free < meta.len().saturating_add(KEEP_FREE)) {
                        full.store(true, Ordering::Relaxed);
                        stop.store(true, Ordering::Relaxed);
                        return;
                    }
                    match copy_one(&root.join(rel), &self.work.join(rel), meta, root, &self.work, &late) {
                        Ok(true) => {
                            done.fetch_add(meta.len(), Ordering::Relaxed);
                        }
                        Ok(false) => stop.store(true, Ordering::Relaxed),
                        // Deleted since it was listed.
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                        Err(e) => failed.lock().unwrap_or_else(|p| p.into_inner()).push(format!("{} ({e})", rel.display())),
                    }
                });
            }
        });
        if full.load(Ordering::Relaxed) {
            return Err(format!("there is not enough room on the disk for a copy ({} in {} files).", rewind::size(self.bytes), super::thousands(self.files)));
        }
        if stop.load(Ordering::Relaxed) {
            let copied = done.load(Ordering::Relaxed);
            let size = format!("{}{} in {}{} files", if all { "" } else { "more than " }, rewind::size(self.bytes), if all { "" } else { "more than " }, super::thousands(self.files));
            let rest = (all && copied > 0).then(|| format!(", about {} seconds in all at this pace", (self.bytes as f64 / copied as f64 * patience.as_secs_f64()).ceil() as u64)).unwrap_or_default();
            return Err(format!(
                "this folder is too large to copy quickly: it holds {size}, and after {} seconds {} of that were copied{rest}. Give copy_seconds to wait longer.",
                patience.as_secs(),
                rewind::size(copied)
            ));
        }
        if !private.is_empty() {
            self.left_out.push(format!("keys, passwords and browser data, which are never copied: {}", some(&private)));
        }
        let failed = [unread, failed.into_inner().unwrap_or_default()].concat();
        if !failed.is_empty() {
            self.left_out.push(format!("could not be read: {}", some(&failed)));
        }
        Ok(gits)
    }

    /// Make the copy a repository of its own: nothing git does in it may
    /// reach the real one.
    fn give_git(&self, root: &Path) -> std::io::Result<()> {
        let dot_git = self.work.join(".git");
        // A worktree or submodule: its `.git` is only a line that leads to
        // the real one. What it shares and what is its own come together.
        if let Some(repo) = git::Repo::of(root).filter(|repo| repo.top == root && root.join(".git").is_file()) {
            let not = |path: &Path| ["objects", "worktrees"].iter().any(|n| path == repo.common.join(n)) || path.extension().is_some_and(|e| e == "lock");
            for (from, own) in [(&repo.common, false), (&repo.dir, true)] {
                for entry in walkdir::WalkDir::new(from).into_iter().filter_entry(|e| !not(e.path())).flatten() {
                    let rel = entry.path().strip_prefix(from).unwrap_or(entry.path());
                    if entry.file_type().is_dir() {
                        std::fs::create_dir_all(dot_git.join(rel))?;
                    } else if entry.file_type().is_file() && !(own && ["commondir", "gitdir", "locked"].iter().any(|n| rel == Path::new(n))) {
                        std::fs::copy(entry.path(), dot_git.join(rel))?;
                    }
                }
                if repo.common == repo.dir {
                    break;
                }
            }
            if !repo.dir.join("index").exists() {
                let _ = std::fs::remove_file(dot_git.join("index"));
            }
            lend_objects(&repo.common.join("objects"), &dot_git)?;
            // A submodule's settings say where its files are: the real ones.
            let config = dot_git.join("config");
            let text = std::fs::read_to_string(&config)?;
            let kept: Vec<&str> = text.lines().filter(|l| !l.split_once('=').is_some_and(|(key, _)| key.trim().eq_ignore_ascii_case("worktree"))).collect();
            std::fs::write(&config, kept.join("\n") + "\n")?;
        }
        // The files are other ones with the same time and size: git need not
        // read them all again.
        let config = dot_git.join("config");
        if let Ok(text) = std::fs::read_to_string(&config) {
            std::fs::write(&config, text + "\n[core]\n\tcheckStat = minimal\n\ttrustctime = false\n")?;
        }
        // Worktrees point to folders, mostly by their whole path. One that
        // leads out of the copy goes: git would change it for real.
        let real = meccha_sys::path::canonicalize(root)?;
        let moved = |text: &str, holder: &Path| {
            let to = git::leads(holder, text.trim());
            let rel = [root, real.as_path(), self.work.as_path()].iter().find_map(|top| to.strip_prefix(top).ok().map(PathBuf::from))?;
            Some(meccha_sys::path::shown(self.work.join(rel)).replace('\\', "/"))
        };
        for entry in std::fs::read_dir(dot_git.join("worktrees")).into_iter().flatten().flatten() {
            let line = entry.path().join("gitdir");
            match std::fs::read_to_string(&line).ok().and_then(|text| moved(&text, &entry.path())) {
                Some(to) => std::fs::write(&line, to + "\n")?,
                None => std::fs::remove_dir_all(entry.path())?,
            }
        }
        for entry in walkdir::WalkDir::new(&self.work).min_depth(2).into_iter().filter_entry(|e| e.path() != dot_git).flatten().filter(|e| e.file_name() == ".git" && e.file_type().is_file()) {
            let Some(text) = std::fs::read_to_string(entry.path()).ok().and_then(|text| text.trim().strip_prefix("gitdir:").map(|to| to.trim().to_string())) else { continue };
            match moved(&text, entry.path().parent().unwrap_or(&self.work)) {
                Some(to) => std::fs::write(entry.path(), format!("gitdir: {to}\n"))?,
                None => std::fs::remove_file(entry.path())?,
            }
        }
        Ok(())
    }

    /// `text` with the copy's path where it names `root`.
    fn put_in(&self, text: &str, root: &Path) -> String {
        let real = meccha_sys::path::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
        let text = renamed(text, root, &self.work);
        if real == root { text } else { renamed(&text, &real, &self.work) }
    }

    /// The other way round, for what the command printed.
    fn take_out(&self, text: &str, root: &Path) -> String {
        renamed(text, &self.work, root)
    }

    /// What is different from before the command, in words.
    fn changes(&self, ctx: &ToolContext, root: &Path) -> String {
        let now = listed(&self.work);
        let sized = |from: &Listed, other: &Listed| -> Vec<(PathBuf, u64)> { from.files.iter().filter(|(path, _)| !other.files.contains_key(*path)).map(|(path, was)| (path.clone(), was.len)).collect() };
        let only = |from: &Listed, other: &Listed| -> HashSet<PathBuf> { from.dirs.difference(&other.dirs).cloned().collect() };
        let (deleted, created) = (sized(&self.before, &now), sized(&now, &self.before));
        let mut diffs = String::new();
        let mut changed: Vec<String> = Vec::new();
        for (path, was) in &self.before.files {
            let Some(is) = now.files.get(path).filter(|is| !was.is(is)) else { continue };
            let what = match (&was.link, &is.link) {
                (Some(_), Some(to)) => format!("link, now to {}", to.display()),
                (None, None) => {
                    let (old, new) = (root.join(path), self.work.join(path));
                    let small = was.len.max(is.len) <= TEXT;
                    let (a, b) = if small { (std::fs::read(&old).unwrap_or_default(), std::fs::read(&new).unwrap_or_default()) } else { Default::default() };
                    let rights = (was.mode != is.mode).then(|| format!("permissions {:o} instead of {:o}", is.mode.unwrap_or(0) & 0o7777, was.mode.unwrap_or(0) & 0o7777));
                    if small && a == b {
                        // Written anew with what was in it.
                        let Some(rights) = rights else { continue };
                        rights
                    } else if !small || a.contains(&0) || b.contains(&0) {
                        format!("{}, was {}", rewind::size(is.len), rewind::size(was.len))
                    } else {
                        let (a, b) = (String::from_utf8_lossy(&a), String::from_utf8_lossy(&b));
                        let (more, less) = crate::code::change_counts(&a, &b);
                        if diffs.len() < DIFFS {
                            diffs.push_str(&format!("\n\n{}\n{}", path.display(), crate::code::unified_diff(&a, &b, (DIFFS - diffs.len()).max(400))));
                        }
                        format!("+{more} −{less}")
                    }
                }
                _ => "a link instead of a file, or the other way round".to_string(),
            };
            changed.push(format!("{} ({what})", path.display()));
        }
        let mut out = Vec::new();
        let mut cut = false;
        for (title, rows, count) in [
            ("Deleted", grouped(&deleted, &only(&self.before, &now)), deleted.len()),
            ("Changed", changed, 0),
            ("Created", grouped(&created, &only(&now, &self.before)), created.len()),
        ] {
            if rows.is_empty() {
                continue;
            }
            let count = count.max(rows.len());
            let more = rows.len().saturating_sub(SHOWN);
            cut |= more > 0 || count > rows.len();
            out.push(format!("{title} ({}):\n  {}{}", super::thousands(count), rows[..rows.len() - more].join("\n  "), if more > 0 { format!("\n  and {more} more") } else { String::new() }));
        }
        if let Some((repo, was, staged)) = &self.repo {
            let lines = match git::State::read(repo) {
                Some(is) => {
                    let mut lines = git::told(repo, was, &is);
                    lines.extend((repo.staged_now() != *staged).then(|| "what is staged, or tracked at all, is different".to_string()));
                    lines
                }
                None => vec!["the repository is gone: all its commits, branches and stashes with it".to_string()],
            };
            if !lines.is_empty() {
                out.push(format!("In git:\n  {}", lines.join("\n  ")));
            }
        } else if self.work.join(".git").exists() {
            out.push("In git:\n  a repository is made here".to_string());
        }
        if out.is_empty() {
            out.push("It changed nothing in this folder.".to_string());
        } else {
            out.insert(0, "What it changes here:".to_string());
        }
        if cut {
            let rows = |mark: char, list: &[(PathBuf, u64)]| list.iter().map(|(path, _)| format!("{mark} {}\n", path.display())).collect::<String>();
            let whole = ctx.session_dir.join("tool-output").join(format!("rehearse-{}.txt", uuid::Uuid::new_v4().simple()));
            let changed: String = self.before.files.iter().filter(|(path, was)| now.files.get(*path).is_some_and(|is| !was.is(is))).map(|(path, _)| format!("M {}\n", path.display())).collect();
            let _ = std::fs::create_dir_all(whole.parent().unwrap_or(Path::new(".")));
            if std::fs::write(&whole, rows('D', &deleted) + &changed + &rows('A', &created)).is_ok() {
                out.push(format!("Every file by name: {}", meccha_sys::path::shown(&whole)));
            }
        }
        if !self.left_out.is_empty() {
            out.push(format!("Not in the copy, so the command did not find it: {}", self.left_out.join("; ")));
        }
        out.join("\n") + &diffs
    }
}

/// Files by the topmost folder that came or went with them.
fn grouped(files: &[(PathBuf, u64)], dirs: &HashSet<PathBuf>) -> Vec<String> {
    let top = |path: &Path| path.ancestors().skip(1).filter(|dir| dirs.contains(*dir)).last().map(PathBuf::from);
    let mut folders: BTreeMap<PathBuf, (usize, u64)> = dirs.iter().filter(|dir| top(dir).is_none()).map(|dir| (dir.clone(), (0, 0))).collect();
    let mut out = Vec::new();
    for (path, len) in files {
        let folder = top(path).unwrap_or_default();
        if let Some((count, bytes)) = folders.get_mut(&folder) {
            *count += 1;
            *bytes += len;
        } else {
            out.push(format!("{} ({})", path.display(), rewind::size(*len)));
        }
    }
    let of = |(dir, (count, bytes)): (PathBuf, (usize, u64))| match count {
        0 => format!("{}{} (empty folder)", dir.display(), std::path::MAIN_SEPARATOR),
        _ => format!("{}{} (the folder, with {} file{}, {})", dir.display(), std::path::MAIN_SEPARATOR, super::thousands(count), if count == 1 { "" } else { "s" }, rewind::size(bytes)),
    };
    folders.into_iter().map(of).chain(out).collect()
}

fn some(names: &[String]) -> String {
    let more = names.len().saturating_sub(8);
    format!("{}{}", names[..names.len() - more].join(", "), if more > 0 { format!(" and {more} more") } else { String::new() })
}

/// Let the repository in `dot_git` read the commits in `objects`.
fn lend_objects(objects: &Path, dot_git: &Path) -> std::io::Result<()> {
    for dir in ["info", "pack"] {
        std::fs::create_dir_all(dot_git.join("objects").join(dir))?;
    }
    let real = meccha_sys::path::canonicalize(objects)?;
    std::fs::write(dot_git.join("objects/info/alternates"), meccha_sys::path::shown(real).replace('\\', "/") + "\n")
}

/// `false`: the time was over in the middle of it.
fn copy_one(from: &Path, to: &Path, meta: &Metadata, root: &Path, work: &Path, late: &dyn Fn() -> bool) -> std::io::Result<bool> {
    if meta.is_symlink() {
        let target = std::fs::read_link(from)?;
        // A link by its whole path would lead back to the real folder.
        let target = target.strip_prefix(root).map(|rel| work.join(rel)).unwrap_or(target);
        return meccha_sys::fs::symlink(target, to).map(|_| true);
    }
    #[cfg(target_os = "linux")]
    if meta.len() > PART {
        if !rewind::clone_file(from, to) {
            let (source, mut target) = (std::fs::File::open(from)?, std::fs::File::create(to)?);
            while std::io::copy(&mut std::io::Read::take(&source, PART), &mut target)? > 0 {
                if late() {
                    return Ok(false);
                }
            }
        }
        std::fs::set_permissions(to, meta.permissions())?;
        let _ = std::fs::File::open(to).and_then(|file| file.set_modified(meta.modified()?));
        return Ok(true);
    }
    let _ = late;
    // The system's own copy: it shares blocks where the disk can.
    std::fs::copy(from, to)?;
    // Programs go by the time (`make`); elsewhere the copy has it already.
    #[cfg(unix)]
    let _ = std::fs::File::open(to).and_then(|file| file.set_modified(meta.modified()?));
    Ok(true)
}

/// The ways a folder is written in a command.
fn spellings(dir: &Path) -> Vec<String> {
    let plain = meccha_sys::path::shown(dir);
    let slashes = plain.replace('\\', "/");
    let mut out = vec![plain, slashes.clone()];
    if let (true, Some((drive, rest))) = (cfg!(windows), slashes.split_once(":/")) {
        out.push(format!("/{}/{rest}", drive.to_ascii_lowercase()));
    }
    if cfg!(windows) {
        out.insert(0, out[0].replace('\\', "\\\\"));
    }
    out
}

/// `text` with `to` in the place of `from`, in whichever way it is written
/// there. A longer name that begins the same is another folder.
fn renamed(text: &str, from: &Path, to: &Path) -> String {
    let mut text = text.to_string();
    for (old, new) in spellings(from).iter().zip(spellings(to)) {
        // Windows does not tell capitals apart.
        let (hay, needle) = if cfg!(windows) { (text.to_ascii_lowercase(), old.to_ascii_lowercase()) } else { (text.clone(), old.clone()) };
        if needle == new || needle.is_empty() {
            continue;
        }
        let part_of_name = |c: char| c.is_alphanumeric() || matches!(c, '_' | '-' | '.');
        let (mut out, mut last) = (String::new(), 0);
        for (at, _) in hay.match_indices(&needle) {
            let end = at + needle.len();
            let ends = match hay[end..].chars().next() {
                // `/work/app.` at the end of a sentence, not `/work/app.old`.
                Some('.') => !hay[end + 1..].chars().next().is_some_and(part_of_name),
                next => !next.is_some_and(part_of_name),
            };
            let begins = hay[..at].ends_with("//") || !hay[..at].chars().next_back().is_some_and(|c| part_of_name(c) || matches!(c, '/' | '\\'));
            if begins && ends && at >= last {
                out.push_str(&text[last..at]);
                out.push_str(&new);
                last = end;
            }
        }
        out.push_str(&text[last..]);
        text = out;
    }
    text
}

#[cfg(test)]
#[path = "rehearse_tests.rs"]
mod tests;
