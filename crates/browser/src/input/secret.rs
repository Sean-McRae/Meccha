//! Fields whose text is a secret. The page itself says so, by the field's
//! type or by the purpose it gives in `autocomplete`; nothing is guessed from
//! the words around a field. What is typed into one is never repeated: not in
//! an action's result, not in the history.

use super::super::pyfmt::py_str;
use super::super::session::{BrowserInstance, Page};
use super::super::daemon_state::DaemonState;
use super::super::traits::{ActionError, ActionResult, EnhancedNode};
use super::frames::frame_world;
use super::keys::vk_for;
use serde_json::{json, Map, Value};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// What stands for a secret. Always as long, so its length says nothing.
pub const DOTS: &str = "••••••••";

/// Whether a field of this type and purpose holds a secret.
pub fn is_secret(kind: Option<&str>, autocomplete: Option<&str>) -> bool {
    kind.is_some_and(|t| t.trim().eq_ignore_ascii_case("password"))
        || autocomplete
            .unwrap_or("")
            .split_whitespace()
            .any(|t| t.eq_ignore_ascii_case("current-password") || t.eq_ignore_ascii_case("new-password"))
}

pub fn is_secret_node(n: &EnhancedNode) -> bool {
    is_secret(n.attr("type"), n.attr("autocomplete"))
}

/// [`is_secret`] of a live element, as a JS function.
pub const IS_SECRET_JS: &str = "((e) => !!e && (e.type === 'password' || \
/(^|\\s)(current|new)-password(\\s|$)/i.test((e.getAttribute && e.getAttribute('autocomplete')) || '')))";

/// The element with the keyboard focus, through open shadow roots and frames
/// of the same origin.
pub(crate) const FOCUSED_JS: &str = "(() => { let e = document.activeElement; for (let i = 0; e && i < 12; i++) { \
let in_ = null; try { in_ = (e.shadowRoot && e.shadowRoot.activeElement) || (e.contentDocument && e.contentDocument.activeElement); } catch (_) {} \
if (!in_) break; e = in_; } return e; })()";

/// Longest wait for a page to say what has its focus.
const ASK: Duration = Duration::from_millis(800);

/// Whether the keyboard goes to a secret field now. False when the page does
/// not say.
pub async fn focused(state: &DaemonState, inst: &Arc<BrowserInstance>) -> bool {
    // A page behind an open dialog answers nothing.
    if super::dialogs::pending_dialog(state, inst).is_some_and(|d| !d.is_null()) {
        return false;
    }
    let Ok(page) = inst.focused_page().await else { return false };
    let asks = |also: &str| json!({"expression": format!("{also}{IS_SECRET_JS}({FOCUSED_JS})"), "returnByValue": true});
    let yes = |r: Value| r.pointer("/result/value") == Some(&Value::Bool(true));
    if page.send_timeout("Runtime.evaluate", asks(""), ASK).await.is_ok_and(yes) {
        return true;
    }
    // Frames of another site have a session of their own.
    for t in inst.registry().snapshot().into_iter().filter(|t| t.kind == "iframe") {
        let r = inst.cdp().send_timeout("Runtime.evaluate", asks("document.hasFocus() && "), t.session_id.as_deref(), ASK).await;
        if t.session_id.is_some() && r.is_ok_and(yes) {
            return true;
        }
    }
    false
}

/// Whether the one element `selector` names in a frame is a secret field.
/// False when the page does not say.
pub async fn named(state: &DaemonState, inst: &Arc<BrowserInstance>, frame_id: &Value, selector: &Value) -> bool {
    if super::dialogs::pending_dialog(state, inst).is_some_and(|d| !d.is_null()) {
        return false;
    }
    match inst.focused_page().await {
        Ok(page) => selected(&page, frame_id, selector).await,
        Err(_) => false,
    }
}

pub(crate) async fn selected(page: &Page, frame_id: &Value, selector: &Value) -> bool {
    let (cdp, sid) = (page.cdp(), page.session_id());
    let ask = async {
        let (sid, world) = frame_world(cdp, page.instance(), sid, frame_id, "meccha-act").await.ok()?;
        let ask = json!({
            "functionDeclaration": format!("(s) => {IS_SECRET_JS}(document.querySelector(s))"),
            "arguments": [{"value": selector}], "executionContextId": world, "returnByValue": true,
        });
        cdp.send_timeout("Runtime.callFunctionOn", ask, Some(&sid), ASK).await.ok()
    };
    tokio::time::timeout(ASK, ask).await.ok().flatten().is_some_and(|r| r.pointer("/result/value") == Some(&Value::Bool(true)))
}

