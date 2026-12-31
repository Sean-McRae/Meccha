//! Which language server serves a file, where its project root is, whether
//! it is installed, and the running servers (one per server and root,
//! shared by every agent in the process).

use super::LspClient;
use crate::code::{find_executable, CodeSettings};
use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// A user's server entry in settings (`"code": {"lsp": {"name": {...}}}`).
/// Takes both common shapes: `command` + `args`, `filetypes`,
/// `root_markers`, `init_options`; or `command` as an array, `extensions`,
/// `initialization`. An entry named like a built-in
/// server overrides it; `{"disabled": true}` turns one off.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(default, alias = "extensions", skip_serializing_if = "Vec::is_empty")]
    pub filetypes: Vec<String>,
    #[serde(default, alias = "root_markers", skip_serializing_if = "Vec::is_empty")]
    pub root_markers: Vec<String>,
    #[serde(default, alias = "init_options", alias = "initialization", skip_serializing_if = "Option::is_none")]
    pub init_options: Option<Value>,
    /// Sent as `workspace/didChangeConfiguration` and answered to
    /// `workspace/configuration`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings: Option<Value>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub env: HashMap<String, String>,
    #[serde(default)]
    pub disabled: bool,
}

/// A server Meccha knows how to start.
#[derive(Clone, Debug)]
pub struct ServerSpec {
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
    /// File extensions (without the dot).
    pub extensions: Vec<String>,
    /// Files or directories marking a project root, nearest first.
    pub root_markers: Vec<String>,
    /// No root marker means no project the server can work in.
    pub requires_marker: bool,
    /// Arguments that make the binary print a version and exit, to tell a
    /// working install from a stub (a rustup proxy with no component).
    pub probe: Option<Vec<String>>,
    pub init_options: Option<Value>,
    pub settings: Option<Value>,
    pub env: HashMap<String, String>,
    /// How to install it, for the "not installed" hint.
    pub install: String,
}

#[allow(clippy::too_many_arguments)]
fn spec(name: &str, command: &str, args: &[&str], exts: &[&str], markers: &[&str], requires_marker: bool, probe: Option<&[&str]>, install: &str) -> ServerSpec {
    let strings = |items: &[&str]| items.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    ServerSpec {
        name: name.into(),
        command: command.into(),
        args: strings(args),
        extensions: strings(exts),
        root_markers: strings(markers),
        requires_marker,
        probe: probe.map(strings),
        init_options: None,
        settings: None,
        env: HashMap::new(),
        install: install.into(),
    }
}

