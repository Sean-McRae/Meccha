//! A page rests between two calls.
//!
//! While whoever drives the browser thinks, nobody looks at the page, but a
//! scene that draws by itself goes on drawing: without a graphics card that
//! is most of a small machine. In a window nobody sees, a page of this
//! computer therefore stops drawing when a call is over, as in a tab in the
//! background, and its clock (`performance.now`, the time a frame is given)
//! stands (it moves on only for code that still runs and asks for it), so it
//! goes on from where it was. Timers, loads and connections go
//! on. It is awake for everything that is done with it; only a picture is
//! taken of it at rest.

use super::super::daemon_state::DaemonState;
use super::super::session::{EvalOptions, Page};
use super::still;
use serde_json::Value;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

/// A page that does not answer is left as it is.
const PATIENCE: Duration = Duration::from_secs(10);

/// The same for whoever takes its clock.
pub struct Long(pub Mutex<Duration>);

impl Default for Long {
    fn default() -> Self {
        Long(Mutex::new(Duration::from_secs(90)))
    }
}

static REST_JS: LazyLock<String> = LazyLock::new(|| include_str!("rest.js").trim_end().replace("HOLD", include_str!("hold.js").trim_start_matches(|c| c != '\n')));

#[derive(Default)]
pub struct Rests {
    /// Pages being put to rest, or at it.
    asked: tokio::sync::Mutex<Vec<(Page, tokio::task::JoinHandle<()>)>>,
    /// Page, when it went on, and how long it had stood still, in ms.
    been: Mutex<Vec<(String, f64, f64)>>,
}

async fn say(page: &Page, on: u8) -> Option<Value> {
    tokio::time::timeout(PATIENCE, page.evaluate(&format!("{}({on})", *REST_JS))).await.ok()?.ok()
}

/// The focused page, for as long as nothing is done with it.
pub async fn rest(state: &Arc<DaemonState>) {
    let Some(inst) = state.instance().filter(|i| i.is_alive() && i.headless()) else { return };
    // Someone follows the live picture.
    if !super::super::stream::stream_state(state).cast.no_consumers() {
        return;
    }
    let Some(target) = inst.focused_target() else { return };
    if inst.registry().get(&target).is_none_or(|t| still::local(&t.url).is_none()) {
        return;
    }
    let Ok(page) = inst.page(&target).await else { return };
    let rests = state.ext::<Rests>();
    let mut asked = rests.asked.lock().await;
    asked.retain(|(p, _)| p.target_id() != target);
    let to = page.clone();
    asked.push((page, tokio::spawn(async move { drop(say(&to, 1).await) })));
}

/// Put `page` to rest for whoever moves its clock on (see [`super::drive`]);
/// left alone after that, the next call wakes it. Or why it does not rest.
pub(super) async fn lay(state: &Arc<DaemonState>, page: &Page) -> Result<(), String> {
    let rests = state.ext::<Rests>();
    let mut asked = rests.asked.lock().await;
    asked.retain(|(p, _)| p.target_id() != page.target_id());
    asked.push((page.clone(), tokio::spawn(async {})));
    drop(asked);
    // The slower it draws, the later it answers, and the more it needs this.
    let most = *state.ext::<Long>().0.lock().unwrap();
    let long = EvalOptions { timeout: Some(most), ..EvalOptions::default() };
    let said = tokio::time::timeout(most, page.evaluate_with(&format!("{}(1)", *REST_JS), long)).await;
    let why = match said.map(|r| r.map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_string))) {
        Ok(Ok(v)) if v == "1" => return Ok(()),
        Ok(Ok(v)) if v == "media" => "a video or sound on it keeps its own time".into(),
        Ok(Ok(v)) if v == "hidden" => "it is not the page in front".into(),
        Ok(Ok(_)) => "it does not let its clock be held".into(),
        Ok(Err(e)) if !e.to_string().to_lowercase().contains("time") => format!("it could not be asked: {e}"),
        _ => format!("it did not answer for {} s", most.as_secs()),
    };
    // What was asked of it may still come through.
    raise(state, page).await;
    Err(why)
}

/// The end of it.
pub(super) async fn raise(state: &Arc<DaemonState>, page: &Page) {
    state.ext::<Rests>().asked.lock().await.retain(|(p, _)| p.target_id() != page.target_id());
    let _ = say(page, 0).await;
}

/// Until the focused page is at rest, if it was put there just now.
pub(super) async fn asleep(state: &DaemonState) {
    let Some(target) = state.instance().and_then(|i| i.focused_target()) else { return };
    let rests = state.ext::<Rests>();
    let going = async {
        while rests.asked.lock().await.iter().any(|(p, going)| p.target_id() == target && !going.is_finished()) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    let _ = tokio::time::timeout(PATIENCE / 2, going).await;
}

/// It goes on. How long it stood still, in seconds, if it draws by itself.
pub async fn wake(state: &Arc<DaemonState>) -> Option<f64> {
    let target = state.instance().filter(|i| i.is_alive())?.focused_target()?;
    let rests = state.ext::<Rests>();
    let (page, going) = {
        let mut asked = rests.asked.lock().await;
        let at = asked.iter().position(|(p, _)| p.target_id() == target)?;
        asked.remove(at)
    };
    let _ = going.await;
    let (gone, waiting) = serde_json::from_value::<(f64, f64)>(say(&page, 0).await?).ok()?;
    // Woken at once it may not have asked for its next frame yet: that it
    // draws no more is only found out by asking it for one.
    if waiting > 0.0 {
        super::hold::draws(state, &target);
    }
    let mut been = rests.been.lock().unwrap();
    been.push((target, still::epoch_ms(), gone));
    if been.len() > 1000 {
        been.remove(0);
    }
    (waiting > 0.0).then_some(gone / 1000.0)
}

/// It was played on its own clock since `from`: by `seconds` of its time.
pub(super) fn played(state: &DaemonState, target: &str, from: f64, seconds: f64) {
    let now = still::epoch_ms();
    state.ext::<Rests>().been.lock().unwrap().push((target.to_string(), now, now - from - seconds * 1000.0));
}

/// Now, for [`passed`].
pub fn now() -> f64 {
    still::epoch_ms()
}

/// How many seconds have passed on the page's own clock since `from`.
pub fn passed(state: &DaemonState, target: &str, from: f64) -> f64 {
    let now = still::epoch_ms();
    ((now - from - stood(state, target, from, now)) / 1000.0).max(0.0)
}

/// How long a page had stood still in all at a time, in ms.
pub(super) fn stood(state: &DaemonState, target: &str, from: f64, to: f64) -> f64 {
    state.ext::<Rests>().been.lock().unwrap().iter().filter(|(t, at, _)| t == target && *at >= from && *at <= to).map(|(.., gone)| gone).sum()
}
