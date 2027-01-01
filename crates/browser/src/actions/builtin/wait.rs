//! `wait`: sleeps the seconds asked for, at most 30, and says how
//! long it was. (browser-use sleeps one second less, for its own model's
//! thinking time, reports the full number, and knows whole seconds only:
//! a key held for half a second between two steps was let go at once.)

use super::{bu_action, spec};
use crate::actions::common::{memory_result, BuResult};
use crate::actions::model::{Field, ParamModel, Ty};
use crate::input::hands::{Hands, HELD};
use crate::traits::{ActionCtx, ActionResult, ParamKind, ParamSpec};
use serde_json::{json, Map, Value};
use std::time::Duration;

const PARAMS: &[ParamSpec] = &[spec("seconds", ParamKind::Float, false, Some("3"), "")];

/// browser-use: wait_Params (Type 2)
pub fn model() -> ParamModel {
    ParamModel::type2("wait", vec![Field::with_default("seconds", Ty::Float, json!(3))])
}

bu_action!(Wait, "wait", "Wait for x seconds.", PARAMS, false, wait);

/// browser-use: Tools.wait
async fn wait(ctx: &ActionCtx, p: Map<String, Value>) -> BuResult<ActionResult> {
    let actual = p.get("seconds").and_then(Value::as_f64).unwrap_or(3.0).clamp(0.0, 30.0);
    let memory = format!("Waited for {actual} seconds");
    let start = std::time::Instant::now();
    if ctx.state.ext::<Hands>().nap(Duration::from_secs_f64(actual)).await {
        return Ok(ActionResult::content(format!("{HELD} The wait ended after {:.1} of {actual} s.", start.elapsed().as_secs_f64())));
    }
    Ok(memory_result(memory.clone(), memory))
}
