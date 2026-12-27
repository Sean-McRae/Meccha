//! Fetching with `git`: one commit, only the folders asked for, and nothing
//! of what is fetched is run.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Where a plugin or a marketplace comes from.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Place {
    /// A git address, or the absolute path of a folder on this computer.
    pub url: String,
    /// The folder in it; empty for all of it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub path: String,
    /// A branch or tag.
    #[serde(default, rename = "ref", skip_serializing_if = "String::is_empty")]
    pub at: String,
    /// One exact commit; it wins over `ref`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub sha: String,
}

/// `owner/repo`: two plain names.
fn short(text: &str) -> bool {
    let plain = |s: &str| !s.is_empty() && !s.starts_with(['.', '-']) && s.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c));
    matches!(text.split('/').collect::<Vec<_>>()[..], [a, b] if plain(a) && plain(b))
}

impl Place {
    /// What a person writes or pastes: `owner/repo`, a page or folder on
    /// GitHub, any git address, a folder here; `#name` for a branch or tag.
    pub fn parse(said: &str, home: Option<&Path>, cwd: &Path) -> Result<Place, String> {
        let said = said.trim();
        let (body, at) = match said.rsplit_once('#') {
            Some((b, r)) if !r.is_empty() => (b, r.to_string()),
            _ => (said, String::new()),
        };
        let mut place = Place { at, ..Default::default() };
        let local = body.starts_with('~') || meccha_sys::path::is_rooted(body) || cfg!(windows) && (body.starts_with(".\\") || body.starts_with("..\\")) || body == "." || body.starts_with("./") || body.starts_with("../");
        if local {
            let path = match (body.strip_prefix("~"), home) {
                (Some(rest), Some(home)) => home.join(rest.trim_start_matches('/')),
                _ => cwd.join(body),
            };
            let full = meccha_sys::path::canonicalize(&path).map_err(|_| format!("There is no folder {body}"))?;
            place.url = meccha_sys::path::shown(full);
        } else if short(body) {
            place.url = format!("https://github.com/{}.git", body.trim_end_matches(".git"));
        } else if let Some(rest) = body.strip_prefix("https://github.com/").or_else(|| body.strip_prefix("github.com/")) {
            // Also the address of a folder as the browser shows it.
            let parts: Vec<&str> = rest.split(['?']).next().unwrap_or("").trim_matches('/').split('/').collect();
            let repo = parts.iter().take(2).copied().collect::<Vec<_>>().join("/");
            if !short(&repo) {
                return Err(format!("{said} is not a repository"));
            }
            place.url = format!("https://github.com/{}.git", repo.trim_end_matches(".git"));
            if let [_, _, "tree" | "blob", at, path @ ..] = &parts[..] {
                (place.at, place.path) = (at.to_string(), path.join("/").trim_end_matches("SKILL.md").trim_matches('/').to_string());
            }
        } else {
            place.url = body.to_string();
        }
        place.check()?;
        Ok(place)
    }

    pub fn is_folder(&self) -> bool {
        self.url.starts_with('/') || matches!(self.url.get(1..3), Some(":\\" | ":/"))
    }

    /// Only addresses git fetches from, never one that runs a program.
    pub fn check(&self) -> Result<(), String> {
        let ok = self.is_folder() || ["https://", "ssh://", "git@", "file:///"].iter().any(|s| self.url.starts_with(s));
        if !ok {
            return Err(format!("{} is not a place to fetch from: give owner/repo, an https or ssh git address, or a folder", self.url));
        }
        if self.at.starts_with('-') || self.url.chars().any(char::is_control) {
            return Err("That is not a branch or tag name".into());
        }
        if !self.sha.is_empty() && !(self.sha.len() == 40 && self.sha.chars().all(|c| c.is_ascii_hexdigit())) {
            return Err(format!("{} is not a full commit", self.sha));
        }
        if Path::new(&self.path).components().any(|c| !matches!(c, std::path::Component::Normal(_) | std::path::Component::CurDir)) {
            return Err(format!("{} leaves the repository", self.path));
        }
        Ok(())
    }

    /// As a person reads it.
    pub fn shown(&self) -> String {
        let url = self.url.trim_start_matches("https://").trim_end_matches(".git");
        let path = self.path.trim_start_matches("./").trim_matches('/');
        if path.is_empty() || path == "." { url.to_string() } else { format!("{url}/{path}") }
    }
}

fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new("git")
        .current_dir(dir)
        // A fetched repository's hooks and helpers never run, and a stalled
        // connection ends by itself.
        .args(["-c", "core.hooksPath=/dev/null", "-c", "core.fsmonitor=false", "-c", "protocol.ext.allow=never", "-c", "http.lowSpeedLimit=500", "-c", "http.lowSpeedTime=30", "-c", "advice.detachedHead=false"])
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .stdin(Stdio::null())
        .output()
        .map_err(|e| if e.kind() == std::io::ErrorKind::NotFound { "git is not installed; it is what fetches plugins".to_string() } else { e.to_string() })?;
    if out.status.success() {
        return Ok(String::from_utf8_lossy(&out.stdout).trim().to_string());
    }
    let said = String::from_utf8_lossy(&out.stderr);
    let line = said.lines().rev().find(|l| l.contains("fatal:") || l.contains("error:") || l.contains("ERROR")).or(said.lines().last()).unwrap_or("git failed");
    Err(line.trim().trim_start_matches("fatal: ").to_string())
}

/// Fetch into `into`, which must not exist; only `only` when it is given.
/// The commit that was fetched is returned. No history is kept.
pub fn fetch(place: &Place, only: &[&str], into: &Path) -> Result<String, String> {
    place.check()?;
    std::fs::create_dir_all(into).map_err(|e| e.to_string())?;
    let work = || {
        git(into, &["init", "-q"])?;
        git(into, &["remote", "add", "origin", &place.url])?;
        let want = [&place.sha, &place.at].into_iter().find(|s| !s.is_empty()).map_or("HEAD", String::as_str);
        let mut fetch = vec!["fetch", "-q", "--depth", "1", "--no-tags"];
        if !only.is_empty() {
            git(into, &["config", "remote.origin.promisor", "true"])?;
            git(into, &["config", "remote.origin.partialclonefilter", "blob:none"])?;
            fetch.push("--filter=blob:none");
            let mut set = vec!["sparse-checkout", "set", "--no-cone"];
            let paths: Vec<String> = only.iter().map(|p| format!("/{}", p.trim_start_matches("./").trim_matches('/'))).collect();
            set.extend(paths.iter().map(String::as_str));
            git(into, &set)?;
        }
        fetch.extend(["origin", want]);
        git(into, &fetch)?;
        git(into, &["checkout", "-q", "--detach", "FETCH_HEAD"])?;
        git(into, &["rev-parse", "HEAD"])
    };
    let got = work();
    match &got {
        Ok(_) => drop(std::fs::remove_dir_all(into.join(".git"))),
        Err(_) => drop(std::fs::remove_dir_all(into)),
    }
    got
}

/// The newest commit there, without fetching it.
pub fn newest(place: &Place) -> Result<String, String> {
    place.check()?;
    let want = if place.at.is_empty() { "HEAD" } else { &place.at };
    let said = git(&std::env::temp_dir(), &["ls-remote", &place.url, want])?;
    said.split_whitespace().next().map(str::to_string).ok_or_else(|| format!("{} has no {want}", place.shown()))
}

/// A folder of its own under `dir`, for the time of a fetch.
pub fn scratch(dir: &Path) -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    dir.join(format!(".fetching-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)))
}
