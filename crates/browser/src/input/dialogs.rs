//! JS dialogs: the contract's own `Page.javascriptDialogOpening`
//! handler, replacing browser-use's auto-accepting PopupsWatchdog, and the
//! `dialog_mode` / `resolve_dialog` state.
//!
//! A dialog that asks something (confirm, prompt, leaving a page with
//! unsaved work) is the agent's to answer: it stays open, stands in GET
//! /state as `pending_dialog` until `resolve_dialog`, and the action that
//! brought it up ends there. `auto` (the default) closes an alert, which asks
//! nothing, and tells what it said; `manual` leaves that open too. `accept`
//! is the agent's answer in advance: everything is answered OK (a prompt is
//! dismissed) until it says otherwise.
//!
//! The hard-won rule: a CDP event handler must never block on its own
//! command's response. In the contract the handler ran inline on the websocket read
//! loop, so awaiting `handleJavaScriptDialog`'s ack was a reentrant deadlock
//! that wedged the whole connection; it had to be bounded to 0.5 s. Here the
//! core's reader task never runs user code: the handler is a separate task
//! fed by an event subscription, and it still bounds its wait to 0.5 s (so
//! a renderer that never acks cannot stall the next dialog) and ignores the
//! outcome, as the contract does.
//!
//! One subscription covers every session on the connection (tabs, popups,
//! OOPIFs), the way the contract's single registration on the root client does, so
//! no per-target attach hook is needed and new tabs cannot revert it.

use super::super::daemon_state::DaemonState;
use super::super::pyfmt::{py_json, py_repr_str};
use super::super::session::BrowserInstance;
use super::super::traits::{ActionCtx, ActionError, ActionResult};
use super::targeting::cdp_error;
use super::super::cdp::EventFilter;
use crate::sight::Record;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;
use tokio::task::JoinHandle;

/// Dialog types `accept` mode accepts.
pub const DIALOG_AUTO_ACCEPT: &[&str] = &["alert", "confirm", "beforeunload"];

/// The bound on the handler's wait for Chrome's ack.
pub const DIALOG_ACK_TIMEOUT: Duration = Duration::from_millis(500);

struct Inner {
    owner: Weak<BrowserInstance>,
    mode: String,
    /// Open and not answered yet, each `{type, message, session_id}`.
    open: Vec<Value>,
    last: Option<Value>,
    /// Dialogs answered without anyone asked, each with the tab it was on,
    /// until [`take_answered`].
    answered: VecDeque<(String, Value)>,
    /// browser-use `_closed_popup_messages`: `[type] message` per dialog.
    closed_popup_messages: Vec<String>,
    handler: Option<JoinHandle<()>>,
}

impl Default for Inner {
    fn default() -> Self {
        Inner {
            owner: Weak::new(),
            mode: "auto".into(),
            open: Vec::new(),
            last: None,
            answered: VecDeque::new(),
            closed_popup_messages: Vec::new(),
            handler: None,
        }
    }
}

/// Per-session dialog state, in [`DaemonState::ext`]; reset when the
/// browser instance changes (the contract keeps it on the session object).
#[derive(Default)]
pub struct DialogState(Mutex<Inner>, tokio::sync::Notify);

impl DialogState {
    fn with<T>(&self, inst: &Arc<BrowserInstance>, f: impl FnOnce(&mut Inner) -> T) -> T {
        let mut g = self.0.lock().unwrap();
        if !std::ptr::eq(g.owner.as_ptr(), Arc::as_ptr(inst)) {
            if let Some(h) = g.handler.take() {
                h.abort();
            }
            *g = Inner {
                owner: Arc::downgrade(inst),
                ..Default::default()
            };
        }
        f(&mut g)
    }

    /// Like `with`, but only while `inst` still owns the state (a dying
    /// instance's listener must not reset a newer instance's state).
    fn with_owner<T>(&self, inst: &Arc<BrowserInstance>, f: impl FnOnce(&mut Inner) -> T) -> Option<T> {
        let mut g = self.0.lock().unwrap();
        if !std::ptr::eq(g.owner.as_ptr(), Arc::as_ptr(inst)) {
            return None;
        }
        Some(f(&mut g))
    }
}

