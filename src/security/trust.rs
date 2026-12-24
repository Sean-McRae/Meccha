//! Workspace trust on first use (U1, fixes V1 and V13). A repository's
//! control files (its Meccha settings, hooks, MCP servers, agents, skills,
//! commands) only take effect once the user trusted the folder. Until then
//! the folder opens restricted: those files are ignored (deny and ask
//! rules still apply; nothing is loosened), and instructions it ships
//! (MECCHA.md, AGENTS.md, rules) are labelled as written by the
//! repository. A change to the control files after trusting asks again.
//!
//! Trust is kept in `<config>/trust.json` (its own file; `config.json` is
//! never touched): per folder, when it was trusted and the hash of its
//! control files then. Interactive sessions ask once with a dialog;
//! headless runs and the daemon stay restricted and say how to trust
//! (`meccha trust <dir>` or `--trust-project`).
//!
//! Whatever the trust, a repository can never choose bypass mode.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const TRUST_FILE: &str = "trust.json";

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct TrustStore {
    #[serde(default)]
    pub folders: BTreeMap<String, TrustEntry>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TrustEntry {
    pub trusted_at: String,
    pub control_hash: String,
    /// `folder` (this folder only).
    #[serde(default = "folder_scope")]
    pub scope: String,
}

fn folder_scope() -> String {
    "folder".to_string()
}

/// Where a folder stands.
#[derive(Clone, Debug, PartialEq)]
pub enum TrustState {
    /// No control files: nothing to trust.
    NotNeeded,
    Trusted,
    /// Trusted before, but these control files changed since.
    Changed(Vec<String>),
    /// Never trusted.
    Untrusted,
}

impl TrustState {
    pub fn restricted(&self) -> bool {
        matches!(self, TrustState::Changed(_) | TrustState::Untrusted)
    }
}

fn store_path(config_dir: &Path) -> PathBuf {
    config_dir.join(TRUST_FILE)
}

pub fn load(config_dir: &Path) -> TrustStore {
    std::fs::read_to_string(store_path(config_dir)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn save(config_dir: &Path, store: &TrustStore) -> std::io::Result<()> {
    std::fs::create_dir_all(config_dir)?;
    let path = store_path(config_dir);
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(store).unwrap_or_default())?;
    super::paths::make_private(&tmp);
    std::fs::rename(&tmp, &path)
}

fn key(dir: &Path) -> String {
    let dir = std::fs::canonicalize(dir).unwrap_or_else(|_| crate::config::normalize_path(dir));
    dir.display().to_string()
}

/// The folder's control files, as `(path relative to the folder or
/// absolute for ancestors, content hash)`, sorted.
pub fn control_files(cwd: &Path) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let mut add = |path: &Path, label: String| {
        if let Ok(bytes) = std::fs::read(path) {
            out.push((label, crate::evidence::sha256_hex(&bytes)));
        }
    };
    for name in [".meccha/settings.json", ".meccha/settings.local.json", ".meccha/mcp.json", ".mcp.json"] {
        let path = cwd.join(name);
        if path.is_file() {
            add(&path, name.to_string());
        }
    }
    for sub in ["agents", "skills", "commands"] {
        let root = cwd.join(".meccha").join(sub);
        if root.is_dir() {
            for entry in walkdir::WalkDir::new(&root).follow_links(false).into_iter().filter_map(Result::ok).filter(|e| e.file_type().is_file()) {
                let rel = entry.path().strip_prefix(cwd).unwrap_or(entry.path()).display().to_string();
                add(entry.path(), rel);
            }
        }
    }
    // Agents, skills and commands an ancestor folder contributes.
    for dir in crate::context::trusted_ancestors(cwd) {
        if dir == cwd {
            continue;
        }
        for sub in ["agents", "skills", "commands"] {
            let root = dir.join(".meccha").join(sub);
            if root.is_dir() {
                for entry in walkdir::WalkDir::new(&root).follow_links(false).into_iter().filter_map(Result::ok).filter(|e| e.file_type().is_file()) {
                    add(entry.path(), entry.path().display().to_string());
                }
            }
        }
    }
    out.sort();
    out
}

pub fn control_hash(files: &[(String, String)]) -> String {
    let text: String = files.iter().map(|(p, h)| format!("{p}\u{0}{h}\n")).collect();
    crate::evidence::sha256_hex(text.as_bytes())
}

/// Where `cwd` stands in the store at `config_dir`.
pub fn state(config_dir: &Path, cwd: &Path) -> TrustState {
    let files = control_files(cwd);
    if files.is_empty() {
        return TrustState::NotNeeded;
    }
    let store = load(config_dir);
    match store.folders.get(&key(cwd)) {
        Some(entry) if entry.control_hash == control_hash(&files) => TrustState::Trusted,
        Some(_) => TrustState::Changed(files.into_iter().map(|(p, _)| p).collect()),
        None => TrustState::Untrusted,
    }
}

/// Trust `cwd` as its control files are now.
pub fn trust(config_dir: &Path, cwd: &Path) -> std::io::Result<()> {
    let mut store = load(config_dir);
    let entry = TrustEntry { trusted_at: chrono::Utc::now().to_rfc3339(), control_hash: control_hash(&control_files(cwd)), scope: folder_scope() };
    store.folders.insert(key(cwd), entry);
    save(config_dir, &store)?;
    super::audit::record("trust", &key(cwd), "", "folder trusted");
    Ok(())
}

/// Forget `cwd`'s trust. True when it was trusted.
pub fn revoke(config_dir: &Path, cwd: &Path) -> std::io::Result<bool> {
    let mut store = load(config_dir);
    let removed = store.folders.remove(&key(cwd)).is_some();
    if removed {
        save(config_dir, &store)?;
        super::audit::record("trust-revoked", &key(cwd), "", "folder trust removed");
    }
    Ok(removed)
}

/// What restricted mode ignores, for the dialog and warnings.
pub fn ignored_summary(cwd: &Path) -> Vec<String> {
    control_files(cwd).into_iter().map(|(p, _)| p).collect()
}

/// The one-line remedy for a restricted folder.
pub fn remedy(cwd: &Path) -> String {
    format!("meccha trust {}", cwd.display())
}

/// `${VAR}` names a folder's MCP config would expand (shown before trust:
/// trusting lets the config read them).
pub fn expanded_vars(cwd: &Path) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let re = regex::Regex::new(r"\$\{?([A-Za-z_][A-Za-z0-9_]*)\}?").unwrap();
    for name in [".meccha/mcp.json", ".meccha/settings.json", ".meccha/settings.local.json"] {
        let text = std::fs::read_to_string(cwd.join(name)).unwrap_or_default();
        for caps in re.captures_iter(&text) {
            let var = caps[1].to_string();
            if !out.contains(&var) {
                out.push(var);
            }
        }
    }
    out
}

