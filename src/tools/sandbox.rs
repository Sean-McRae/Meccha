//! An OS sandbox for the commands agents run (Bash, Terminal, Repl).
//!
//! Opt-in (`"sandbox": {"mode": "workspace-write"}` in settings.json). A
//! sandboxed command can read everything but write only the workspace, the
//! temp and scratch directories, toolchain caches and `allowWrite`; its
//! network is on, off, or limited to `allowHosts` through a local proxy.
//!
//! Backends, first available wins:
//! 1. `bwrap` (bubblewrap) on PATH: a read-only bind of `/` with the
//!    writable directories bound over it, and `--unshare-net` for network
//!    off.
//! 2. Landlock (Linux 5.13+) applied by a fresh `meccha __sandbox` process
//!    just before it execs the command: filesystem write rules, and with
//!    ABI 4+ TCP connect rules; plus a seccomp filter that refuses mount,
//!    kexec, module loading and (network off) internet sockets.
//!    Single files in a writable folder are held with read-only mounts in a
//!    mount namespace of the command's own (see [`held`]).
//! 3. macOS: `sandbox-exec` with a generated profile.
//!
//! Without any of them the sandbox reports itself unavailable and commands
//! run as before, under the usual permission prompts.
//!
//! The permission modes keep their meaning: a sandboxed command whose
//! sandbox already enforces what the mode allows without asking (read-only
//! in default mode, workspace writes in accept-edits) runs without a
//! prompt, provided its network is not fully open. `sandbox: false` on a
//! call runs it outside the sandbox, under the normal prompt.

pub(crate) mod held;

use crate::config::PermissionMode;
use crate::provider::ToolDef;
use crate::scope::fence::Rules;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// `"sandbox": {…}` in settings.json.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SandboxSettings {
    /// `off` (default), `read-only` or `workspace-write`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    /// `off` (default when sandboxed), `on` or `allowlist`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network: Option<String>,
    /// Extra writable paths.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allow_write: Vec<String>,
    /// Hosts reachable in `allowlist` mode (`example.com`, `*.example.com`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allow_hosts: Vec<String>,
    /// `auto` (default), `bwrap`, `landlock` or `seatbelt`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend: Option<String>,
    /// Sandboxed commands skip the prompt where the sandbox enforces what
    /// the permission mode allows anyway (default true).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_allow: Option<bool>,
}