/// The built-in table, in order of preference per language.
pub fn builtin() -> Vec<ServerSpec> {
    const PY: &[&str] = &["pyproject.toml", "setup.py", "setup.cfg", "requirements.txt", "Pipfile", "pyrightconfig.json", ".git"];
    const JS: &[&str] = &["tsconfig.json", "jsconfig.json", "package.json", ".git"];
    const JS_EXT: &[&str] = &["ts", "tsx", "js", "jsx", "mjs", "cjs", "mts", "cts"];
    const C_EXT: &[&str] = &["c", "h", "cc", "cpp", "cxx", "hpp", "hh", "hxx"];
    vec![
        spec("rust-analyzer", "rust-analyzer", &[], &["rs"], &["Cargo.toml"], true, Some(&["--version"]), "rustup component add rust-analyzer"),
        spec("gopls", "gopls", &[], &["go"], &["go.work", "go.mod"], false, Some(&["version"]), "go install golang.org/x/tools/gopls@latest"),
        spec("basedpyright", "basedpyright-langserver", &["--stdio"], &["py", "pyi"], PY, false, None, "pip install basedpyright"),
        spec("pyright", "pyright-langserver", &["--stdio"], &["py", "pyi"], PY, false, None, "npm install -g pyright (or pip install pyright)"),
        spec("pylsp", "pylsp", &[], &["py", "pyi"], PY, false, Some(&["--version"]), "pip install python-lsp-server"),
        spec("typescript-language-server", "typescript-language-server", &["--stdio"], JS_EXT, JS, false, Some(&["--version"]), "npm install -g typescript typescript-language-server"),
        spec("clangd", "clangd", &["--background-index"], C_EXT, &["compile_commands.json", "compile_flags.txt", ".clangd", "CMakeLists.txt", "Makefile", ".git"], false, Some(&["--version"]), "install clangd from your package manager (e.g. apt install clangd)"),
        spec("jdtls", "jdtls", &[], &["java"], &["pom.xml", "build.gradle", "build.gradle.kts", "settings.gradle", ".git"], false, None, "install Eclipse JDT LS (jdtls)"),
        spec("lua-language-server", "lua-language-server", &[], &["lua"], &[".luarc.json", ".luarc.jsonc", ".git"], false, Some(&["--version"]), "install lua-language-server from your package manager"),
        spec("zls", "zls", &[], &["zig"], &["build.zig", ".git"], false, Some(&["--version"]), "install zls (the Zig language server)"),
        spec("sourcekit-lsp", "sourcekit-lsp", &[], &["swift"], &["Package.swift", ".git"], false, None, "install the Swift toolchain (sourcekit-lsp ships with it)"),
        spec("ruby-lsp", "ruby-lsp", &[], &["rb"], &["Gemfile", ".git"], false, None, "gem install ruby-lsp"),
        spec("csharp-ls", "csharp-ls", &[], &["cs"], &[".sln", ".csproj", ".git"], false, None, "dotnet tool install --global csharp-ls"),
        spec("kotlin-language-server", "kotlin-language-server", &[], &["kt", "kts"], &["settings.gradle.kts", "build.gradle.kts", "pom.xml", ".git"], false, None, "install kotlin-language-server"),
        spec("bash-language-server", "bash-language-server", &["start"], &["sh", "bash"], &[".git"], false, Some(&["--version"]), "npm install -g bash-language-server"),
    ]
}

/// The table with the user's settings applied: overrides, additions and
/// disabled entries.
pub fn table(settings: &CodeSettings) -> Vec<ServerSpec> {
    let mut specs = builtin();
    let mut names: Vec<&String> = settings.lsp.keys().collect();
    names.sort();
    for name in names {
        let config = &settings.lsp[name];
        if config.disabled {
            specs.retain(|s| &s.name != name);
            continue;
        }
        let (command, mut args) = match &config.command {
            Some(Value::String(c)) => (Some(c.clone()), Vec::new()),
            Some(Value::Array(parts)) => {
                let parts: Vec<String> = parts.iter().filter_map(|p| p.as_str().map(str::to_string)).collect();
                (parts.first().cloned(), parts.get(1..).map(<[String]>::to_vec).unwrap_or_default())
            }
            _ => (None, Vec::new()),
        };
        args.extend(config.args.iter().cloned());
        let exts: Vec<String> = config.filetypes.iter().map(|e| e.trim_start_matches('.').to_string()).collect();
        if let Some(existing) = specs.iter_mut().find(|s| &s.name == name) {
            if let Some(command) = command {
                existing.command = command;
                existing.args = args;
                existing.probe = None;
            }
            if !exts.is_empty() {
                existing.extensions = exts;
            }
            if !config.root_markers.is_empty() {
                existing.root_markers = config.root_markers.clone();
            }
            existing.init_options = config.init_options.clone().or(existing.init_options.take());
            existing.settings = config.settings.clone().or(existing.settings.take());
            existing.env.extend(config.env.clone());
        } else if let Some(command) = command {
            let mut custom = spec(name, &command, &[], &[], &[], false, None, "check the command in settings.json (code.lsp)");
            custom.args = args;
            custom.extensions = exts;
            custom.root_markers = if config.root_markers.is_empty() { vec![".git".into()] } else { config.root_markers.clone() };
            custom.init_options = config.init_options.clone();
            custom.settings = config.settings.clone();
            custom.env = config.env.clone();
            // The user's servers are tried before the built-in ones.
            specs.insert(0, custom);
        }
    }
    specs
}

