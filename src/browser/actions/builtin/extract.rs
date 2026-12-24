//! browser-use's `extract`. The contract excludes it
//! (`Tools(exclude_actions=['extract'])`); registered only for a plain
//! browser-use registry, where it fails as browser-use does without a
//! `page_extraction_llm`.

use super::{bu_action, spec};
use crate::browser::actions::common::{BuError, BuResult};
use crate::browser::actions::model::{Field, ParamModel, Ty};
use crate::browser::traits::{ActionCtx, ActionResult, ParamKind, ParamSpec};
use serde_json::{json, Map, Value};

const DESCRIPTION: &str = "LLM extracts structured data from page markdown. Use when: on right page, know what to extract, haven't called before on same page+query. Can't get interactive elements. Set extract_links=True for URLs. Set extract_images=True for image src URLs. Use start_from_char if previous extraction was truncated to extract data further down the page. When paginating across pages, pass already_collected with item identifiers (names/URLs) from prior pages to avoid duplicates.";

const PARAMS: &[ParamSpec] = &[
    spec("query", ParamKind::Str, false, None, ""),
    spec("extract_links", ParamKind::Bool, false, Some("false"), "Set True to true if the query requires links, else false to safe tokens"),
    spec("extract_images", ParamKind::Bool, false, Some("false"), "Set True to include image src URLs in extracted markdown. Auto-enabled when query contains image-related keywords."),
    spec("start_from_char", ParamKind::Int, false, Some("0"), "Use this for long markdowns to start from a specific character (not index in browser_state)"),
    spec("already_collected", ParamKind::List, false, Some("[]"), "Item identifiers (name, URL, or ID) already collected in prior extract calls on other pages. The extractor will skip items matching these to prevent duplicates. Use when paginating across multiple pages."),
];

/// browser-use: ExtractAction (`output_schema` is a model field kept out of the
/// JSON schema by `SkipJsonSchema`).
pub fn model() -> ParamModel {
    ParamModel::type1(
        "ExtractAction",
        vec![
            Field::required("query", Ty::Str),
            Field::with_default("extract_links", Ty::Bool, json!(false)).desc(PARAMS[1].description),
            Field::with_default("extract_images", Ty::Bool, json!(false)).desc(PARAMS[2].description),
            Field::with_default("start_from_char", Ty::Int, json!(0)).desc(PARAMS[3].description),
            Field::with_default("output_schema", Ty::Dict, Value::Null)
                .nullable()
                .desc("Optional JSON Schema dict. When provided, extraction returns validated JSON matching this schema instead of free-text."),
            Field::with_default("already_collected", Ty::List(Box::new(Ty::Str)), json!([])).desc(PARAMS[4].description),
        ],
    )
}

bu_action!(Extract, "extract", DESCRIPTION, PARAMS, false, extract);

/// browser-use `Registry.execute_action`'s special-parameter check.
async fn extract(_ctx: &ActionCtx, _p: Map<String, Value>) -> BuResult<ActionResult> {
    Err(BuError::value("Action extract requires page_extraction_llm but none provided."))
}
