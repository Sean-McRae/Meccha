//! A browser with a window, beside the person's own work: it opens behind
//! what they do, works there at full speed, and comes forward only when they
//! want to see it ([`Page::show`]).
//!
//! The protocol's own ways to show a tab (`Page.bringToFront`,
//! `Target.activateTarget`, a tab opened in the foreground) also activate the
//! window, which takes the keyboard out of the person's hands. So does a
//! mouse press or a dialog in the tab its window shows, though in no other.
//! So tabs are opened in the background and stay there behind one that rests.
//! Pages are told that they have the focus
//! (`Emulation.setFocusEmulationEnabled`), and a small live picture that
//! nobody receives ([`run`]) has Chrome draw them as if they were shown, at
//! full speed and for pictures too. What a page itself opens or copies is
//! kept from the person's screen and clipboard by scripts in the pages, and
//! on Linux, where any program may take the keyboard, by [`stand`].

pub(crate) mod links;
#[cfg(target_os = "linux")]
pub(crate) mod stand;
/// Elsewhere there is none.
#[cfg(not(target_os = "linux"))]
pub(crate) mod stand {
    pub(crate) enum Stand {}
    impl Stand {
        pub(crate) fn open() -> Option<Stand> {
            None
        }
        pub(crate) fn display(&self) -> &str {
            match *self {}
        }
        pub(crate) fn front(&self) -> Option<String> {
            match *self {}
        }
        pub(crate) fn lets_through(&self) {
            match *self {}
        }
        pub(crate) fn acts(&self) {
            match *self {}
        }
    }
}

use super::cdp::CdpError;
use super::session::BrowserInstance;
use stand::Stand;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const MANIFEST: &str = include_str!("manifest.json");
const WORKER: &str = include_str!("worker.js");
const RESTING: &str = include_str!("resting.html");
const LINKS: &str = include_str!("links.js");
const CLIPBOARD: &str = include_str!("clipboard.js");
const COPIES: &str = include_str!("copies.js");
/// How long the extension may take for one answer.
const ANSWER: Duration = Duration::from_secs(3);
/// How long it may take to load, once. A busy computer can lose the answer
/// to one of the steps, and the wait for that would be a minute.
const LOADS: Duration = Duration::from_secs(15);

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
    /// Nobody could say it just now: `here` is only to be on the safe side.
    pub unsure: bool,
}

#[derive(Default)]
enum Worker {
    #[default]
    NotAsked,
    /// The session to it.
    There(String),
    /// It did not start, so many times. After [`TRIES`] this Chrome loads
    /// none; before that the computer may only have been slow.
    Failed(u8),
}

const TRIES: u8 = 3;

/// What a browser with a window has for this.
pub struct Beside {
    pid: u32,
    dir: PathBuf,
    worker: tokio::sync::Mutex<Worker>,
    /// Where the extension's own pages are, once it is loaded.
    at: std::sync::OnceLock<String>,
    /// How often in a row it did not say whether the person is in a tab.
    silent: AtomicU32,
    /// Held while a link's new tab is on its way.
    pub(crate) opening: Arc<tokio::sync::Mutex<()>>,
    stand: Option<Arc<Stand>>,
}

/// The live picture of a tab that keeps it running at full speed: of what is
/// neither shown nor in any picture Chrome draws one frame a second. None of
/// its frames is sent. It ends with another one's `Page.stopScreencast`.
pub(crate) fn run() -> (&'static str, Value) {
    ("Page.startScreencast", json!({"format": "jpeg", "quality": 1, "maxWidth": 16, "maxHeight": 16, "everyNthFrame": i32::MAX}))
}

/// How the tab that rests begins where the extension has none: in a place of
/// its own ([`BrowserInstance::new_place`]).
const RESTS: &str = "data:text/html;meccha=rests;charset=utf-8,";

pub(crate) fn resting() -> String {
    format!("{RESTS}{}", RESTING.replace('%', "%25").replace('#', "%23"))
}

