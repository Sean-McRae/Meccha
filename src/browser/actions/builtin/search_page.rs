//! `search_page`: the grep-like page text search, run as one
//! `Runtime.evaluate` of [A.1] with the parameters injected as `var` lines.

use super::{bu_action, spec};
use crate::browser::actions::common::{error_result, focused_session, memory_result, BuResult};
use crate::browser::actions::js;
use crate::browser::actions::model::{Field, ParamModel, Ty};
use crate::browser::pyfmt::{py_json, py_str, truthy};
use crate::browser::traits::{ActionCtx, ActionResult, ParamKind, ParamSpec};
use serde_json::{json, Map, Value};

const DESCRIPTION: &str = "Search page text for a pattern (like grep). Zero LLM cost, instant. Returns matches with surrounding context. Use to find specific text, verify content exists, or locate data on the page. Set regex=True for regex patterns. Use css_scope to search within a specific section.";

const PARAMS: &[ParamSpec] = &[
    spec("pattern", ParamKind::Str, false, None, "Text or regex pattern to search for in page content"),
    spec("regex", ParamKind::Bool, false, Some("false"), "Treat pattern as regex (default: literal text match)"),
    spec("case_sensitive", ParamKind::Bool, false, Some("false"), "Case-sensitive search (default: case-insensitive)"),
    spec("context_chars", ParamKind::Int, false, Some("150"), "Characters of surrounding context per match"),
    spec("css_scope", ParamKind::Str, true, Some("null"), "CSS selector to limit search scope (e.g. \"div#main\")"),
    spec("max_results", ParamKind::Int, false, Some("25"), "Maximum matches to return"),
];

/// browser-use: SearchPageAction
pub fn model() -> ParamModel {
    ParamModel::type1(
        "SearchPageAction",
        vec![
            Field::required("pattern", Ty::Str).desc(PARAMS[0].description),
            Field::with_default("regex", Ty::Bool, json!(false)).desc(PARAMS[1].description),
            Field::with_default("case_sensitive", Ty::Bool, json!(false)).desc(PARAMS[2].description),
            Field::with_default("context_chars", Ty::Int, json!(150)).desc(PARAMS[3].description),
            Field::with_default("css_scope", Ty::Str, Value::Null).nullable().desc(PARAMS[4].description),
            Field::with_default("max_results", Ty::Int, json!(25)).desc(PARAMS[5].description),
        ],
    )
}

bu_action!(SearchPage, "search_page", DESCRIPTION, PARAMS, false, search_page);

/// browser-use: _build_search_page_js
pub fn build_search_page_js(p: &Map<String, Value>) -> String {
    let get = |k: &str| p.get(k).cloned().unwrap_or(Value::Null);
    let params_js = format!(
        "var PATTERN = {};\nvar IS_REGEX = {};\nvar CASE_SENSITIVE = {};\nvar CONTEXT_CHARS = {};\nvar CSS_SCOPE = {};\nvar MAX_RESULTS = {};\n",
        py_json(&get("pattern")),
        py_json(&get("regex")),
        py_json(&get("case_sensitive")),
        py_json(&get("context_chars")),
        py_json(&get("css_scope")),
        py_json(&get("max_results")),
    );
    format!("(function() {{\n{params_js}{}\n}})()", js::SEARCH_PAGE_BODY)
}

/// `x != 1` for a JSON number (Python compares ints and floats by value).
pub(crate) fn not_one(v: &Value) -> bool {
    v.as_f64() != Some(1.0)
}

/// browser-use: _format_search_results
pub fn format_search_results(data: &Value, pattern: &str) -> String {
    let Some(d) = data.as_object() else {
        return format!("search_page returned unexpected result: {}", py_str(data));
    };
    let matches = d.get("matches").and_then(Value::as_array).cloned().unwrap_or_default();
    let total = d.get("total").cloned().unwrap_or(json!(0));
    if total.as_f64() == Some(0.0) {
        return format!("No matches found for \"{pattern}\" on page.");
    }
    let mut lines = vec![
        format!(
            "Found {} match{} for \"{pattern}\" on page:",
            py_str(&total),
            if not_one(&total) { "es" } else { "" }
        ),
        String::new(),
    ];
    for (i, m) in matches.iter().enumerate() {
        let context = m.get("context").map(py_str).unwrap_or_default();
        let path = m.get("element_path").cloned().unwrap_or(json!(""));
        let loc = if truthy(&path) { format!(" (in {})", py_str(&path)) } else { String::new() };
        lines.push(format!("[{}] {context}{loc}", i + 1));
    }
    if d.get("has_more").is_some_and(truthy) {
        lines.push(format!(
            "\n... showing {} of {} total matches. Increase max_results to see more.",
            matches.len(),
            py_str(&total)
        ));
    }
    lines.join("\n")
}

/// The shared evaluate-and-check of search_page / find_elements.
pub(crate) async fn evaluate_tool_js(ctx: &ActionCtx, expression: String, name: &str) -> BuResult<Result<Value, ActionResult>> {
    let (_, s) = focused_session(ctx).await?;
    let r = s
        .send(
            "Runtime.evaluate",
            json!({"expression": expression, "returnByValue": true, "awaitPromise": true}),
        )
        .await?;
    if let Some(ex) = r.get("exceptionDetails").filter(|e| truthy(e)) {
        let text = ex.get("text").map(py_str).unwrap_or_else(|| "Unknown JS error".into());
        return Ok(Err(error_result(format!("{name} failed: {text}"))));
    }
    let data = r.pointer("/result/value").cloned().unwrap_or(Value::Null);
    if data.is_null() {
        return Ok(Err(error_result(format!("{name} returned no result"))));
    }
    if let Some(err) = data.get("error").filter(|e| truthy(e)) {
        return Ok(Err(error_result(format!("{name}: {}", py_str(err)))));
    }
    Ok(Ok(data))
}

/// browser-use: Tools.search_page
async fn search_page(ctx: &ActionCtx, p: Map<String, Value>) -> BuResult<ActionResult> {
    let pattern = p["pattern"].as_str().unwrap_or_default().to_string();
    let data = match evaluate_tool_js(ctx, build_search_page_js(&p), "search_page").await? {
        Ok(d) => d,
        Err(r) => return Ok(r),
    };
    let formatted = format_search_results(&data, &pattern);
    let total = data.get("total").cloned().unwrap_or(json!(0));
    let memory = format!(
        "Searched page for \"{pattern}\": {} match{} found.",
        py_str(&total),
        if not_one(&total) { "es" } else { "" }
    );
    Ok(memory_result(formatted, memory))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_and_formats() {
        let p = json!({"pattern": "caf\u{e9} \"x\"", "regex": false, "case_sensitive": false, "context_chars": 150, "css_scope": null, "max_results": 25});
        let js = build_search_page_js(p.as_object().unwrap());
        assert!(js.starts_with("(function() {\nvar PATTERN = \"caf\\u00e9 \\\"x\\\"\";\nvar IS_REGEX = false;\n"));
        assert!(js.contains("var CSS_SCOPE = null;\nvar MAX_RESULTS = 25;\ntry {"));
        assert!(js.ends_with("}\n\n})()"));
        let data = json!({"matches": [{"context": "a b", "element_path": "body > p"}, {"context": "c"}], "total": 3, "has_more": true});
        assert_eq!(
            format_search_results(&data, "b"),
            "Found 3 matches for \"b\" on page:\n\n[1] a b (in body > p)\n[2] c\n\n... showing 2 of 3 total matches. Increase max_results to see more."
        );
        assert_eq!(format_search_results(&json!({"total": 0}), "z"), "No matches found for \"z\" on page.");
    }
}
