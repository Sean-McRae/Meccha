//! browser-use's built-in `screenshot`. The contract overrides it in
//! place (same registry slot) with its own frame-store version.

use super::{bu_action, spec};
use crate::browser::actions::common::{focused_session, BuError, BuResult};
use crate::browser::actions::fs::{with_fs, FileSystem};
use crate::browser::actions::model::{Field, ParamModel, Ty};
use crate::browser::traits::{ActionCtx, ActionResult, ParamKind, ParamSpec};
use base64::Engine as _;
use serde_json::{json, Map, Value};

const DESCRIPTION: &str = "Take a screenshot of the current viewport. If file_name is provided, saves to that file and returns the path. Otherwise, screenshot is included in the next browser_state observation.";
const FILE_NAME_DESC: &str =
    "If provided, saves screenshot to this file and returns path. Otherwise screenshot is included in next observation.";

const PARAMS: &[ParamSpec] = &[spec("file_name", ParamKind::Str, true, Some("null"), FILE_NAME_DESC)];

/// browser-use: ScreenshotAction (`extra='ignore'`)
pub fn model() -> ParamModel {
    ParamModel::type1(
        "ScreenshotAction",
        vec![Field::with_default("file_name", Ty::Str, Value::Null).nullable().desc(FILE_NAME_DESC)],
    )
}

bu_action!(Screenshot, "screenshot", DESCRIPTION, PARAMS, false, screenshot);

/// browser-use: BrowserSession.take_screenshot(full_page=False)
pub async fn take_screenshot(ctx: &ActionCtx) -> BuResult<Vec<u8>> {
    let (_, s) = focused_session(ctx).await?;
    let r = s
        .send("Page.captureScreenshot", json!({"format": "png", "captureBeyondViewport": false}))
        .await?;
    let data = r
        .get("data")
        .and_then(Value::as_str)
        .ok_or_else(|| BuError::exception("Screenshot failed - no data returned"))?;
    base64::engine::general_purpose::STANDARD
        .decode(data)
        .map_err(|e| BuError::py("Error", e.to_string()))
}

/// browser-use: Tools.screenshot (built-in)
async fn screenshot(ctx: &ActionCtx, p: Map<String, Value>) -> BuResult<ActionResult> {
    let Some(name) = p.get("file_name").and_then(Value::as_str).filter(|f| !f.is_empty()) else {
        let mut meta = Map::new();
        meta.insert("include_screenshot".into(), json!(true));
        return Ok(ActionResult {
            extracted_content: Some("Requested screenshot for next observation".into()),
            metadata: Some(Value::Object(meta)),
            ..Default::default()
        });
    };
    let mut file_name = name.to_string();
    if !file_name.to_lowercase().ends_with(".png") {
        file_name = format!("{file_name}.png");
    }
    let file_name = FileSystem::sanitize_filename(&file_name);
    let bytes = take_screenshot(ctx).await?;
    let path = with_fs(ctx, |fs| fs.get_dir().join(&file_name));
    std::fs::write(&path, &bytes).map_err(|e| BuError::py("OSError", e.to_string()))?;
    let result = format!("Screenshot saved to {file_name}");
    let path_s = path.display().to_string();
    Ok(ActionResult {
        extracted_content: Some(result.clone()),
        long_term_memory: Some(format!("{result}. Full path: {path_s}")),
        attachments: vec![path_s],
        ..Default::default()
    })
}
