//! A held moment of a page that moves by itself.
//!
//! Two pictures of a running scene differ even when nobody changed it, so
//! what a change did cannot be told from them. A page of this computer that
//! nobody has played with is therefore looked at in a copy: a browser of its
//! own that no one sees, where the page's clock stands and is driven to the
//! moment, chance repeats, and what was run on the page is run again. The
//! same page looked at again shows the same moment. The page itself is not
//! touched. One that was played with, or keeps a time of its own (a worker,
//! a video, a socket), is taken as it is, and that it moves is said.

use super::super::daemon_state::DaemonState;
use super::super::dispatch::Request;
use super::super::launch::{LaunchConfig, ProfileMode};
use super::super::session::{BrowserInstance, NavigateOptions, Page, WaitUntil};
use super::region::{self, Region};
use super::CaptureLinks;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const STILL_JS: &str = include_str!("still.js");
const KEY: &str = "window[Symbol.for('meccha.still')]";
/// A copy that takes longer is given up, and not tried again on that page.
const PATIENCE: Duration = Duration::from_secs(13);
/// How long a busy page may take to say what it is.
const ANSWER: Duration = Duration::from_secs(8);
/// A look has to be over by then, and the page itself takes its time too.
const WHOLE: Duration = Duration::from_secs(20);
/// How long the copies' browser waits for the next look.
const IDLE: Duration = Duration::from_secs(60);
/// Moments remembered, and things done on pages.
const MOMENTS: usize = 64;
const DONE: usize = 400;

/// What the page itself says before the look.
const PROBE_JS: &str = "(() => { const all = (f) => { try { return Object.entries(f()); } catch { return []; } }; let cookie = ''; try { cookie = document.cookie; } catch {}
  return { url: location.href, began: performance.timeOrigin, now: performance.now(), played: !!(navigator.userActivation && navigator.userActivation.hasBeenActive),
    films: document.getAnimations().some((a) => a.playState === 'running'), scroll: [scrollX, scrollY], size: [innerWidth, innerHeight, devicePixelRatio],
    kept: [all(() => localStorage), all(() => sessionStorage), cookie] }; })()";

#[derive(Deserialize)]
struct Probe {
    url: String,
    /// When it was opened, and how long ago, in ms.
    began: f64,
    now: f64,
    played: bool,
    films: bool,
    scroll: [f64; 2],
    size: [f64; 3],
    /// What the page keeps in the browser.
    kept: Value,
}

enum What {
    /// Code, and whether the page refused it.
    Ran(String, bool),
    Waited(f64),
    /// Something a copy cannot repeat.
    Touched,
}

struct Done {
    target: String,
    at: f64,
    what: What,
}

/// How a view of a page was come to.
#[derive(Clone, PartialEq)]
struct Way {
    url: String,
    size: [i64; 2],
    waited: i64,
    /// The moment asked for, in ms.
    asked: Option<i64>,
}

/// The moment shown of it, in ms, and all that makes it the same again.
#[derive(Clone)]
struct Moment {
    at: f64,
    each: f64,
    date: f64,
    kept: Value,
    ran: Vec<f64>,
}

/// The copies' browser.
struct Stage {
    inst: Arc<BrowserInstance>,
    used: Instant,
    _dir: Folder,
}

/// Its files, gone with it.
struct Folder(PathBuf);

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The package's own state in [`DaemonState::ext`].
#[derive(Default)]
pub struct Stills {
    done: Mutex<Vec<Done>>,
    moments: Mutex<Vec<(Way, Moment)>>,
    /// Pages no copy could be held of, by when they were opened.
    loose: Mutex<Vec<(String, f64)>>,
    stage: tokio::sync::Mutex<Option<Stage>>,
}

/// What a look at a page found.
pub(super) enum Look {
    /// It stands still.
    Rests,
    /// It moves by itself, and its time cannot be held.
    Moves,
    /// No memory for the copy: the page itself, as it stands.
    Short,
    /// A copy at this moment, in ms after the page opened.
    Held(Region, f64),
}

pub(super) fn epoch_ms() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64() * 1000.0)
}

