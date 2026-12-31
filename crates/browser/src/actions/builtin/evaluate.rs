//! browser-use's built-in `evaluate`. The contract overrides it in place
//! (same slot, error reporting only); the shared pieces are public here.

use super::{bu_action, spec};
use crate::actions::common::{focused_session, BuError, BuResult};
use crate::actions::model::{Field, ParamModel, Ty};
use crate::pyfmt::{py_float_str, py_str};
use crate::traits::{ActionCtx, ActionResult, ParamKind, ParamSpec};
use regex::Regex;
use serde_json::{json, Map, Value};
use std::sync::OnceLock;

const DESCRIPTION: &str = "Execute browser JavaScript. Best practice: wrap in IIFE (function(){...})() with try-catch for safety. Use ONLY browser APIs (document, window, DOM). NO Node.js APIs (fs, require, process). Example: (function(){try{const el=document.querySelector('#id');return el?el.value:'not found'}catch(e){return 'Error: '+e.message}})() Avoid comments. Use for hover, drag, zoom, custom selectors, extract/filter links, or analysing page structure. IMPORTANT: Shadow DOM elements with [index] markers can be clicked directly with click(index) \u{2014} do NOT use evaluate() to click them. Only use evaluate for shadow DOM elements that are NOT indexed. Limit output size.";

const PARAMS: &[ParamSpec] = &[spec("code", ParamKind::Str, false, None, "")];

/// browser-use: evaluate_Params (Type 2)
pub fn model() -> ParamModel {
    ParamModel::type2("evaluate", vec![Field::required("code", Ty::Str)])
}

bu_action!(Evaluate, "evaluate", DESCRIPTION, PARAMS, true, evaluate);

fn re(cell: &'static OnceLock<Regex>, pat: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pat).expect("valid regex"))
}