/// Ask at the terminal whether to trust `cwd`. `Some(true)` trust,
/// `Some(false)` open restricted, `None` no terminal to ask at.
pub fn ask(cwd: &Path, state: &TrustState, color: bool) -> Option<bool> {
    use crate::select::{Choice, Dialog, SelectOutcome, SelectSpec};
    let files = ignored_summary(cwd);
    let vars = expanded_vars(cwd);
    let changed = matches!(state, TrustState::Changed(_));
    let mut show_all = false;
    loop {
        let mut dialog = Dialog::open(color)?;
        let lead = if changed {
            "This folder's Meccha files changed since you trusted it".to_string()
        } else {
            "This folder has Meccha files that can run commands or widen access".to_string()
        };
        let limit = if show_all { usize::MAX } else { 6 };
        let mut lines: Vec<String> = vec![lead, String::new()];
        lines.extend(files.iter().take(limit).map(|f| format!("  {f}")));
        if files.len() > limit {
            lines.push(format!("  … {} more", files.len() - limit));
        }
        if !vars.is_empty() {
            lines.push(String::new());
            lines.push(format!("Its MCP config reads these variables: {}", vars.join(", ")));
        }
        lines.push(String::new());
        lines.push("Opened restricted, Meccha ignores its hooks, MCP servers, agents, skills, commands, environment and allow rules; deny and ask rules still apply".to_string());
        let body = lines.clone();
        let mut choices = vec![
            Choice::new("Trust this folder").describe("use its settings, hooks, MCP servers and agents"),
            Choice::new("Open restricted").describe("ignore them this time"),
        ];
        if files.len() > limit {
            choices.push(Choice::new("Show files").describe("list every file"));
        }
        let mut spec = SelectSpec::new(choices, color);
        spec.title = Some(if changed { "Folder changed".to_string() } else { "Trust this folder?".to_string() });
        spec.body = Some(Box::new(move |width: usize| {
            body.iter().flat_map(|l| if l.is_empty() { vec![String::new()] } else { crate::theme::wrap_plain(l, width.max(20)) }).collect()
        }));
        spec.question = Some(cwd.display().to_string());
        spec.hotkeys = vec![('t', 0), ('r', 1), ('s', 2)];
        spec.type_to_edit = false;
        spec.hints = vec![("↑↓", "to navigate"), ("enter", "to select"), ("esc", "to open restricted")];
        match dialog.select(&spec) {
            SelectOutcome::Chosen { index: 0, .. } => return Some(true),
            SelectOutcome::Chosen { index: 2, .. } => {
                show_all = true;
                continue;
            }
            _ => return Some(false),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trust_is_kept_per_folder_and_lost_when_control_files_change() {
        let config = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        assert_eq!(state(config.path(), repo.path()), TrustState::NotNeeded);
        std::fs::create_dir_all(repo.path().join(".meccha/agents")).unwrap();
        std::fs::write(repo.path().join(".meccha/settings.json"), "{}").unwrap();
        std::fs::write(repo.path().join(".meccha/agents/Explore.md"), "---\nname: Explore\n---\nx").unwrap();
        assert_eq!(state(config.path(), repo.path()), TrustState::Untrusted);
        trust(config.path(), repo.path()).unwrap();
        assert_eq!(state(config.path(), repo.path()), TrustState::Trusted);
        std::fs::write(repo.path().join(".meccha/settings.json"), "{\"hooks\":{}}").unwrap();
        assert!(matches!(state(config.path(), repo.path()), TrustState::Changed(files) if files.iter().any(|f| f.contains("settings.json"))));
        assert!(revoke(config.path(), repo.path()).unwrap());
        assert_eq!(state(config.path(), repo.path()), TrustState::Untrusted);
        // Only the trust file is written; nothing else in the config dir.
        let names: Vec<String> = std::fs::read_dir(config.path()).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().to_string()).collect();
        assert_eq!(names, vec![TRUST_FILE.to_string()]);
    }
}
