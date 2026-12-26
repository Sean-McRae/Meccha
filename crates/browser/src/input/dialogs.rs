//! JS dialogs: the contract's own `Page.javascriptDialogOpening`
//! handler, replacing browser-use's auto-accepting PopupsWatchdog, and the
//! `dialog_mode` / `resolve_dialog` state.
//!
//! `auto` (the default) reproduces the watchdog byte for byte: alert,
//! confirm and beforeunload accepted, prompt dismissed. `manual` leaves the
//! dialog open and records it as `pending_dialog` for GET /state and
//! `resolve_dialog`.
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
use super::super::pyfmt::{py_json, py_repr_str, truthy};
use super::super::session::BrowserInstance;
use super::super::traits::{ActionCtx, ActionError, ActionResult};
use super::targeting::cdp_error;
use super::super::cdp::EventFilter;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;
use tokio::task::JoinHandle;

/// Dialog types `auto` mode accepts.
pub const DIALOG_AUTO_ACCEPT: &[&str] = &["alert", "confirm", "beforeunload"];

/// The bound on the handler's wait for Chrome's ack.
pub const DIALOG_ACK_TIMEOUT: Duration = Duration::from_millis(500);

struct Inner {
    owner: Weak<BrowserInstance>,
    mode: String,
    /// The open ones, one a page, the newest last: `{type, message,
    /// session_id}`, and what a prompt suggests as `default`.
    pending: Vec<Value>,
    /// How many were left open so far.
    opened: u64,
    last: Option<Value>,
    /// Dialogs answered without anyone asked, until [`take_answered`].
    answered: Vec<Value>,
    /// browser-use `_closed_popup_messages`: `[type] message` per dialog.
    closed_popup_messages: Vec<String>,
    handler: Option<JoinHandle<()>>,
}

impl Default for Inner {
    fn default() -> Self {
        Inner {
            owner: Weak::new(),
            mode: "auto".into(),
            pending: Vec::new(),
            opened: 0,
            last: None,
            answered: Vec::new(),
            closed_popup_messages: Vec::new(),
            handler: None,
        }
    }
}

/// Per-session dialog state, in [`DaemonState::ext`]; reset when the
/// browser instance changes (the contract keeps it on the session object).
#[derive(Default)]
pub struct DialogState(Mutex<Inner>);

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

/// `session._meccha_pending_dialog` (GET /state's `pending_dialog`).
pub fn pending_dialog(state: &DaemonState, inst: &Arc<BrowserInstance>) -> Option<Value> {
    dialogs(state).with(inst, |d| d.pending.last().cloned())
}

/// How many dialogs were left open so far.
pub fn opened(state: &DaemonState, inst: &Arc<BrowserInstance>) -> u64 {
    dialogs(state).with(inst, |d| d.opened)
}

/// The open dialog that holds the tab in front.
pub fn open_here(state: &DaemonState, inst: &Arc<BrowserInstance>) -> Option<Value> {
    open_in(state, inst, inst.focused_target().as_deref())
}

/// The open dialog that holds `tab`: its own, or that of a frame in it. One in
/// another tab holds nothing here.
pub fn open_in(state: &DaemonState, inst: &Arc<BrowserInstance>, tab: Option<&str>) -> Option<Value> {
    let open = dialogs(state).with(inst, |d| d.pending.clone());
    if open.is_empty() {
        return None;
    }
    let tabs = inst.registry().snapshot();
    let holds = |d: &Value| {
        let mut at = d["session_id"].as_str();
        while let Some(t) = at.and_then(|at| tabs.iter().find(|t| t.session_id.as_deref() == Some(at))) {
            if t.is_page() {
                return tab == Some(t.target_id.as_str());
            }
            at = t.parent_session_id.as_deref();
        }
        false
    };
    open.into_iter().rev().find(holds)
}

/// `confirm dialog "Pay $67?" is open …` and how it is answered, on one line
/// whatever the page wrote.
pub fn words(d: &Value) -> String {
    let line = |k: &str| {
        let all = d[k].as_str().unwrap_or("").split_whitespace().collect::<Vec<_>>().join(" ");
        match all.char_indices().nth(400) {
            Some((i, _)) => format!("{}…", &all[..i]),
            None => all,
        }
    };
    let kind = line("type");
    let how = match kind.as_str() {
        "alert" => "accept: true closes it",
        "beforeunload" => "accept: true leaves the page, false stays",
        "prompt" => "accept: true with text: … answers it, accept: false cancels",
        _ => "accept: true is OK, false is Cancel",
    };
    let filled = Some(line("default")).filter(|s| !s.is_empty()).map(|s| format!(" (filled in: {})", s.replace('"', "'")));
    format!("{kind} dialog \"{}\"{} is open and holds the page until resolve_dialog answers it: {how}", line("message"), filled.unwrap_or_default())
}

/// Actions an open dialog does not hold up: they answer it, or leave its
/// page alone.
const GO_ON: &[&str] = &[
    "resolve_dialog", "dialog_mode", "stop_loading", "navigate", "search", "switch", "close", "wait", "done", "batch",
    "read_file", "write_file", "replace_file",
];

/// Why `action` is not begun: an open dialog holds the tab in front. What is
/// sent to a page behind one is not lost but runs once the dialog closes.
pub fn holds_up(state: &DaemonState, inst: &Arc<BrowserInstance>, action: &str) -> Option<String> {
    let d = open_here(state, inst).filter(|_| !GO_ON.contains(&action))?;
    Some(format!("{}; nothing was done", words(&d)))
}