/// Follow what is done on the focused page.
pub fn did(state: &DaemonState, name: &str, params: &Map<String, Value>) {
    let what = match name {
        "evaluate" | "js" if ["frame_id", "target_id"].iter().all(|k| params.get(*k).is_none_or(Value::is_null)) => match params.get("code").and_then(Value::as_str) {
            Some(code) if name == "js" => What::Ran(code.to_string(), false),
            Some(code) => What::Ran(super::super::actions::builtin::evaluate::validate_and_fix_javascript(code), false),
            None => return,
        },
        "wait" => What::Waited(params.get("seconds").and_then(Value::as_f64).unwrap_or(0.0)),
        "navigate" | "go_back" | "go_forward" | "reload" | "scroll" | "find_text" | "screenshot" | "extract" | "read" | "find_elements" | "search_page" | "dropdown_options"
        | "wait_for_visual_change" | "stop_loading" | "dialog_mode" | "viewport_size" | "batch" | "switch" | "close" | "search" | "element_box" => return,
        _ => What::Touched,
    };
    let Some(target) = state.instance().and_then(|i| i.focused_target()) else { return };
    let stills = state.ext::<Stills>();
    let mut done = stills.done.lock().unwrap();
    if done.len() >= DONE {
        // Forgotten: whether a copy would be the same is no longer known.
        done.remove(0);
        done[0].what = What::Touched;
    }
    done.push(Done { target, at: epoch_ms(), what });
}

/// The page refused the code it was given last.
pub fn refused(state: &DaemonState) {
    if let Some(Done { what: What::Ran(_, refused), .. }) = state.ext::<Stills>().done.lock().unwrap().last_mut() {
        *refused = true;
    }
}

/// The page's address without its port, which changes with every server
/// started; `None` for a page that is not of this computer.
pub(crate) fn local(url: &str) -> Option<String> {
    let mut page = url::Url::parse(url).ok()?;
    if page.scheme() == "file" {
        return Some(url.to_string());
    }
    let host = page.host_str()?;
    let here = host == "localhost" || host.ends_with(".localhost") || host == "[::1]" || host == "0.0.0.0" || host.starts_with("127.");
    if !here || !matches!(page.scheme(), "http" | "https") {
        return None;
    }
    let _ = page.set_port(None);
    Some(page.to_string())
}

