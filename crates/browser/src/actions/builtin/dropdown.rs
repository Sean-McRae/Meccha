//! `dropdown_options` / `select_dropdown` with
//! `on_GetDropdownOptionsEvent` (+ `_handle_aria_combobox_options`) and
//! `on_SelectDropdownOptionEvent` ([B.8]-[B.9] and the
//! selection / click-fallback scripts).

use super::{bu_action, spec};
use crate::actions::common::{
    element_by_index, not_available, selector_index, session_for_node, with_event_timeout, BuError, BuResult,
    CdpSession,
};
use crate::actions::js;
use crate::actions::model::{Field, ParamModel, Ty};
use crate::actions::registry::py_strip;
use crate::pyfmt::{py_json, py_str, truthy};
use crate::traits::{ActionCtx, ActionResult, EnhancedNode, ParamKind, ParamSpec};
use serde_json::{json, Map, Value};
use std::time::Duration;

const OPTIONS_PARAMS: &[ParamSpec] = &[spec("index", ParamKind::Int, false, None, "")];
const SELECT_PARAMS: &[ParamSpec] = &[
    spec("index", ParamKind::Int, false, None, ""),
    spec("text", ParamKind::Str, false, None, "exact text/value"),
];

/// browser-use: GetDropdownOptionsAction
pub fn options_model() -> ParamModel {
    ParamModel::type1("GetDropdownOptionsAction", vec![Field::required("index", Ty::Int)])
}

/// browser-use: SelectDropdownOptionAction
pub fn select_model() -> ParamModel {
    ParamModel::type1(
        "SelectDropdownOptionAction",
        vec![
            Field::required("index", Ty::Int),
            Field::required("text", Ty::Str).desc("exact text/value"),
        ],
    )
}

bu_action!(DropdownOptions, "dropdown_options", "", OPTIONS_PARAMS, false, dropdown_options);
bu_action!(
    SelectDropdown,
    "select_dropdown",
    "Set the option of a <select> element.",
    SELECT_PARAMS,
    false,
    select_dropdown
);

type StrDict = Map<String, Value>;

fn dict(pairs: &[(&str, String)]) -> StrDict {
    pairs.iter().map(|(k, v)| (k.to_string(), Value::String(v.clone()))).collect()
}

fn get_str(d: &Value, k: &str) -> Option<String> {
    d.get(k).map(py_str)
}

/// browser-use: Tools.dropdown_options
pub async fn dropdown_options(ctx: &ActionCtx, p: Map<String, Value>) -> BuResult<ActionResult> {
    let index = p["index"].as_i64().unwrap_or(0);
    let Some(node) = element_by_index(ctx, index) else {
        return Ok(ActionResult::content(not_available(index)));
    };
    // `event_result(timeout=3.0)`: a bare TimeoutError past 3 s.
    let data = match tokio::time::timeout(
        Duration::from_secs(3),
        with_event_timeout(
            "GetDropdownOptionsEvent",
            "DefaultActionWatchdog.on_GetDropdownOptionsEvent",
            15.0,
            on_get_dropdown_options(ctx, &node),
        ),
    )
    .await
    {
        Ok(r) => r?,
        Err(_) => return Err(BuError::timeout("")),
    };
    if data.is_empty() {
        return Err(BuError::value("Failed to get dropdown options - no data returned"));
    }
    Ok(ActionResult {
        extracted_content: data.get("short_term_memory").map(py_str),
        long_term_memory: data.get("long_term_memory").map(py_str),
        ..Default::default()
    })
}

fn format_options(options: &[Value]) -> BuResult<Vec<String>> {
    let mut out = Vec::new();
    for opt in options {
        let text = opt.get("text").ok_or_else(|| BuError::py("KeyError", "'text'"))?;
        let idx = opt.get("index").ok_or_else(|| BuError::py("KeyError", "'index'"))?;
        let value = opt.get("value").ok_or_else(|| BuError::py("KeyError", "'value'"))?;
        let status = if opt.get("selected").is_some_and(truthy) { " (selected)" } else { "" };
        out.push(format!("{}: text={}, value={}{status}", py_str(idx), py_json(text), py_json(value)));
    }
    Ok(out)
}

/// browser-use: DefaultActionWatchdog.on_GetDropdownOptionsEvent
pub async fn on_get_dropdown_options(ctx: &ActionCtx, node: &EnhancedNode) -> BuResult<StrDict> {
    let idx = selector_index(ctx, node);
    let r = get_dropdown_options_inner(ctx, node, idx).await;
    match r {
        Ok(d) => Ok(d),
        Err(e @ BuError::Browser { .. }) => Err(e),
        Err(e) if e.is_timeout() => {
            let msg = format!("Failed to get dropdown options for index {idx} due to timeout.");
            Err(BuError::browser_ltm(msg.clone(), msg))
        }
        Err(e) => Err(BuError::browser_ltm(
            format!("Failed to get dropdown options: {}", e.message()),
            format!("Failed to get dropdown options for index {idx}."),
        )),
    }
}