/// The text an action would type into whatever has the focus, if it types.
pub fn keyed_text<'a>(action: &str, params: &'a Map<String, Value>) -> Option<&'a str> {
    let text = |k: &str| params.get(k).and_then(Value::as_str).filter(|t| !t.is_empty());
    match action {
        "send_keys" => text("keys").filter(|k| !super::super::actions::builtin::keys::is_named(k)),
        "type_paced" => text("text"),
        // `Enter` is a key, `a` is a letter of the text.
        "key_press" | "key_hold" | "key_down" | "key_up" => {
            text("key").filter(|k| vk_for(k).map_or(true, |s| s.text.is_some() && k.chars().count() == 1))
        }
        _ => None,
    }
}

/// The secrets typed by the action now running, for [`masked`].
#[derive(Default)]
struct Typed(Mutex<Vec<String>>);

/// Remember that `text` is a secret until the action is on record.
pub(crate) fn typed(state: &DaemonState, text: &str) {
    if !text.is_empty() {
        state.ext::<Typed>().0.lock().unwrap().push(text.to_string());
    }
}

/// An action's parameters for the record, its secrets as dots.
pub(crate) fn masked(state: &DaemonState, params: &Value) -> Value {
    fn walk(v: &mut Value, secrets: &[String]) {
        match v {
            Value::String(s) if secrets.contains(s) => *s = DOTS.into(),
            Value::Array(a) => a.iter_mut().for_each(|v| walk(v, secrets)),
            Value::Object(o) => o.values_mut().for_each(|v| walk(v, secrets)),
            _ => {}
        }
    }
    let secrets = std::mem::take(&mut *state.ext::<Typed>().0.lock().unwrap());
    let mut out = params.clone();
    if !secrets.is_empty() {
        walk(&mut out, &secrets);
    }
    out
}

/// What an action that typed `secret` says instead of its own words.
pub(crate) fn hushed(res: ActionResult, secret: &str) -> ActionResult {
    let said = |s: Option<String>| s.map(|_| format!("Typed {DOTS}"));
    ActionResult {
        extracted_content: said(res.extracted_content),
        long_term_memory: said(res.long_term_memory),
        // One letter is no secret, and is part of any sentence.
        error: res.error.map(|e| if secret.chars().count() > 1 { e.replace(secret, DOTS) } else { e }),
        ..res
    }
}

/// [`hushed`] for an action that failed, whose reason may quote its text.
pub(crate) fn hushed_error(e: ActionError, secret: &str) -> ActionError {
    if secret.chars().count() > 1 { ActionError { message: e.message.replace(secret, DOTS), ..e } } else { e }
}

/// The text parameter of `input`, as it is typed.
pub(crate) fn text_param(params: &Map<String, Value>) -> String {
    params.get("text").map(py_str).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_says_which_fields_are_secret() {
        assert!(is_secret(Some("Password"), None));
        assert!(is_secret(Some("text"), Some("section-a current-password")), "shown in clear, still a password");
        assert!(is_secret(None, Some("new-password")));
        // Not by the words of a name, and not every purpose.
        assert!(!is_secret(Some("text"), Some("username")));
        assert!(!is_secret(None, None));
    }

    #[test]
    fn typed_text_is_told_from_named_keys() {
        let text = |a: &str, p: Value| keyed_text(a, p.as_object().unwrap()).map(str::to_string);
        assert_eq!(text("send_keys", json!({"keys": "hunter2"})).as_deref(), Some("hunter2"));
        assert_eq!(text("send_keys", json!({"keys": "two words"})).as_deref(), Some("two words"));
        for keys in ["Enter", "Control+a", "Tab Tab Enter", "escape"] {
            assert_eq!(text("send_keys", json!({"keys": keys})), None, "{keys}");
        }
        assert_eq!(text("key_press", json!({"key": "a"})).as_deref(), Some("a"));
        assert_eq!(text("key_press", json!({"key": "enter"})), None);
        assert_eq!(text("click", json!({"index": 3})), None);
    }
}