/// Look at `page`, which draws by itself (`draws`) or not.
pub(super) async fn look(state: &Arc<DaemonState>, page: &Page, links: &CaptureLinks, req: &Request, draws: bool, since: Instant) -> Look {
    let otherwise = |moves: bool| if moves { Look::Moves } else { Look::Rests };
    let asked = req.query_get("at").map(str::trim).filter(|v| !v.is_empty());
    let Ok(probe) = tokio::time::timeout(ANSWER, page.evaluate(PROBE_JS)).await else {
        // Too busy to answer is not standing still.
        return Look::Moves;
    };
    let Some(probe) = probe.ok().and_then(|v| serde_json::from_value::<Probe>(v).ok()) else { return otherwise(draws) };
    let moves = draws || probe.films;
    // What is numbered is numbered on the page itself.
    if asked == Some("now") || probe.played || ["clip_index", "marks"].iter().any(|k| req.query_get(k).is_some()) {
        return otherwise(moves);
    }
    let Some(url) = local(&probe.url) else { return otherwise(moves) };
    let stills = state.ext::<Stills>();
    let (mut codes, mut waited, mut touched) = (Vec::new(), 0.0, false);
    for d in stills.done.lock().unwrap().iter().filter(|d| d.target == page.target_id() && d.at >= probe.began) {
        match &d.what {
            What::Ran(code, refused) => codes.push((d.at - probe.began - super::rest::stood(state, &d.target, probe.began, d.at), code.clone(), *refused)),
            What::Waited(s) => waited += s,
            What::Touched => touched = true,
        }
    }
    let asked = asked.and_then(|v| v.parse::<f64>().ok()).filter(|v| v.is_finite()).map(|s| (s.clamp(0.0, 3600.0) * 1000.0).max(1.0));
    let way = Way { url, size: [probe.size[0] as i64, probe.size[1] as i64], waited: (waited * 10.0).round() as i64, asked: asked.map(|at| at as i64) };
    let known = stills.moments.lock().unwrap().iter().rev().find(|(w, _)| *w == way).map(|(_, m)| m.clone());
    if !moves && known.is_none() && asked.is_none() {
        return Look::Rests;
    }
    let this = (probe.url.clone(), probe.began);
    if touched || stills.loose.lock().unwrap().contains(&this) {
        return otherwise(moves);
    }
    let mut moment = known.unwrap_or_else(|| Moment {
        at: asked.unwrap_or((probe.now / 100.0).round().max(1.0) * 100.0),
        each: 0.0,
        date: probe.began,
        kept: probe.kept.clone(),
        ran: Vec::new(),
    });
    for (i, (at, ..)) in codes.iter().enumerate() {
        if i >= moment.ran.len() {
            moment.ran.push(at.min(moment.at));
        }
    }
    let left = WHOLE.saturating_sub(since.elapsed());
    if left < PATIENCE / 3 {
        return otherwise(moves);
    }
    if stills.stage.lock().await.as_ref().is_none_or(|s| !s.inst.is_alive()) && super::super::launch::room_for_another().is_err() {
        return Look::Short;
    }
    match tokio::time::timeout(PATIENCE.min(left), taken(state, &stills, links, req, &probe, &codes, &mut moment)).await {
        Ok(Ok(region)) => {
            let at = moment.at;
            let mut moments = stills.moments.lock().unwrap();
            moments.retain(|(w, _)| *w != way);
            moments.push((way, moment));
            if moments.len() > MOMENTS {
                moments.remove(0);
            }
            drop(moments);
            Look::Held(region, at)
        }
        other => {
            log::debug!("browser: no moment of {} could be held: {:?}", this.0, other.map(|r| r.err()));
            let mut loose = stills.loose.lock().unwrap();
            loose.push(this);
            if loose.len() > MOMENTS {
                loose.remove(0);
            }
            otherwise(moves)
        }
    }
}

/// The picture, taken in a new copy that is gone afterwards.
async fn taken(state: &Arc<DaemonState>, stills: &Stills, links: &CaptureLinks, req: &Request, probe: &Probe, codes: &[(f64, String, bool)], moment: &mut Moment) -> Result<Region, String> {
    let mut stage = stills.stage.lock().await;
    if stage.as_ref().is_none_or(|s| !s.inst.is_alive()) {
        *stage = Some(open(state).await?);
    }
    let on = stage.as_mut().ok_or("no browser")?;
    on.used = Instant::now();
    let inst = on.inst.clone();
    let text = |v: &Value, key: &str| v.get(key).and_then(Value::as_str).map(str::to_string).ok_or_else(|| format!("no {key}"));
    let place = inst.cdp().send("Target.createBrowserContext", Value::Null, None).await.map_err(|e| e.to_string())?;
    let place = Place(inst.clone(), text(&place, "browserContextId")?);
    let tab = inst.cdp().send("Target.createTarget", json!({"url": "about:blank", "browserContextId": place.1}), None).await.map_err(|e| e.to_string())?;
    let page = inst.page(&text(&tab, "targetId")?).await.map_err(|e| e.to_string())?;
    let region = drawn(&page, links, req, probe, codes, moment).await;
    drop(place);
    tokio::spawn(idle(Arc::downgrade(state)));
    region
}