async fn resolve_object(s: &CdpSession, node: &EnhancedNode) -> BuResult<String> {
    match s.resolve_node(node.backend_node_id).await {
        Ok(Some(oid)) => Ok(oid),
        Ok(None) => Err(BuError::value(
            "Failed to resolve node to object: Could not get object ID from resolved node",
        )),
        Err(e) => Err(BuError::value(format!("Failed to resolve node to object: {e}"))),
    }
}

async fn get_dropdown_options_inner(ctx: &ActionCtx, node: &EnhancedNode, idx: i64) -> BuResult<StrDict> {
    let s = session_for_node(ctx, node).await?;
    let oid = resolve_object(&s, node).await?;
    let combobox = s.call_value(&oid, js::COMBOBOX_CHECK, &[]).await?;
    if combobox.get("isCombobox").is_some_and(truthy) {
        return aria_combobox_options(&s, &oid, &combobox, idx, node.backend_node_id).await;
    }
    let data = s.call_value(&oid, js::DROPDOWN_OPTIONS, &[]).await?;
    if let Some(err) = data.get("error").filter(|e| truthy(e)) {
        let m = py_str(err);
        return Err(BuError::browser_ltm(m.clone(), m));
    }
    let options = data.get("options").and_then(Value::as_array).cloned().unwrap_or_default();
    if options.is_empty() {
        let msg = format!("No options found in dropdown at index {idx}");
        return Ok(dict(&[
            ("error", msg.clone()),
            ("short_term_memory", msg.clone()),
            ("long_term_memory", msg),
            ("backend_node_id", node.backend_node_id.to_string()),
            ("selector_index", idx.to_string()),
        ]));
    }
    let formatted = format_options(&options)?;
    let dropdown_type = get_str(&data, "type").unwrap_or_else(|| "select".into());
    let element_info = format!(
        "Index: {idx}, Type: {dropdown_type}, ID: {}, Name: {}",
        get_str(&data, "id").unwrap_or_else(|| "none".into()),
        get_str(&data, "name").unwrap_or_else(|| "none".into())
    );
    let source = get_str(&data, "source").unwrap_or_else(|| "unknown".into());
    let mut msg = if source == "target" {
        format!("Found {dropdown_type} dropdown ({element_info}):\n{}", formatted.join("\n"))
    } else {
        format!("Found {dropdown_type} dropdown in {source} ({element_info}):\n{}", formatted.join("\n"))
    };
    msg.push_str(&format!(
        "\n\nUse the exact text or value string (without quotes) in select_dropdown(index={idx}, text=...)"
    ));
    Ok(dict(&[
        ("type", dropdown_type),
        ("options", py_json(&Value::Array(options))),
        ("element_info", element_info),
        ("source", source),
        ("formatted_options", formatted.join("\n")),
        ("message", msg.clone()),
        ("short_term_memory", msg),
        ("long_term_memory", format!("Got dropdown options for index {idx}")),
        ("backend_node_id", node.backend_node_id.to_string()),
        ("selector_index", idx.to_string()),
    ]))
}

