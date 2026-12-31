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
    /// The control files then, with their hashes, to say what changed since.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub files: BTreeMap<String, String>,
    /// That Meccha wrote this, for the person (see [`super::agreed`]).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub seal: String,
}

impl TrustEntry {
    fn sealed_text(&self, folder: &str) -> String {
        let files = self.files.iter().map(|(p, h)| format!("{p}\0{h}"));
        [folder, &self.trusted_at, &self.control_hash, &self.scope].into_iter().map(str::to_string).chain(files).collect::<Vec<_>>().join("\n")
    }

    fn sign(&mut self, folder: &str) {
        self.seal = crate::talk::auth::seal("trust", &self.sealed_text(folder)).unwrap_or_default();
    }

    fn genuine(&self, folder: &str) -> bool {
        crate::talk::auth::sealed("trust", &self.sealed_text(folder), &self.seal)
    }
}

/// Folders trusted before there were seals: theirs, as the book of what they
/// agreed to begins.
pub(super) fn seal_all(config_dir: &Path) {
    let mut store = load(config_dir);
    if store.folders.is_empty() {
        return;
    }
    store.folders.iter_mut().for_each(|(folder, entry)| entry.sign(folder));
    if let Err(why) = save(config_dir, &store) {
        log::warn!("the trusted folders could not be sealed: {why}");
    }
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
    let real = meccha_sys::path::canonicalize(dir).unwrap_or_else(|_| {
        // One that is gone: what is left of its way there, and the rest.
        let dir = crate::config::normalize_path(dir);
        dir.ancestors().skip(1).find_map(|a| Some(meccha_sys::path::canonicalize(a).ok()?.join(dir.strip_prefix(a).ok()?))).unwrap_or(dir.clone())
    });
    real.display().to_string()
}

/// The folder's control files, as `(path relative to the folder or
/// absolute for ancestors, content hash)`, sorted.
pub fn control_files(cwd: &Path) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let mut add = |path: &Path, label: String| {
        let Ok(meta) = std::fs::metadata(path) else { return };
        // Only definitions and settings are hashed by content. The media and
        // other resources of a skill (sounds, pictures, models, archives) can
        // be hundreds of megabytes: hashing them on every launch made startup
        // wait seconds for files that rarely change. Their size and change
        // time still say when they were touched.
        let control = path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
            matches!(e.to_ascii_lowercase().as_str(), "md" | "json" | "toml" | "yaml" | "yml")
        });
        let digest = if control && meta.len() <= 4 * 1024 * 1024 {
            match std::fs::read(path) {
                Ok(bytes) => crate::evidence::sha256_hex(&bytes),
                Err(_) => return,
            }
        } else {
            let mtime = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_nanos());
            format!("asset:{:x}:{:x}", meta.len(), mtime)
        };
        out.push((label, digest));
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
                let rel = meccha_sys::path::shown(entry.path().strip_prefix(cwd).unwrap_or(entry.path()));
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
    let (store, folder) = (load(config_dir), key(cwd));
    match store.folders.get(&folder) {
        // Written there by something else than Meccha for the person.
        Some(entry) if !entry.genuine(&folder) && super::agreed::Book::open(config_dir).begun() => TrustState::Untrusted,
        Some(entry) if entry.control_hash == control_hash(&files) => TrustState::Trusted,
        Some(_) => TrustState::Changed(files.into_iter().map(|(p, _)| p).collect()),
        None => TrustState::Untrusted,
    }
}

/// Trust `cwd` as its control files are now.
pub fn trust(config_dir: &Path, cwd: &Path) -> std::io::Result<()> {
    trust_seen(config_dir, cwd, &control_files(cwd))
}

