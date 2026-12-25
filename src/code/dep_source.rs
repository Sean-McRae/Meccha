//! `DepSource`: the on-disk source of the exact version of a dependency
//! the project locks, so the model reads the real API instead of
//! recalling a different version's. Cargo (Cargo.lock → the registry or
//! git checkout under CARGO_HOME), npm/pnpm/yarn (node_modules), Python
//! (the project's virtualenv or the interpreter's site-packages, checked
//! against poetry.lock/uv.lock/requirements pins) and Go (go.mod →
//! GOMODCACHE).

use super::outline;
use super::{language_of, str_arg};
use crate::provider::ToolDef;
use crate::tools::{ToolContext, ToolOutcome};
use futures_util::future::BoxFuture;
use regex::Regex;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub fn tool_def() -> ToolDef {
    ToolDef::new(
        "DepSource",
        "Find the source code of a dependency at the exact version this project locks (Cargo.lock, package-lock/node_modules, poetry.lock/uv.lock/site-packages, go.mod), and read it: with symbol, the definition (\"Client::send\", \"useQuery\", \"Session.request\"); with file_path, a file inside the package; with neither, where it is, its version and entry points. Use it instead of guessing a library's API from memory: the locked version may differ from the one you know.",
        json!({
            "type": "object",
            "properties": {
                "name": {"type": "string", "description": "Package name: crate, npm package, Python distribution or import name, or Go module path."},
                "symbol": {"type": "string", "description": "A function, type or method to show the definition of."},
                "file_path": {"type": "string", "description": "A file inside the package, relative to its root."},
                "ecosystem": {"type": "string", "enum": ["cargo", "npm", "python", "go"], "description": "When the name exists in more than one."}
            },
            "required": ["name"]
        }),
    )
}

/// A located dependency.
#[derive(Debug, Clone, PartialEq)]
pub struct Located {
    pub ecosystem: &'static str,
    pub name: String,
    pub version: String,
    pub dir: PathBuf,
    /// Where the version comes from (the lock file), or a mismatch note.
    pub note: String,
}

fn upward(start: &Path, file: &str) -> Option<PathBuf> {
    start.ancestors().map(|d| d.join(file)).find(|p| p.exists())
}

fn home() -> PathBuf {
    crate::config::home_dir()
}

// --- Cargo -----------------------------------------------------------------

fn cargo_home() -> PathBuf {
    std::env::var_os("CARGO_HOME").map(PathBuf::from).unwrap_or_else(|| home().join(".cargo"))
}

/// `[[package]]` entries of a Cargo.lock: (name, version, source).
fn cargo_lock_packages(text: &str) -> Vec<(String, String, Option<String>)> {
    let mut out = Vec::new();
    for block in text.split("[[package]]").skip(1) {
        let field = |key: &str| {
            block.lines().map(str::trim).find_map(|l| l.strip_prefix(key).map(str::trim_start).and_then(|r| r.strip_prefix('=')).map(|v| v.trim().trim_matches('"').to_string()))
        };
        if let (Some(name), Some(version)) = (field("name"), field("version")) {
            out.push((name, version, field("source")));
        }
    }
    out
}

