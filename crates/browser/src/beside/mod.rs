//! A browser with a window, beside the person's own work: it opens behind
//! what they do, works there at full speed, and comes forward only when they
//! want to see it ([`Page::show`]).
//!
//! The protocol's own ways to show a tab (`Page.bringToFront`,
//! `Target.activateTarget`, a tab opened in the foreground) also activate the
//! window, which takes the keyboard out of the person's hands. So does a
//! mouse press or a dialog in the tab its window shows, though in no other.
//! So tabs are opened in the background and stay there behind one that rests;
//! pages are told that they have the focus
//! (`Emulation.setFocusEmulationEnabled`) and run as if they were shown. Only
//! for a picture, which Chrome draws of no other, a small extension picks the
//! tab inside its window, and puts it back at once.

pub(crate) mod clipboard;

use super::cdp::CdpError;
use super::session::BrowserInstance;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

const MANIFEST: &str = include_str!("manifest.json");
const WORKER: &str = include_str!("worker.js");
const RESTING: &str = include_str!("resting.html");
/// Pictures come in rows: how long the tab stays shown for the next.
const NEXT_PICTURE: Duration = Duration::from_millis(120);
/// What is done waits this long at most for a picture being taken.
const PICTURE: Duration = Duration::from_millis(500);
/// How long the extension may take for one answer.
const ANSWER: Duration = Duration::from_secs(3);

/// What pages may do in a place of the browser. With a window the clipboard
/// and the messages on the screen are the person's: there pages get neither.
pub(crate) async fn permit(inst: &BrowserInstance, place: Option<&str>) -> Result<(), CdpError> {
    let within = |mut params: Value| {
        if let Some(place) = place {
            params["browserContextId"] = json!(place);
        }
        params
    };
    if inst.headless() {
        let all = json!({"permissions": ["clipboardReadWrite", "notifications"]});
        return inst.cdp().send("Browser.grantPermissions", within(all), None).await.map(drop);
    }
    for what in [
        json!({"name": "notifications"}),
        json!({"name": "clipboard-read"}),
        json!({"name": "clipboard-write"}),
        json!({"name": "clipboard-write", "allowWithoutSanitization": true}),
    ] {
        let deny = within(json!({"permission": what, "setting": "denied"}));
        if let Err(e) = inst.cdp().send("Browser.setPermission", deny, None).await {
            log::warn!("browser: a permission could not be set: {e}");
        }
    }
    Ok(())
}

/// Whether the person is in a tab, and whether they were since it was last
/// looked at.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Met {
    pub here: bool,
    pub been: bool,
}

#[derive(Default)]
enum Worker {
    #[default]
    NotAsked,
    /// The session to it.
    There(String),
    /// This Chrome loads none.
    Never,
}

/// What a browser with a window has for this.
pub struct Beside {
    dir: PathBuf,
    worker: tokio::sync::Mutex<Worker>,
    /// Held while a picture is taken.
    picture: tokio::sync::Mutex<()>,
    /// Counts what is shown and put back.
    turn: AtomicU64,
    /// Somebody follows the live picture.
    followed: AtomicBool,
}

/// Whether this is the tab that rests, which is nobody's page.
pub(crate) fn rests(url: &str) -> bool {
    url.starts_with("chrome-extension://") && url.ends_with("/resting.html")
}

impl Beside {
    pub(crate) fn new(profile: &Path) -> Beside {
        Beside { dir: profile.join("meccha-tabs"), worker: Default::default(), picture: Default::default(), turn: AtomicU64::new(0), followed: AtomicBool::new(false) }
    }

