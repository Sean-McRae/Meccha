//! What the steps of one call stand on: the page the agent saw when it wrote
//! them. A step that goes to a point or to the keyboard hits whatever is
//! there, so when the page went to another by itself, or a dialog came up,
//! the steps left are the agent's to think over.

use super::super::cdp::{EventFilter, EventStream};
use super::super::daemon_state::DaemonState;
use super::super::session::{BrowserInstance, Page};
use super::dialogs::dialog_mode_of;
use serde_json::{Map, Value};
use std::sync::Arc;

/// Steps that say themselves that another page comes.
const TURNS_THE_PAGE: &[&str] = &["navigate", "go_back", "search", "switch", "close"];
/// Steps that go to a point of the page, unless they name an element.
const TO_A_POINT: &[&str] = &["mouse_move", "mouse_click", "mouse_down", "mouse_hold", "mouse_drag", "drag_native", "mouse_wheel", "touch_swipe", "touch_tap"];
/// Steps that go to whatever has the keyboard. (Letting a key go is no act.)
const TO_THE_KEYBOARD: &[&str] = &["send_keys", "key_press", "key_hold", "key_down", "type_paced"];
/// The ways a step names an element.
const NAMED: &[&str] = &["index", "index1", "selector", "target", "from", "frame_id"];

pub struct Ground {
    events: EventStream,
    inst: Arc<BrowserInstance>,
    /// The tab and its session.
    tab: (String, String),
    /// The page went to another, and no step said it would.
    turned: bool,
    /// What came up since the last step that dealt with it.
    dialog: Option<String>,
}

impl Ground {
    pub fn new(page: &Page) -> Ground {
        let inst = page.instance().clone();
        Ground {
            events: inst.cdp().subscribe(EventFilter::methods(["Page.frameNavigated", "Page.javascriptDialogOpening"])),
            inst,
            tab: (page.target_id().to_string(), page.session_id().to_string()),
            turned: false,
            dialog: None,
        }
    }

    fn look(&mut self) {
        if let Some(now) = self.inst.focused_target().filter(|t| *t != self.tab.0) {
            let session = self.inst.registry().get(&now).and_then(|t| t.session_id).unwrap_or_default();
            self.tab = (now, session);
            self.turned = true;
        }
        while let Some(ev) = self.events.try_recv() {
            if ev.session_id.as_deref() != Some(self.tab.1.as_str()) {
                continue;
            }
            let text = |k: &str| ev.params.get(k).and_then(Value::as_str).unwrap_or("");
            if ev.method == "Page.javascriptDialogOpening" {
                self.dialog = Some(format!("a dialog came up ({}: {:?})", text("type"), text("message")));
            } else if ev.params.pointer("/frame/parentId").is_none() {
                self.turned = true;
            }
        }
    }

    /// `action` was done.
    pub fn after(&mut self, action: &str) {
        self.look();
        if TURNS_THE_PAGE.contains(&action) {
            self.turned = false;
        }
        if matches!(action, "resolve_dialog" | "dialog_mode") {
            self.dialog = None;
        }
    }

    /// Why the step `action` is not to be done without another look.
    pub fn unforeseen(&mut self, state: &DaemonState, action: &str, params: &Map<String, Value>) -> Option<String> {
        self.look();
        if matches!(action, "resolve_dialog" | "dialog_mode") {
            return None;
        }
        if let Some(what) = self.dialog.as_ref().filter(|_| dialog_mode_of(state, &self.inst) != "accept") {
            return Some(format!("{what}. Nothing done from here on"));
        }
        let named = NAMED.iter().any(|k| params.get(*k).is_some_and(|v| !v.is_null()));
        let blind = TO_THE_KEYBOARD.contains(&action) || TO_A_POINT.contains(&action) && !named;
        (self.turned && blind).then(|| "the page went to another by itself, and this step was meant for the one before. Nothing done from here on".to_string())
    }
}