/// What to say of `action`, which failed because a dialog opened on its way:
/// `before` were [`opened`] when it began.
pub fn cut_short(state: &DaemonState, inst: &Arc<BrowserInstance>, action: &str, before: u64) -> Option<String> {
    let d = open_here(state, inst).filter(|_| opened(state, inst) > before)?;
    Some(format!("{}. It opened during this {action}: what came before it is done and what the page was running goes on once it is answered; the rest is not done", words(&d)))
}

/// `session._meccha_last_dialog` (GET /state's `last_dialog`).
pub fn last_dialog(state: &DaemonState, inst: &Arc<BrowserInstance>) -> Option<Value> {
    dialogs(state).with(inst, |d| d.last.clone())
}

/// Forget the dialog of the tab in front: it went with the page before.
pub fn clear_pending_dialog(state: &DaemonState, inst: &Arc<BrowserInstance>) {
    let Some(open) = open_here(state, inst) else { return };
    dialogs(state).with(inst, |d| d.pending.retain(|p| p["session_id"] != open["session_id"]));
    if let Some(s) = open["session_id"].as_str() {
        inst.cdp().set_behind_dialog(s, false);
    }
}

/// `stop_loading`'s bookkeeping after it dismissed a dialog.
pub fn note_dismissed_by_stop_loading(state: &DaemonState, inst: &Arc<BrowserInstance>) {
    clear_pending_dialog(state, inst);
    dialogs(state).with(inst, |d| {
        d.last = Some(json!({"type": "unknown", "resolved": "dismiss (via stop_loading)"}));
    });
}

/// browser-use `_closed_popup_messages`.
pub fn closed_popup_messages(state: &DaemonState, inst: &Arc<BrowserInstance>) -> Vec<String> {
    dialogs(state).with(inst, |d| d.closed_popup_messages.clone())
}

/// The dialogs `auto` mode has answered since this was last asked, each
/// `{type, message, resolved}`: whoever acts on the page is owed them.
pub fn take_answered(state: &DaemonState, inst: &Arc<BrowserInstance>) -> Vec<Value> {
    dialogs(state).with(inst, |d| std::mem::take(&mut d.answered))
}

/// A page that opens dialogs in a loop is not kept word for word.
const ANSWERED_KEPT: usize = 20;

async fn on_dialog(state: &Arc<DialogState>, inst: &Arc<BrowserInstance>, params: &Value, session_id: Option<String>) {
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
    let filled = params.get("defaultPrompt").and_then(Value::as_str).unwrap_or("");
    let manual = state.with_owner(inst, |d| {
        if !message.is_empty() {
            d.closed_popup_messages.push(format!("[{dialog_type}] {message}"));
        }
        if d.mode == "manual" {
            let mut open = json!({"type": dialog_type, "message": message, "session_id": session_id});
            if !filled.is_empty() {
                open["default"] = json!(filled);
            }
            d.pending.retain(|p| p["session_id"] != open["session_id"]);
            d.pending.push(open);
            d.opened += 1;
            true
        } else {
            false
        }
    });
    let Some(manual) = manual else { return };
    if manual {
        if let Some(s) = &session_id {
            inst.cdp().set_behind_dialog(s, true);
        }
        return;
    }
    let should_accept = DIALOG_AUTO_ACCEPT.contains(&dialog_type.as_str());
    let answered = json!({
        "type": dialog_type,
        "message": message,
        "resolved": if should_accept { "accept" } else { "dismiss" },
    });
    // Before the page goes on, so what it does next finds this told.
    state.with_owner(inst, |d| {
        if d.answered.len() < ANSWERED_KEPT {
            d.answered.push(answered.clone());
        }
    });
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

/// A dialog is gone: answered here, by a hand at the window, or with its page.
fn on_closed(state: &DialogState, inst: &Arc<BrowserInstance>, params: &Value, session_id: Option<&str>) {
    if let Some(s) = session_id {
        inst.cdp().set_behind_dialog(s, false);
    }
    state.with_owner(inst, |d| {
        if let Some(i) = d.pending.iter().position(|p| p["session_id"].as_str() == session_id) {
            let p = d.pending.remove(i);
            let how = if params["result"] == json!(true) { "accept" } else { "dismiss" };
            d.last = Some(json!({"type": p["type"], "message": p["message"], "resolved": how}));
        }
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
    let task_state = ds.clone();
    let weak = Arc::downgrade(inst);
    let task = tokio::spawn(async move {
        while let Some(ev) = events.recv().await {
            let Some(inst) = weak.upgrade() else { break };
            if ev.method.ends_with("Closed") {
                on_closed(&task_state, &inst, &ev.params, ev.session_id.as_deref());
            } else {
                on_dialog(&task_state, &inst, &ev.params, ev.session_id.clone()).await;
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

/// `auto` | `manual` (case-insensitive).
pub fn dialog_mode(ctx: &ActionCtx, mode: &str) -> Result<ActionResult, ActionError> {
    let mode = mode.to_lowercase();
    if mode != "auto" && mode != "manual" {
        return Err(ActionError::value(format!(
            "mode must be \"auto\" or \"manual\", got {}",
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
    // That of the tab in front, else the newest.
    let here = open_here(&ctx.state, &ctx.instance);
    let (pending, which) = ds.with(&ctx.instance, |d| (here.or_else(|| d.pending.last().cloned()), d.opened));
    let Some(pending) = pending.filter(truthy) else {
        return Err(ActionError::value(
            "no dialog is currently pending (dialog_mode must be \"manual\" and a dialog actually open -- check GET /state.pending_dialog)",
        ));
    };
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
    ds.with(&ctx.instance, |d| {
        d.last = Some(resolved.clone());
        // The page may have opened the next one already.
        if d.opened == which {
            d.pending.retain(|p| p["session_id"] != pending["session_id"]);
        }
    });
    Ok(ActionResult::content(py_json(&resolved)))
}
