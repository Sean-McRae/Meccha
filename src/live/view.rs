//! What Meccha sees of a screen or a page, for whoever looks on.
//!
//! A tool says it with [`ToolContext::show`]; a call of the Computer or
//! Browser tool that brought a picture and said nothing is shown by
//! [`after`]. Nothing is kept or sent where nobody looks on.

use super::lock;
use crate::agent::AgentEvent;
use crate::provider::Block;
use crate::tools::{ToolContext, ToolOutcome};
use serde_json::Value;
use std::path::PathBuf;
use std::sync::Mutex;

/// The calls that have shown something themselves.
static SHOWN: Mutex<Vec<String>> = Mutex::new(Vec::new());

impl ToolContext {
    /// Show what this call sees and where it acts.
    ///
    /// `source` is `computer` or `browser`; `picture` the picture as the
    /// model gets it, when there is one; `pointer` where it acts, in pixels
    /// of that picture; `what` the act in plain words (`Click “Save”`).
    pub fn show(&self, source: &str, picture: Option<&Block>, pointer: Option<(i32, i32)>, what: &str) {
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
        let (path, width, height) = match picture {
            Some(Block::Image { media_type, data, width, height, .. }) => (keep(self, media_type, data), *width, *height),
            _ => (None, 0, 0),
        };
        let _ = tx.send(AgentEvent::View { source: source.to_string(), tool_use_id: self.call.clone(), path, width, height, pointer, what: what.to_string() });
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
    ctx.show(source, outcome.image.as_ref(), at("x").zip(at("y")), &what);
    lock(&SHOWN).retain(|call| *call != ctx.call);
}