/// browser-use: DefaultActionWatchdog._handle_aria_combobox_options
async fn aria_combobox_options(
    s: &CdpSession,
    oid: &str,
    info: &Value,
    idx: i64,
    backend: i64,
) -> BuResult<StrDict> {
    let controls = info.get("ariaControls").cloned().unwrap_or(Value::Null);
    let was_expanded = info.get("isExpanded").is_some_and(truthy);
    if !was_expanded {
        s.call_on(oid, js::EXPAND_DROPDOWN, &[], true).await?;
    }
    let mut data = s.call_value(oid, js::EXTRACT_OPTIONS, std::slice::from_ref(&controls)).await?;
    // Its options may still be on their way: until there are several and no
    // more come. One alone may be a word that they are loading.
    let until = tokio::time::Instant::now() + Duration::from_millis(500);
    while !was_expanded && tokio::time::Instant::now() < until {
        tokio::time::sleep(Duration::from_millis(50)).await;
        let now = s.call_value(oid, js::EXTRACT_OPTIONS, std::slice::from_ref(&controls)).await?;
        let rest = now == data && now.get("options").and_then(Value::as_array).is_some_and(|o| o.len() > 1);
        data = now;
        if rest {
            break;
        }
    }
    if !was_expanded {
        s.call_on(oid, js::COLLAPSE_DROPDOWN, &[], true).await?;
    }
    let controls_s = py_str(&controls);
    if let Some(err) = data.get("error").filter(|e| truthy(e)) {
        let m = py_str(err);
        return Err(BuError::browser_ltm(m.clone(), m));
    }
    let options = data.get("options").and_then(Value::as_array).cloned().unwrap_or_default();
    if options.is_empty() {
        let msg = format!("No options found in ARIA combobox at index {idx} (listbox: {controls_s})");
        return Ok(dict(&[
            ("error", msg.clone()),
            ("short_term_memory", msg.clone()),
            ("long_term_memory", msg),
            ("backend_node_id", backend.to_string()),
            ("selector_index", idx.to_string()),
        ]));
    }
    let formatted = format_options(&options)?;
    let dropdown_type = get_str(&data, "type").unwrap_or_else(|| "aria-combobox".into());
    let element_info = format!(
        "Index: {idx}, Type: {dropdown_type}, ID: {}, Name: {}",
        get_str(&data, "id").unwrap_or_else(|| "none".into()),
        get_str(&data, "name").unwrap_or_else(|| "none".into())
    );
    let mut msg = format!("Found {dropdown_type} dropdown ({element_info}):\n{}", formatted.join("\n"));
    msg.push_str(&format!(
        "\n\nUse the exact text or value string (without quotes) in select_dropdown(index={idx}, text=...)"
    ));
    Ok(dict(&[
        ("type", dropdown_type),
        ("options", py_json(&Value::Array(options))),
        ("element_info", element_info),
        ("source", format!("aria-controls \u{2192} {controls_s}")),
        ("formatted_options", formatted.join("\n")),
        ("message", msg.clone()),
        ("short_term_memory", msg),
        ("long_term_memory", format!("Got dropdown options for ARIA combobox at index {idx}")),
        ("backend_node_id", backend.to_string()),
        ("selector_index", idx.to_string()),
    ]))
}

/// browser-use: Tools.select_dropdown
async fn select_dropdown(ctx: &ActionCtx, p: Map<String, Value>) -> BuResult<ActionResult> {
    let index = p["index"].as_i64().unwrap_or(0);
    let text = p["text"].as_str().unwrap_or_default().to_string();
    let Some(node) = element_by_index(ctx, index) else {
        return Ok(ActionResult::content(not_available(index)));
    };
    let data = with_event_timeout(
        "SelectDropdownOptionEvent",
        "DefaultActionWatchdog.on_SelectDropdownOptionEvent",
        8.0,
        on_select_dropdown_option(ctx, &node, &text),
    )
    .await?;
    if data.is_empty() {
        return Err(BuError::value("Failed to select dropdown option - no data returned"));
    }
    if data.get("success").and_then(Value::as_str) == Some("true") {
        let msg = data.get("message").map(py_str).unwrap_or_else(|| format!("Selected option: {text}"));
        return Ok(ActionResult {
            extracted_content: Some(msg),
            long_term_memory: Some(format!("Selected dropdown option '{text}' at index {index}")),
            ..Default::default()
        });
    }
    if let (Some(stm), Some(ltm)) = (data.get("short_term_memory"), data.get("long_term_memory")) {
        return Ok(ActionResult {
            extracted_content: Some(py_str(stm)),
            long_term_memory: Some(py_str(ltm)),
            ..Default::default()
        });
    }
    Ok(ActionResult {
        error: Some(data.get("error").map(py_str).unwrap_or_else(|| format!("Failed to select option: {text}"))),
        ..Default::default()
    })
}

/// `dict.get(k, default)` on a JS result that Python treats as a dict
/// (`None` raises AttributeError).
fn as_dict(v: Value) -> BuResult<Value> {
    match v {
        Value::Object(_) => Ok(v),
        Value::Null => Err(BuError::py("AttributeError", "'NoneType' object has no attribute 'get'")),
        other => Err(BuError::py(
            "AttributeError",
            format!("'{}' object has no attribute 'get'", py_type_name(&other)),
        )),
    }
}

fn py_type_name(v: &Value) -> &'static str {
    match v {
        Value::Null => "NoneType",
        Value::Bool(_) => "bool",
        Value::Number(n) if n.is_f64() => "float",
        Value::Number(_) => "int",
        Value::String(_) => "str",
        Value::Array(_) => "list",
        Value::Object(_) => "dict",
    }
}

