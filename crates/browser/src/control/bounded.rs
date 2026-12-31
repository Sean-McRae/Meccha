//! `bounded_read`: every read endpoint answers
//! within `?timeout=` seconds (default 25) with a JSON 504, and any failure
//! is a JSON 500, both after an automatic `stop_loading` so a jammed page
//! does not wedge every later route.
//!
//! A handler signals "The contract's handler would have raised here" by returning
//! [`raised`]; under `bounded_read` that becomes the contract's JSON 500, on other
//! routes aiohttp's HTML 500 (see [`unbounded`]). A panic counts the same.

use super::super::daemon_state::DaemonState;
use super::super::dispatch::{handler, Body, Handler, Request, Response};
use super::super::pyfmt::{py_float, py_round};
use super::super::session::BrowserInstance;
use super::super::traits::ActionError;
use super::act::dead_browser_note;
use super::signals::log_latency;
use super::{with_stealth, Wiring};
use crate::input::dialogs;
use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

/// The JSON key a [`raised`] response carries its exception under.
pub const RAISED_KEY: &str = "__raised__";

pub fn default_read_timeout() -> f64 {
    static V: OnceLock<f64> = OnceLock::new();
    *V.get_or_init(|| env_f64("MECCHA_BROWSER_READ_TIMEOUT", 25.0))
}

pub fn state_substep_timeout() -> f64 {
    static V: OnceLock<f64> = OnceLock::new();
    *V.get_or_init(|| env_f64("MECCHA_BROWSER_STATE_SUBSTEP_TIMEOUT", 2.0))
}

pub(crate) fn env_f64(name: &str, default: f64) -> f64 {
    std::env::var(name)
        .ok()
        .and_then(|v| py_float(&Value::String(v)))
        .unwrap_or(default)
}

/// What a handler returns that failed with `e`.
pub fn raised(e: impl Into<ActionError>) -> Response {
    raised_as(e, false)
}

/// [`raised`], with the package's own verdict that the browser is gone
/// (the net package knows it from the error's kind, not only from its text).
pub fn raised_as(e: impl Into<ActionError>, browser_dead: bool) -> Response {
    let e = e.into();
    Response::json(
        500,
        json!({"ok": false, RAISED_KEY: {"type": e.type_name, "message": e.message, "browser_dead": browser_dead}}),
    )
}

/// The exception a [`raised`] response carries.
pub fn raised_error(resp: &Response) -> Option<ActionError> {
    raised_parts(resp).map(|(e, _)| e)
}

/// The exception a [`raised`] response carries, and whether it was flagged
/// as a dead browser.
pub fn raised_parts(resp: &Response) -> Option<(ActionError, bool)> {
    if resp.status != 500 {
        return None;
    }
    let v = resp.json_value()?.get(RAISED_KEY)?.clone();
    Some((
        ActionError::new(
            v.get("type").and_then(Value::as_str).unwrap_or("Exception"),
            v.get("message").and_then(Value::as_str).unwrap_or(""),
        ),
        v.get("browser_dead").and_then(Value::as_bool).unwrap_or(false),
    ))
}

/// A package route that returns `Result<Response, exception>` (the net package's
/// `ReadHandler`) as a plain handler for [`super::wrap_routes`]: an `Err` is
/// [`raised_as`], which `bounded_read` turns into the contract's 500.
pub fn raising(h: crate::net::ReadHandler) -> Handler {
    handler(move |st: Arc<DaemonState>, req: Request| {
        let h = h.clone();
        async move {
            match h(st, req).await {
                Ok(resp) => resp,
                Err(e) => raised_as(ActionError::new(e.type_name.clone(), e.message.clone()), e.browser_dead),
            }
        }
    })
}

/// The dom package's handler result (`Result<Response, HandlerError>`) as a plain
/// response for [`super::wrap_routes`]: its timeout is a raised
/// `TimeoutError` (504), any other exception a raised one (500).
pub fn from_dom(r: Result<Response, crate::dom::page_index::HandlerError>) -> Response {
    use crate::dom::page_index::HandlerError;
    match r {
        Ok(resp) => resp,
        Err(HandlerError::Timeout) => raised(ActionError::new("TimeoutError", "")),
        Err(HandlerError::Exception { type_name, message }) => raised(ActionError::new(type_name, message)),
    }
}

/// [`bounded_read`] around a package route on its own (outside
/// [`super::wrap_routes`]), for a package that installs itself.
pub fn bounded_route(h: crate::net::ReadHandler) -> Handler {
    let inner = raising(h);
    handler(move |st: Arc<DaemonState>, req: Request| {
        let inner = inner.clone();
        async move { bounded_read(st, req, move |st, req| Box::pin(async move { inner(st, req).await })).await }
    })
}

/// A bound in seconds as a sleep: `None` for no bound (`inf`, `nan`).
pub(crate) fn bound(t: f64) -> Option<Duration> {
    if t.is_finite() {
        Some(Duration::from_secs_f64(t.max(0.0)))
    } else {
        None
    }
}