fn dialogs(state: &DaemonState) -> Arc<DialogState> {
    state.ext::<DialogState>()
}

/// `getattr(session, '_meccha_dialog_mode', 'auto')`.
pub fn dialog_mode_of(state: &DaemonState, inst: &Arc<BrowserInstance>) -> String {
    dialogs(state).with(inst, |d| d.mode.clone())
}

/// The tab a session belongs to, its own or that of a frame in it.
pub(crate) fn tab_of(inst: &BrowserInstance, session: &str) -> Option<String> {
    let mut at = inst.registry().by_session(session)?;
    for _ in 0..6 {
        if at.is_page() {
            return Some(at.target_id);
        }
        at = inst.registry().by_session(at.parent_session_id.as_deref()?)?;
    }
    None
}

/// The open dialogs with the tab each is on; one whose tab is gone is gone.
fn open_dialogs(state: &DaemonState, inst: &Arc<BrowserInstance>) -> Vec<(String, Value)> {
    let all = dialogs(state).with(inst, |d| d.open.clone());
    all.into_iter().filter_map(|d| Some((tab_of(inst, d.get("session_id")?.as_str()?)?, d))).collect()
}

/// The dialog that waits for an answer on the tab being worked in (GET
/// /state's `pending_dialog`).
pub fn pending_dialog(state: &DaemonState, inst: &Arc<BrowserInstance>) -> Option<Value> {
    pending_on(state, inst, &inst.focused_target()?)
}

/// The dialog that waits for an answer on the tab `here`.
pub fn pending_on(state: &DaemonState, inst: &Arc<BrowserInstance>, here: &str) -> Option<Value> {
    open_dialogs(state, inst).into_iter().rev().find(|(tab, _)| tab == here).map(|(_, d)| d)
}

/// Why nothing can be done on this tab now, when a dialog blocks it.
pub fn blocked_by(state: &DaemonState, inst: &Arc<BrowserInstance>) -> Option<String> {
    let d = pending_dialog(state, inst)?;
    let text = |k: &str| d.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    Some(format!("a dialog is open and blocks the page ({}: {:?}). Nothing done; answer it first: resolve_dialog{{accept,text?}}", text("type"), text("message")))
}

/// Until a dialog waits for an answer on the tab being worked in, and what
/// brought it up has had a moment to end.
pub async fn asked(state: &DaemonState, inst: &Arc<BrowserInstance>) {
    let ds = dialogs(state);
    loop {
        let opened = ds.1.notified();
        tokio::pin!(opened);
        opened.as_mut().enable();
        if pending_dialog(state, inst).is_some() {
            return tokio::time::sleep(Duration::from_millis(100)).await;
        }
        opened.await;
    }
}

/// `session._meccha_last_dialog` (GET /state's `last_dialog`).
pub fn last_dialog(state: &DaemonState, inst: &Arc<BrowserInstance>) -> Option<Value> {
    dialogs(state).with(inst, |d| d.last.clone())
}

/// `stop_loading`'s bookkeeping after it dismissed a dialog.
pub fn note_dismissed_by_stop_loading(state: &DaemonState, inst: &Arc<BrowserInstance>) {
    let was = pending_dialog(state, inst);
    dialogs(state).with(inst, |d| {
        d.open.retain(|o| Some(o) != was.as_ref());
        d.last = Some(json!({"type": "unknown", "resolved": "dismiss (via stop_loading)"}));
    });
}

/// browser-use `_closed_popup_messages`.
pub fn closed_popup_messages(state: &DaemonState, inst: &Arc<BrowserInstance>) -> Vec<String> {
    dialogs(state).with(inst, |d| d.closed_popup_messages.clone())
}

/// The dialogs of a tab that were closed without `resolve_dialog` since this
/// was last asked, each `{type, message, resolved}`: whoever acts on the page
/// is owed them.
pub fn take_answered(state: &DaemonState, inst: &Arc<BrowserInstance>, here: &str) -> Vec<Value> {
    dialogs(state).with(inst, |d| {
        let (here, others): (VecDeque<_>, VecDeque<_>) = std::mem::take(&mut d.answered).into_iter().partition(|(tab, _)| tab == here);
        d.answered = others;
        here.into_iter().map(|(_, dialog)| dialog).collect()
    })
}