/// Whether this is the tab that rests, which is nobody's page.
pub(crate) fn rests(url: &str) -> bool {
    url.starts_with(RESTS) || url.starts_with("chrome-extension://") && url.ends_with("/resting.html")
}

impl Beside {
    pub(crate) fn new(pid: u32, profile: &Path, stand: Option<Arc<Stand>>) -> Beside {
        Beside { pid, dir: profile.join("meccha-tabs"), worker: Default::default(), at: Default::default(), silent: Default::default(), opening: Default::default(), stand }
    }

    /// The session to the extension; else why not, and whether this Chrome
    /// refused it, which it would again.
    async fn begin(&self, inst: &BrowserInstance) -> Result<String, (String, bool)> {
        let mut refused = false;
        let loaded = tokio::time::timeout(LOADS, self.load(inst, &mut refused)).await;
        match loaded {
            Ok(done) => done.map_err(|e| (e, refused)),
            Err(_) => Err((format!("no answer in {LOADS:?}"), false)),
        }
    }

    async fn load(&self, inst: &BrowserInstance, refused: &mut bool) -> Result<String, String> {
        // Chrome ends and starts its worker as it likes. Loaded anew it would
        // be a stranger to the pages that are open.
        if let Some(at) = self.at.get() {
            if let Some(session) = self.hears(inst, at, Duration::ZERO).await {
                return Ok(session);
            }
        }
        std::fs::create_dir_all(&self.dir).map_err(|e| e.to_string())?;
        let files = [("manifest.json", MANIFEST), ("worker.js", WORKER), ("resting.html", RESTING), ("links.js", LINKS), ("clipboard.js", CLIPBOARD), ("copies.js", COPIES)];
        for (name, text) in files {
            std::fs::write(self.dir.join(name), text).map_err(|e| e.to_string())?;
        }
        let cdp = inst.cdp();
        let loaded = cdp.send("Extensions.loadUnpacked", json!({"path": self.dir.to_string_lossy(), "enableInIncognito": true}), None).await.map_err(|e| {
            *refused = matches!(e, CdpError::Protocol { .. });
            e.to_string()
        })?;
        let at = self.at.get_or_init(|| format!("chrome-extension://{}/", loaded.get("id").and_then(Value::as_str).unwrap_or_default()));
        Ok(self.hears(inst, at, LOADS).await.ok_or("it did not start")?)
    }