async fn drawn(page: &Page, links: &CaptureLinks, req: &Request, probe: &Probe, codes: &[(f64, String, bool)], moment: &mut Moment) -> Result<Region, String> {
    let said = |e: super::super::error::BrowserError| e.to_string();
    let [w, h, dense] = probe.size;
    page.send("Emulation.setDeviceMetricsOverride", json!({"width": w as i64, "height": h as i64, "deviceScaleFactor": dense, "mobile": false})).await.map_err(said)?;
    page.send("Emulation.setFocusEmulationEnabled", json!({"enabled": true})).await.map_err(said)?;
    let kept = format!(
        "(() => {{ if (window !== top) return; const [l, s, c] = {}; try {{ for (const [k, v] of l) localStorage.setItem(k, v); for (const [k, v] of s) sessionStorage.setItem(k, v); }} catch {{}} \
         try {{ for (const x of c.split('; ')) if (x) document.cookie = x; }} catch {{}} }})()",
        moment.kept
    );
    page.send("Page.addScriptToEvaluateOnNewDocument", json!({"source": kept})).await.map_err(said)?;
    page.navigate_with(&probe.url, NavigateOptions { wait_until: WaitUntil::Commit, ..Default::default() }).await.map_err(said)?;
    if page.evaluate(&format!("{KEY}.ready({}, 8000)", moment.date)).await.map_err(said)? != json!(true) {
        return Err("it did not finish loading".into());
    }
    for ((_, code, refused), at) in codes.iter().zip(moment.ran.clone()) {
        go(page, at, moment, false).await?;
        // Its answer may wait for a clock that stands.
        let run = async |code: &str| page.send("Runtime.evaluate", json!({"expression": code, "awaitPromise": false})).await;
        let mut answer = run(code).await.map_err(said)?;
        if let Some(body) = answer.get("exceptionDetails").and_then(|e| super::super::pages::js::as_body(code, e)) {
            answer = run(&body).await.map_err(said)?;
        }
        if answer.get("exceptionDetails").is_some() && !refused {
            return Err("what was run on the page does not run on its copy".into());
        }
    }
    let [x, y] = probe.scroll;
    if (x, y) != (0.0, 0.0) {
        page.evaluate(&format!("scrollTo({{left: {x}, top: {y}, behavior: 'instant'}})")).await.map_err(said)?;
    }
    go(page, moment.at, moment, true).await?;
    let own = page.evaluate(&format!("{KEY}.own()")).await.map_err(said)?;
    if own.as_array().is_none_or(|l| !l.is_empty()) {
        return Err(format!("it keeps a time of its own: {own}"));
    }
    region::capture_region(page, links, req).await.map_err(|e| e.to_string())
}

async fn go(page: &Page, to: f64, moment: &mut Moment, last: bool) -> Result<(), String> {
    let each = page.evaluate(&format!("{KEY}.go({to}, {}, {}, {last})", moment.each, moment.at)).await.map_err(|e| e.to_string())?;
    if moment.each == 0.0 && (last || to > 0.0) {
        moment.each = each.as_f64().unwrap_or(0.0);
    }
    Ok(())
}

/// A copy's own storage; what is in it goes with it.
struct Place(Arc<BrowserInstance>, String);

impl Drop for Place {
    fn drop(&mut self) {
        let (inst, id) = (self.0.clone(), std::mem::take(&mut self.1));
        tokio::spawn(async move { inst.cdp().send("Target.disposeBrowserContext", json!({"browserContextId": id}), None).await.map(drop) });
    }
}

async fn open(state: &Arc<DaemonState>) -> Result<Stage, String> {
    let dir = Folder(state.paths.data_dir.join("still"));
    super::super::launch::create_private_dir(&dir.0).map_err(|e| e.to_string())?;
    let config = LaunchConfig {
        headless: Some(true),
        profile: ProfileMode::Persistent(dir.0.join("profile")),
        data_dir: dir.0.join("data"),
        init_scripts: vec![STILL_JS.to_string()],
        extensions: false,
        further: true,
        ..state.browser.config().clone()
    };
    // The same local files are open to it as to the page itself.
    let inst = BrowserInstance::launch(&config, vec![super::super::net::files::hook()]).await.map_err(|e| e.to_string())?;
    super::super::net::files::judge(state, &inst);
    Ok(Stage { inst, used: Instant::now(), _dir: dir })
}

async fn idle(state: std::sync::Weak<DaemonState>) {
    tokio::time::sleep(IDLE + Duration::from_secs(1)).await;
    let Some(state) = state.upgrade() else { return };
    let stills = state.ext::<Stills>();
    let mut stage = stills.stage.lock().await;
    if stage.as_ref().is_some_and(|s| s.used.elapsed() >= IDLE) {
        *stage = None;
    }
}