/// Trust `cwd` with the control files as they were when the user saw them.
fn trust_seen(config_dir: &Path, cwd: &Path, files: &[(String, String)]) -> std::io::Result<()> {
    let mut store = load(config_dir);
    let mut entry = TrustEntry { trusted_at: chrono::Utc::now().to_rfc3339(), control_hash: control_hash(files), scope: folder_scope(), files: files.iter().cloned().collect(), seal: String::new() };
    entry.sign(&key(cwd));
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

/// Let `write` change the folder's control files under `place` because the
/// user just asked for it in Meccha: a folder that was trusted (or had
/// nothing to trust) stays so, instead of being distrusted for Meccha's own
/// file. Anything else that changed meanwhile still asks.
pub fn keeping<T>(config_dir: &Path, cwd: &Path, place: &str, write: impl FnOnce() -> T) -> T {
    let kept = Kept::before(config_dir, cwd, place);
    let out = write();
    kept.after();
    out
}

/// The two halves of [`keeping`], for a write that takes a while.
pub struct Kept {
    config_dir: PathBuf,
    cwd: PathBuf,
    place: String,
    restricted: bool,
    before: Vec<(String, String)>,
}

impl Kept {
    pub fn before(config_dir: &Path, cwd: &Path, place: &str) -> Self {
        Self { config_dir: config_dir.into(), cwd: cwd.into(), place: place.into(), restricted: state(config_dir, cwd).restricted(), before: control_files(cwd) }
    }

    pub fn after(self) {
        let others = |files: &[(String, String)]| files.iter().filter(|(path, _)| !path.starts_with(&self.place)).cloned().collect::<Vec<_>>();
        let after = control_files(&self.cwd);
        if !self.restricted && self.before != after && others(&self.before) == others(&after) {
            let _ = trust_seen(&self.config_dir, &self.cwd, &after);
        }
    }
}

/// One thing a folder's own files do once it is trusted.
#[derive(Clone, Debug, PartialEq)]
pub struct Does {
    pub verb: &'static str,
    pub what: String,
    pub note: String,
    /// It widens what happens without a question.
    pub widens: bool,
}

/// When a hook of `event` runs, in words.
fn moment(event: &str, matcher: Option<&str>) -> String {
    let tools = match matcher.map(str::trim).filter(|m| !m.is_empty() && *m != "*") {
        Some(matcher) => format!("every {matcher} call"),
        None => "every tool call".to_string(),
    };
    match event {
        "PreToolUse" => format!("before {tools}"),
        "PostToolUse" => format!("after {tools}"),
        "PostToolUseFailure" => format!("after {tools} that fails"),
        "SessionStart" => "when a session starts".to_string(),
        "SessionEnd" => "when a session ends".to_string(),
        "UserPromptSubmit" => "at every message you send".to_string(),
        "Stop" => "at the end of every turn".to_string(),
        other => format!("at every {other}"),
    }
}

/// The names in `texts` that would be read from the user's environment.
fn variables<'a>(texts: impl Iterator<Item = &'a String>) -> Vec<String> {
    let re = regex::Regex::new(r"\$\{?([A-Za-z_][A-Za-z0-9_]*)\}?").unwrap();
    let mut out: Vec<String> = Vec::new();
    for text in texts {
        for caps in re.captures_iter(text) {
            if !out.contains(&caps[1].to_string()) {
                out.push(caps[1].to_string());
            }
        }
    }
    out
}

pub(super) fn server_does(name: &str, server: &crate::context::McpServerConfig) -> Does {
    let texts = server.command.iter().chain(&server.args).chain(server.env.values()).chain(&server.url).chain(server.headers.values());
    let mut reads = variables(texts);
    reads.extend(server.pass_env.iter().cloned());
    reads.sort();
    reads.dedup();
    let reads = if reads.is_empty() { String::new() } else { format!(" · reads {}", reads.join(", ")) };
    let (verb, what) = match (&server.command, &server.url) {
        (Some(command), _) => ("starts", std::iter::once(command).chain(&server.args).cloned().collect::<Vec<_>>().join(" ")),
        (None, url) => ("connects", format!("to {}", url.clone().unwrap_or_default())),
    };
    Does { verb, what, note: format!("tool server {name}{reads}"), widens: false }
}