fn locate_cargo(cwd: &Path, name: &str) -> Result<Option<Located>, String> {
    let Some(lock) = upward(cwd, "Cargo.lock") else { return Ok(None) };
    let text = crate::code::read_to_string(&lock).map_err(|e| e.to_string())?;
    let wanted = name.replace('-', "_");
    let mut matches: Vec<(String, String, Option<String>)> = cargo_lock_packages(&text).into_iter().filter(|(n, _, _)| n.replace('-', "_") == wanted).collect();
    if matches.is_empty() {
        return Ok(None);
    }
    // Several versions locked: the newest is usually the direct dependency.
    matches.sort_by_key(|a| std::cmp::Reverse(version_key(&a.1)));
    let others: Vec<String> = matches.iter().skip(1).map(|(_, v, _)| v.clone()).collect();
    let (crate_name, version, source) = matches.remove(0);
    let mut note = format!("locked in {}", lock.display());
    if !others.is_empty() {
        note.push_str(&format!("; also locked: {}", others.join(", ")));
    }
    let Some(source) = source else {
        return Err(format!("{crate_name} {version} is a path dependency of this workspace; read it there directly."));
    };
    let home = cargo_home();
    if source.starts_with("git+") {
        let rev = source.rsplit('#').next().unwrap_or("");
        let short = &rev[..rev.len().min(7)];
        let checkouts = home.join("git/checkouts");
        for entry in std::fs::read_dir(&checkouts).into_iter().flatten().flatten() {
            let candidate = entry.path().join(short);
            if entry.file_name().to_string_lossy().starts_with(&format!("{crate_name}-")) && candidate.exists() {
                let dir = find_crate_in(&candidate, &crate_name).unwrap_or(candidate);
                return Ok(Some(Located { ecosystem: "cargo", name: crate_name, version: format!("{version} (git {short})"), dir, note }));
            }
        }
        // The checkout directory is named for the repository, not the crate.
        for entry in std::fs::read_dir(&checkouts).into_iter().flatten().flatten() {
            let candidate = entry.path().join(short);
            if let Some(dir) = candidate.exists().then(|| find_crate_in(&candidate, &crate_name)).flatten() {
                return Ok(Some(Located { ecosystem: "cargo", name: crate_name, version: format!("{version} (git {short})"), dir, note }));
            }
        }
        return Err(format!("{crate_name} {version} comes from {source}, which is not checked out under {}. Run `cargo fetch`.", checkouts.display()));
    }
    let registry = home.join("registry/src");
    let folder = format!("{crate_name}-{version}");
    for index in std::fs::read_dir(&registry).into_iter().flatten().flatten() {
        let dir = index.path().join(&folder);
        if dir.is_dir() {
            return Ok(Some(Located { ecosystem: "cargo", name: crate_name, version, dir, note }));
        }
    }
    Err(format!("{crate_name} {version} is locked but its source is not under {}. Run `cargo fetch` (or a build) first.", registry.display()))
}