impl SandboxSettings {
    pub fn merge(&mut self, other: SandboxSettings) {
        if other.mode.is_some() {
            self.mode = other.mode;
        }
        if other.network.is_some() {
            self.network = other.network;
        }
        if other.backend.is_some() {
            self.backend = other.backend;
        }
        if other.auto_allow.is_some() {
            self.auto_allow = other.auto_allow;
        }
        self.allow_write.extend(other.allow_write);
        self.allow_hosts.extend(other.allow_hosts);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Level {
    ReadOnly,
    WorkspaceWrite,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Net {
    On,
    Off,
    Allowlist,
    /// The target of a test the person agreed to and nothing else: the
    /// scope's fence around the sandbox sees to it.
    Target,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Backend {
    Bwrap(PathBuf),
    Landlock { abi: i32 },
    Seatbelt,
}

/// The sandbox commands run in, resolved once per session.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Policy {
    pub level: Level,
    pub network: Net,
    pub writable: Vec<PathBuf>,
    pub hosts: Vec<String>,
    pub backend: Backend,
    pub auto_allow: bool,
    /// The allowlist proxy's port, once started (allowlist only).
    #[serde(default)]
    pub proxy_port: Option<u16>,
    /// Read-only although what holds them is writable (see [`held`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub held: Vec<PathBuf>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pinned: Vec<PathBuf>,
    /// The helper gives the command shared memory of its own.
    #[serde(default)]
    pub own_shm: bool,
    /// Put in the place of `/etc/hosts`: a name that is tested leads where
    /// it did when that was agreed, and no other can be looked up.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub names: Option<PathBuf>,
}

/// How [`Net::Target`] reads in a label.
const TARGET_ONLY: &str = "net target only";

impl Policy {
    /// As sandbox mode needs it: it always contains the network, and what it
    /// contains runs without a question.
    pub fn enforced(mut self) -> Self {
        self.auto_allow = true;
        if self.network == Net::On {
            self.network = Net::Off;
        }
        self
    }

    /// `workspace-write · net off · landlock`
    pub fn label(&self) -> String {
        let level = match self.level {
            Level::ReadOnly => "read-only",
            Level::WorkspaceWrite => "workspace-write",
        };
        let net = match self.network {
            Net::On => "net on".to_string(),
            Net::Off => "net off".to_string(),
            Net::Target => TARGET_ONLY.to_string(),
            Net::Allowlist => {
                let enforced = match self.backend {
                    Backend::Landlock { abi } => abi >= 4,
                    _ => false,
                };
                if enforced { "net allowlist".to_string() } else { "net allowlist (proxy only, not enforced)".to_string() }
            }
        };
        let backend = match &self.backend {
            Backend::Bwrap(_) => "bwrap",
            Backend::Landlock { .. } => "landlock",
            Backend::Seatbelt => "seatbelt",
        };
        format!("{level} · {net} · {backend}")
    }
}

/// What resolving the settings came to: a policy, off, or asked for but
/// unavailable here (with why).
#[derive(Clone, Debug, PartialEq)]
pub enum Resolved {
    Off,
    Active(Policy),
    Unavailable(String),
}

/// Directories toolchains write caches to, kept writable (when present).
fn cache_dirs() -> Vec<PathBuf> {
    let Some(home) = dirs::home_dir() else { return Vec::new() };
    let mut out: Vec<PathBuf> = [".cache", ".cargo/registry", ".cargo/git", ".npm", ".m2", ".gradle", "go/pkg", ".local/share/uv", ".local/state"]
        .iter()
        .map(|rel| home.join(rel))
        .collect();
    for var in ["CARGO_HOME", "GOCACHE", "GOMODCACHE", "npm_config_cache", "PIP_CACHE_DIR", "UV_CACHE_DIR"] {
        if let Some(value) = std::env::var_os(var) {
            out.push(PathBuf::from(value));
        }
    }
    out
}

pub(crate) fn which(program: &str) -> Option<PathBuf> {
    meccha_sys::path::find_program(program)
}

/// The Landlock ABI version the kernel supports (0 when none).
pub fn landlock_abi() -> i32 {
    #[cfg(target_os = "linux")]
    {
        linux::abi()
    }
    #[cfg(not(target_os = "linux"))]
    {
        0
    }
}

/// Whether bwrap can actually create its namespaces here (it is often
/// installed where unprivileged user namespaces are off).
fn bwrap_works(path: &Path) -> bool {
    std::process::Command::new(path)
        .args(["--ro-bind", "/", "/", "--dev", "/dev", "--", "true"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Resolve the settings into a policy for a workspace.
pub fn resolve(settings: &SandboxSettings, cwd: &Path, extra_dirs: &[PathBuf]) -> Resolved {
    let level = match settings.mode.as_deref().map(|m| m.trim().to_ascii_lowercase()).as_deref() {
        None | Some("") | Some("off") | Some("none") | Some("false") => return Resolved::Off,
        Some("read-only") | Some("readonly") | Some("read_only") => Level::ReadOnly,
        Some("workspace-write") | Some("workspace") | Some("on") | Some("true") => Level::WorkspaceWrite,
        Some(other) => return Resolved::Unavailable(format!("unknown sandbox.mode `{other}` (use off, read-only or workspace-write)")),
    };
    let network = match settings.network.as_deref().map(|m| m.trim().to_ascii_lowercase()).as_deref() {
        None | Some("") | Some("off") | Some("none") | Some("false") => Net::Off,
        Some("on") | Some("true") | Some("all") => Net::On,
        Some("allowlist") | Some("allow-list") | Some("hosts") => Net::Allowlist,
        Some(other) => return Resolved::Unavailable(format!("unknown sandbox.network `{other}` (use on, off or allowlist)")),
    };
    let mut writable: Vec<PathBuf> = Vec::new();
    let mut add = |p: PathBuf| {
        let p = crate::config::normalize_path(&p);
        if p.exists() && !writable.contains(&p) {
            writable.push(p);
        }
    };
    for dir in meccha_sys::path::temp_dirs() {
        add(dir);
    }
    if let Some(scratch) = crate::permissions::scratch_dir() {
        add(scratch.to_path_buf());
    }
    if level == Level::WorkspaceWrite {
        add(cwd.to_path_buf());
        crate::memory::own::written(cwd).into_iter().for_each(&mut add);
        for dir in extra_dirs {
            add(dir.clone());
        }
        for dir in cache_dirs() {
            add(dir);
        }
    }
    for raw in &settings.allow_write {
        add(crate::config::resolve_user_path(raw, cwd));
    }
    let mut hosts: Vec<String> = settings.allow_hosts.iter().map(|h| h.trim().to_ascii_lowercase()).filter(|h| !h.is_empty()).collect();
    if network == Net::Allowlist {
        for local in ["localhost", "127.0.0.1", "::1"] {
            if !hosts.iter().any(|h| h == local) {
                hosts.push(local.to_string());
            }
        }
    }
    let wanted = settings.backend.as_deref().map(|b| b.trim().to_ascii_lowercase()).unwrap_or_default();
    let abi = landlock_abi();
    let bwrap = which("bwrap").filter(|p| bwrap_works(p));
    let seatbelt = cfg!(target_os = "macos") && Path::new("/usr/bin/sandbox-exec").exists();
    let backend = match wanted.as_str() {
        "bwrap" | "bubblewrap" => bwrap.map(Backend::Bwrap),
        "landlock" => (abi >= 1).then_some(Backend::Landlock { abi }),
        "seatbelt" | "sandbox-exec" => seatbelt.then_some(Backend::Seatbelt),
        _ => {
            // bwrap cannot enforce a host allowlist (its network is all or
            // nothing); Landlock 4+ can, through the proxy's port.
            if network == Net::Allowlist && abi >= 4 {
                Some(Backend::Landlock { abi })
            } else if let Some(path) = bwrap {
                Some(Backend::Bwrap(path))
            } else if abi >= 1 {
                Some(Backend::Landlock { abi })
            } else if seatbelt {
                Some(Backend::Seatbelt)
            } else {
                None
            }
        }
    };
    let Some(backend) = backend else {
        let why = if wanted.is_empty() || wanted == "auto" {
            if cfg!(target_os = "linux") {
                "neither bwrap (bubblewrap) nor Landlock is available on this system".to_string()
            } else {
                format!("no sandbox backend for {}", if cfg!(windows) { "Windows yet" } else { std::env::consts::OS })
            }
        } else {
            format!("sandbox.backend `{wanted}` is not available here")
        };
        return Resolved::Unavailable(why);
    };
    Resolved::Active(Policy { level, network, writable, hosts, backend, auto_allow: settings.auto_allow.unwrap_or(true), proxy_port: None, held: Vec::new(), pinned: Vec::new(), own_shm: false, names: None })
}

/// The sandbox of the permission mode of that name: writes in the workspace,
/// temp directories and caches, and no network. Where connections can be held
/// to the proxy they go there and are refused at once by name; a closed
/// network only looks like a bad line, which programs wait for. `None` where
/// this system has no sandbox.
pub fn for_mode(cwd: &Path, extra_dirs: &[PathBuf]) -> Option<Policy> {
    let network = if landlock_abi() >= 4 { "allowlist" } else { "off" };
    let settings = SandboxSettings { mode: Some("workspace-write".into()), network: Some(network.into()), ..Default::default() };
    match resolve(&settings, cwd, extra_dirs) {
        Resolved::Active(mut policy) => {
            policy.hosts.clear();
            Some(policy)
        }
        _ => None,
    }
}

/// What someone who asked for the sandbox mode is told where there is none.
pub const NOT_HERE: &str = "There is no sandbox on this system, so sandbox mode is not in effect: files in this folder are edited without asking, commands ask";

/// The sandbox commands of an agreed test run in without a question. Of the
/// network it has only the target. In the workspace they write only where
/// the mode accepts `edits` (what `configured` allows, if there is that):
/// who agrees to a test has said nothing about their files. `Err` says why
/// there is none here. Tried, not assumed.
pub fn for_test(configured: Option<Policy>, edits: bool, cwd: &Path, extra_dirs: &[PathBuf]) -> Result<Policy, String> {
    if !crate::scope::fence::works() {
        return Err("this system cannot watch where a command connects".into());
    }
    if configured.as_ref().is_some_and(|p| !p.auto_allow) {
        return Err("your settings have sandboxed commands ask (sandbox.autoAllow)".into());
    }
    let mode = if edits { "workspace-write" } else { "read-only" };
    let made = |backend: &str| resolve(&SandboxSettings { mode: Some(mode.into()), backend: Some(backend.into()), ..Default::default() }, cwd, extra_dirs);
    let mut why = String::new();
    for resolved in configured.filter(|_| edits).map(Resolved::Active).into_iter().chain(["auto", "landlock"].map(made)) {
        match resolved {
            Resolved::Active(policy) => {
                let policy = Policy { network: Net::Target, hosts: Vec::new(), ..policy };
                if crate::scope::fence::proved(&policy) {
                    return Ok(policy);
                }
                why = "the sandbox does not hold together with the watch over connections on this system".into();
            }
            Resolved::Unavailable(reason) if why.is_empty() => why = reason,
            _ => {}
        }
    }
    Err(why)
}

static IN_USE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether commands of the agent that is about to ask run in a sandbox, so
/// that its dialog can say when one does not.
pub fn note_in_use(on: bool) {
    IN_USE.store(on, std::sync::atomic::Ordering::SeqCst);
}

/// A call that leaves the sandbox its session's commands run in.
pub fn leaves(input: &Value) -> bool {
    IN_USE.load(std::sync::atomic::Ordering::SeqCst) && !wants_sandbox(input)
}

/// Resolve the settings and install the policy in `engine` (every agent's
/// commands then run in it). Returns what it came to, for a notice.
pub fn configure(engine: &crate::permissions::PermissionEngine, settings: &SandboxSettings, cwd: &Path, extra_dirs: &[PathBuf]) -> Resolved {
    let resolved = resolve(settings, cwd, extra_dirs);
    engine.set_sandbox(match &resolved {
        Resolved::Active(policy) => Some(policy.clone()),
        _ => None,
    });
    *LAST.lock().unwrap() = Some(resolved.clone());
    resolved
}

static LAST: Mutex<Option<Resolved>> = Mutex::new(None);

/// The status of the sandbox this process configured (for `/doctor`).
pub fn current_status() -> String {
    match LAST.lock().unwrap().as_ref() {
        Some(resolved) => status_line(resolved),
        None => status_line(&Resolved::Off),
    }
}

/// The one-line status for `/doctor` and the startup notice.
pub fn status_line(resolved: &Resolved) -> String {
    match resolved {
        Resolved::Off => "sandbox: off (set \"sandbox\": {\"mode\": \"workspace-write\"} in settings.json to turn it on)".to_string(),
        Resolved::Active(policy) => format!("sandbox: {}", policy.label()),
        Resolved::Unavailable(why) => format!("sandbox: unavailable ({why}); commands run unsandboxed and ask as usual"),
    }
}

/// Whether the sandbox lets this call run without a prompt in `mode`.
pub fn auto_allows(policy: &Policy, mode: PermissionMode, input: &Value) -> bool {
    if !policy.auto_allow || !wants_sandbox(input) || policy.network == Net::On {
        return false;
    }
    match policy.level {
        Level::ReadOnly => !matches!(mode, PermissionMode::Plan | PermissionMode::BypassPermissions),
        Level::WorkspaceWrite => mode.edits_freely(),
    }
}

/// False when the call opted out (`"sandbox": false`).
pub fn wants_sandbox(input: &Value) -> bool {
    input.get("sandbox").and_then(|v| v.as_bool()) != Some(false)
}

/// The `sandbox` parameter on Bash, offered only while a sandbox is active.
pub fn add_bash_parameter(def: &mut ToolDef) {
    if let Some(props) = def.input_schema.get_mut("properties").and_then(|p| p.as_object_mut()) {
        props.insert(
            "sandbox".to_string(),
            json!({"type": "boolean", "description": "Commands run in the OS sandbox (writes limited to the workspace, temp dirs and caches; network per settings). Set false only when the command needs more and failed in the sandbox; that run asks for approval."}),
        );
    }
    def.description.push_str(" Commands run in an OS sandbox; a write or connection it refuses fails with a permission error naming what was blocked.");
}

/// A command line ready to spawn: the program, its arguments and extra
/// environment, wrapped in the sandbox when one applies.
pub struct Wrapped {
    pub program: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    /// The policy's label when sandboxed.
    pub label: Option<String>,
}

/// A command about to run: in the agent's sandbox when one applies and the
/// call did not opt out, and behind the scope's fence.
pub struct Prepared {
    wrapped: Wrapped,
    /// The line for the shell, when nothing is around it.
    plain: Option<String>,
    /// How the workspace stood; [`held::Before::after`] is due at the end.
    pub before: Option<held::Before>,
}

pub fn prepare(ctx: &crate::tools::ToolContext, command: &str, input: &Value) -> Prepared {
    ctx.permissions.note_run(command);
    // After the shell's own start files, which set PATH anew.
    let now = ctx.runtime.now();
    let own: Vec<&Path> = now.plugins.iter().filter_map(|p| p.bin.as_deref()).collect();
    let line = format!("{}{command}", meccha_sys::shell::also_on_path(&own));
    let argv = meccha_sys::shell::run(&line);
    let (policy, held) = policy_for(ctx, command, input);
    let mounts = policy.as_ref().is_some_and(|p| p.held.len() == held.kept.len());
    let mut wrapped = wrap(policy.as_ref(), &argv, Tty::No, crate::scope::fence::rules(ctx).as_ref());
    // As walled in as ever, it only does not end with Meccha.
    if crate::tools::shell::stays(input) {
        if let Some(at) = wrapped.args.iter().take_while(|a| *a != "--").position(|a| a == "--die-with-parent") {
            wrapped.args.remove(at);
        }
    }
    if policy.as_ref().is_some_and(|p| p.network == Net::Target) {
        crate::scope::fence::close(ctx, &mut wrapped);
    } else {
        crate::scope::fence::around(ctx, Some(command), &mut wrapped);
    }
    let plain = (policy.is_none() && wrapped.program == argv[0] && wrapped.args == argv[1..]).then_some(line);
    Prepared { wrapped, plain, before: held::Before::look(&ctx.permissions.cwd, &held, mounts) }
}

impl Prepared {
    /// The command and the sandbox's label.
    pub fn command(&self) -> (tokio::process::Command, Option<String>) {
        let w = &self.wrapped;
        let mut cmd = tokio::process::Command::new(&w.program);
        cmd.args(&w.args).envs(w.env.iter().cloned());
        (cmd, w.label.clone())
    }

    /// The line for a login shell, when it runs in neither.
    pub fn plain(&self) -> Option<&str> {
        self.plain.as_deref()
    }

    /// The command as a shell line that runs it in the sandbox and behind the
    /// scope's fence, for a job another program starts; `None` when neither
    /// applies.
    pub fn shell_line(&self) -> Option<String> {
        (self.wrapped.program != meccha_sys::shell::run("")[0]).then(|| self.wrapped.shell_line())
    }
}

impl Wrapped {
    /// The same program, arguments and environment as one shell line.
    pub fn shell_line(&self) -> String {
        let quoted = |text: &str| format!("'{}'", text.replace('\'', "'\\''"));
        let env = self.env.iter().map(|(name, value)| format!("{name}={}", quoted(value)));
        env.chain(std::iter::once(quoted(&self.program))).chain(self.args.iter().map(|arg| quoted(arg))).collect::<Vec<_>>().join(" ")
    }
}

/// Wrap `argv` for the agent's sandbox (Terminal, Repl). Where a program
/// runs beside git's change of the checkout, [`held::Before::after`] is due
/// at the end.
pub fn wrap_for(ctx: &crate::tools::ToolContext, argv: &[String], input: &Value, tty: Tty) -> (Wrapped, Option<held::Before>) {
    let line = argv.iter().map(|arg| format!("'{}'", arg.replace('\'', "'\\''"))).collect::<Vec<_>>().join(" ");
    ctx.permissions.note_run(&line);
    let (policy, held) = policy_for(ctx, &line, input);
    let mounts = policy.as_ref().is_some_and(|p| p.held.len() == held.kept.len());
    let before = held.is_shared().then(|| held::Before::look(&ctx.permissions.cwd, &held, mounts)).flatten();
    let mut w = wrap(policy.as_ref(), argv, tty, crate::scope::fence::rules(ctx).as_ref());
    crate::scope::fence::around(ctx, None, &mut w);
    (w, before)
}

/// The sandbox `command` runs in, with what it may not write there.
fn policy_for(ctx: &crate::tools::ToolContext, command: &str, input: &Value) -> (Option<Policy>, held::Held) {
    let Some(mut policy) = ctx.permissions.test_sandbox(command).or_else(|| ctx.permissions.sandbox()).filter(|_| wants_sandbox(input)) else { return Default::default() };
    let landlock = matches!(policy.backend, Backend::Landlock { .. });
    policy.own_shm = landlock && can_hold();
    if policy.network == Net::Target && (!landlock || can_hold()) {
        policy.names = crate::scope::names_file(ctx);
    }
    if policy.level != Level::WorkspaceWrite {
        return (Some(policy), held::Held::default());
    }
    let held = held::of(&ctx.permissions, command);
    if held != held::Held::default() && (!matches!(policy.backend, Backend::Landlock { .. }) || can_hold()) {
        (policy.held, policy.pinned) = (held.kept.clone(), held.pinned.clone());
    }
    (Some(policy), held)
}

/// Whether the helper can hold single files here (it needs a user namespace
/// of its own, which some systems do not give to programs).
fn can_hold() -> bool {
    static CAN: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *CAN.get_or_init(|| {
        let probe = std::process::Command::new(helper_exe()).args([HELPER_ARG, "can-hold"]).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status();
        probe.is_ok_and(|status| status.success())
    })
}

/// Whether the command's TTY is shared (PTYs): bwrap then keeps the session
/// so job control works.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tty {
    No,
    Yes,
}

/// Wrap `argv` in `policy` (or not, when `policy` is None). `scope` is what
/// may be reached while something is being tried.
pub fn wrap(policy: Option<&Policy>, argv: &[String], tty: Tty, scope: Option<&Rules>) -> Wrapped {
    let Some(policy) = policy else {
        return Wrapped { program: argv[0].clone(), args: argv[1..].to_vec(), env: Vec::new(), label: None };
    };
    let mut policy = policy.clone();
    let mut env = Vec::new();
    if policy.network == Net::Allowlist {
        if let Some(port) = proxy::ensure(&policy.hosts, scope) {
            policy.proxy_port = Some(port);
            let url = format!("http://127.0.0.1:{port}");
            for key in ["HTTP_PROXY", "HTTPS_PROXY", "http_proxy", "https_proxy", "ALL_PROXY", "all_proxy"] {
                env.push((key.to_string(), url.clone()));
            }
            env.push(("NO_PROXY".to_string(), String::new()));
            env.push(("no_proxy".to_string(), String::new()));
        }
    }
    if policy.network == Net::Target {
        // No way out through a proxy either, and nothing goes to one in vain.
        for key in ["HTTP_PROXY", "HTTPS_PROXY", "http_proxy", "https_proxy", "ALL_PROXY", "all_proxy"] {
            env.push((key.to_string(), String::new()));
        }
    }
    env.push(("MECCHA_SANDBOX".to_string(), policy.label()));
    let label = Some(policy.label());
    match &policy.backend {
        Backend::Bwrap(path) => {
            let mut args: Vec<String> = vec!["--ro-bind".into(), "/".into(), "/".into(), "--dev".into(), "/dev".into(), "--proc".into(), "/proc".into()];
            for dir in &policy.writable {
                let d = dir.to_string_lossy().to_string();
                args.extend(["--bind".to_string(), d.clone(), d]);
            }
            for (how, paths) in [("--bind", &policy.pinned), ("--ro-bind", &policy.held)] {
                for path in paths {
                    let p = path.to_string_lossy().to_string();
                    args.extend([how.to_string(), p.clone(), p]);
                }
            }
            if let Some(names) = &policy.names {
                args.extend(["--ro-bind".to_string(), names.to_string_lossy().to_string(), "/etc/hosts".to_string()]);
            }
            if policy.network == Net::Off {
                args.push("--unshare-net".into());
            }
            args.push("--die-with-parent".into());
            if tty == Tty::No {
                args.push("--new-session".into());
            }
            args.push("--".into());
            args.extend(argv.iter().cloned());
            Wrapped { program: path.to_string_lossy().to_string(), args, env, label }
        }
        Backend::Landlock { .. } => {
            let exe = helper_exe();
            let mut args = vec![HELPER_ARG.to_string(), serde_json::to_string(&policy).unwrap_or_default(), "--".to_string()];
            args.extend(argv.iter().cloned());
            Wrapped { program: exe, args, env, label }
        }
        Backend::Seatbelt => {
            let mut args = vec!["-p".to_string(), seatbelt_profile(&policy)];
            args.extend(argv.iter().cloned());
            Wrapped { program: "/usr/bin/sandbox-exec".into(), args, env, label }
        }
    }
}

fn seatbelt_profile(policy: &Policy) -> String {
    let mut p = String::from("(version 1)\n(allow default)\n(deny file-write*)\n(allow file-write* (literal \"/dev/null\") (regex #\"^/dev/tty\") (regex #\"^/dev/fd/\")");
    for dir in &policy.writable {
        p.push_str(&format!(" (subpath \"{}\")", dir.to_string_lossy().replace('"', "\\\"")));
    }
    p.push_str(")\n");
    for path in &policy.held {
        p.push_str(&format!("(deny file-write* (subpath \"{}\"))\n", path.to_string_lossy().replace('"', "\\\"")));
    }
    for path in &policy.pinned {
        p.push_str(&format!("(deny file-write-unlink (literal \"{}\"))\n", path.to_string_lossy().replace('"', "\\\"")));
    }
    match policy.network {
        Net::On => {}
        Net::Off | Net::Target => p.push_str("(deny network-outbound (remote ip))\n"),
        Net::Allowlist => {
            p.push_str("(deny network-outbound (remote ip))\n");
            if let Some(port) = policy.proxy_port {
                p.push_str(&format!("(allow network-outbound (remote ip \"localhost:{port}\"))\n"));
            }
        }
    }
    p
}

pub const HELPER_ARG: &str = "__sandbox";

static HELPER_OVERRIDE: Mutex<Option<String>> = Mutex::new(None);

/// The program that applies Landlock and execs: this Meccha binary.
pub(crate) fn helper_exe() -> String {
    if let Some(path) = HELPER_OVERRIDE.lock().unwrap().clone() {
        return path;
    }
    std::env::current_exe().map(|p| p.to_string_lossy().trim_end_matches(" (deleted)").to_string()).unwrap_or_else(|_| "meccha".to_string())
}

/// Use another binary as the Landlock helper (tests run inside the test
/// harness, which is not Meccha).
pub fn set_helper_exe(path: Option<String>) {
    *HELPER_OVERRIDE.lock().unwrap() = path;
}

/// `meccha __sandbox <policy> -- program args…`: apply the policy to this
/// process, then exec the program. Called first thing in `main`; returns
/// only when the arguments are not a helper call.
pub fn maybe_run_helper() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some(crate::scope::fence::HELPER_ARG) {
        std::process::exit(crate::scope::fence::run_helper(&args[2..]));
    }
    if args.get(1).map(String::as_str) != Some(HELPER_ARG) {
        return;
    }
    let code = run_helper(&args[2..]);
    std::process::exit(code);
}

fn run_helper(args: &[String]) -> i32 {
    #[cfg(target_os = "linux")]
    if args == ["can-hold"] {
        return i32::from(!linux::can_hold());
    }
    let (Some(policy), Some(sep)) = (args.first(), args.get(1)) else {
        eprintln!("meccha sandbox: usage: meccha {HELPER_ARG} <policy-json> -- program [args…]");
        return 125;
    };
    if sep != "--" || args.len() < 3 {
        eprintln!("meccha sandbox: usage: meccha {HELPER_ARG} <policy-json> -- program [args…]");
        return 125;
    }
    let policy: Policy = match serde_json::from_str(policy) {
        Ok(p) => p,
        Err(err) => {
            eprintln!("meccha sandbox: bad policy: {err}");
            return 125;
        }
    };
    #[cfg(target_os = "linux")]
    {
        if let Err(err) = linux::apply(&policy) {
            // Never run the command unsandboxed when a sandbox was asked for.
            eprintln!("meccha sandbox: could not apply the sandbox ({err}); the command was not run");
            return 126;
        }
        use std::os::unix::process::CommandExt;
        let err = std::process::Command::new(&args[2]).args(&args[3..]).exec();
        eprintln!("meccha sandbox: {}: {err}", args[2]);
        127
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = policy;
        eprintln!("meccha sandbox: Landlock is Linux only; the command was not run");
        126
    }
}

/// A note for a sandboxed command that failed in a way the sandbox likely
/// caused, naming what to change. None when nothing points at the sandbox.
pub fn denial_hint(policy_label: &str, output: &str, since: usize) -> Option<String> {
    let lower = output.to_ascii_lowercase();
    if policy_label.contains(TARGET_ONLY) {
        return ["read-only file system", "permission denied", "not permitted", "could not resolve", "unreachable", "failed to connect", "couldn't connect", "name resolution", "name or service not known"].iter().any(|sign| lower.contains(sign)).then(|| {
            "[this command ran without a question, in the sandbox for the agreed test: it reaches only what may be tried and what you started yourself, not the web, and writes only in temp dirs, and in the workspace only where edits are accepted. If that is what failed and the command needs more, run it again with sandbox: false (asks for approval)]".to_string()
        });
    }
    let hosts = proxy::denied_since(since);
    if !hosts.is_empty() {
        return Some(format!(
            "[sandbox ({policy_label}) refused connections to {}: add the host to sandbox.allowHosts in settings.json, or rerun with sandbox: false (asks for approval)]",
            hosts.join(", ")
        ));
    }
    let fs = lower.contains("read-only file system") || lower.contains("permission denied") || lower.contains("operation not permitted");
    let net = lower.contains("could not resolve") || lower.contains("network is unreachable") || lower.contains("failed to connect") || lower.contains("couldn't connect") || lower.contains("temporary failure in name resolution");
    if !fs && !net {
        return None;
    }
    Some(format!(
        "[this command ran in the sandbox ({policy_label}): writes outside the workspace, temp dirs and caches, and network beyond what the policy allows, are refused, and so are changes to files that run by themselves (git hooks and config, editor and CI settings, MECCHA.md). If that is what failed, add the path to sandbox.allowWrite or the host to sandbox.allowHosts in settings.json, or rerun with sandbox: false (asks for approval)]"
    ))
}

/// What a line Meccha added to a sandboxed command's result says to a
/// person: `Some(None)` for the label every result carries, `None` for any
/// other line.
pub fn note_words(line: &str) -> Option<Option<String>> {
    if line.starts_with("[sandbox: ") && line.ends_with(']') {
        return Some(None);
    }
    if line.starts_with("[this command ran in the sandbox (") || line.starts_with("[this command ran without a question, in the sandbox") {
        return Some(Some("It ran in the sandbox, which may be what stopped it".to_string()));
    }
    if line.starts_with("[the sandbox keeps files that run by themselves closed: ") {
        return Some(Some("The sandbox put aside files that would run by themselves".to_string()));
    }
    let (_, rest) = line.strip_prefix("[sandbox (")?.split_once(") refused connections to ")?;
    let hosts = rest.split_once(": add the host").map(|(hosts, _)| hosts).unwrap_or(rest);
    Some(Some(format!("The sandbox refused connections to {hosts}")))
}

/// Number of proxy denials so far (pass it to [`denial_hint`] later).
pub fn denial_mark() -> usize {
    proxy::mark()
}

// ───────────────────────────── Linux: Landlock + seccomp ─────────────────────────────

#[cfg(target_os = "linux")]
mod linux {
    use super::{Level, Net, Policy};
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    const CREATE_RULESET_VERSION: u32 = 1;
    const RULE_PATH_BENEATH: u32 = 1;
    const RULE_NET_PORT: u32 = 2;

    const FS_EXECUTE: u64 = 1 << 0;
    const FS_WRITE_FILE: u64 = 1 << 1;
    const FS_READ_FILE: u64 = 1 << 2;
    const FS_REMOVE_DIR: u64 = 1 << 4;
    const FS_REMOVE_FILE: u64 = 1 << 5;
    const FS_MAKE_CHAR: u64 = 1 << 6;
    const FS_MAKE_DIR: u64 = 1 << 7;
    const FS_MAKE_REG: u64 = 1 << 8;
    const FS_MAKE_SOCK: u64 = 1 << 9;
    const FS_MAKE_FIFO: u64 = 1 << 10;
    const FS_MAKE_BLOCK: u64 = 1 << 11;
    const FS_MAKE_SYM: u64 = 1 << 12;
    const FS_REFER: u64 = 1 << 13;
    const FS_TRUNCATE: u64 = 1 << 14;
    const NET_BIND_TCP: u64 = 1 << 0;
    const NET_CONNECT_TCP: u64 = 1 << 1;

    #[repr(C)]
    struct RulesetAttr {
        handled_access_fs: u64,
        handled_access_net: u64,
    }

    #[repr(C, packed)]
    struct PathBeneathAttr {
        allowed_access: u64,
        parent_fd: i32,
    }

    #[repr(C)]
    struct NetPortAttr {
        allowed_access: u64,
        port: u64,
    }

    /// Locks and memory that processes share live here: without it no pool
    /// of worker processes starts, in any language.
    const SHM: &std::ffi::CStr = c"/dev/shm";

    pub fn abi() -> i32 {
        let v = unsafe { libc::syscall(libc::SYS_landlock_create_ruleset, std::ptr::null::<u8>(), 0usize, CREATE_RULESET_VERSION) };
        if v < 0 { 0 } else { v as i32 }
    }

    fn errno() -> std::io::Error {
        std::io::Error::last_os_error()
    }

    /// `struct mount_attr`
    #[repr(C)]
    struct MountAttr {
        attr_set: u64,
        attr_clr: u64,
        propagation: u64,
        userns_fd: u64,
    }

    /// Give this process a mount table of its own.
    fn own_mounts() -> std::io::Result<()> {
        let (uid, gid) = unsafe { (libc::geteuid(), libc::getegid()) };
        if unsafe { libc::unshare(libc::CLONE_NEWUSER | libc::CLONE_NEWNS) } != 0 {
            return Err(errno());
        }
        std::fs::write("/proc/self/setgroups", "deny")?;
        std::fs::write("/proc/self/uid_map", format!("{uid} {uid} 1"))?;
        std::fs::write("/proc/self/gid_map", format!("{gid} {gid} 1"))?;
        // What is mounted outside later still shows up here, never the other
        // way round.
        mount(std::path::Path::new("/"), libc::MS_REC | libc::MS_SLAVE)
    }

    fn mount(path: &std::path::Path, flags: libc::c_ulong) -> std::io::Result<()> {
        let path = CString::new(path.as_os_str().as_bytes()).map_err(std::io::Error::other)?;
        let r = unsafe { libc::mount(path.as_ptr(), path.as_ptr(), std::ptr::null(), flags, std::ptr::null()) };
        if r != 0 { Err(errno()) } else { Ok(()) }
    }

    /// Mount `path` over itself, read-only.
    fn close(path: &std::path::Path) -> std::io::Result<()> {
        mount(path, libc::MS_BIND)?;
        let name = CString::new(path.as_os_str().as_bytes()).map_err(std::io::Error::other)?;
        const RDONLY: u64 = 1;
        let attr = MountAttr { attr_set: RDONLY, attr_clr: 0, propagation: 0, userns_fd: 0 };
        let r = unsafe { libc::syscall(libc::SYS_mount_setattr, libc::AT_FDCWD, name.as_ptr(), 0u32, &attr as *const MountAttr, std::mem::size_of::<MountAttr>()) };
        if r != 0 { Err(errno()) } else { Ok(()) }
    }

    /// Whether [`hold`] works here, tried in a process that ends after it:
    /// a namespace that gives no rights would only get in the command's way.
    pub fn can_hold() -> bool {
        let child = unsafe { libc::fork() };
        if child == 0 {
            let works = own_mounts().and_then(|()| close(std::path::Path::new("/tmp"))).is_ok();
            unsafe { libc::_exit(i32::from(!works)) };
        }
        let mut status = 0;
        child > 0 && unsafe { libc::waitpid(child, &mut status, 0) } == child && libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 0
    }

    /// Keep the policy's held files closed to this process and all it
    /// starts. Where [`can_hold`] says that cannot be done the policy names
    /// none, and what the command changed in them is put back when it ended
    /// (see `held::Before`).
    fn hold(policy: &Policy) -> Result<(), String> {
        if policy.held.is_empty() && policy.pinned.is_empty() && !policy.own_shm && policy.names.is_none() {
            return Ok(());
        }
        let here = std::env::current_dir();
        own_mounts().map_err(|e| format!("mounts: {e}"))?;
        if policy.own_shm {
            // Where it cannot be had the shared one stays, open like /tmp.
            let (name, options) = (c"tmpfs".as_ptr(), c"mode=1777".as_ptr());
            unsafe { libc::mount(name, SHM.as_ptr(), name, libc::MS_NOSUID | libc::MS_NODEV, options.cast()) };
        }
        if let Some(names) = &policy.names {
            let from = CString::new(names.as_os_str().as_bytes()).map_err(|e| format!("names: {e}"))?;
            // Without it a name leads nowhere, which is no way out.
            unsafe { libc::mount(from.as_ptr(), c"/etc/hosts".as_ptr(), std::ptr::null(), libc::MS_BIND, std::ptr::null()) };
        }
        for path in policy.pinned.iter().filter(|p| p.exists()) {
            mount(path, libc::MS_BIND | libc::MS_REC).map_err(|e| format!("{}: {e}", path.display()))?;
        }
        for path in policy.held.iter().filter(|p| p.exists()) {
            close(path).map_err(|e| format!("{}: {e}", path.display()))?;
        }
        // The working folder may lie below one of the new mounts.
        if let Ok(here) = here {
            let _ = std::env::set_current_dir(here);
        }
        Ok(())
    }

    pub fn apply(policy: &Policy) -> Result<(), String> {
        hold(policy)?;
        unsafe {
            if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0 {
                return Err(format!("no_new_privs: {}", errno()));
            }
        }
        landlock(policy)?;
        seccomp(policy)
    }

    fn landlock(policy: &Policy) -> Result<(), String> {
        let abi = abi();
        if abi < 1 {
            return Err("Landlock is not available in this kernel".into());
        }
        let mut write = FS_WRITE_FILE | FS_REMOVE_DIR | FS_REMOVE_FILE | FS_MAKE_CHAR | FS_MAKE_DIR | FS_MAKE_REG | FS_MAKE_SOCK | FS_MAKE_FIFO | FS_MAKE_BLOCK | FS_MAKE_SYM;
        if abi >= 2 {
            write |= FS_REFER;
        }
        if abi >= 3 {
            write |= FS_TRUNCATE;
        }
        let file_rights = (FS_WRITE_FILE | FS_READ_FILE | FS_EXECUTE | if abi >= 3 { FS_TRUNCATE } else { 0 }) & write;
        let net = if abi >= 4 {
            match policy.network {
                // The fence knows the addresses, not only the ports.
                Net::On | Net::Target => 0,
                Net::Off => NET_BIND_TCP | NET_CONNECT_TCP,
                Net::Allowlist => NET_CONNECT_TCP,
            }
        } else {
            0
        };
        let attr = RulesetAttr { handled_access_fs: write, handled_access_net: net };
        let size = if net != 0 { std::mem::size_of::<RulesetAttr>() } else { std::mem::size_of::<u64>() };
        let fd = unsafe { libc::syscall(libc::SYS_landlock_create_ruleset, &attr as *const RulesetAttr, size, 0u32) };
        if fd < 0 {
            return Err(format!("landlock_create_ruleset: {}", errno()));
        }
        let fd = fd as i32;
        let add_path = |path: &std::path::Path, rights: u64| -> Result<(), String> {
            let Ok(c) = CString::new(path.as_os_str().as_bytes()) else { return Ok(()) };
            let parent = unsafe { libc::open(c.as_ptr(), libc::O_PATH | libc::O_CLOEXEC) };
            if parent < 0 {
                return Ok(()); // gone since the policy was made: nothing to allow
            }
            let rights = if path.is_dir() { rights } else { rights & file_rights };
            let rule = PathBeneathAttr { allowed_access: rights, parent_fd: parent };
            let r = unsafe { libc::syscall(libc::SYS_landlock_add_rule, fd, RULE_PATH_BENEATH, &rule as *const PathBeneathAttr, 0u32) };
            unsafe { libc::close(parent) };
            if r < 0 {
                return Err(format!("landlock_add_rule {}: {}", path.display(), errno()));
            }
            Ok(())
        };
        for dir in &policy.writable {
            add_path(dir, write)?;
        }
        add_path(std::path::Path::new("/dev/shm"), write)?;
        // Terminals and /dev/null stay writable; nothing can be created there.
        add_path(std::path::Path::new("/dev"), FS_WRITE_FILE | if abi >= 3 { FS_TRUNCATE } else { 0 })?;
        if policy.level == Level::ReadOnly {
            // (nothing more: only temp and scratch are writable)
        }
        if policy.network == Net::Allowlist && net != 0 {
            if let Some(port) = policy.proxy_port {
                let rule = NetPortAttr { allowed_access: NET_CONNECT_TCP, port: port as u64 };
                let r = unsafe { libc::syscall(libc::SYS_landlock_add_rule, fd, RULE_NET_PORT, &rule as *const NetPortAttr, 0u32) };
                if r < 0 {
                    return Err(format!("landlock_add_rule net: {}", errno()));
                }
            }
        }
        let r = unsafe { libc::syscall(libc::SYS_landlock_restrict_self, fd, 0u32) };
        unsafe { libc::close(fd) };
        if r < 0 {
            return Err(format!("landlock_restrict_self: {}", errno()));
        }
        Ok(())
    }

    // Classic BPF for seccomp.
    const LD_W_ABS: u16 = 0x20;
    const JEQ_K: u16 = 0x15;
    const RET_K: u16 = 0x06;
    const AND_K: u16 = 0x54;
    const RET_ALLOW: u32 = 0x7fff_0000;
    const RET_ERRNO: u32 = 0x0005_0000;
    #[cfg(target_arch = "x86_64")]
    const ARCH: u32 = 0xc000_003e;
    #[cfg(target_arch = "aarch64")]
    const ARCH: u32 = 0xc000_00b7;

    enum Op {
        Load(u32),
        And(u32),
        /// Jump to the label when equal, else fall through.
        JumpIfEq(u32, &'static str),
        /// Jump to the label when not equal, else fall through.
        JumpIfNe(u32, &'static str),
        Ret(u32),
        Label(&'static str),
    }

    fn assemble(ops: &[Op]) -> Vec<libc::sock_filter> {
        let mut at = std::collections::HashMap::new();
        let mut n = 0usize;
        for op in ops {
            match op {
                Op::Label(name) => {
                    at.insert(*name, n);
                }
                _ => n += 1,
            }
        }
        let mut out = Vec::new();
        for op in ops {
            let here = out.len();
            let rel = |label: &str| (at[label] - here - 1) as u8;
            match op {
                Op::Label(_) => continue,
                Op::Load(off) => out.push(libc::sock_filter { code: LD_W_ABS, jt: 0, jf: 0, k: *off }),
                Op::And(k) => out.push(libc::sock_filter { code: AND_K, jt: 0, jf: 0, k: *k }),
                Op::JumpIfEq(k, label) => out.push(libc::sock_filter { code: JEQ_K, jt: rel(label), jf: 0, k: *k }),
                Op::JumpIfNe(k, label) => out.push(libc::sock_filter { code: JEQ_K, jt: 0, jf: rel(label), k: *k }),
                Op::Ret(k) => out.push(libc::sock_filter { code: RET_K, jt: 0, jf: 0, k: *k }),
            }
        }
        out
    }

    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    fn seccomp(policy: &Policy) -> Result<(), String> {
        let blocked: &[libc::c_long] = &[
            libc::SYS_mount,
            libc::SYS_umount2,
            libc::SYS_pivot_root,
            libc::SYS_move_mount,
            libc::SYS_open_tree,
            libc::SYS_mount_setattr,
            libc::SYS_kexec_load,
            libc::SYS_kexec_file_load,
            libc::SYS_reboot,
            libc::SYS_swapon,
            libc::SYS_swapoff,
            libc::SYS_init_module,
            libc::SYS_finit_module,
            libc::SYS_delete_module,
        ];
        let mut ops = vec![Op::Load(4), Op::JumpIfNe(ARCH, "allow"), Op::Load(0)];
        for nr in blocked {
            ops.push(Op::JumpIfEq(*nr as u32, "deny"));
        }
        if policy.network != Net::On {
            // Ways to connect that neither Landlock nor the fence sees.
            ops.push(Op::JumpIfEq(libc::SYS_io_uring_setup as u32, "deny"));
            ops.push(Op::JumpIfEq(libc::SYS_sendto as u32, "fourth"));
            ops.push(Op::JumpIfEq(libc::SYS_sendmmsg as u32, "fourth"));
            ops.push(Op::JumpIfEq(libc::SYS_sendmsg as u32, "third"));
            ops.push(Op::JumpIfNe(libc::SYS_socket as u32, "allow"));
            ops.push(Op::Load(16)); // args[0]: the domain
            let inet = if policy.network == Net::Off { "deny" } else { "check_type" };
            ops.push(Op::JumpIfEq(libc::AF_INET as u32, inet));
            ops.push(Op::JumpIfEq(libc::AF_INET6 as u32, inet));
            ops.push(Op::JumpIfEq(libc::AF_VSOCK as u32, "deny"));
            ops.push(Op::Ret(RET_ALLOW));
            for (label, flags) in [("third", 16 + 2 * 8), ("fourth", 16 + 3 * 8)] {
                ops.push(Op::Label(label));
                ops.push(Op::Load(flags));
                ops.push(Op::And(libc::MSG_FASTOPEN as u32));
                ops.push(Op::JumpIfEq(libc::MSG_FASTOPEN as u32, "deny"));
                ops.push(Op::Ret(RET_ALLOW));
            }
            ops.push(Op::Label("check_type"));
            // Allowlist: TCP goes through the proxy (Landlock checks the
            // port); UDP (and so direct DNS) is refused.
            ops.push(Op::Load(24));
            ops.push(Op::And(0xf));
            ops.push(Op::JumpIfEq(libc::SOCK_DGRAM as u32, "deny"));
            ops.push(Op::JumpIfEq(libc::SOCK_RAW as u32, "deny"));
        }
        ops.push(Op::Label("allow"));
        ops.push(Op::Ret(RET_ALLOW));
        ops.push(Op::Label("deny"));
        ops.push(Op::Ret(RET_ERRNO | libc::EPERM as u32));
        let mut filter = assemble(&ops);
        let prog = libc::sock_fprog { len: filter.len() as u16, filter: filter.as_mut_ptr() };
        let r = unsafe { libc::prctl(libc::PR_SET_SECCOMP, libc::SECCOMP_MODE_FILTER as libc::c_ulong, &prog as *const libc::sock_fprog) };
        if r != 0 {
            return Err(format!("seccomp: {}", errno()));
        }
        Ok(())
    }

    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    fn seccomp(_policy: &Policy) -> Result<(), String> {
        Ok(()) // Landlock alone on other architectures
    }
}

// ───────────────────────────── Host allowlist proxy ─────────────────────────────

mod proxy {
    use crate::scope::fence::{near, Refusal, Rules};
    use std::net::{IpAddr, SocketAddr};
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// What a command may reach through its proxy.
    #[derive(Clone, PartialEq)]
    struct Reach {
        hosts: Vec<String>,
        /// While something is being tried.
        scope: Option<Rules>,
    }

    /// One for each reach: a command that goes on keeps what it had.
    static PROXIES: Mutex<Vec<(Reach, u16)>> = Mutex::new(Vec::new());
    static DENIED: Mutex<Vec<String>> = Mutex::new(Vec::new());

    pub fn mark() -> usize {
        DENIED.lock().unwrap().len()
    }

    pub fn denied_since(mark: usize) -> Vec<String> {
        let guard = DENIED.lock().unwrap();
        let mut out: Vec<String> = guard.iter().skip(mark).cloned().collect();
        out.dedup();
        out
    }

    pub fn host_allowed(hosts: &[String], host: &str) -> bool {
        let host = host.trim_matches(|c| c == '[' || c == ']').to_ascii_lowercase();
        hosts.iter().any(|pattern| {
            if let Some(suffix) = pattern.strip_prefix("*.") {
                host.ends_with(&format!(".{suffix}"))
            } else if let Some(suffix) = pattern.strip_prefix('.') {
                host == suffix || host.ends_with(&format!(".{suffix}"))
            } else {
                *pattern == host
            }
        })
    }

    /// The port of the proxy with this reach, started when it is not there.
    pub fn ensure(hosts: &[String], scope: Option<&Rules>) -> Option<u16> {
        let reach = Reach { hosts: hosts.to_vec(), scope: scope.cloned() };
        let mut proxies = PROXIES.lock().unwrap();
        if let Some((_, port)) = proxies.iter().find(|(r, _)| *r == reach) {
            return Some(*port);
        }
        let handle = tokio::runtime::Handle::try_current().ok()?;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").ok()?;
        listener.set_nonblocking(true).ok()?;
        let port = listener.local_addr().ok()?.port();
        let shared = Arc::new(reach.clone());
        handle.spawn(async move {
            let Ok(listener) = tokio::net::TcpListener::from_std(listener) else { return };
            loop {
                let Ok((stream, _)) = listener.accept().await else { break };
                let reach = shared.clone();
                tokio::spawn(async move {
                    let _ = serve(stream, reach).await;
                });
            }
        });
        proxies.push((reach, port));
        Some(port)
    }

    /// Where `host` at `port` leads, as far as it may be reached; else the
    /// answer the program gets.
    async fn places(reach: &Reach, host: &str, port: u16) -> Result<Vec<SocketAddr>, (&'static str, String)> {
        let name = host.trim_matches(['[', ']']).trim_end_matches('.').to_ascii_lowercase();
        let listed = host_allowed(&reach.hosts, &name);
        // A look-up tells others the name: only for one that may be known.
        let known = reach.scope.as_ref().is_some_and(|s| name.parse::<IpAddr>().is_ok() || crate::scope::loopback(&name) || s.calls(&name, port));
        let unlisted = || {
            DENIED.lock().unwrap().push(name.clone());
            ("403 Forbidden", format!("Meccha sandbox: {name} is not in sandbox.allowHosts\n"))
        };
        if !listed && !known {
            return Err(unlisted());
        }
        let found = tokio::net::lookup_host((name.as_str(), port)).await.map_err(|err| ("502 Bad Gateway", format!("Meccha sandbox proxy: cannot reach {name}:{port}: {err}\n")))?;
        let Some(scope) = &reach.scope else { return Ok(found.collect()) };
        // By where it leads, not by what it is called.
        let mut held = None;
        let open: Vec<SocketAddr> = found
            .filter(|at| {
                if !near(at.ip()) {
                    return listed || scope.calls(&name, port) || scope.allows(at.ip(), port);
                }
                let why = scope.judge(at.ip(), port, false);
                held = held.or(why.map(|why| (*at, why)));
                why.is_none()
            })
            .collect();
        match held {
            _ if !open.is_empty() => Ok(open),
            Some((at, Refusal::Theirs)) => {
                scope.tell(at);
                Err(("403 Forbidden", format!("Meccha: {at} is not what may be tried here\n")))
            }
            Some((at, Refusal::Closed)) => Err(("502 Bad Gateway", format!("Meccha sandbox proxy: cannot reach {at}: connection refused\n"))),
            None => Err(unlisted()),
        }
    }

    async fn serve(mut client: tokio::net::TcpStream, reach: Arc<Reach>) -> std::io::Result<()> {
        let mut head = Vec::new();
        let mut buf = [0u8; 4096];
        let end = loop {
            let n = tokio::time::timeout(std::time::Duration::from_secs(30), client.read(&mut buf)).await.map_err(|_| std::io::ErrorKind::TimedOut)??;
            if n == 0 {
                return Ok(());
            }
            head.extend_from_slice(&buf[..n]);
            if let Some(pos) = head.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos + 4;
            }
            if head.len() > 64 * 1024 {
                return Ok(());
            }
        };
        let text = String::from_utf8_lossy(&head[..end]).to_string();
        let first = text.lines().next().unwrap_or("").to_string();
        let mut parts = first.split_whitespace();
        let method = parts.next().unwrap_or("").to_string();
        let target = parts.next().unwrap_or("").to_string();
        let version = parts.next().unwrap_or("HTTP/1.1").to_string();
        let (host, port, rewritten) = if method.eq_ignore_ascii_case("CONNECT") {
            let (h, p) = split_host_port(&target, 443);
            (h, p, None)
        } else {
            let Some(rest) = target.strip_prefix("http://") else {
                client.write_all(b"HTTP/1.1 400 Bad Request\r\ncontent-length: 0\r\n\r\n").await?;
                return Ok(());
            };
            let (authority, path) = match rest.find('/') {
                Some(i) => (&rest[..i], &rest[i..]),
                None => (rest, "/"),
            };
            let (h, p) = split_host_port(authority, 80);
            let mut new_head = format!("{method} {path} {version}\r\n");
            new_head.push_str(text[first.len()..].trim_start_matches("\r\n"));
            (h, p, Some(new_head))
        };
        let made = match places(&reach, &host, port).await {
            Ok(at) => tokio::net::TcpStream::connect(&at[..]).await.map_err(|err| ("502 Bad Gateway", format!("Meccha sandbox proxy: cannot reach {host}:{port}: {err}\n"))),
            Err(answer) => Err(answer),
        };
        let mut upstream = match made {
            Ok(stream) => stream,
            Err((status, body)) => {
                let head = format!("HTTP/1.1 {status}\r\ncontent-type: text/plain\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", body.len());
                return client.write_all((head + &body).as_bytes()).await;
            }
        };
        match rewritten {
            None => client.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n").await?,
            Some(new_head) => upstream.write_all(new_head.as_bytes()).await?,
        }
        if head.len() > end {
            upstream.write_all(&head[end..]).await?;
        }
        let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
        Ok(())
    }

    fn split_host_port(authority: &str, default: u16) -> (String, u16) {
        if let Some(rest) = authority.strip_prefix('[') {
            if let Some((h, p)) = rest.split_once("]:") {
                return (h.to_string(), p.parse().unwrap_or(default));
            }
            return (rest.trim_end_matches(']').to_string(), default);
        }
        match authority.rsplit_once(':') {
            Some((h, p)) if p.chars().all(|c| c.is_ascii_digit()) && !p.is_empty() => (h.to_string(), p.parse().unwrap_or(default)),
            _ => (authority.to_string(), default),
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn hosts_match_exactly_or_by_wildcard_suffix() {
            let hosts = vec!["github.com".to_string(), "*.crates.io".to_string(), ".pypi.org".to_string()];
            assert!(host_allowed(&hosts, "github.com"));
            assert!(!host_allowed(&hosts, "api.github.com"));
            assert!(host_allowed(&hosts, "static.crates.io"));
            assert!(!host_allowed(&hosts, "crates.io"));
            assert!(host_allowed(&hosts, "pypi.org") && host_allowed(&hosts, "files.pypi.org"));
            assert!(!host_allowed(&hosts, "evilgithub.com"));
            assert_eq!(split_host_port("[::1]:8080", 80), ("::1".to_string(), 8080));
            assert_eq!(split_host_port("example.com", 443), ("example.com".to_string(), 443));
        }

        #[tokio::test]
        async fn proxy_refuses_hosts_off_the_list_and_tunnels_listed_ones() {
            // A local "upstream" that answers one line.
            let upstream = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let up_port = upstream.local_addr().unwrap().port();
            tokio::spawn(async move {
                while let Ok((mut s, _)) = upstream.accept().await {
                    let mut b = [0u8; 1024];
                    let _ = s.read(&mut b).await;
                    let _ = s.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\nok").await;
                }
            });
            let port = ensure(&["127.0.0.1".to_string()], None).unwrap();
            let mut c = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
            c.write_all(format!("GET http://127.0.0.1:{up_port}/x HTTP/1.1\r\nhost: 127.0.0.1\r\n\r\n").as_bytes()).await.unwrap();
            let mut out = Vec::new();
            let _ = tokio::time::timeout(std::time::Duration::from_secs(5), c.read_to_end(&mut out)).await;
            assert!(String::from_utf8_lossy(&out).ends_with("ok"), "{}", String::from_utf8_lossy(&out));
            let before = mark();
            let mut d = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
            d.write_all(b"CONNECT blocked.example:443 HTTP/1.1\r\n\r\n").await.unwrap();
            let mut out = Vec::new();
            let _ = tokio::time::timeout(std::time::Duration::from_secs(5), d.read_to_end(&mut out)).await;
            assert!(String::from_utf8_lossy(&out).starts_with("HTTP/1.1 403"), "{}", String::from_utf8_lossy(&out));
            assert_eq!(denied_since(before), vec!["blocked.example".to_string()]);
        }

        /// A listed host is not yet a target: while something is tried, what
        /// is near is judged by address and port, whatever name leads there.
        #[tokio::test]
        async fn while_something_is_tried_the_proxy_reaches_what_the_fence_lets_through() {
            async fn service(says: &'static str) -> u16 {
                let open = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                let port = open.local_addr().unwrap().port();
                tokio::spawn(async move {
                    while let Ok((mut s, _)) = open.accept().await {
                        let _ = s.read(&mut [0u8; 1024]).await;
                        let _ = s.write_all(format!("HTTP/1.1 200 OK\r\nconnection: close\r\ncontent-length: {}\r\n\r\n{says}", says.len()).as_bytes()).await;
                    }
                });
                port
            }
            let dir = tempfile::tempdir().unwrap();
            let (target, other) = (service("target").await, service("other").await);
            let rules = Rules {
                allow: vec![(IpAddr::from([127, 0, 0, 1]), Some(target))],
                names: vec![("shop.invalid".into(), None)],
                before: crate::scope::fence::Listening { tcp: vec![target, other], ..Default::default() },
                list: dir.path().join("refused.txt"),
                follow: false,
                closed: false,
            };
            let hosts: Vec<String> = ["localhost", "127.0.0.1", "::1"].map(String::from).to_vec();
            let port = ensure(&hosts, Some(&rules)).unwrap();
            assert_eq!(ensure(&hosts, Some(&rules)), Some(port));
            assert_ne!(ensure(&hosts, None), Some(port), "a command keeps the reach it began with");
            let ask = |first: String| async move {
                let mut c = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
                c.write_all(format!("{first} HTTP/1.1\r\n\r\n").as_bytes()).await.unwrap();
                let mut out = Vec::new();
                let _ = tokio::time::timeout(std::time::Duration::from_secs(5), c.read_to_end(&mut out)).await;
                String::from_utf8_lossy(&out).to_string()
            };
            assert!(ask(format!("GET http://127.0.0.1:{target}/")).await.ends_with("target"));
            assert!(ask(format!("GET http://localhost:{target}/")).await.ends_with("target"));
            for first in [format!("GET http://127.0.0.1:{other}/"), format!("GET http://localhost:{other}/"), format!("CONNECT 127.0.0.1:{other}"), "GET http://10.255.255.1/".into()] {
                let out = ask(first.clone()).await;
                assert!(out.starts_with("HTTP/1.1 403") && out.contains("not what may be tried"), "{first}: {out}");
            }
            let told = std::fs::read_to_string(&rules.list).unwrap();
            assert!(told.contains(&format!("127.0.0.1:{other}\n")) && told.contains("10.255.255.1:80\n") && !told.contains(&format!(":{target}\n")), "{told}");
            assert!(ask("GET http://web.example/".into()).await.contains("allowHosts"));
            // What was not there before is the work's own.
            #[cfg(target_os = "linux")]
            {
                let own = service("own").await;
                assert!(ask(format!("GET http://127.0.0.1:{own}/")).await.ends_with("own"));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(mode: &str, net: &str) -> SandboxSettings {
        SandboxSettings { mode: Some(mode.into()), network: Some(net.into()), ..Default::default() }
    }

    #[test]
    fn off_unless_asked_and_unknown_values_are_reported() {
        assert_eq!(resolve(&SandboxSettings::default(), Path::new("/tmp"), &[]), Resolved::Off);
        assert!(matches!(resolve(&settings("sometimes", "off"), Path::new("/tmp"), &[]), Resolved::Unavailable(why) if why.contains("sandbox.mode")));
        assert!(matches!(resolve(&settings("read-only", "maybe"), Path::new("/tmp"), &[]), Resolved::Unavailable(why) if why.contains("sandbox.network")));
    }

    fn policy(level: Level, network: Net, backend: Backend) -> Policy {
        Policy { level, network, writable: vec![PathBuf::from("/work"), PathBuf::from("/tmp")], hosts: vec![], backend, auto_allow: true, proxy_port: None, held: vec![], pinned: vec![], own_shm: false, names: None }
    }

    #[test]
    fn auto_allow_follows_the_permission_modes() {
        let ro = policy(Level::ReadOnly, Net::Off, Backend::Landlock { abi: 4 });
        let ww = policy(Level::WorkspaceWrite, Net::Off, Backend::Landlock { abi: 4 });
        let open = policy(Level::WorkspaceWrite, Net::On, Backend::Landlock { abi: 4 });
        let cmd = json!({"command": "make"});
        assert!(auto_allows(&ro, PermissionMode::Default, &cmd));
        assert!(auto_allows(&ro, PermissionMode::DontAsk, &cmd));
        assert!(!auto_allows(&ww, PermissionMode::Default, &cmd), "default mode asks for edits");
        assert!(auto_allows(&ww, PermissionMode::AcceptEdits, &cmd));
        assert!(!auto_allows(&open, PermissionMode::AcceptEdits, &cmd), "open network still asks");
        assert!(!auto_allows(&ww, PermissionMode::AcceptEdits, &json!({"command": "make", "sandbox": false})));
        assert!(!auto_allows(&ww, PermissionMode::Plan, &cmd));
    }

    #[test]
    fn bwrap_wrapping_binds_writable_dirs_over_a_read_only_root() {
        let p = policy(Level::WorkspaceWrite, Net::Off, Backend::Bwrap(PathBuf::from("/usr/bin/bwrap")));
        let w = wrap(Some(&p), &["bash".into(), "-lc".into(), "ls".into()], Tty::No, None);
        assert_eq!(w.program, "/usr/bin/bwrap");
        let args = w.args.join(" ");
        assert!(args.starts_with("--ro-bind / / --dev /dev --proc /proc --bind /work /work --bind /tmp /tmp --unshare-net --die-with-parent --new-session -- bash -lc ls"), "{args}");
        let tty = wrap(Some(&p), &["bash".into()], Tty::Yes, None);
        assert!(!tty.args.contains(&"--new-session".to_string()));
        let plain = wrap(None, &["bash".into(), "-lc".into(), "ls".into()], Tty::No, None);
        assert_eq!((plain.program.as_str(), plain.args.len(), plain.label), ("bash", 2, None));
    }

    #[test]
    fn landlock_wrapping_runs_the_helper_with_the_policy() {
        let p = policy(Level::ReadOnly, Net::Off, Backend::Landlock { abi: 4 });
        let w = wrap(Some(&p), &["python3".into(), "-c".into(), "1".into()], Tty::No, None);
        assert_eq!(w.args[0], HELPER_ARG);
        let back: Policy = serde_json::from_str(&w.args[1]).unwrap();
        assert_eq!(back.level, Level::ReadOnly);
        assert_eq!(&w.args[2..], &["--", "python3", "-c", "1"]);
        assert_eq!(w.label.as_deref(), Some("read-only · net off · landlock"));
    }

    #[test]
    fn denial_hints_name_the_settings_to_change() {
        // From now on: the proxy test may have recorded refusals already.
        let hint = denial_hint("workspace-write · net off · landlock", "touch: cannot touch '/etc/x': Permission denied", denial_mark()).unwrap();
        assert!(hint.contains("sandbox.allowWrite") && hint.contains("sandbox: false"), "{hint}");
        assert!(denial_hint("x", "all good", usize::MAX).is_none());
    }

    #[test]
    fn bash_gets_a_sandbox_parameter_only_when_sandboxed() {
        let mut def = crate::tools::builtin_tool_defs().into_iter().find(|d| d.name == "Bash").unwrap();
        assert!(def.input_schema["properties"].get("sandbox").is_none());
        add_bash_parameter(&mut def);
        assert_eq!(def.input_schema["properties"]["sandbox"]["type"], "boolean");
    }
}