/// Run `fut` under an optional deadline, on the caller's task (so task
/// locals such as the stealth accumulator reach it). `Err(None)` is the
/// deadline (the future is dropped, as `wait_for` cancels), `Err(Some(msg))`
/// a panic.
pub(crate) async fn run_bounded<T: Send + 'static>(
    fut: impl std::future::Future<Output = T> + Send + 'static,
    limit: Option<Duration>,
) -> Result<T, Option<String>> {
    use futures_util::FutureExt;
    let fut = std::panic::AssertUnwindSafe(fut).catch_unwind();
    let joined = match limit {
        Some(d) => match tokio::time::timeout(d, fut).await {
            Ok(j) => j,
            Err(_) => return Err(None),
        },
        None => fut.await,
    };
    joined.map_err(|p| {
        Some(
            p.downcast_ref::<String>()
                .cloned()
                .or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string()))
                .unwrap_or_else(|| "handler panicked".into()),
        )
    })
}

/// `Page.stopLoading` then
/// `Runtime.terminateExecution` on the focused tab, each bounded at 5 s,
/// never failing.
pub async fn best_effort_stop_loading(state: &DaemonState) {
    let Some(inst) = state.instance() else {
        return;
    };
    let five = Duration::from_secs(5);
    let Ok(Ok(page)) = tokio::time::timeout(five, inst.focused_page()).await else {
        return;
    };
    let _ = page.send_timeout("Page.stopLoading", json!({}), five).await;
    let _ = page.send_timeout("Runtime.terminateExecution", json!({}), five).await;
}

/// The 504 body (`{t:.0f}` rounds half to even; the dashes are U+2014).
pub fn timeout_body(method: &str, path: &str, t: f64) -> Value {
    let secs = if t.is_finite() { format!("{:.0}", py_round(t, 0)) } else { format!("{t}") };
    json!({"ok": false, "error": "timeout",
           "message": format!(
               "{method} {path} exceeded {secs}s \u{2014} the browser was likely blocked by an in-flight \
                navigation to an unresponsive page, or by the page's own script hogging its JS thread \
                (heavy ad/tracking JS). A stop_loading was issued automatically to recover the session; \
                retry now. If the page is just genuinely heavy, recovery can still take real wall-clock \
                time (its script has to actually finish or yield) \u{2014} keep retrying rather than \
                assuming one retry must succeed. Pass ?timeout=N if the page is merely slow.")})
}

/// The 500 body for an exception in a read (with the dead-browser note,
/// when the error reads as one or the package flagged it `dead`).
pub fn failure_body(state: &DaemonState, method: &str, path: &str, e: &ActionError, dead: bool) -> Value {
    let error = e.to_string();
    let mut out = json!({"ok": false, "error": error,
        "message": format!("{method} {path} failed: {error}. A stop_loading was issued automatically in \
                            case the browser session was left in a bad state; retry now.")});
    let note = if dead {
        state.session.lock().unwrap().browser_dead = true;
        Some(crate::capture::DEAD_BROWSER_NOTE)
    } else {
        dead_browser_note(state, &error)
    };
    if let Some(note) = note {
        out["browser_dead"] = json!(true);
        out["message"] = json!(format!("{method} {path} failed: {note}"));
    }
    out
}

pub async fn bounded_read<F>(state: Arc<DaemonState>, req: Request, inner: F) -> Response
where
    F: FnOnce(Arc<DaemonState>, Request) -> BoxFuture<'static, Response> + Send + 'static,
{
    let t = req
        .query_get("timeout")
        .and_then(|v| py_float(&Value::String(v.to_string())))
        .unwrap_or_else(default_read_timeout);
    let (method, path) = (req.method.clone(), req.path.clone());
    let wiring = state.ext::<Wiring>();
    let t0 = Instant::now();
    let st = state.clone();
    let blocked = |inst: &Arc<BrowserInstance>| dialogs::blocked_by(&state, inst).map(|why| Response::json(500, json!({"ok": false, "error": why})));
    let inst = state.instance();
    // Code cannot run on a page that waits for an answer.
    if let Some(answer) = inst.as_ref().filter(|_| path == "/js").and_then(blocked) {
        return answer;
    }
    // A page that asks something on the way stops here too, until the one
    // who asked for this has answered it.
    let asked = async {
        match inst.as_ref().filter(|i| dialogs::pending_dialog(&state, i).is_none()) {
            Some(inst) => {
                dialogs::asked(&state, inst).await;
                blocked(inst)
            }
            None => std::future::pending().await,
        }
    };
    let run = with_stealth(&wiring, run_bounded(inner(st, req), bound(t)));
    let (outcome, stealth_s) = tokio::select! {
        biased;
        done = run => done,
        answer = asked => (Ok(answer.unwrap_or_else(|| Response::json(500, json!({"ok": false, "error": "a dialog came up on the page"})))), 0.0),
    };
    let resp = match outcome {
        Ok(resp) => match raised_parts(&resp) {
            None => resp,
            // `except asyncio.TimeoutError` (the builtin TimeoutError since
            // Python 3.11): a step inside the handler that timed out is a
            // 504 like the bound itself.
            Some((e, _)) if e.type_name == "TimeoutError" => {
                best_effort_stop_loading(&state).await;
                Response::json(504, timeout_body(&method, &path, t))
            }
            Some((e, dead)) => {
                best_effort_stop_loading(&state).await;
                Response::json(500, failure_body(&state, &method, &path, &e, dead))
            }
        },
        Err(None) => {
            best_effort_stop_loading(&state).await;
            Response::json(504, timeout_body(&method, &path, t))
        }
        Err(Some(panic)) => {
            best_effort_stop_loading(&state).await;
            let e = ActionError::new("PanicException", panic);
            Response::json(500, failure_body(&state, &method, &path, &e, false))
        }
    };
    log_latency(
        &state.paths.latency_log,
        &path,
        None,
        t0.elapsed().as_secs_f64() * 1000.0,
        stealth_s * 1000.0,
    );
    resp
}