fn keep_answered(d: &mut Inner, tab: &str, answered: &Value) {
    d.answered.push_back((tab.to_string(), answered.clone()));
    if d.answered.len() > ANSWERED_KEPT {
        d.answered.pop_front();
    }
}

/// A page that opens dialogs in a loop is not kept word for word.
const ANSWERED_KEPT: usize = 20;

async fn on_dialog(state: &Arc<DialogState>, record: &Record, inst: &Arc<BrowserInstance>, params: &Value, session_id: Option<String>) {
    let tab = session_id.as_deref().and_then(|s| tab_of(inst, s)).unwrap_or_default();
    let dialog_type = match params.get("type") {
        Some(Value::String(s)) => s.clone(),
        Some(other) => super::super::pyfmt::py_str(other),
        None => "alert".into(),
    };
    let message = match params.get("message") {
        Some(Value::String(s)) => s.clone(),
        Some(other) => super::super::pyfmt::py_str(other),
        None => String::new(),
    };
    let waits = state.with_owner(inst, |d| {
        if !message.is_empty() {
            d.closed_popup_messages.push(format!("[{dialog_type}] {message}"));
        }
        let waits = match d.mode.as_str() {
            // What nobody was asked about is still the agent's to answer.
            "accept" => dialog_type == "confirm" && !super::press::may_answer(inst.cdp(), &message),
            "manual" => true,
            _ => dialog_type != "alert",
        };
        if waits {
            // A page shows one at a time.
            d.open.retain(|o| o.get("session_id").and_then(Value::as_str) != session_id.as_deref());
            d.open.push(json!({"type": dialog_type, "message": message, "session_id": session_id}));
        }
        waits
    });
    match waits {
        None => return,
        Some(true) => {
            record.dialog(&tab, &dialog_type, &message, " is open and blocks its page until resolve_dialog there");
            return state.1.notify_waiters();
        }
        Some(false) => {}
    }
    let should_accept = DIALOG_AUTO_ACCEPT.contains(&dialog_type.as_str());
    let answered = json!({
        "type": dialog_type,
        "message": message,
        "resolved": if should_accept { "accept" } else { "dismiss" },
    });
    // Before the page goes on, so what it does next finds this told.
    state.with_owner(inst, |d| keep_answered(d, &tab, &answered));
    record.dialog(&tab, &dialog_type, &message, if should_accept { ", answered OK" } else { ", dismissed" });
    let _ = inst
        .cdp()
        .send_timeout(
            "Page.handleJavaScriptDialog",
            json!({"accept": should_accept}),
            session_id.as_deref(),
            DIALOG_ACK_TIMEOUT,
        )
        .await;
    state.with_owner(inst, |d| d.last = Some(answered));
}

/// One that waited is closed, and not by `resolve_dialog`, which takes it off
/// the list first: somebody answered it in the window, or its page went.
fn on_closed(state: &DialogState, record: &Record, inst: &Arc<BrowserInstance>, params: &Value, session_id: Option<&str>) {
    let tab = session_id.and_then(|s| tab_of(inst, s)).unwrap_or_default();
    state.with_owner(inst, |d| {
        let Some(at) = d.open.iter().position(|o| o.get("session_id").and_then(Value::as_str) == session_id) else { return };
        let was = d.open.remove(at);
        let accepted = params.get("result").and_then(Value::as_bool).unwrap_or(false);
        let closed = json!({"type": was["type"], "message": was["message"], "resolved": if accepted { "accept" } else { "dismiss" }});
        keep_answered(d, &tab, &closed);
        let word = |k: &str| was[k].as_str().unwrap_or("").to_string();
        record.dialog(&tab, &word("type"), &word("message"), if accepted { ", answered OK" } else { ", dismissed" });
        d.last = Some(closed);
    });
}