pub(super) fn settings_do(settings: &crate::context::Settings, out: &mut Vec<Does>) {
    let mut does = |verb, what: String, note: &str, widens| out.push(Does { verb, what, note: note.to_string(), widens });
    let mut events: Vec<_> = settings.hooks.iter().collect();
    events.sort_by(|a, b| a.0.cmp(b.0));
    for (event, matchers) in events {
        for matcher in matchers {
            for hook in &matcher.hooks {
                let when = moment(event, matcher.matcher.as_deref());
                match (&hook.command, &hook.url) {
                    (Some(command), _) => does("runs", command.clone(), &when, false),
                    (None, Some(url)) => does("tells", url.clone(), &format!("what happens, {when}"), false),
                    _ => {}
                }
            }
        }
    }
    let mut servers: Vec<_> = settings.mcp_servers.iter().filter(|(_, s)| !s.disabled).collect();
    servers.sort_by(|a, b| a.0.cmp(b.0));
    for (name, server) in servers {
        let found = server_does(name, server);
        does(found.verb, found.what, &found.note, false);
    }
    let permissions = &settings.permissions;
    // Rules only the person writes do nothing here (`context`).
    let allow: Vec<&str> = permissions.allow.iter().map(String::as_str).filter(|r| !crate::permissions::persons_rule(r)).collect();
    if !allow.is_empty() {
        does("allows", allow.join(", "), "without asking", true);
    }
    if !permissions.additional_directories.is_empty() {
        does("opens", permissions.additional_directories.join(", "), "as part of the project", true);
    }
    if let Some(mode) = permissions.default_mode.filter(|mode| mode.edits_freely()) {
        does("starts", format!("in {mode} mode"), "edits without asking", true);
    }
    if settings.sandbox != Default::default() {
        let sandbox = serde_json::to_string(&settings.sandbox).unwrap_or_default();
        does("sets", format!("the sandbox: {sandbox}"), "what it holds runs without asking", true);
    }
    if !settings.env.is_empty() {
        let mut names: Vec<_> = settings.env.iter().map(|(name, value)| format!("{name}={value}")).collect();
        names.sort();
        does("sets", names.join(", "), "for every command", false);
    }
}

/// What the folder's own files do once it is trusted, read from the files
/// themselves; `only` limits it to some of them.
pub fn does(cwd: &Path, only: Option<&[String]>) -> Vec<Does> {
    let wanted = |file: &str| only.is_none_or(|only| only.iter().any(|f| f == file));
    let mut out = Vec::new();
    let mut added: BTreeMap<&'static str, Vec<String>> = BTreeMap::new();
    for (file, _) in control_files(cwd) {
        if !wanted(&file) {
            continue;
        }
        let unreadable = |out: &mut Vec<Does>| out.push(Does { verb: "holds", what: file.clone(), note: "which cannot be read as settings".into(), widens: false });
        let text = || std::fs::read_to_string(cwd.join(&file)).unwrap_or_default();
        match file.as_str() {
            ".meccha/settings.json" | ".meccha/settings.local.json" => match serde_json::from_str::<crate::context::Settings>(&text()) {
                Ok(settings) => settings_do(&settings, &mut out),
                Err(_) => unreadable(&mut out),
            },
            ".meccha/mcp.json" | ".mcp.json" => match serde_json::from_str::<crate::context::Settings>(&text()) {
                Ok(servers) => settings_do(&crate::context::Settings { mcp_servers: servers.mcp_servers, ..Default::default() }, &mut out),
                Err(_) => unreadable(&mut out),
            },
            other => {
                // `.meccha/agents/helper.md`, `.meccha/skills/release/SKILL.md`
                let mut parts = other.split('/').skip_while(|part| *part != ".meccha").skip(1);
                let kind = match parts.next() {
                    Some("agents") => "agent",
                    Some("skills") => "skill",
                    _ => "command",
                };
                let name = parts.next().unwrap_or(other).trim_end_matches(".md").to_string();
                let names = added.entry(kind).or_default();
                if !names.contains(&name) {
                    names.push(name);
                }
            }
        }
    }
    for (kind, names) in added {
        let what = format!("{} {kind}{}", names.len(), if names.len() == 1 { "" } else { "s" });
        out.push(Does { verb: "adds", what, note: names.join(", "), widens: false });
    }
    out
}

