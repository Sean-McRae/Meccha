//! What Meccha sees of a screen or a page, for whoever looks on.
//!
//! A tool says it with [`ToolContext::look`]; a call of the Computer or
//! Browser tool that brought a picture and said nothing is shown by
//! [`after`]. Nothing is kept or sent where nobody looks on.

use super::lock;
use crate::agent::AgentEvent;
use crate::provider::Block;
use crate::tools::{ToolContext, ToolOutcome};
use serde::Serialize;
use serde_json::Value;
use std::path::PathBuf;
use std::sync::Mutex;

/// The calls that have shown something themselves.
static SHOWN: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// What a tool sees and does, as it says it. What it does not know is left
/// out: `..Look::default()`.
#[derive(Clone, Copy, Debug, Default)]
pub struct Look<'a> {
    /// The picture as the model gets it.
    pub picture: Option<&'a Block>,
    /// Where it acts, in pixels of that picture; on the desktop where there
    /// is none.
    pub pointer: Option<(i32, i32)>,
    /// It pressed a button there.
    pub click: bool,
    /// The act in plain words: `Click “Save”`.
    pub what: &'a str,
    /// The program it works in, and its window; 0: not known.
    pub app: &'a str,
    pub window: u64,
    /// It waits for the person: "pause", until they pause, or "window",
    /// until they have left this window.
    pub wait: Option<&'a str>,
}

/// The same as an event: the `view` of docs/LIVE.md.
#[derive(Clone, Debug, Serialize)]
pub struct View {
    /// `computer` or `browser`.
    pub source: String,
    pub tool_use_id: String,
    /// The picture, as a file of the session.
    pub path: Option<PathBuf>,
    pub width: u32,
    pub height: u32,
    pub pointer: Option<(i32, i32)>,
    pub click: Option<Point>,
    pub what: String,
    pub app: Option<String>,
    pub window: Option<u64>,
    pub wait: Option<String>,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

impl ToolContext {
    /// Show what this call sees and where it acts. `source` is `computer`
    /// or `browser`.
    pub fn look(&self, source: &str, look: Look) {
        if !super::on() {
            return;
        }
        let Some(tx) = &self.event_tx else { return };
        if !self.call.is_empty() {
            let mut shown = lock(&SHOWN);
            if !shown.contains(&self.call) {
                shown.push(self.call.clone());
            }
        }
        if look.window != 0 {
            let mut windows = lock(&WINDOWS);
            if !windows.contains(&look.window) {
                windows.push(look.window);
            }
        }
        let (path, width, height) = match look.picture {
            Some(Block::Image { media_type, data, width, height, .. }) => (keep(self, media_type, data), *width, *height),
            _ => (None, 0, 0),
        };
        let _ = tx.send(AgentEvent::View(Box::new(View {
            source: source.to_string(),
            tool_use_id: self.call.clone(),
            path,
            width,
            height,
            pointer: look.pointer,
            click: look.pointer.filter(|_| look.click).map(|(x, y)| Point { x, y }),
            what: look.what.to_string(),
            app: (!look.app.is_empty()).then(|| look.app.to_string()),
            window: (look.window != 0).then_some(look.window),
            wait: look.wait.map(str::to_string),
        })));
    }
}

/// The whole desktop is watched from now on, or no longer: whoever leads the
/// session shows it as long as it lasts.
pub(crate) fn watching(source: &str, on: bool) {
    if super::on() {
        super::emit(serde_json::json!({"type": "watching", "source": source, "on": on}));
    }
}

/// The windows this session has worked in: only those are brought forward.
static WINDOWS: Mutex<Vec<u64>> = Mutex::new(Vec::new());

/// The person wants to see a window Meccha works in. Answered by `got`.
pub(super) fn show_window(id: Value, window: &Value) {
    let number = window.as_u64().or_else(|| window.as_str()?.parse().ok());
    let number = number.filter(|number| lock(&WINDOWS).contains(number));
    let answer = move |done: Result<(), String>| {
        let mut event = serde_json::json!({"type": "got", "id": id, "what": "show_window"});
        match done {
            Ok(()) => event["value"] = true.into(),
            Err(why) => event["error"] = why.into(),
        }
        super::emit(event);
    };
    match number {
        // The hands may be in the middle of an act: what else the person
        // says is heard meanwhile.
        Some(number) => drop(std::thread::spawn(move || answer(crate::tools::computer::show_window(number)))),
        None => answer(Err("Meccha has not worked in this window".to_string())),
    }
}

/// The picture as a file of the session; the same picture is one file.
fn keep(ctx: &ToolContext, media_type: &str, data: &str) -> Option<PathBuf> {
    use std::hash::{Hash as _, Hasher as _};
    let bytes = crate::tools::picture::decoded(data)?;
    let mut name = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut name);
    let kind = match media_type {
        "image/jpeg" => "jpg",
        other => other.strip_prefix("image/").unwrap_or("png"),
    };
    let dir = ctx.session_dir.join("views");
    let path = dir.join(format!("{:016x}.{kind}", name.finish()));
    if !path.exists() {
        std::fs::create_dir_all(&dir).ok()?;
        std::fs::write(&path, bytes).ok()?;
    }
    Some(path)
}

/// A call has ended: show its picture, unless it did so itself.
pub(crate) fn after(ctx: &ToolContext, name: &str, input: &Value, outcome: &ToolOutcome) {
    if !super::on() {
        return;
    }
    let source = match name {
        "Computer" => "computer",
        "Browser" => "browser",
        _ => return,
    };
    let itself = {
        let mut shown = lock(&SHOWN);
        let before = shown.len();
        shown.retain(|call| *call != ctx.call);
        shown.len() != before
    };
    if itself || outcome.image.is_none() {
        return;
    }
    let at = |key: &str| input[key].as_i64().and_then(|n| i32::try_from(n).ok());
    let what = match source {
        "browser" => crate::render::browser::action_phrase(input),
        _ => input["action"].as_str().unwrap_or("").to_string(),
    };
    let click = input["action"].as_str().is_some_and(|action| action.contains("click"));
    ctx.look(source, Look { picture: outcome.image.as_ref(), pointer: at("x").zip(at("y")), click, what: &what, ..Look::default() });
    lock(&SHOWN).retain(|call| *call != ctx.call);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_view_says_where_and_what_it_waits_for() {
        let view = View {
            source: "computer".into(),
            tool_use_id: "toolu_1".into(),
            path: None,
            width: 0,
            height: 0,
            pointer: Some((3, 4)),
            click: Some(Point { x: 3, y: 4 }),
            what: "Click “Save”".into(),
            app: Some("Mail".into()),
            window: Some(77),
            wait: Some("pause".into()),
        };
        let line = serde_json::to_value(view).unwrap();
        assert_eq!((&line["pointer"], &line["click"]), (&serde_json::json!([3, 4]), &serde_json::json!({"x": 3, "y": 4})), "{line}");
        assert_eq!((&line["app"], &line["window"], &line["wait"], &line["path"]), (&"Mail".into(), &77.into(), &"pause".into(), &Value::Null), "{line}");
    }
}
