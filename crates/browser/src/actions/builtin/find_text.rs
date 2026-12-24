//! `find_text` and `DefaultActionWatchdog.on_ScrollToTextEvent`
//! ([B.7]).

use super::{bu_action, spec};
use crate::actions::common::{focused_session, memory_result, with_event_timeout, BuError, BuResult};
use crate::actions::js;
use crate::actions::model::{Field, ParamModel, Ty};
use crate::traits::{ActionCtx, ActionResult, ParamKind, ParamSpec};
use serde_json::{json, Map, Value};

const PARAMS: &[ParamSpec] = &[spec("text", ParamKind::Str, false, None, "")];

/// browser-use: find_text_Params (Type 2)
pub fn model() -> ParamModel {
    ParamModel::type2("find_text", vec![Field::required("text", Ty::Str)])
}

bu_action!(FindText, "find_text", "Scroll to text.", PARAMS, false, find_text);

/// browser-use: DefaultActionWatchdog.on_ScrollToTextEvent
pub async fn scroll_to_text(ctx: &ActionCtx, text: &str) -> BuResult<()> {
    let (_, s) = focused_session(ctx).await?;
    s.send("DOM.enable", Value::Null).await?;
    s.send("DOM.getDocument", json!({"depth": -1})).await?;
    let queries = [
        // Text a reader can see: not a script's or a style sheet's.
        format!("//body//*[not(self::script or self::style or self::noscript or self::template)][contains(text(), \"{text}\")]"),
        format!("//*[@*[contains(., \"{text}\")]]"),
    ];
    for q in queries {
        let r = async {
            let found = s.send("DOM.performSearch", json!({"query": q})).await?;
            let search_id = found.get("searchId").cloned().unwrap_or(Value::Null);
            let count = found.get("resultCount").and_then(Value::as_i64).unwrap_or(0);
            if count > 0 {
                let ids = s
                    .send(
                        "DOM.getSearchResults",
                        json!({"searchId": search_id, "fromIndex": 0, "toIndex": 1}),
                    )
                    .await?;
                if let Some(node_id) = ids.get("nodeIds").and_then(Value::as_array).and_then(|a| a.first()).cloned() {
                    s.send("DOM.scrollIntoViewIfNeeded", json!({"nodeId": node_id})).await?;
                    return Ok::<bool, BuError>(true);
                }
            }
            s.send("DOM.discardSearchResults", json!({"searchId": search_id})).await?;
            Ok(false)
        }
        .await;
        if let Ok(true) = r {
            return Ok(());
        }
    }
    let expr = js::SCROLL_TO_TEXT.replace("__EVENT_TEXT__", text);
    let r = s.send("Runtime.evaluate", json!({"expression": expr})).await?;
    if crate::pyfmt::truthy(r.pointer("/result/value").unwrap_or(&Value::Null)) {
        return Ok(());
    }
    Err(BuError::browser(format!("Text not found: \"{text}\"")))
}

/// browser-use: Tools.find_text
async fn find_text(ctx: &ActionCtx, p: Map<String, Value>) -> BuResult<ActionResult> {
    let text = p["text"].as_str().unwrap_or_default().to_string();
    let r = with_event_timeout(
        "ScrollToTextEvent",
        "DefaultActionWatchdog.on_ScrollToTextEvent",
        15.0,
        scroll_to_text(ctx, &text),
    )
    .await;
    Ok(match r {
        Ok(()) => {
            let memory = format!("Scrolled to text: {text}");
            memory_result(memory.clone(), memory)
        }
        Err(_) => memory_result(
            format!("Text '{text}' not found or not visible on page"),
            format!("Tried scrolling to text '{text}' but it was not found"),
        ),
    })
}