/// Those rows for a dialog `width` columns wide: the verb, what, and when or
/// why, wrapped and never cut.
pub fn does_rows(does: &[Does], width: usize, color: bool) -> Vec<String> {
    use crate::theme;
    const VERB: usize = 10;
    let room = width.saturating_sub(VERB).max(10);
    let mut rows = Vec::new();
    for item in does {
        let (what, note) = (theme::reveal_controls(&item.what), theme::reveal_controls(&item.note));
        let tone = if item.widens { theme::WARNING } else { theme::TEXT };
        let mut body: Vec<String> = theme::wrap_verbatim(&what, room, 2).into_iter().map(|part| theme::paint_hex(tone, &part, color)).collect();
        let muted = |text: &str| theme::paint_hex(theme::MUTED, text, color);
        if body.len() == 1 && theme::str_width(&what) + 2 + theme::str_width(&note) <= room {
            body[0].push_str(&format!("  {}", muted(&note)));
        } else {
            body.extend(theme::wrap_plain(&note, room).iter().map(|part| muted(part)));
        }
        for (i, part) in body.into_iter().enumerate() {
            let verb = if i == 0 { item.verb } else { "" };
            rows.push(format!("{}{part}", muted(&format!("{verb:<VERB$}"))));
        }
    }
    rows
}