/// The directory holding the nearest root marker above `file`, if any.
pub fn find_root(file: &Path, markers: &[String]) -> Option<PathBuf> {
    let mut dir = file.parent();
    while let Some(d) = dir {
        for marker in markers {
            let hit = if let Some(ext) = marker.strip_prefix('.').filter(|e| matches!(*e, "sln" | "csproj")) {
                std::fs::read_dir(d).ok().is_some_and(|mut entries| entries.any(|e| e.ok().is_some_and(|e| e.path().extension().is_some_and(|x| x == ext))))
            } else {
                d.join(marker).exists()
            };
            if hit {
                // Cargo workspaces: the outermost Cargo.toml with [workspace].
                if marker == "Cargo.toml" {
                    return Some(cargo_workspace_root(d));
                }
                return Some(d.to_path_buf());
            }
        }
        dir = d.parent();
    }
    None
}

fn cargo_workspace_root(dir: &Path) -> PathBuf {
    let mut best = dir.to_path_buf();
    let mut up = dir.parent();
    while let Some(d) = up {
        let manifest = d.join("Cargo.toml");
        if manifest.is_file() && crate::code::read_to_string(&manifest).is_ok_and(|t| t.contains("[workspace]")) {
            best = d.to_path_buf();
        }
        up = d.parent();
    }
    best
}

/// Whether a server binary works: on PATH, and (when the spec says how)
/// printing a version. Cached per command for the process.
pub async fn available(spec: &ServerSpec) -> Option<PathBuf> {
    static PROBED: OnceLock<Mutex<HashMap<String, Option<PathBuf>>>> = OnceLock::new();
    let cache = PROBED.get_or_init(Default::default);
    let key = format!("{} {}", spec.command, spec.probe.as_ref().map(|p| p.join(" ")).unwrap_or_default());
    if let Some(known) = cache.lock().unwrap().get(&key) {
        return known.clone();
    }
    let found = match find_executable(&spec.command) {
        None => None,
        Some(path) => match &spec.probe {
            None => Some(path),
            Some(args) => {
                let ok = crate::code::run_program(&path, args, &std::env::temp_dir(), None, Duration::from_secs(10)).await.is_some_and(|(code, _, _)| code == 0);
                ok.then_some(path)
            }
        },
    };
    cache.lock().unwrap().insert(key, found.clone());
    found
}

/// What serves a file.
pub enum Resolution {
    /// A server is installed for it; `root` is its project.
    Server { spec: Box<ServerSpec>, program: PathBuf, root: PathBuf },
    /// Servers exist for the language, none installed.
    Missing { hint: String },
    /// Nothing serves this kind of file.
    None,
}

pub async fn resolve(settings: &CodeSettings, cwd: &Path, file: &Path) -> Resolution {
    let ext = file.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    let candidates: Vec<ServerSpec> = table(settings).into_iter().filter(|s| s.extensions.iter().any(|e| e.eq_ignore_ascii_case(&ext))).collect();
    if candidates.is_empty() {
        return Resolution::None;
    }
    let mut hint = None;
    for spec in &candidates {
        let root = find_root(file, &spec.root_markers);
        if root.is_none() && spec.requires_marker {
            continue;
        }
        let Some(program) = available(spec).await else {
            hint.get_or_insert_with(|| format!("{} is not installed ({})", spec.name, spec.install));
            continue;
        };
        let root = root.unwrap_or_else(|| if file.starts_with(cwd) { crate::around::project(cwd, &[file.to_path_buf()]) } else { file.parent().unwrap_or(cwd).to_path_buf() });
        return Resolution::Server { spec: Box::new(spec.clone()), program, root };
    }
    match hint {
        Some(hint) => Resolution::Missing { hint },
        None => Resolution::None,
    }
}