/// browser-use: Tools._validate_and_fix_javascript
pub fn validate_and_fix_javascript(code: &str) -> String {
    static R1: OnceLock<Regex> = OnceLock::new();
    static R2: OnceLock<Regex> = OnceLock::new();
    static R3: OnceLock<Regex> = OnceLock::new();
    static R4: OnceLock<Regex> = OnceLock::new();
    static R5: OnceLock<Regex> = OnceLock::new();
    static R6: OnceLock<Regex> = OnceLock::new();
    static R7: OnceLock<Regex> = OnceLock::new();
    let s = re(&R1, r#"\\""#).replace_all(code, "\"");
    let s = re(&R2, r"\\\\([dDsSwWbBnrtfv])").replace_all(&s, r"\$1");
    let s = re(&R3, r"\\\\([.*+?^$\{\}()|\[\]])").replace_all(&s, r"\$1");
    let s = re(&R4, r#"document\.evaluate\s*\(\s*"([^"]*)"\s*,"#).replace_all(&s, "document.evaluate(`$1`,");
    let s = re(&R5, r#"(querySelector(?:All)?)\s*\(\s*"([^"]*)"\s*\)"#).replace_all(&s, "$1(`$2`)");
    let s = re(&R6, r#"\.closest\s*\(\s*"([^"]*)"\s*\)"#).replace_all(&s, ".closest(`$1`)");
    let s = re(&R7, r#"\.matches\s*\(\s*"([^"]*)"\s*\)"#).replace_all(&s, ".matches(`$1`)");
    s.into_owned()
}

/// `json.dumps(v, ensure_ascii=False)`.
pub fn py_json_unicode(v: &Value) -> String {
    match v {
        Value::Null => "null".into(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) if n.is_f64() => py_float_str(n.as_f64().unwrap_or(0.0)),
        Value::Number(n) => n.to_string(),
        Value::String(s) => serde_json::to_string(s).unwrap_or_default(),
        Value::Array(a) => format!("[{}]", a.iter().map(py_json_unicode).collect::<Vec<_>>().join(", ")),
        Value::Object(o) => format!(
            "{{{}}}",
            o.iter()
                .map(|(k, v)| format!("{}: {}", serde_json::to_string(k).unwrap_or_default(), py_json_unicode(v)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

/// The success-path text of an evaluate result:
/// `(extracted_content, long_term_memory, metadata)`.
pub fn format_evaluate_value(result_data: &Value) -> (String, String, Option<Value>) {
    let mut text = match result_data.get("value") {
        None => "undefined".to_string(),
        Some(Value::Null) => "None".to_string(),
        Some(v @ (Value::Object(_) | Value::Array(_))) => py_json_unicode(v),
        Some(v) => py_str(v),
    };
    static IMG: OnceLock<Regex> = OnceLock::new();
    let img = re(&IMG, r"(data:image/[^;]+;base64,[A-Za-z0-9+/=]+)");
    let found: Vec<String> = img.find_iter(&text).map(|m| m.as_str().to_string()).collect();
    let mut metadata = None;
    if !found.is_empty() {
        for f in &found {
            text = text.replace(f.as_str(), "[Image]");
        }
        metadata = Some(json!({"images": found}));
    }
    if text.chars().count() > 20000 {
        text = text.chars().take(19950).collect::<String>() + "\n... [Truncated after 20000 characters]";
    }
    let n = text.chars().count();
    let memory = if n < 10000 {
        text.clone()
    } else {
        format!("JavaScript executed successfully, result length: {n} characters.")
    };
    (text, memory, metadata)
}

/// browser-use: Tools.evaluate (built-in)
async fn evaluate(ctx: &ActionCtx, p: Map<String, Value>) -> BuResult<ActionResult> {
    let code = p["code"].as_str().unwrap_or_default().to_string();
    let (_, s) = focused_session(ctx).await?;
    let r: BuResult<ActionResult> = async {
        let validated = validate_and_fix_javascript(&code);
        crate::input::press::script(&ctx.instance, &s.session_id, &validated).await.map_err(BuError::exception)?;
        let r = s
            .send(
                "Runtime.evaluate",
                json!({"expression": validated, "returnByValue": true, "awaitPromise": true}),
            )
            .await?;
        if let Some(ex) = r.get("exceptionDetails").filter(|e| crate::pyfmt::truthy(e)) {
            let error_msg = format!(
                "JavaScript execution error: {}",
                ex.get("text").map(py_str).unwrap_or_else(|| "Unknown error".into())
            );
            let short: String = validated.chars().take(500).collect();
            let more = if validated.chars().count() > 500 { "..." } else { "" };
            return Ok(ActionResult {
                error: Some(format!(
                    "JavaScript Execution Failed:\n{error_msg}\n\nValidated Code (after quote fixing):\n{short}{more}\n"
                )),
                ..Default::default()
            });
        }
        let data = r.get("result").cloned().unwrap_or(json!({}));
        if data.get("wasThrown").is_some_and(crate::pyfmt::truthy) {
            return Ok(ActionResult {
                error: Some(format!("JavaScript code: {code} execution failed (wasThrown=true)")),
                ..Default::default()
            });
        }
        let (text, memory, metadata) = format_evaluate_value(&data);
        Ok(ActionResult {
            extracted_content: Some(text),
            long_term_memory: Some(memory),
            metadata,
            ..Default::default()
        })
    }
    .await;
    match r {
        Ok(r) => Ok(r),
        Err(e) => {
            let ty = match &e {
                BuError::Browser { .. } => "BrowserError".to_string(),
                BuError::Py { type_name, .. } => type_name.clone(),
            };
            Ok(ActionResult {
                error: Some(format!("Failed to execute JavaScript: {ty}: {}", e.message())),
                ..Default::default()
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn javascript_fixups() {
        assert_eq!(validate_and_fix_javascript(r#"a = \"x\""#), r#"a = "x""#);
        assert_eq!(validate_and_fix_javascript(r"/\\d+/"), r"/\d+/");
        assert_eq!(validate_and_fix_javascript(r"/\\./"), r"/\./");
        assert_eq!(
            validate_and_fix_javascript(r#"document.querySelector("a[href='x']")"#),
            "document.querySelector(`a[href='x']`)"
        );
        assert_eq!(
            validate_and_fix_javascript(r#"document.evaluate( "//a" , document"#),
            "document.evaluate(`//a`, document"
        );
        assert_eq!(validate_and_fix_javascript(r#"el.closest("div")"#), "el.closest(`div`)");
    }

    #[test]
    fn values_like_python() {
        assert_eq!(format_evaluate_value(&json!({})).0, "undefined");
        assert_eq!(format_evaluate_value(&json!({"value": null})).0, "None");
        assert_eq!(format_evaluate_value(&json!({"value": true})).0, "True");
        assert_eq!(format_evaluate_value(&json!({"value": 1.0})).0, "1.0");
        assert_eq!(format_evaluate_value(&json!({"value": {"a": [1, "é"]}})).0, "{\"a\": [1, \"é\"]}");
        let (t, _, m) = format_evaluate_value(&json!({"value": "x data:image/png;base64,AAAA y"}));
        assert_eq!(t, "x [Image] y");
        assert_eq!(m, Some(json!({"images": ["data:image/png;base64,AAAA"]})));
    }
}
