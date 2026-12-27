//! A canvas that came out empty because its size was set.
//!
//! Setting the size of a canvas empties it, also to the size it has. A page
//! that does so after it has drawn shows an empty canvas until it draws again,
//! and in a picture that looks like a drawing gone wrong. That it happened is
//! measured, in a world of its own the page cannot see, and said only of the
//! very frame that is in the picture. What it cannot know it does not say: of
//! a canvas nothing was ever seen on, and of a page that does not draw by
//! itself, where nobody can tell what was drawn since.

use crate::session::Page;
use serde_json::json;
use std::time::Duration;

pub(crate) const CANVAS_JS: &str = include_str!("canvas.js");
pub(crate) const WORLD: &str = "meccha-canvas";
const PATIENCE: Duration = Duration::from_secs(4);

type Sized = (String, u32, u32, u32);

/// Of the frame `page` is held at: the canvases that are empty because their
/// size was set after the last drawing, and those whose size is set so often
/// that this was not kept; `None` without any.
pub(super) async fn sizes(page: &Page) -> Option<(Option<String>, Option<String>)> {
    let at = super::hold::drew(page).await?;
    let work = async {
        let world = json!({"frameId": page.main_frame_id().await.ok()?, "worldName": WORLD});
        let world = page.send("Page.createIsolatedWorld", world).await.ok()?;
        let ask = json!({"expression": format!("window.mecchaCanvas && mecchaCanvas({at})"), "contextId": world.get("executionContextId")?, "returnByValue": true});
        page.send("Runtime.evaluate", ask).await.ok()
    };
    let answer = tokio::time::timeout(PATIENCE, work).await.ok()??;
    let (first, told, often) = serde_json::from_value::<(bool, Vec<Sized>, Vec<Sized>)>(answer.pointer("/result/value").filter(|v| !v.is_null())?.clone()).ok()?;
    let empty = said(first, &told, |sets, times| format!("is empty in this picture: its size was set after the last drawing, {sets} {times} in all"));
    let often = said(first, &often, |sets, _| format!("is given its size over and over, {sets} times"));
    Some((empty, often))
}

fn said(first: bool, which: &[Sized], what: impl Fn(u32, &str) -> String) -> Option<String> {
    let since = if first { "since the page opened, as far as seen" } else { "since the last look" };
    let each = which.iter().map(|(id, w, h, sets)| {
        let name = if id.is_empty() { "the canvas".to_string() } else { format!("canvas #{id}") };
        format!("{name} ({w}×{h}) {} {since}", what(*sets, if *sets == 1 { "time" } else { "times" }))
    });
    (!which.is_empty()).then(|| each.collect::<Vec<_>>().join("; "))
}