/// A route the contract does not bound: a raise or a panic is aiohttp's HTML 500.
pub async fn unbounded<F>(state: Arc<DaemonState>, req: Request, inner: F) -> Response
where
    F: FnOnce(Arc<DaemonState>, Request) -> BoxFuture<'static, Response> + Send + 'static,
{
    match run_bounded(inner(state, req), None).await {
        Ok(resp) => match raised_error(&resp) {
            None => resp,
            Some(e) => server_error_with(&e),
        },
        Err(e) => server_error_with(&ActionError::new("PanicException", e.unwrap_or_default())),
    }
}

/// aiohttp's HTML 500, with the exception appended so a caller is not left
/// guessing (the contract logs it to the daemon's stderr instead).
pub fn server_error_with(e: &ActionError) -> Response {
    eprintln!("browser: unhandled {e}");
    let base = Response::server_error();
    match base.body {
        Body::Text(t) => Response::text(500, format!("{t}\n\n{e}")),
        _ => base,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::launch::LaunchConfig;

    #[test]
    fn timeout_message_text() {
        let v = timeout_body("GET", "/state", 0.001);
        let m = v["message"].as_str().unwrap();
        assert!(m.starts_with("GET /state exceeded 0s \u{2014} the browser was likely blocked"));
        assert!(m.contains("stop_loading"));
        assert!(m.ends_with("Pass ?timeout=N if the page is merely slow."));
        assert!(timeout_body("GET", "/x", 2.5)["message"].as_str().unwrap().contains("exceeded 2s"));
        assert!(timeout_body("GET", "/x", 3.5)["message"].as_str().unwrap().contains("exceeded 4s"));
    }

    #[tokio::test]
    async fn bounds_raises_and_panics() {
        let dir = tempfile::tempdir().unwrap();
        let st = DaemonState::for_config(LaunchConfig {
            data_dir: dir.path().to_path_buf(),
            ..LaunchConfig::default()
        });
        let slow = |_st: Arc<DaemonState>, _r: Request| -> BoxFuture<'static, Response> {
            Box::pin(async {
                tokio::time::sleep(Duration::from_secs(5)).await;
                Response::ok(json!({"ok": true}))
            })
        };
        let r = bounded_read(st.clone(), Request::get("/state").with_query("timeout", "0.05"), slow).await;
        assert_eq!(r.status, 504);
        assert_eq!(r.json_value().unwrap()["error"], "timeout");
        let boom = |_st: Arc<DaemonState>, _r: Request| -> BoxFuture<'static, Response> {
            Box::pin(async { raised(ActionError::value("bad frame_id")) })
        };
        let r = bounded_read(st.clone(), Request::post("/js", json!({})), boom).await;
        assert_eq!(r.status, 500);
        let v = r.json_value().unwrap();
        assert_eq!(v["error"], "ValueError: bad frame_id");
        assert!(v["message"].as_str().unwrap().starts_with("POST /js failed: ValueError: bad frame_id."));
        let dead = |_st: Arc<DaemonState>, _r: Request| -> BoxFuture<'static, Response> {
            Box::pin(async { raised(ActionError::runtime("Client is stopping")) })
        };
        let r = bounded_read(st.clone(), Request::get("/tabs"), dead).await;
        let v = r.json_value().unwrap();
        assert_eq!(v["browser_dead"], true);
        assert!(v["message"].as_str().unwrap().contains("POST /stop, then POST /start"));
        assert!(st.session.lock().unwrap().browser_dead);
        let panics = |_st: Arc<DaemonState>, _r: Request| -> BoxFuture<'static, Response> {
            Box::pin(async { panic!("kaboom") })
        };
        let r = bounded_read(st.clone(), Request::get("/frames"), panics).await;
        assert_eq!(r.status, 500);
        assert!(r.json_value().unwrap()["error"].as_str().unwrap().contains("kaboom"));
        let r = unbounded(st.clone(), Request::post("/memory", json!([])), boom).await;
        assert!(matches!(r.body, Body::Text(ref t) if t.starts_with("500 Internal Server Error")));
        let log = std::fs::read_to_string(dir.path().join("latency.jsonl")).unwrap();
        assert_eq!(log.lines().count(), 4, "one latency record per bounded read");
        assert!(log.lines().all(|l| l.contains("\"action\": null")));
    }
}
