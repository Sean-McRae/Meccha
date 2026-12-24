//! `switch` and `close` (F §1.9-§1.10) with `BrowserSession.on_SwitchTabEvent`,
//! `on_CloseTabEvent` / `on_TabClosedEvent` and SessionManager's focus
//! recovery after the focused tab goes away.

use super::{bu_action, spec};
use crate::browser::actions::common::{
    memory_result, page_targets, switch_tab, target_id_from_tab_id, with_event_timeout, BuError, BuResult,
};
use crate::browser::actions::model::{Field, ParamModel, Ty};
use crate::browser::traits::{ActionCtx, ActionResult, ParamKind, ParamSpec};
use serde_json::{json, Map, Value};
use std::time::Duration;

const TAB_PARAMS: &[ParamSpec] = &[spec("tab_id", ParamKind::Str, false, None, "4-char id")];

fn tab_model(title: &str) -> ParamModel {
    ParamModel::type1(
        title,
        vec![Field::required("tab_id", Ty::Str).len_between(4, 4).desc("4-char id")],
    )
}

/// pyris: SwitchTabAction
pub fn switch_model() -> ParamModel {
    tab_model("SwitchTabAction")
}

/// pyris: CloseTabAction
pub fn close_model() -> ParamModel {
    tab_model("CloseTabAction")
}

bu_action!(
    Switch,
    "switch",
    "Switch to another open tab by tab_id. Tab IDs are shown in browser state tabs list (last 4 chars of target_id). Use when you need to work with content in a different tab.",
    TAB_PARAMS,
    true,
    switch
);
bu_action!(
    Close,
    "close",
    "Close a tab by tab_id. Tab IDs are shown in browser state tabs list (last 4 chars of target_id). Use to clean up tabs you no longer need.",
    TAB_PARAMS,
    false,
    close
);

/// `SwitchTabEvent(target_id)` awaited with `raise_if_any=True`.
pub async fn switch_tab_event(ctx: &ActionCtx, target_id: Option<&str>) -> BuResult<String> {
    with_event_timeout("SwitchTabEvent", "BrowserSession.on_SwitchTabEvent", 10.0, async {
        if ctx.instance.focused_target().is_none() {
            return Err(BuError::runtime("Cannot switch tabs - browser not connected"));
        }
        switch_tab(ctx, target_id).await
    })
    .await
}

/// pyris: Tools.switch
async fn switch(ctx: &ActionCtx, p: Map<String, Value>) -> BuResult<ActionResult> {
    let tab_id = p["tab_id"].as_str().unwrap_or_default().to_string();
    let r = async {
        let target_id = target_id_from_tab_id(ctx, &tab_id)?;
        switch_tab_event(ctx, Some(&target_id)).await
    }
    .await;
    let new_target_id = match r {
        Ok(t) => t,
        Err(e) => {
            let memory = format!("Failed to switch to tab #{tab_id}: {}", e.message());
            return Err(BuError::Browser {
                message: memory.clone(),
                long_term_memory: Some(memory.clone()),
                short_term_memory: Some(memory),
            });
        }
    };
    if new_target_id.is_empty() {
        let memory = format!("Failed to switch to tab #{tab_id}: tab switch produced no result");
        return Err(BuError::Browser {
            message: memory.clone(),
            long_term_memory: Some(memory.clone()),
            short_term_memory: Some(memory),
        });
    }
    let memory = format!("Switched to tab #{}", crate::browser::session::tab_id(&new_target_id));
    Ok(memory_result(memory.clone(), memory))
}

/// pyris: BrowserSession.on_CloseTabEvent (+ on_TabClosedEvent and
/// SessionManager._recover_agent_focus)
async fn on_close_tab(ctx: &ActionCtx, target_id: &str) -> BuResult<()> {
    if ctx.instance.focused_target().as_deref() == Some(target_id) {
        let _ = switch_tab_event(ctx, None).await;
    }
    let _ = ctx
        .instance
        .cdp()
        .send("Target.closeTarget", json!({"targetId": target_id}), None)
        .await;
    // Wait for the target to go, then recover the agent focus like
    // SessionManager does: the most recently opened page, or a new tab.
    for _ in 0..40 {
        if ctx.instance.registry().get(target_id).is_none() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let focus_lost = match ctx.instance.focused_target() {
        None => true,
        Some(f) => f == target_id,
    };
    if focus_lost {
        let remaining: Vec<_> = page_targets(ctx).into_iter().filter(|t| t.target_id != target_id).collect();
        match remaining.last() {
            Some(t) => ctx.instance.set_focus(&t.target_id),
            None => {
                if let Ok(p) = ctx.instance.new_page(None).await {
                    ctx.instance.set_focus(p.target_id());
                    crate::browser::actions::common::spawn_tab_created(ctx, p.target_id());
                }
            }
        }
    }
    Ok(())
}

/// pyris: Tools.close
async fn close(ctx: &ActionCtx, p: Map<String, Value>) -> BuResult<ActionResult> {
    let tab_id = p["tab_id"].as_str().unwrap_or_default().to_string();
    match target_id_from_tab_id(ctx, &tab_id) {
        Ok(target_id) => {
            let _ = with_event_timeout("CloseTabEvent", "BrowserSession.on_CloseTabEvent", 10.0, on_close_tab(ctx, &target_id)).await;
            let memory = format!("Closed tab #{tab_id}");
            Ok(memory_result(memory.clone(), memory))
        }
        Err(_) => {
            let memory = format!("Tab #{tab_id} closed (was already closed or invalid)");
            Ok(memory_result(memory.clone(), memory))
        }
    }
}
