//! What the agent copies in a browser with a window, and pastes there: kept
//! here, because the system's clipboard is the person's. Without a window
//! Chrome has one of its own.

use super::super::cdp::{CdpClient, CdpError};
use serde_json::{json, Value};
use std::sync::Mutex;
use std::time::Duration;

const SCRIPT: &str = include_str!("clipboard.js");
/// The script ends by itself after one second.
const LIMIT: Duration = Duration::from_secs(3);

/// What was copied last, by its types.
#[derive(Default)]
pub(crate) struct Clipboard(Mutex<Value>);

/// What a key press does with the clipboard, if it does.
fn use_of(method: &str, params: &Value) -> Option<&'static str> {
    if method != "Input.dispatchKeyEvent" || !matches!(params["type"].as_str(), Some("keyDown" | "rawKeyDown")) {
        return None;
    }
    // Ctrl or Cmd, and no Alt.
    let held = params["modifiers"].as_i64().unwrap_or(0);
    if held & 6 == 0 || held & 1 != 0 {
        return None;
    }
    match params["code"].as_str()? {
        "KeyC" if held & 8 == 0 => Some("copy"),
        "KeyX" if held & 8 == 0 => Some("cut"),
        "KeyV" => Some("paste"),
        _ => None,
    }
}

/// A press on its way: what it does, and the script that waits for it.
pub(crate) struct Pressed(&'static str, Value);

impl Clipboard {
    /// Called before a command is sent: a key press that would use the
    /// clipboard uses this one. The script stands before the key goes out (a
    /// key overtakes what is only sent before it); on an error it must not.
    pub(crate) async fn before(&self, cdp: &CdpClient, method: &str, params: &Value, session: Option<&str>, timeout: Duration) -> Result<Option<Pressed>, CdpError> {
        let Some(kind) = use_of(method, params) else { return Ok(None) };
        let held = self.0.lock().unwrap().clone();
        let run = json!({"expression": format!("({SCRIPT})({}, {held})", json!(kind)), "userGesture": true});
        let stands = cdp.begin("Runtime.evaluate", run, session)?.answer("Runtime.evaluate", timeout).await?;
        Ok(stands.pointer("/result/objectId").map(|script| Pressed(kind, script.clone())))
    }

    pub(crate) async fn after(&self, cdp: &CdpClient, Pressed(kind, script): Pressed, session: Option<&str>) {
        let wait = json!({"promiseObjectId": script, "returnByValue": true});
        let Ok(sent) = cdp.begin("Runtime.awaitPromise", wait, session) else { return };
        let done = sent.answer("Runtime.awaitPromise", LIMIT).await.unwrap_or_default();
        if let Some(taken) = done.pointer("/result/value").filter(|v| kind != "paste" && v.is_object()) {
            *self.0.lock().unwrap() = taken.clone();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_keys_of_the_clipboard_are_taken() {
        let key = |code: &str, modifiers: i64, kind: &str| use_of("Input.dispatchKeyEvent", &json!({"type": kind, "code": code, "modifiers": modifiers}));
        assert_eq!(key("KeyC", 2, "keyDown"), Some("copy"));
        assert_eq!(key("KeyX", 4, "rawKeyDown"), Some("cut"));
        assert_eq!(key("KeyV", 10, "keyDown"), Some("paste"));
        assert_eq!(key("KeyC", 2, "keyUp"), None);
        assert_eq!(key("KeyC", 0, "keyDown"), None);
        assert_eq!(key("KeyC", 10, "keyDown"), None);
        assert_eq!(key("KeyV", 3, "keyDown"), None);
        assert_eq!(use_of("Input.insertText", &json!({"text": "c"})), None);
    }
}