/// (re)install the
/// handler for `inst`. Mode, pending and last dialog keep their values for
/// the same instance (the contract sets them only when absent); a new instance
/// starts at `auto`. Call once right after the browser starts (the control package /start).
pub fn install_dialog_handler(state: &DaemonState, inst: &Arc<BrowserInstance>) {
    let ds = dialogs(state);
    // Subscribe before returning so no dialog opened after this call is missed.
    let mut events = inst.cdp().subscribe(EventFilter::methods(["Page.javascriptDialogOpening", "Page.javascriptDialogClosed"]));
    let (task_state, record) = (ds.clone(), state.ext::<Record>());
    let weak = Arc::downgrade(inst);
    let task = tokio::spawn(async move {
        while let Some(ev) = events.recv().await {
            let Some(inst) = weak.upgrade() else { break };
            if ev.method == "Page.javascriptDialogClosed" {
                on_closed(&task_state, &record, &inst, &ev.params, ev.session_id.as_deref());
            } else {
                on_dialog(&task_state, &record, &inst, &ev.params, ev.session_id.clone()).await;
            }
        }
    });
    ds.with(inst, |d| {
        if let Some(old) = d.handler.replace(task) {
            old.abort();
        }
    });
}

/// Cheap re-registration
/// on hot read paths (GET /state). The contract needs it because a new tab's
/// watchdog re-registers the engine's handler over the contract's; one connection-
/// wide subscription here cannot be displaced, so this only reinstalls a
/// listener that has stopped. Nothing happens when none was ever installed.
pub fn reassert_dialog_handler(state: &DaemonState, inst: &Arc<BrowserInstance>) {
    let dead = dialogs(state).with(inst, |d| d.handler.as_ref().map(JoinHandle::is_finished));
    if dead == Some(true) {
        install_dialog_handler(state, inst);
    }
}

/// `auto` | `manual` | `accept` (case-insensitive).
pub fn dialog_mode(ctx: &ActionCtx, mode: &str) -> Result<ActionResult, ActionError> {
    let mode = mode.to_lowercase();
    if !matches!(mode.as_str(), "auto" | "manual" | "accept") {
        return Err(ActionError::value(format!(
            "mode must be \"auto\", \"manual\" or \"accept\", got {}",
            py_repr_str(&mode)
        )));
    }
    dialogs(&ctx.state).with(&ctx.instance, |d| d.mode = mode.clone());
    Ok(ActionResult::content(format!("dialog_mode set to {mode}")))
}

/// Answer the pending dialog on the
/// session it opened on (`promptText` only when `text` is given).
pub async fn resolve_dialog(ctx: &ActionCtx, accept: bool, text: Option<&str>) -> Result<ActionResult, ActionError> {
    let ds = dialogs(&ctx.state);
    let Some(pending) = pending_dialog(&ctx.state, &ctx.instance) else {
        let elsewhere = open_dialogs(&ctx.state, &ctx.instance).pop();
        let elsewhere = elsewhere.map(|(tab, _)| format!("; one is open on tab {}: switch there first", super::super::session::tab_id(&tab)));
        return Err(ActionError::value(format!("no dialog is open on this tab{}", elsewhere.unwrap_or_default())));
    };
    ds.with(&ctx.instance, |d| d.open.retain(|o| *o != pending));
    let mut params = json!({"accept": accept});
    if let Some(t) = text {
        params["promptText"] = json!(t);
    }
    let sid = pending.get("session_id").and_then(Value::as_str).map(str::to_string);
    ctx.instance
        .cdp()
        .send("Page.handleJavaScriptDialog", params, sid.as_deref())
        .await
        .map_err(cdp_error)?;
    let field = |k: &str| {
        pending
            .get(k)
            .cloned()
            .ok_or_else(|| ActionError::new("KeyError", format!("'{k}'")))
    };
    let mut resolved = json!({
        "type": field("type")?,
        "message": field("message")?,
        "resolved": if accept { "accept" } else { "dismiss" },
    });
    if let Some(t) = text {
        resolved["text"] = json!(t);
    }
    ds.with(&ctx.instance, |d| d.last = Some(resolved.clone()));
    Ok(ActionResult::content(py_json(&resolved)))
}