    /// The session to a worker of the extension that answers, looked for as
    /// long as this. One that is ending is still listed, and never answers.
    async fn hears(&self, inst: &BrowserInstance, at: &str, max: Duration) -> Option<String> {
        let cdp = inst.cdp();
        let began = Instant::now();
        loop {
            let all = cdp.send("Target.getTargets", json!({"filter": [{"type": "service_worker"}]}), None).await.ok()?;
            let ours = all["targetInfos"].as_array().into_iter().flatten().filter(|t| t["url"].as_str().is_some_and(|u| u.starts_with(at)));
            for target in ours.filter_map(|t| t["targetId"].as_str()) {
                let Ok(session) = inst.attach(target).await else { continue };
                let enabled = cdp.send_timeout("Runtime.enable", json!({}), Some(&session), Duration::from_secs(1)).await;
                let bound = json!({"name": links::NAME});
                if enabled.is_ok() && cdp.send_timeout("Runtime.addBinding", bound, Some(&session), ANSWER).await.is_ok() {
                    return Some(session);
                }
                self.leaves(inst, &session);
            }
            if began.elapsed() >= max {
                return None;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// Two that listen would open a link twice.
    fn leaves(&self, inst: &BrowserInstance, session: &str) {
        inst.cdp().send_detached("Target.detachFromTarget", json!({"sessionId": session}), None);
    }

    /// What `code` comes to in the extension.
    async fn ask(&self, inst: &BrowserInstance, code: &str) -> Option<Value> {
        for _ in 0..2 {
            let session = {
                let mut worker = self.worker.lock().await;
                let failed = match &*worker {
                    Worker::NotAsked => Some(0),
                    Worker::Failed(n) => Some(*n).filter(|n| *n < TRIES),
                    Worker::There(_) => None,
                };
                if let Some(failed) = failed {
                    *worker = match self.begin(inst).await {
                        Ok(session) => Worker::There(session),
                        Err((e, refused)) => {
                            log::warn!("browser: tabs cannot be picked behind other windows: {e}");
                            Worker::Failed(if refused { TRIES } else { failed + 1 })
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
                Err(_) => {
                    self.leaves(inst, &session);
                    let mut worker = self.worker.lock().await;
                    // Another question may have found the new one already.
                    if matches!(&*worker, Worker::There(s) if *s == session) {
                        *worker = Worker::NotAsked;
                    }
                }
            }
        }
        None
    }

    /// A window for new tabs, behind the person's. False when this Chrome
    /// takes no extension: the tab opens a window then.
    pub(crate) async fn room(&self, inst: &BrowserInstance) -> bool {
        let made = self.ask(inst, "room()").await;
        if made == Some(json!(true)) {
            behind(self.pid);
        }
        made.is_some()
    }

    /// The title of the window of this browser the person is in, null when
    /// they are surely in another program, true where nobody can say.
    pub(crate) fn front(&self) -> Value {
        if let Some(stand) = &self.stand {
            return json!(stand.front());
        }
        in_front(self.pid)
    }

    /// The person wants the window before them.
    pub(crate) fn wanted(&self) {
        if let Some(stand) = &self.stand {
            stand.lets_through();
        }
    }

    /// Before something is done in the tab: it is not the one shown, unless
    /// the person has it in front.
    pub(crate) async fn work(&self, inst: &BrowserInstance, target: &str) {
        self.ask(inst, &format!("rest({}, {})", json!(target), self.front())).await;
    }

    pub(crate) async fn met(&self, inst: &BrowserInstance, target: &str, seen: bool) -> Met {
        let front = self.front();
        // What a tab is called is asked anew: Chrome does not always tell when
        // a page got its title.
        let mut name = Value::Null;
        if front.is_string() && inst.place_of(target).is_some() {
            let told = inst.cdp().send("Target.getTargetInfo", json!({"targetId": target}), None).await.unwrap_or_default();
            name = told.pointer("/targetInfo/title").cloned().unwrap_or_default();
        }
        let nobody = alone().await;
        let met = self.ask(inst, &format!("met({}, {seen}, {front}, {name}, {nobody})", json!(target))).await;
        match met.filter(Value::is_object) {
            Some(met) => {
                self.silent.store(0, Ordering::Relaxed);
                Met { here: met["here"] == true, been: met["been"] == true, unsure: false }
            }
            None => self.unanswered(inst, target, &front).await,
        }
    }

    /// The extension does not say it: no answer is not a no.
    async fn unanswered(&self, inst: &BrowserInstance, target: &str, front: &Value) -> Met {
        let silent = self.silent.fetch_add(1, Ordering::Relaxed) + 1;
        let here = match front {
            Value::Null => Some(false),
            // A window that was left in front is nobody's, as in worker.js.
            _ if away() || alone().await => Some(false),
            Value::String(window) => {
                let told = inst.cdp().send("Target.getTargetInfo", json!({"targetId": target}), None).await.unwrap_or_default();
                let of = |k: &str| told.pointer(&format!("/targetInfo/{k}")).and_then(Value::as_str).unwrap_or_default().to_string();
                shows(window, &of("title"), &of("url"))
            }
            // Where neither the system nor an extension ever says it, the
            // work goes on.
            _ => (silent >= TRIES as u32 || matches!(&*self.worker.lock().await, Worker::Failed(n) if *n >= TRIES)).then_some(false),
        };
        Met { here: here.unwrap_or(true), been: false, unsure: here.is_none() }
    }
}

/// For how long the person has not touched the computer, asked of whoever
/// uses their mouse and keyboard beside them; none where that is not known.
type Untouched = fn() -> Option<Duration>;

static HANDS: std::sync::RwLock<Option<Untouched>> = std::sync::RwLock::new(None);

/// Who can tell the person's hands from Meccha's own. `asked` may take a
/// moment.
pub fn hands_are(asked: Option<Untouched>) {
    *HANDS.write().unwrap_or_else(|p| p.into_inner()) = asked;
}

/// Whether the person is known not to have touched the computer in the last
/// minute, whatever Meccha itself did with their mouse and keyboard.
async fn alone() -> bool {
    let asked = *HANDS.read().unwrap_or_else(|p| p.into_inner());
    let Some(asked) = asked else { return false };
    tokio::task::spawn_blocking(asked).await.ok().flatten().is_some_and(|t| t > Duration::from_secs(60))
}

/// Whether nobody has touched the computer in the last minute. False where
/// that is not known.
fn away() -> bool {
    #[cfg(windows)]
    return meccha_sys::proc::untouched().is_some_and(|t| t > Duration::from_secs(60));
    #[cfg(not(windows))]
    false
}

/// Whether the window with this title shows the tab, by the tab's title. None
/// where that has none of its own: the window is called by the address then.
fn shows(window: &str, title: &str, url: &str) -> Option<bool> {
    (!title.is_empty() && !url.contains(title)).then(|| window.starts_with(title))
}

/// Windows puts a new window over the others, active or not; the window
/// systems elsewhere put one that is not active behind.
pub(crate) fn behind(pid: u32) {
    #[cfg(windows)]
    meccha_sys::proc::send_behind(pid as i32);
    #[cfg(not(windows))]
    let _ = pid;
}

/// [`Beside::front`] where there is no stand.
fn in_front(pid: u32) -> Value {
    #[cfg(windows)]
    return json!(meccha_sys::proc::in_front(pid as i32));
    #[cfg(not(windows))]
    {
        let _ = pid;
        json!(true)
    }
}

/// Where a program may not come to the front by itself, it is put there.
pub(crate) fn forward(pid: u32) {
    #[cfg(windows)]
    if in_front(pid).is_null() {
        meccha_sys::proc::bring_forward(pid as i32);
    }
    #[cfg(not(windows))]
    let _ = pid;
}

/// What leaves a tab as it is, or goes on in another.
const LEAVES_ALONE: &[&str] = &[
    "state", "shot", "decode", "diff", "align", "frames", "focus", "tabs", "apis", "downloads", "console", "events", "fetch", "memory", "history",
    "handoff", "heartbeat", "observer_note", "help", "find", "read", "wait", "switch", "screenshot", "save_as_pdf", "find_elements",
    "search_page", "dropdown_options", "element_bounds", "wait_for_visual_change", "read_file", "write_file", "replace_file", "dialog_mode",
    "done", "show_window",
    // Letting go is no act, and what stays pressed would be one.
    "key_up", "mouse_up",
    // Judged step by step.
    "batch", "act",
];

/// Whether `action` changes nothing on a page.
pub fn leaves_alone(action: &str) -> bool {
    LEAVES_ALONE.contains(&action)
}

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
        Some(id) => inst.targets().into_iter().find(|t| t.is_page() && t.target_id.ends_with(id))?.target_id,
        None => inst.focused_target()?,
    };
    let met = inst.met(&target, false).await?;
    if met.unsure {
        Some("it cannot be told just now whether the person is in this tab, so it is left alone; nothing done. Try again in a moment, or go on in another (navigate {url, new_tab: true})".into())
    } else if met.here {
        Some("the person is in this tab now, so it is left to them; nothing done. Go on in another (navigate {url, new_tab: true}) or with other work, and look again later".into())
    } else if met.been {
        Some("the person was in this tab since you last looked; nothing done. See what it is now (state), then go on".into())
    } else {
        None
    }
}

#[cfg(test)]
mod tests;
