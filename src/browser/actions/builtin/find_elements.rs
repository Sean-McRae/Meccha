//! `find_elements`: CSS-selector query run as one
//! `Runtime.evaluate` of [A.2] with the parameters injected as `var` lines.

use super::search_page::{evaluate_tool_js, not_one};
use super::{bu_action, spec};
use crate::browser::actions::common::{memory_result, BuResult};
use crate::browser::actions::js;
use crate::browser::actions::model::{Field, ParamModel, Ty};
use crate::browser::actions::registry::py_isspace;
use crate::browser::pyfmt::{py_json, py_str, truthy};
use crate::browser::traits::{ActionCtx, ActionResult, ParamKind, ParamSpec};
use serde_json::{json, Map, Value};

const DESCRIPTION: &str = "Query DOM elements by CSS selector (like find). Zero LLM cost, instant. Returns matching elements with tag, text, and attributes. Use to explore page structure, count items, get links/attributes. Use attributes=[\"href\",\"src\"] to extract specific attributes.";

const PARAMS: &[ParamSpec] = &[
    spec("selector", ParamKind::Str, false, None, "CSS selector to query elements (e.g. \"table tr\", \"a.link\", \"div.product\")"),
    spec(
        "attributes",
        ParamKind::List,
        true,
        Some("null"),
        "Specific attributes to extract (e.g. [\"href\", \"src\", \"class\"]). If not set, returns tag and text only.",
    ),
    spec("max_results", ParamKind::Int, false, Some("50"), "Maximum elements to return"),
    spec("include_text", ParamKind::Bool, false, Some("true"), "Include text content of each element"),
];

/// browser-use: FindElementsAction
pub fn model() -> ParamModel {
    ParamModel::type1(
        "FindElementsAction",
        vec![
            Field::required("selector", Ty::Str).desc(PARAMS[0].description),
            Field::with_default("attributes", Ty::List(Box::new(Ty::Str)), Value::Null)
                .nullable()
                .desc(PARAMS[1].description),
            Field::with_default("max_results", Ty::Int, json!(50)).desc(PARAMS[2].description),
            Field::with_default("include_text", Ty::Bool, json!(true)).desc(PARAMS[3].description),
        ],
    )
}

bu_action!(FindElements, "find_elements", DESCRIPTION, PARAMS, false, find_elements);

/// browser-use: _build_find_elements_js
pub fn build_find_elements_js(p: &Map<String, Value>) -> String {
    let get = |k: &str| p.get(k).cloned().unwrap_or(Value::Null);
    let params_js = format!(
        "var SELECTOR = {};\nvar ATTRIBUTES = {};\nvar MAX_RESULTS = {};\nvar INCLUDE_TEXT = {};\n",
        py_json(&get("selector")),
        py_json(&get("attributes")),
        py_json(&get("max_results")),
        py_json(&get("include_text")),
    );
    format!("(function() {{\n{params_js}{}\n}})()", js::FIND_ELEMENTS_BODY)
}

/// browser-use: _format_find_results
pub fn format_find_results(data: &Value, selector: &str) -> String {
    let Some(d) = data.as_object() else {
        return format!("find_elements returned unexpected result: {}", py_str(data));
    };
    let elements = d.get("elements").and_then(Value::as_array).cloned().unwrap_or_default();
    let total = d.get("total").cloned().unwrap_or(json!(0));
    let showing = d.get("showing").cloned().unwrap_or(json!(0));
    if total.as_f64() == Some(0.0) {
        return format!("No elements found matching \"{selector}\".");
    }
    let mut lines = vec![
        format!(
            "Found {} element{} matching \"{selector}\":",
            py_str(&total),
            if not_one(&total) { "s" } else { "" }
        ),
        String::new(),
    ];
    for el in &elements {
        let idx = el.get("index").cloned().unwrap_or(json!(0));
        let tag = el.get("tag").cloned().unwrap_or(json!("?"));
        let text = el.get("text").cloned().unwrap_or(json!(""));
        let children = el.get("children_count").cloned().unwrap_or(json!(0));
        let mut parts = vec![format!("[{}] <{}>", py_str(&idx), py_str(&tag))];
        if truthy(&text) {
            let t = py_str(&text);
            let display: Vec<&str> = t.split(py_isspace).filter(|w| !w.is_empty()).collect();
            let mut display = display.join(" ");
            if display.chars().count() > 120 {
                display = display.chars().take(120).collect::<String>() + "...";
            }
            parts.push(format!("\"{display}\""));
        }
        if let Some(attrs) = el.get("attrs").and_then(Value::as_object).filter(|a| !a.is_empty()) {
            let strs: Vec<String> = attrs.iter().map(|(k, v)| format!("{k}=\"{}\"", py_str(v))).collect();
            parts.push(format!("{{{}}}", strs.join(", ")));
        }
        parts.push(format!("({} children)", py_str(&children)));
        lines.push(parts.join(" "));
    }
    if showing.as_f64().unwrap_or(0.0) < total.as_f64().unwrap_or(0.0) {
        lines.push(format!(
            "\nShowing {} of {} total elements. Increase max_results to see more.",
            py_str(&showing),
            py_str(&total)
        ));
    }
    lines.join("\n")
}

/// browser-use: Tools.find_elements
async fn find_elements(ctx: &ActionCtx, p: Map<String, Value>) -> BuResult<ActionResult> {
    let selector = p["selector"].as_str().unwrap_or_default().to_string();
    let data = match evaluate_tool_js(ctx, build_find_elements_js(&p), "find_elements").await? {
        Ok(d) => d,
        Err(r) => return Ok(r),
    };
    let formatted = format_find_results(&data, &selector);
    let total = data.get("total").cloned().unwrap_or(json!(0));
    let memory = format!(
        "Found {} element{} matching \"{selector}\".",
        py_str(&total),
        if not_one(&total) { "s" } else { "" }
    );
    Ok(memory_result(formatted, memory))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_like_browser_use() {
        let data = json!({"elements": [
            {"index": 0, "tag": "a", "text": "  Hello\n  world ", "attrs": {"href": "/x"}, "children_count": 1},
            {"index": 1, "tag": "p", "text": "", "children_count": 0}
        ], "total": 5, "showing": 2});
        assert_eq!(
            format_find_results(&data, "a, p"),
            "Found 5 elements matching \"a, p\":\n\n[0] <a> \"Hello world\" {href=\"/x\"} (1 children)\n[1] <p> (0 children)\n\nShowing 2 of 5 total elements. Increase max_results to see more."
        );
    }
}