    async fn load(&self, inst: &BrowserInstance) -> Result<String, String> {
        std::fs::create_dir_all(&self.dir).map_err(|e| e.to_string())?;
        for (name, text) in [("manifest.json", MANIFEST), ("worker.js", WORKER), ("resting.html", RESTING)] {
            std::fs::write(self.dir.join(name), text).map_err(|e| e.to_string())?;
        }
        let cdp = inst.cdp();
        let loaded = cdp.send("Extensions.loadUnpacked", json!({"path": self.dir.to_string_lossy()}), None).await.map_err(|e| e.to_string())?;
        let at = format!("chrome-extension://{}/", loaded.get("id").and_then(Value::as_str).unwrap_or_default());
        for _ in 0..60 {
            let all = cdp.send("Target.getTargets", json!({"filter": [{"type": "service_worker"}]}), None).await.map_err(|e| e.to_string())?;
            let all = all.get("targetInfos").and_then(Value::as_array).cloned().unwrap_or_default();
            let ours = all.iter().find(|t| t["url"].as_str().is_some_and(|u| u.starts_with(&at))).and_then(|t| t["targetId"].as_str());
            if let Some(target) = ours {
                return inst.attach(target).await.map_err(|e| e.to_string());
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        Err("it did not start".into())
    }

    /// What `code` comes to in the extension.
    async fn ask(&self, inst: &BrowserInstance, code: &str) -> Option<Value> {
        for _ in 0..2 {
            let session = {
                let mut worker = self.worker.lock().await;
                if matches!(*worker, Worker::NotAsked) {
                    *worker = match self.load(inst).await {
                        Ok(session) => Worker::There(session),
                        Err(e) => {
                            log::warn!("browser: tabs cannot be picked behind other windows: {e}");
                            Worker::Never
                        }
                    };
                }
                match &*worker {
                    Worker::There(session) => session.clone(),
                    _ => return None,
                }
            };
            let run = json!({"expression": code, "awaitPromise": true, "returnByValue": true});
            match inst.cdp().send_timeout("Runtime.evaluate", run, Some(&session), ANSWER).await {
                Ok(r) if r.get("exceptionDetails").is_none() => return r.pointer("/result/value").cloned(),
                Ok(_) => return None,
                // Chrome ends a worker it thinks idle: a new one, once.
                Err(_) => *self.worker.lock().await = Worker::NotAsked,
            }
        }
        None
    }

    /// A window for new tabs, behind the person's. False when this Chrome
    /// takes no extension: the tab opens a window then.
    pub(crate) async fn room(&self, inst: &BrowserInstance) -> bool {
        let made = self.ask(inst, "room()").await;
        if made == Some(json!(true)) {
            behind(inst.pid());
        }
        made.is_some()
    }

    async fn pick(&self, inst: &BrowserInstance, target: &str) {
        if self.ask(inst, &format!("pick({})", json!(target))).await == Some(json!("moved")) {
            behind(inst.pid());
        }
    }

    async fn rest(&self, inst: &BrowserInstance, target: &str) {
        self.ask(inst, &format!("rest({})", json!(target))).await;
    }

    /// Before something is done in the tab: it is not the one shown.
    pub(crate) async fn work(&self, inst: &Arc<BrowserInstance>, target: &str) {
        self.turn.fetch_add(1, Ordering::Relaxed);
        let _taken = tokio::time::timeout(PICTURE, self.picture.lock()).await;
        self.rest(inst, target).await;
        if self.followed.load(Ordering::Relaxed) {
            self.afterwards(inst, target);
        }
    }

    /// Before a command that needs the tab shown; `afterwards` follows it.
    pub(crate) async fn picture(&self, inst: &BrowserInstance, target: &str, method: &str) -> Option<tokio::sync::MutexGuard<'_, ()>> {
        match method {
            "Page.captureScreenshot" => {}
            "Page.startScreencast" => self.followed.store(true, Ordering::Relaxed),
            "Page.stopScreencast" => {
                self.followed.store(false, Ordering::Relaxed);
                return Some(self.picture.lock().await);
            }
            _ => return None,
        }
        let taken = self.picture.lock().await;
        self.turn.fetch_add(1, Ordering::Relaxed);
        self.pick(inst, target).await;
        Some(taken)
    }

    /// Put the tab back, or show it again for who follows it, unless
    /// something else comes first.
    pub(crate) fn afterwards(&self, inst: &Arc<BrowserInstance>, target: &str) {
        let (turn, inst, target) = (self.turn.load(Ordering::Relaxed), inst.clone(), target.to_string());
        tokio::spawn(async move {
            tokio::time::sleep(NEXT_PICTURE).await;
            let Some(beside) = inst.beside.as_ref().filter(|_| inst.is_alive()) else { return };
            let _taken = beside.picture.lock().await;
            if beside.turn.load(Ordering::Relaxed) != turn {
                return;
            }
            if beside.followed.load(Ordering::Relaxed) {
                beside.pick(&inst, &target).await;
            } else {
                beside.rest(&inst, &target).await;
            }
        });
    }

    /// The person wants to see the tab: it stays shown.
    pub(crate) fn keep(&self) {
        self.turn.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) async fn met(&self, inst: &BrowserInstance, target: &str, seen: bool) -> Met {
        let met = self.ask(inst, &format!("met({}, {seen})", json!(target))).await.unwrap_or_default();
        Met { here: met["here"] == true, been: met["been"] == true }
    }
}

/// Windows puts a new window over the others, active or not; the window
/// systems elsewhere put one that is not active behind.
pub(crate) fn behind(pid: u32) {
    #[cfg(windows)]
    meccha_sys::proc::send_behind(pid as i32);
    #[cfg(not(windows))]
    let _ = pid;
}

/// What leaves a tab as it is, or goes on in another.
const LEAVES_ALONE: &[&str] = &[
    "state", "shot", "decode", "diff", "align", "frames", "focus", "tabs", "apis", "downloads", "console", "fetch", "memory", "history",
    "handoff", "heartbeat", "observer_note", "help", "find", "read", "wait", "switch", "screenshot", "save_as_pdf", "find_elements",
    "search_page", "dropdown_options", "element_bounds", "wait_for_visual_change", "read_file", "write_file", "replace_file", "dialog_mode",
    "done", "show_window",
    // Letting go is no act, and what stays pressed would be one.
    "key_up", "mouse_up",
    // Judged step by step.
    "batch", "act",
];

/// Why `action` is not done now: the person is in the tab it is for, or was
/// since the agent last looked at it. The tab is theirs then.
pub async fn theirs(inst: &BrowserInstance, action: &str, params: &Value) -> Option<String> {
    inst.beside.as_ref()?;
    let on = |k: &str| params.get(k).is_some_and(|v| *v == json!(true) || v.as_str() == Some("true"));
    let elsewhere = match action {
        "navigate" => on("new_tab"),
        // Opens nothing anew unless it is told to.
        "start" => !on("force"),
        _ => LEAVES_ALONE.contains(&action),
    };
    if elsewhere {
        return None;
    }
    let named = params.get("tab_id").and_then(Value::as_str).filter(|_| action == "close");
    let target = match named {
        Some(id) => inst.targets().into_iter().map(|t| t.target_id).find(|t| t.ends_with(id))?,
        None => inst.focused_target()?,
    };
    let met = inst.met(&target, false).await?;
    if met.here {
        Some("the person is in this tab now, so it is left to them; nothing done. Go on in another (navigate {url, new_tab: true}) or with other work, and look again later".into())
    } else if met.been {
        Some("the person was in this tab since you last looked; nothing done. See what it is now (state), then go on".into())
    } else {
        None
    }
}

#[cfg(test)]
mod tests;
