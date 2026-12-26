//! Local files (`file://`). None opens until whoever runs the browser says
//! which may ([`allow`]). The answer is asked for every request of every
//! page, before Chrome reads the file: the address typed, a redirect, a
//! link, a frame, a picture or script of the page, a new tab.

use super::super::cdp::{CdpClient, EventFilter};
use super::super::daemon_state::DaemonState;
use super::super::session::{AttachHook, Browser, BrowserInstance};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::task::JoinHandle;

/// Whether a file (a real path, links in it followed) may be opened.
pub type MayOpen = Arc<dyn Fn(&Path) -> bool + Send + Sync>;

#[derive(Default)]
struct LocalFiles(Mutex<Option<MayOpen>>);

pub fn allow(state: &DaemonState, may: MayOpen) {
    *state.ext::<LocalFiles>().0.lock().unwrap() = Some(may);
}

/// Whether this is the address of a local file, whatever machine it names.
pub fn is_file(url: &str) -> bool {
    url::Url::parse(url.trim()).is_ok_and(|u| u.scheme() == "file")
}

/// The file an address names, with the links on its way followed.
fn path_of(url: &str) -> Option<PathBuf> {
    let path = url::Url::parse(url.trim()).ok()?.to_file_path().ok()?;
    if let Ok(real) = meccha_sys::path::canonicalize(&path) {
        return Some(real);
    }
    // Not there. Its folder still says where it would be.
    let real = meccha_sys::path::canonicalize(path.parent()?).ok()?;
    Some(real.join(path.file_name()?))
}

pub fn may_open(state: &DaemonState, url: &str) -> bool {
    let may = state.ext::<LocalFiles>().0.lock().unwrap().clone();
    may.is_some_and(|may| path_of(url).is_some_and(|p| may(&p)))
}

/// Hold this session's requests for files until they are judged.
pub(super) async fn guard(cdp: &CdpClient, sid: &str) {
    let only = json!({"patterns": [{"urlPattern": "file://*"}]});
    if let Err(e) = cdp.send("Fetch.enable", only, Some(sid)).await {
        log::warn!("browser: local files of a page could not be guarded: {e}");
    }
}

/// Every page attached from now on, before it runs.
pub fn install(browser: &Browser) {
    browser.on_attach(hook());
}

pub(crate) fn hook() -> AttachHook {
    Arc::new(|t| {
        Box::pin(async move {
            if matches!(t.target.kind.as_str(), "page" | "iframe") {
                guard(&t.cdp, &t.session_id).await;
            }
        })
    })
}

/// Answer the held requests of `inst` until it is gone.
pub fn judge(state: &Arc<DaemonState>, inst: &Arc<BrowserInstance>) -> JoinHandle<()> {
    let mut held = inst.cdp().subscribe(EventFilter::method("Fetch.requestPaused"));
    let (state, cdp) = (Arc::downgrade(state), inst.cdp().clone());
    tokio::spawn(async move {
        while let Some(ev) = held.recv().await {
            let url = ev.params.pointer("/request/url").and_then(Value::as_str).unwrap_or("");
            let id = &ev.params["requestId"];
            let ok = !is_file(url) || state.upgrade().is_some_and(|s| may_open(&s, url));
            let (method, params) = match ok {
                true => ("Fetch.continueRequest", json!({"requestId": id})),
                false => ("Fetch.failRequest", json!({"requestId": id, "errorReason": "AccessDenied"})),
            };
            let _ = cdp.send(method, params, ev.session_id.as_deref()).await;
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_judged_by_where_it_really_is() {
        let dir = tempfile::tempdir().unwrap();
        let root = meccha_sys::path::canonicalize(dir.path()).unwrap();
        let (inside, outside) = (root.join("work"), root.join("private"));
        std::fs::create_dir_all(&inside).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(inside.join("index.html"), "x").unwrap();
        std::fs::write(outside.join("key"), "x").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, inside.join("link")).unwrap();
        // Links to folders that everybody may make.
        #[cfg(windows)]
        std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).args([inside.join("link"), outside.clone()]).output().unwrap();
        let state = DaemonState::new(Browser::global());
        let at = |p: &str| format!("file://{}{}/{p}", if cfg!(windows) { "/" } else { "" }, meccha_sys::path::shown(&inside));
        assert!(!may_open(&state, &at("index.html")), "nobody allowed any file yet");
        let work = inside.clone();
        allow(&state, Arc::new(move |p| p.starts_with(&work)));
        for ok in ["index.html", "index.html?x=1#top", "not-there.html", ""] {
            assert!(may_open(&state, &at(ok)), "{ok}");
        }
        for bad in ["../private/key", "%2e%2e/private/key", "..%2fprivate/key", "link/key", "link"] {
            assert!(!may_open(&state, &at(bad)), "{bad}");
        }
        assert!(!may_open(&state, "file://elsewhere/etc/passwd"));
        assert!(!may_open(&state, "file:///etc/passwd"));
        // Chrome reads it as the local file, so it is one here.
        assert!(is_file("FILE://localhost/etc/passwd") && !may_open(&state, "file://localhost/etc/passwd"));
    }
}