enum Slot {
    Ready(Arc<LspClient>),
    /// Failed to start or crashed; `attempts` starts so far.
    Failed { reason: String, attempts: u32, at: Instant },
}

type Key = (String, PathBuf);

fn registry() -> &'static Mutex<HashMap<Key, Slot>> {
    static REGISTRY: OnceLock<Mutex<HashMap<Key, Slot>>> = OnceLock::new();
    REGISTRY.get_or_init(Default::default)
}

fn start_locks() -> &'static Mutex<HashMap<Key, Arc<tokio::sync::Mutex<()>>>> {
    static LOCKS: OnceLock<Mutex<HashMap<Key, Arc<tokio::sync::Mutex<()>>>>> = OnceLock::new();
    LOCKS.get_or_init(Default::default)
}

/// Starts per server and root before it is left dead for the process.
const MAX_STARTS: u32 = 3;

/// The answer to "which server for this file".
pub enum Lookup {
    Ready(Arc<LspClient>),
    /// A server would serve it but is not running (and was not started).
    NotRunning { name: String },
    Missing { hint: String },
    Failed { reason: String },
    None,
}

/// Whether a lookup may start a server that is not running. Starting one
/// runs a program that reads (and for some, builds and runs) the project,
/// so it is decided as the command line it runs.
#[derive(Clone, Copy)]
pub enum Start<'a> {
    Never,
    /// When the permission engine allows the command, asking the user if
    /// it asks (a model's Lsp call).
    Ask(&'a crate::tools::ToolContext),
    /// Only when the engine allows it outright (diagnostics after an edit,
    /// which must not interrupt with a question).
    IfAllowed(&'a crate::tools::ToolContext),
}

/// The running client for `file`, starting it when `start` allows.
pub fn client_for<'a>(settings: &'a CodeSettings, cwd: &'a Path, file: &'a Path, start: Start<'a>) -> BoxFuture<'a, Lookup> {
    Box::pin(client_for_unboxed(settings, cwd, file, start))
}

async fn client_for_unboxed(settings: &CodeSettings, cwd: &Path, file: &Path, start: Start<'_>) -> Lookup {
    let (spec, program, root) = match resolve(settings, cwd, file).await {
        Resolution::Server { spec, program, root } => (spec, program, root),
        Resolution::Missing { hint } => return Lookup::Missing { hint },
        Resolution::None => return Lookup::None,
    };
    let key: Key = (spec.name.clone(), root.clone());
    let attempts = {
        let mut reg = registry().lock().unwrap();
        match reg.get(&key) {
            Some(Slot::Ready(client)) if client.is_alive() => return Lookup::Ready(client.clone()),
            Some(Slot::Ready(client)) => {
                let reason = format!("{} exited: {}", spec.name, crate::code::transport::last_lines(&client.stderr_tail(), 3));
                reg.insert(key.clone(), Slot::Failed { reason, attempts: 1, at: Instant::now() });
                1
            }
            Some(Slot::Failed { reason, attempts, at }) => {
                if *attempts >= MAX_STARTS || at.elapsed() < Duration::from_secs(2) {
                    return Lookup::Failed { reason: format!("{reason} (not restarted: {attempts} starts failed)") };
                }
                *attempts
            }
            None => 0,
        }
    };
    let command = crate::code::command_line(&program, &spec.args);
    let allowed = match start {
        Start::Never => return Lookup::NotRunning { name: spec.name },
        Start::Ask(ctx) => crate::code::authorize_run(ctx, &command),
        Start::IfAllowed(ctx) => {
            if crate::code::may_run(ctx, &command) {
                Ok(())
            } else {
                return Lookup::NotRunning { name: spec.name };
            }
        }
    };
    if let Err(reason) = allowed {
        return Lookup::Failed { reason: format!("{} was not started: {reason}", spec.name) };
    }
    let lock = start_locks().lock().unwrap().entry(key.clone()).or_default().clone();
    let _guard = lock.lock().await;
    if let Some(Slot::Ready(client)) = registry().lock().unwrap().get(&key) {
        if client.is_alive() {
            return Lookup::Ready(client.clone());
        }
    }
    match LspClient::start(&spec, &program, &root).await {
        Ok(client) => {
            let client = Arc::new(client);
            registry().lock().unwrap().insert(key, Slot::Ready(client.clone()));
            Lookup::Ready(client)
        }
        Err(reason) => {
            registry().lock().unwrap().insert(key, Slot::Failed { reason: reason.clone(), attempts: attempts + 1, at: Instant::now() });
            Lookup::Failed { reason }
        }
    }
}

/// Every running client (for workspace-wide diagnostics).
pub fn running() -> Vec<Arc<LspClient>> {
    registry()
        .lock()
        .unwrap()
        .values()
        .filter_map(|slot| match slot {
            Slot::Ready(client) if client.is_alive() => Some(client.clone()),
            _ => None,
        })
        .collect()
}

/// Stop servers: those serving `file`'s root, or all. Clears failure
/// records too, so the next use starts fresh. Returns the names stopped.
pub async fn stop(root_of: Option<&Path>) -> Vec<String> {
    let removed: Vec<(Key, Slot)> = {
        let mut reg = registry().lock().unwrap();
        let keys: Vec<Key> = reg.keys().filter(|(_, root)| root_of.is_none_or(|file| file.starts_with(root))).cloned().collect();
        keys.into_iter().filter_map(|k| reg.remove(&k).map(|slot| (k, slot))).collect()
    };
    let mut names = Vec::new();
    for ((name, _), slot) in removed {
        if let Slot::Ready(client) = slot {
            client.shutdown().await;
        }
        names.push(name);
    }
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roots_come_from_the_nearest_marker_and_cargo_workspaces() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::write(root.join("Cargo.toml"), "[workspace]\nmembers = [\"crates/a\"]\n").unwrap();
        std::fs::create_dir_all(root.join("crates/a/src")).unwrap();
        std::fs::write(root.join("crates/a/Cargo.toml"), "[package]\nname = \"a\"\n").unwrap();
        let file = root.join("crates/a/src/lib.rs");
        assert_eq!(find_root(&file, &["Cargo.toml".into()]).unwrap(), root);
        std::fs::create_dir_all(root.join("web")).unwrap();
        std::fs::write(root.join("web/package.json"), "{}").unwrap();
        assert_eq!(find_root(&root.join("web/x.ts"), &["tsconfig.json".into(), "package.json".into()]).unwrap(), root.join("web"));
        assert!(find_root(&root.join("web/x.ts"), &["nope".into()]).is_none());
    }

    #[test]
    fn settings_override_disable_and_add_servers() {
        let settings: CodeSettings = serde_json::from_value(serde_json::json!({
            "lsp": {
                "pyright": {"disabled": true},
                "gopls": {"command": ["/opt/gopls", "-remote=auto"]},
                "mylang": {"command": "mylang-ls", "args": ["--stdio"], "extensions": [".my"], "initialization": {"x": 1}}
            }
        }))
        .unwrap();
        let specs = table(&settings);
        assert!(!specs.iter().any(|s| s.name == "pyright"));
        let gopls = specs.iter().find(|s| s.name == "gopls").unwrap();
        assert_eq!((gopls.command.as_str(), gopls.args.clone()), ("/opt/gopls", vec!["-remote=auto".to_string()]));
        assert_eq!(specs[0].name, "mylang");
        assert_eq!(specs[0].extensions, vec!["my"]);
        assert_eq!(specs[0].init_options, Some(serde_json::json!({"x": 1})));
    }
}
