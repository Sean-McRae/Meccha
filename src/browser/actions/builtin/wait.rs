//! `wait`: sleeps `min(max(seconds - 1, 0), 30)` (one second less
//! than asked, capped at 30; it does not dispatch `WaitEvent`).

use super::{bu_action, spec};
use crate::browser::actions::common::{memory_result, BuResult};
use crate::browser::actions::model::{Field, ParamModel, Ty};
use crate::browser::traits::{ActionCtx, ActionResult, ParamKind, ParamSpec};
use serde_json::{json, Map, Value};
use std::time::Duration;

const PARAMS: &[ParamSpec] = &[spec("seconds", ParamKind::Int, false, Some("3"), "")];

/// browser-use: wait_Params (Type 2)
pub fn model() -> ParamModel {
    ParamModel::type2("wait", vec![Field::with_default("seconds", Ty::Int, json!(3))])
}

bu_action!(Wait, "wait", "Wait for x seconds.", PARAMS, false, wait);

/// browser-use: Tools.wait
async fn wait(_ctx: &ActionCtx, p: Map<String, Value>) -> BuResult<ActionResult> {
    let seconds = p.get("seconds").map(|v| v.as_i64().unwrap_or(i64::MAX)).unwrap_or(3);
    let actual = (seconds.saturating_sub(1)).clamp(0, 30);
    let memory = format!("Waited for {} seconds", p.get("seconds").map(|v| v.to_string()).unwrap_or("3".into()));
    tokio::time::sleep(Duration::from_secs(actual as u64)).await;
    Ok(memory_result(memory.clone(), memory))
}