/// The directory under `root` holding the crate `name` (a git checkout may
/// be a whole workspace).
fn find_crate_in(root: &Path, name: &str) -> Option<PathBuf> {
    let re = Regex::new(&format!(r#"(?m)^\s*name\s*=\s*"{}""#, regex::escape(name))).ok()?;
    walk_dep(root, 2_000).into_iter().filter(|p| p.file_name().is_some_and(|n| n == "Cargo.toml")).find(|p| crate::code::read_to_string(p).is_ok_and(|t| re.is_match(&t))).and_then(|p| p.parent().map(Path::to_path_buf))
}

fn version_key(v: &str) -> Vec<u64> {
    v.split(|c: char| !c.is_ascii_digit()).filter(|s| !s.is_empty()).filter_map(|s| s.parse().ok()).collect()
}

// --- npm --------------------------------------------------------------------

fn locate_npm(cwd: &Path, name: &str) -> Result<Option<Located>, String> {
    for dir in cwd.ancestors() {
        let package = dir.join("node_modules").join(name);
        let manifest = package.join("package.json");
        if !manifest.is_file() {
            continue;
        }
        let meta: Value = serde_json::from_str(&crate::code::read_to_string(&manifest).unwrap_or_default()).unwrap_or(Value::Null);
        let version = meta.get("version").and_then(Value::as_str).unwrap_or("?").to_string();
        let mut note = String::from("installed in node_modules");
        if let Some(locked) = npm_locked_version(dir, name) {
            if locked != version {
                note = format!("installed {version} but the lock file says {locked}: run the package manager's install");
            } else {
                note = "matches package-lock.json".into();
            }
        }
        let dir = package.canonicalize().unwrap_or(package);
        return Ok(Some(Located { ecosystem: "npm", name: name.to_string(), version, dir, note }));
    }
    Ok(None)
}

fn npm_locked_version(dir: &Path, name: &str) -> Option<String> {
    let lock: Value = serde_json::from_str(&crate::code::read_to_string(dir.join("package-lock.json")).ok()?).ok()?;
    lock.pointer(&format!("/packages/node_modules~1{}/version", name.replace('~', "~0").replace('/', "~1")))
        .or_else(|| lock.get("dependencies").and_then(|d| d.get(name)).and_then(|d| d.get("version")))
        .and_then(Value::as_str)
        .map(str::to_string)
}

// --- Python -----------------------------------------------------------------

fn normalize_dist(name: &str) -> String {
    name.to_ascii_lowercase().replace(['-', '.'], "_")
}

/// site-packages directories: the project's virtualenvs first.
fn site_packages(cwd: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for venv in [".venv", "venv", "env", ".env"] {
        let Some(base) = cwd.ancestors().map(|d| d.join(venv)).find(|p| p.join("pyvenv.cfg").exists()) else { continue };
        for lib in ["lib", "lib64"] {
            for entry in std::fs::read_dir(base.join(lib)).into_iter().flatten().flatten() {
                let site = entry.path().join("site-packages");
                if site.is_dir() {
                    out.push(site);
                }
            }
        }
        let windows = base.join("Lib").join("site-packages");
        if windows.is_dir() {
            out.push(windows);
        }
    }
    out
}

async fn interpreter_site_packages() -> Vec<PathBuf> {
    let Some(python) = super::find_executable("python3").or_else(|| super::find_executable("python")) else { return Vec::new() };
    let script = "import site,sys\nprint('\\n'.join(site.getsitepackages()+[site.getusersitepackages()]))";
    match super::run_program(&python, &["-I".into(), "-c".into(), script.into()], Path::new("."), None, Duration::from_secs(10)).await {
        Some((0, out, _)) => out.lines().map(PathBuf::from).filter(|p| p.is_dir()).collect(),
        _ => Vec::new(),
    }
}

fn python_locked_version(cwd: &Path, dist: &str) -> Option<(String, &'static str)> {
    let wanted = normalize_dist(dist);
    for (file, label) in [("poetry.lock", "poetry.lock"), ("uv.lock", "uv.lock"), ("pdm.lock", "pdm.lock")] {
        let Some(path) = upward(cwd, file) else { continue };
        let text = crate::code::read_to_string(path).ok()?;
        for block in text.split("[[package]]").skip(1) {
            let field = |key: &str| block.lines().map(str::trim).find_map(|l| l.strip_prefix(key).map(str::trim_start).and_then(|r| r.strip_prefix('=')).map(|v| v.trim().trim_matches('"').to_string()));
            if field("name").is_some_and(|n| normalize_dist(&n) == wanted) {
                return field("version").map(|v| (v, label));
            }
        }
    }
    let requirements = upward(cwd, "requirements.txt")?;
    let text = crate::code::read_to_string(requirements).ok()?;
    text.lines().find_map(|l| {
        let (name, version) = l.split_once("==")?;
        (normalize_dist(name.trim()) == wanted).then(|| (version.split([';', ' ', '#']).next().unwrap_or("").trim().to_string(), "requirements.txt"))
    })
}

async fn locate_python(cwd: &Path, name: &str) -> Result<Option<Located>, String> {
    let mut sites = site_packages(cwd);
    let venv_found = !sites.is_empty();
    sites.extend(interpreter_site_packages().await);
    let wanted = normalize_dist(name);
    for site in &sites {
        // The distribution's metadata: version and the import names it installs.
        let mut version = None;
        let mut tops: Vec<String> = Vec::new();
        for entry in std::fs::read_dir(site).into_iter().flatten().flatten() {
            let file = entry.file_name().to_string_lossy().into_owned();
            let Some(stem) = file.strip_suffix(".dist-info") else { continue };
            let (dist, ver) = stem.rsplit_once('-').unwrap_or((stem, ""));
            if normalize_dist(dist) == wanted {
                version = Some(ver.to_string());
                tops = crate::code::read_to_string(entry.path().join("top_level.txt")).unwrap_or_default().lines().map(str::trim).filter(|l| !l.is_empty()).map(str::to_string).collect();
                break;
            }
        }
        let mut candidates: Vec<String> = tops;
        candidates.push(name.replace('-', "_"));
        candidates.push(wanted.clone());
        for module in candidates {
            let package = site.join(&module);
            let single = site.join(format!("{module}.py"));
            let dir = if package.is_dir() { package } else if single.is_file() { single } else { continue };
            let version = version.clone().unwrap_or_else(|| "?".into());
            let mut note = format!("installed in {}", site.display());
            if !venv_found && site_packages(cwd).is_empty() {
                note.push_str(" (the interpreter's, no project virtualenv found)");
            }
            if let Some((locked, file)) = python_locked_version(cwd, name) {
                note = if locked == version { format!("{note}; matches {file}") } else { format!("{note}; {file} locks {locked}, so the installed {version} may differ") };
            }
            return Ok(Some(Located { ecosystem: "python", name: name.to_string(), version, dir, note }));
        }
    }
    Ok(None)
}

// --- Go ---------------------------------------------------------------------

/// Module path escaping of the Go module cache (`Foo` → `!foo`).
fn go_escape(path: &str) -> String {
    path.chars().map(|c| if c.is_ascii_uppercase() { format!("!{}", c.to_ascii_lowercase()) } else { c.to_string() }).collect()
}

async fn locate_go(cwd: &Path, name: &str) -> Result<Option<Located>, String> {
    let Some(gomod) = upward(cwd, "go.mod") else { return Ok(None) };
    let text = crate::code::read_to_string(&gomod).map_err(|e| e.to_string())?;
    // `require x v1` lines and `require ( ... )` blocks alike; the longest
    // module path that the name starts with (a package inside a module).
    let re = Regex::new(r"(?m)^\s*(?:require\s+)?([A-Za-z0-9._~/-]+\.[A-Za-z0-9._~/-]+)\s+(v[0-9][^\s]*)").unwrap();
    let mut best: Option<(String, String)> = None;
    for c in re.captures_iter(&text) {
        let (module, version) = (c[1].to_string(), c[2].to_string());
        let fits = name == module || name.starts_with(&format!("{module}/")) || module.ends_with(&format!("/{name}"));
        if fits && best.as_ref().is_none_or(|(m, _)| module.len() > m.len()) {
            best = Some((module, version));
        }
    }
    let Some((module, version)) = best else { return Ok(None) };
    let cache = match std::env::var_os("GOMODCACHE").map(PathBuf::from) {
        Some(dir) => dir,
        None => match super::find_executable("go") {
            // GOTOOLCHAIN=local: a `toolchain` line in the project's go.mod
            // must not make `go` download and run another toolchain.
            Some(go) => match super::run_program_env(&go, &["env".into(), "GOMODCACHE".into()], cwd, None, &[("GOTOOLCHAIN".into(), "local".into())], Duration::from_secs(10)).await {
                Ok((0, out, _)) if !out.trim().is_empty() => PathBuf::from(out.trim()),
                _ => home().join("go/pkg/mod"),
            },
            None => std::env::var_os("GOPATH").map(|p| PathBuf::from(p).join("pkg/mod")).unwrap_or_else(|| home().join("go/pkg/mod")),
        },
    };
    let dir = cache.join(format!("{}@{}", go_escape(&module), version));
    let sub = name.strip_prefix(&module).unwrap_or("").trim_start_matches('/');
    let dir = if sub.is_empty() { dir } else { dir.join(sub) };
    if !dir.exists() {
        return Err(format!("{module} {version} is required in go.mod but not in the module cache ({}). Run `go mod download`.", cache.display()));
    }
    Ok(Some(Located { ecosystem: "go", name: module, version, dir, note: format!("required in {}", gomod.display()) }))
}

// --- The tool ---------------------------------------------------------------

/// Locate `name` in the project's ecosystems (one when given).
pub async fn locate(cwd: &Path, name: &str, ecosystem: Option<&str>) -> Result<Located, String> {
    let mut errors = Vec::new();
    let mut tried = Vec::new();
    for eco in ["cargo", "npm", "python", "go"] {
        if ecosystem.is_some_and(|e| e != eco) {
            continue;
        }
        let result = match eco {
            "cargo" => locate_cargo(cwd, name),
            "npm" => locate_npm(cwd, name),
            "python" => {
                // Only when the project is Python, or asked for.
                let python_project = ["pyproject.toml", "setup.py", "requirements.txt", "poetry.lock", "uv.lock", "setup.cfg"].iter().any(|f| upward(cwd, f).is_some());
                if !python_project && ecosystem.is_none() {
                    continue;
                }
                locate_python(cwd, name).await
            }
            _ => locate_go(cwd, name).await,
        };
        tried.push(eco);
        match result {
            Ok(Some(found)) => return Ok(found),
            Ok(None) => {}
            Err(err) => errors.push(err),
        }
    }
    if let Some(err) = errors.into_iter().next() {
        return Err(err);
    }
    Err(format!("`{name}` is not a locked or installed dependency of this project (looked in: {}). Check the name as the manifest spells it.", if tried.is_empty() { "nothing".to_string() } else { tried.join(", ") }))
}

/// Files under a dependency directory, without the project's ignore rules
/// (dependency folders are usually ignored).
fn walk_dep(root: &Path, limit: usize) -> Vec<PathBuf> {
    if root.is_file() {
        return vec![root.to_path_buf()];
    }
    let walker = ignore::WalkBuilder::new(root)
        .standard_filters(false)
        .hidden(true)
        .filter_entry(|e| !(e.file_type().is_some_and(|t| t.is_dir()) && e.file_name().to_str().is_some_and(|n| matches!(n, "node_modules" | "target" | ".git" | "__pycache__" | "testdata"))))
        .sort_by_file_path(|a, b| a.cmp(b))
        .build();
    walker.flatten().filter(|e| e.file_type().is_some_and(|t| t.is_file())).map(|e| e.into_path()).take(limit).collect()
}

fn shown(found: &Located, path: &Path) -> String {
    path.strip_prefix(&found.dir).map(|p| p.display().to_string()).unwrap_or_else(|_| path.display().to_string())
}

pub fn run<'a>(ctx: &'a ToolContext, input: &'a Value) -> BoxFuture<'a, ToolOutcome> {
    Box::pin(run_unboxed(ctx, input))
}

async fn run_unboxed(ctx: &ToolContext, input: &Value) -> ToolOutcome {
    let Some(name) = str_arg(input, "name") else { return ToolOutcome::err("DepSource requires 'name'.") };
    let found = match locate(&ctx.cwd, name, str_arg(input, "ecosystem")).await {
        Ok(f) => f,
        Err(err) => return ToolOutcome::err(err),
    };
    let mut out = format!("{} {} ({}) at {}\n", found.name, found.version, found.note, found.dir.display());
    if let Some(file) = str_arg(input, "file_path") {
        let path = found.dir.join(file.trim_start_matches('/'));
        if !path.starts_with(&found.dir) || path.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
            return ToolOutcome::err("file_path must stay inside the package.");
        }
        let Ok(text) = crate::code::read_to_string(&path) else {
            let near: Vec<String> = walk_dep(&found.dir, 5_000).iter().filter(|p| p.file_name() == Path::new(file).file_name()).take(5).map(|p| shown(&found, p)).collect();
            return ToolOutcome::err(format!("{file} is not in {} {}.{}", found.name, found.version, if near.is_empty() { String::new() } else { format!(" Did you mean: {}?", near.join(", ")) }));
        };
        for (i, line) in text.lines().enumerate().take(400) {
            out.push_str(&format!("{:>6}\t{line}\n", i + 1));
        }
        if text.lines().count() > 400 {
            out.push_str(&format!("[{} more lines; Read {} with offset to see them]\n", text.lines().count() - 400, path.display()));
        }
        return ToolOutcome::ok(out.trim_end().to_string());
    }
    if let Some(symbol) = str_arg(input, "symbol") {
        let short = symbol.rsplit(['.', ':']).next().unwrap_or(symbol);
        let container = symbol.strip_suffix(short).unwrap_or("").trim_end_matches(['.', ':']).rsplit(['.', ':']).next().unwrap_or("").to_string();
        let files = walk_dep(&found.dir, 20_000);
        let mut defs = Vec::new();
        for path in files.iter().filter(|p| language_of(p).is_some_and(super::is_source_language)) {
            let Ok(text) = crate::code::read_to_string(path) else { continue };
            if !text.contains(short) {
                continue;
            }
            let Some(o) = outline::outline(path, &text) else { continue };
            for s in o.symbols.into_iter().filter(|s| s.name == short && (container.is_empty() || s.container.as_deref() == Some(container.as_str()))) {
                defs.push((path.clone(), s, text.clone()));
            }
            if defs.len() >= 20 {
                break;
            }
        }
        // Public API before tests, examples and private helpers.
        defs.sort_by_key(|(p, s, _)| {
            let p = p.to_string_lossy();
            (p.contains("test") || p.contains("example") || p.contains("bench"), !s.signature.starts_with("pub") && !s.signature.starts_with("export"), p.len())
        });
        if defs.is_empty() {
            return ToolOutcome::ok(format!("{out}No definition of `{symbol}` found in the package. It may be generated by a macro or re-exported under another name; try file_path or Grep in {}.", found.dir.display()));
        }
        out.push_str(&format!("{} definition{} of `{symbol}`:", defs.len(), if defs.len() == 1 { "" } else { "s" }));
        for (i, (path, s, text)) in defs.iter().enumerate() {
            out.push_str(&format!("\n\n{}:{}  {} {}", shown(&found, path), s.line + 1, s.kind, s.qualified()));
            // The first in full (bounded), the rest as signatures.
            if i == 0 {
                let lines: Vec<&str> = text.lines().collect();
                let stop = s.end.min(s.start + 149).min(lines.len().saturating_sub(1));
                for (n, line) in lines.iter().enumerate().take(stop + 1).skip(s.start) {
                    out.push_str(&format!("\n{:>6}\t{line}", n + 1));
                }
                if s.end > stop {
                    out.push_str(&format!("\n[… {} more lines]", s.end - stop));
                }
            } else {
                out.push_str(&format!("\n  {}", s.signature));
            }
        }
        return ToolOutcome::ok(out);
    }
    // Overview: entry points and layout.
    let files = walk_dep(&found.dir, 5_000);
    let entries = ["src/lib.rs", "lib.rs", "__init__.py", "index.d.ts", "index.js", "package.json", "README.md", "README.rst", "README", "doc.go"];
    let picked: Vec<String> = entries.iter().filter(|e| found.dir.join(e).is_file()).map(|e| e.to_string()).collect();
    if !picked.is_empty() {
        out.push_str(&format!("Entry points: {}\n", picked.join(", ")));
    }
    out.push_str(&format!("{} files; source layout:", files.len()));
    let source: Vec<&PathBuf> = files.iter().filter(|p| language_of(p).is_some_and(super::is_source_language)).collect();
    for path in source.iter().take(60) {
        out.push_str(&format!("\n  {}", shown(&found, path)));
    }
    if source.len() > 60 {
        out.push_str(&format!("\n  (+{} more)", source.len() - 60));
    }
    out.push_str("\nPass symbol to read a definition, or file_path to read a file.");
    ToolOutcome::ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_cargo_lock_and_escapes_go_paths() {
        let lock = "version = 3\n\n[[package]]\nname = \"serde\"\nversion = \"1.0.200\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\n\n[[package]]\nname = \"demo\"\nversion = \"0.1.0\"\n";
        let packages = cargo_lock_packages(lock);
        assert_eq!(packages[0], ("serde".into(), "1.0.200".into(), Some("registry+https://github.com/rust-lang/crates.io-index".into())));
        assert_eq!(packages[1].2, None);
        assert_eq!(go_escape("github.com/BurntSushi/toml"), "github.com/!burnt!sushi/toml");
        assert!(version_key("1.10.0") > version_key("1.9.3"));
    }

    #[tokio::test]
    async fn finds_npm_packages_and_their_definitions() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let pkg = root.join("node_modules/tiny-lib");
        std::fs::create_dir_all(pkg.join("src")).unwrap();
        std::fs::write(pkg.join("package.json"), r#"{"name": "tiny-lib", "version": "2.3.4", "main": "src/index.js"}"#).unwrap();
        std::fs::write(pkg.join("src/index.js"), "export function connect(url, opts) {\n  return open(url);\n}\n").unwrap();
        std::fs::write(root.join("package-lock.json"), r#"{"packages": {"node_modules/tiny-lib": {"version": "2.3.4"}}}"#).unwrap();
        let ctx = crate::tools::tests::test_context(&root);
        let out = run(&ctx, &json!({"name": "tiny-lib", "symbol": "connect"})).await;
        assert!(!out.is_error, "{}", out.output);
        assert!(out.output.starts_with("tiny-lib 2.3.4 (matches package-lock.json)"), "{}", out.output);
        assert!(out.output.contains("src/index.js:1  function connect") && out.output.contains("     2\t  return open(url);"), "{}", out.output);
        let file = run(&ctx, &json!({"name": "tiny-lib", "file_path": "package.json"})).await;
        assert!(file.output.contains("\"version\": \"2.3.4\""), "{}", file.output);
        let escape = run(&ctx, &json!({"name": "tiny-lib", "file_path": "../../secret"})).await;
        assert!(escape.is_error);
        let missing = run(&ctx, &json!({"name": "nothing-here", "ecosystem": "npm"})).await;
        assert!(missing.is_error && missing.output.contains("not a locked or installed dependency"), "{}", missing.output);
    }

    #[tokio::test]
    async fn finds_this_projects_locked_crates_when_fetched() {
        // Meccha's own Cargo.lock; skipped where the registry is not populated.
        let cwd = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        match locate(&cwd, "similar", Some("cargo")).await {
            Ok(found) => {
                assert_eq!(found.version, "2.6.0");
                assert!(found.dir.join("src/lib.rs").is_file(), "{found:?}");
            }
            Err(err) => eprintln!("skipping: {err}"),
        }
    }
}