/// browser-use: DefaultActionWatchdog.on_SelectDropdownOptionEvent
pub async fn on_select_dropdown_option(ctx: &ActionCtx, node: &EnhancedNode, text: &str) -> BuResult<StrDict> {
    let idx = selector_index(ctx, node);
    let r: BuResult<StrDict> = async {
        let s = session_for_node(ctx, node).await?;
        let oid = resolve_object(&s, node).await?;
        crate::cursor::approach_node(ctx, &s, node.backend_node_id).await;
        select_inner(&s, &oid, node, idx, text)
            .await
            .map_err(|e| BuError::value(format!("Failed to select dropdown option: {}", e.message())))
    }
    .await;
    r.map_err(|e| {
        BuError::value(format!(
            "Failed to select dropdown option \"{text}\" for element {idx}: {}",
            e.message()
        ))
    })
}

async fn select_inner(s: &CdpSession, oid: &str, node: &EnhancedNode, idx: i64, text: &str) -> BuResult<StrDict> {
    let backend = node.backend_node_id.to_string();
    // An entry of a menu is pressed; one of a list is only chosen.
    if node.tag != "select" {
        crate::input::press::named(&s.cdp, text).map_err(BuError::exception)?;
    }
    let mut result = as_dict(s.call_value(oid, js::SELECT_OPTION, &[json!(text)]).await?)?;
    if !result.get("success").is_some_and(truthy) {
        let available = result.get("availableOptions").and_then(Value::as_array).cloned().unwrap_or_default();
        let all_empty = !available.is_empty()
            && available.iter().all(|o| match o {
                Value::Object(_) => {
                    let t = o.get("text").map(py_str).unwrap_or_default();
                    let v = o.get("value").map(py_str).unwrap_or_default();
                    py_strip(&t).is_empty() && py_strip(&v).is_empty()
                }
                other => py_strip(&py_str(other)).is_empty(),
            });
        if all_empty {
            let _ = s
                .send(
                    "Runtime.callFunctionOn",
                    json!({"functionDeclaration": "function() { this.focus(); }", "objectId": oid}),
                )
                .await;
            // Filled in once it has the focus.
            let until = tokio::time::Instant::now() + Duration::from_secs(1);
            loop {
                tokio::time::sleep(Duration::from_millis(50)).await;
                result = as_dict(s.call_value(oid, js::SELECT_OPTION, &[json!(text)]).await?)?;
                if result.get("success").is_some_and(truthy) || tokio::time::Instant::now() >= until {
                    break;
                }
            }
        }
    }
    if result.get("selectionReverted").is_some_and(truthy) {
        let option_index = result.pointer("/targetOption/index").cloned().unwrap_or(json!(0));
        let fb = as_dict(s.call_value(oid, js::CLICK_FALLBACK, &[option_index]).await?)?;
        if fb.get("success").is_some_and(truthy) {
            let msg = fb.get("message").map(py_str).unwrap_or_else(|| format!("Selected option via click: {text}"));
            return Ok(dict(&[
                ("success", "true".into()),
                ("message", msg),
                ("value", fb.get("value").map(py_str).unwrap_or_else(|| text.to_string())),
                ("backend_node_id", backend),
                ("selector_index", idx.to_string()),
            ]));
        }
    }
    if result.get("success").is_some_and(truthy) {
        let msg = result.get("message").map(py_str).unwrap_or_else(|| format!("Selected option: {text}"));
        return Ok(dict(&[
            ("success", "true".into()),
            ("message", msg),
            ("value", result.get("value").map(py_str).unwrap_or_else(|| text.to_string())),
            ("backend_node_id", backend),
            ("selector_index", idx.to_string()),
        ]));
    }
    let error = result.get("error").map(py_str).unwrap_or_else(|| format!("Failed to select option: {text}"));
    let available = result.get("availableOptions").and_then(Value::as_array).cloned().unwrap_or_default();
    if !available.is_empty() {
        let mut lines = Vec::new();
        for o in &available {
            match o {
                Value::Object(_) => {
                    let t = o.get("text").map(py_str).unwrap_or_default();
                    let v = o.get("value").map(py_str).unwrap_or_default();
                    let (t, v) = (py_strip(&t), py_strip(&v));
                    if !t.is_empty() {
                        lines.push(format!("- {t}"));
                    } else if !v.is_empty() {
                        lines.push(format!("- {v}"));
                    }
                }
                Value::String(st) => lines.push(format!("- {st}")),
                _ => {}
            }
        }
        if !lines.is_empty() {
            return Ok(dict(&[
                ("success", "false".into()),
                ("error", error),
                ("short_term_memory", format!("Available dropdown options  are:\n{}", lines.join("\n"))),
                (
                    "long_term_memory",
                    format!("Couldn't select the dropdown option as '{text}' is not one of the available options."),
                ),
                ("backend_node_id", backend),
                ("selector_index", idx.to_string()),
            ]));
        }
    }
    Ok(dict(&[
        ("success", "false".into()),
        ("error", error),
        ("backend_node_id", backend),
        ("selector_index", idx.to_string()),
    ]))
}
