//! `done`: the plain (no `output_model`) variant browser-use
//! registers; the contract never wires structured output.

use super::{bu_action, spec};
use crate::browser::actions::common::BuResult;
use crate::browser::actions::fs::with_fs;
use crate::browser::actions::model::{Field, ParamModel, Ty};
use crate::browser::traits::{ActionCtx, ActionResult, ParamKind, ParamSpec};
use serde_json::{json, Map, Value};

const TEXT_DESC: &str = "Final message to the user. ONLY report data you directly observed in browser_state, tool outputs, or screenshots during this session. Do NOT use training knowledge to fill gaps \u{2014} if information was not found on the page, say so explicitly. Do NOT claim completion of steps from compacted_memory or prior session summaries unless you explicitly verified them yourself. If uncertain whether a prior step completed, say so explicitly.";

const PARAMS: &[ParamSpec] = &[
    spec("text", ParamKind::Str, false, None, TEXT_DESC),
    spec("success", ParamKind::Bool, false, Some("true"), "True if user_request completed successfully"),
    spec("files_to_display", ParamKind::List, true, Some("[]"), ""),
];

/// browser-use: DoneAction
pub fn model() -> ParamModel {
    ParamModel::type1(
        "DoneAction",
        vec![
            Field::required("text", Ty::Str).desc(TEXT_DESC),
            Field::with_default("success", Ty::Bool, json!(true)).desc("True if user_request completed successfully"),
            Field::with_default("files_to_display", Ty::List(Box::new(Ty::Str)), json!([])).nullable(),
        ],
    )
}

bu_action!(
    Done,
    "done",
    "Complete task. Only report actions you performed and data you extracted in this session.",
    PARAMS,
    false,
    done
);

/// browser-use: Tools.done (display_files_in_done_text=True)
async fn done(ctx: &ActionCtx, p: Map<String, Value>) -> BuResult<ActionResult> {
    let text = p["text"].as_str().unwrap_or_default().to_string();
    let success = p["success"].as_bool().unwrap_or(true);
    let len_text = text.chars().count();
    let mut memory = format!(
        "Task completed: {} - {}",
        if success { "True" } else { "False" },
        text.chars().take(100).collect::<String>()
    );
    if len_text > 100 {
        memory.push_str(&format!(" - {} more characters", len_text - 100));
    }
    let mut user_message = text;
    let files: Vec<String> = p
        .get("files_to_display")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
        .unwrap_or_default();
    let mut attachments = Vec::new();
    if !files.is_empty() {
        let (file_msg, names, dir) = with_fs(ctx, |fs| {
            let mut msg = String::new();
            let mut names = Vec::new();
            for f in &files {
                if let Some(content) = fs.display_file(f).filter(|c| !c.is_empty()) {
                    msg.push_str(&format!("\n\n{f}:\n{content}"));
                    names.push(f.clone());
                }
            }
            (msg, names, fs.get_dir().to_path_buf())
        });
        if !file_msg.is_empty() {
            user_message.push_str("\n\nAttachments:");
            user_message.push_str(&file_msg);
        }
        attachments = names.iter().map(|n| dir.join(n).display().to_string()).collect();
    }
    Ok(ActionResult {
        is_done: Some(true),
        success: Some(success),
        extracted_content: Some(user_message),
        long_term_memory: Some(memory),
        attachments,
        ..Default::default()
    })
}