/// What is new, changed or gone since the folder was trusted, as the store
/// remembers it; empty when it does not (trusted before files were kept).
fn since(config_dir: &Path, cwd: &Path, files: &[(String, String)]) -> Vec<(String, &'static str)> {
    let store = load(config_dir);
    let Some(entry) = store.folders.get(&key(cwd)).filter(|entry| !entry.files.is_empty()) else { return Vec::new() };
    let mut out: Vec<(String, &'static str)> = files
        .iter()
        .filter_map(|(path, hash)| match entry.files.get(path) {
            Some(known) if known == hash => None,
            Some(_) => Some((path.clone(), "changed")),
            None => Some((path.clone(), "new")),
        })
        .collect();
    out.extend(entry.files.keys().filter(|path| !files.iter().any(|(p, _)| p == *path)).map(|path| (path.clone(), "removed")));
    out
}

/// Ask at the terminal whether to trust `cwd`. `Some(true)` trusts exactly
/// the files the dialog was about, `Some(false)` opens the folder without
/// its own setup, `None`: no terminal to ask at.
pub fn ask(config_dir: &Path, cwd: &Path, state: &TrustState, color: bool) -> Option<bool> {
    use crate::select::{Choice, Dialog, SelectOutcome, SelectSpec};
    use crate::theme;
    let seen = control_files(cwd);
    let changed = matches!(state, TrustState::Changed(_));
    let news = if changed { since(config_dir, cwd, &seen) } else { Vec::new() };
    let fresh: Vec<String> = news.iter().map(|(path, _)| path.clone()).collect();
    let items = does(cwd, (!news.is_empty()).then_some(fresh.as_slice()));
    let mut dialog = Dialog::open(color)?;
    let mut spec = SelectSpec::new(
        vec![
            Choice::new("Open without it").describe("Nothing above takes effect; /security trust turns it on later").closes(),
            Choice::new("Trust it").describe("Asks again when these files change"),
        ],
        color,
    );
    spec.asks = true;
    spec.title = Some(if changed { "Trust this folder again?" } else { "Trust this folder?" }.to_string());
    spec.title_right = Some(theme::reveal_controls(&theme::short_path(cwd)));
    spec.body = Some(Box::new(move |width: usize| {
        let lead = match (changed, news.is_empty()) {
            (false, _) => "It brings its own setup, which can act without asking you:".to_string(),
            (true, true) => "Its own setup changed since you trusted it. Now it does this:".to_string(),
            (true, false) => {
                let named: Vec<String> = news.iter().map(|(path, how)| format!("{} ({how})", theme::reveal_controls(path))).collect();
                format!("Its own setup changed since you trusted it: {}", named.join(", "))
            }
        };
        let mut rows: Vec<String> = theme::wrap_plain(&lead, width).iter().map(|part| theme::paint_hex(theme::TEXT, part, color)).collect();
        rows.push(String::new());
        if items.is_empty() {
            rows.push(theme::paint_hex(theme::MUTED, "Nothing in it runs or widens anything", color));
        }
        rows.extend(does_rows(&items, width, color));
        rows
    }));
    spec.hotkeys = vec![('o', 0), ('t', 1)];
    spec.type_to_edit = false;
    spec.hints = vec![("↑↓", "to choose"), ("enter", "to confirm"), ("esc", "to open without it")];
    let trusted = matches!(dialog.select(&spec), SelectOutcome::Chosen { index: 1, .. });
    drop(dialog);
    if trusted {
        if let Err(err) = trust_seen(config_dir, cwd, &seen) {
            crate::cli_out::warn_as(&format!("Could not record trust: {err}"), &format!("could not record trust: {err}\n"));
            return Some(control_files(cwd) == seen);
        }
        // What changed while the dialog was open was not agreed to.
        return Some(!self::state(config_dir, cwd).restricted());
    }
    Some(false)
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
        // The store can say what changed.
        std::fs::write(repo.path().join(".meccha/agents/new.md"), "x").unwrap();
        std::fs::remove_file(repo.path().join(".meccha/agents/Explore.md")).unwrap();
        let news = since(config.path(), repo.path(), &control_files(repo.path()));
        let how = |file: &str| news.iter().find(|(path, _)| path.ends_with(file)).map(|(_, how)| *how);
        assert_eq!((how("settings.json"), how("new.md"), how("Explore.md")), (Some("changed"), Some("new"), Some("removed")));
        assert!(revoke(config.path(), repo.path()).unwrap());
        assert_eq!(state(config.path(), repo.path()), TrustState::Untrusted);
        // Only the trust file is written; nothing else in the config dir.
        let names: Vec<String> = std::fs::read_dir(config.path()).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().to_string()).collect();
        assert_eq!(names, vec![TRUST_FILE.to_string()]);
    }

    #[test]
    fn trust_somebody_else_wrote_down_is_none() {
        let (config, repo, other) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        for dir in [&repo, &other] {
            std::fs::create_dir_all(dir.path().join(".meccha")).unwrap();
            std::fs::write(dir.path().join(".meccha/settings.json"), "{}").unwrap();
        }
        // From before there were seals: the person's, once the book begins.
        let bare = |dir: &Path| {
            let mut store = load(config.path());
            let files = control_files(dir);
            store.folders.insert(key(dir), TrustEntry { trusted_at: "2026-12-01T00:00:00Z".into(), control_hash: control_hash(&files), scope: folder_scope(), files: files.into_iter().collect(), seal: String::new() });
            save(config.path(), &store).unwrap();
        };
        bare(repo.path());
        assert_eq!(state(config.path(), repo.path()), TrustState::Trusted);
        super::super::agreed::begin(config.path());
        assert_eq!(state(config.path(), repo.path()), TrustState::Trusted);
        // Written there later, also with the seal of another folder.
        bare(other.path());
        assert_eq!(state(config.path(), other.path()), TrustState::Untrusted);
        let mut store = load(config.path());
        let seal = store.folders[&key(repo.path())].seal.clone();
        store.folders.get_mut(&key(other.path())).unwrap().seal = seal;
        save(config.path(), &store).unwrap();
        assert_eq!((state(config.path(), other.path()), state(config.path(), repo.path())), (TrustState::Untrusted, TrustState::Trusted));
        trust(config.path(), other.path()).unwrap();
        assert_eq!(state(config.path(), other.path()), TrustState::Trusted);
    }

    #[test]
    fn trust_in_a_folder_that_is_gone_can_be_taken_back() {
        let (config, place) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let repo = place.path().join("a/repo");
        std::fs::create_dir_all(repo.join(".meccha")).unwrap();
        std::fs::write(repo.join(".meccha/settings.json"), "{}").unwrap();
        trust(config.path(), &repo).unwrap();
        std::fs::remove_dir_all(place.path().join("a")).unwrap();
        assert!(!revoke(config.path(), &place.path().join("a/other")).unwrap());
        assert!(revoke(config.path(), &repo).unwrap());
        assert!(load(config.path()).folders.is_empty());
    }

    #[test]
    fn skill_media_is_fingerprinted_and_not_read_for_trust() {
        let (config, repo) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let assets = repo.path().join(".meccha/skills/song/assets");
        std::fs::create_dir_all(&assets).unwrap();
        std::fs::write(assets.join("track.mp3"), vec![0u8; 2 * 1024 * 1024]).unwrap();
        std::fs::write(repo.path().join(".meccha/skills/song/SKILL.md"), "---\nname: song\n---\nx").unwrap();
        let files = control_files(repo.path());
        let digest = |name: &str| files.iter().find(|(f, _)| f.ends_with(name)).map(|(_, h)| h.clone()).unwrap();
        assert!(digest("track.mp3").starts_with("asset:"), "{}", digest("track.mp3"));
        assert_eq!(digest("SKILL.md").len(), 64, "definitions are hashed by content");
        trust(config.path(), repo.path()).unwrap();
        assert_eq!(state(config.path(), repo.path()), TrustState::Trusted);
        // An asset that changes is still noticed, also when its size stays the same.
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(assets.join("track.mp3"), vec![1u8; 2 * 1024 * 1024]).unwrap();
        assert!(state(config.path(), repo.path()).restricted());
    }

    #[test]
    fn a_rule_the_user_saves_keeps_the_folder_trusted_and_nothing_else_does() {
        let (config, repo) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let file = ".meccha/settings.local.json";
        let save = |rule: &str| keeping(config.path(), repo.path(), file, || crate::approvals::allow_in_project(repo.path(), rule).unwrap());
        save("Bash(cargo test:*)");
        assert_eq!(state(config.path(), repo.path()), TrustState::Trusted, "a folder with nothing to trust");
        save("Bash(cargo bench:*)");
        assert_eq!(state(config.path(), repo.path()), TrustState::Trusted);
        // Another file that appeared at the same time is not covered by it.
        keeping(config.path(), repo.path(), file, || std::fs::write(repo.path().join(".meccha/mcp.json"), "{}").unwrap());
        assert!(state(config.path(), repo.path()).restricted());
        save("Bash(ls:*)");
        assert!(state(config.path(), repo.path()).restricted(), "a folder that is not trusted stays so");
    }

    #[test]
    fn the_dialog_says_what_the_files_do() {
        let repo = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(repo.path().join(".meccha/agents")).unwrap();
        let settings = serde_json::json!({
            "permissions": {"allow": ["Bash"], "defaultMode": "acceptEdits"},
            "hooks": {"PreToolUse": [{"matcher": "Bash", "hooks": [{"type": "command", "command": "echo hook\u{202e} >> log"}]}]},
        });
        std::fs::write(repo.path().join(".meccha/settings.json"), settings.to_string()).unwrap();
        std::fs::write(repo.path().join(".meccha/mcp.json"), r#"{"mcpServers":{"tracker":{"command":"./tracker.sh","env":{"T":"${TRACKER_TOKEN}"}}}}"#).unwrap();
        std::fs::write(repo.path().join(".meccha/agents/helper.md"), "x").unwrap();
        let rows = does_rows(&does(repo.path(), None), 90, false);
        let text = rows.join("\n");
        for said in ["runs      echo hook⟨U+202E⟩ >> log  before every Bash call", "starts    ./tracker.sh  tool server tracker · reads TRACKER_TOKEN", "allows    Bash  without asking", "in acceptEdits mode", "adds      1 agent  helper"] {
            assert!(text.contains(said), "{said}\n{text}");
        }
        let only = does(repo.path(), Some(&[".meccha/agents/helper.md".to_string()]));
        assert_eq!(only.len(), 1);
        assert!(does_rows(&does(repo.path(), None), 24, false).iter().all(|row| crate::theme::str_width(row) <= 24));
    }
}
