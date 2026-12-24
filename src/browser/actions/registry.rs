//! `Registry` in browser-use registration order: `exclude(["extract"])`,
//! `override(name, action)` keeping the slot, `execute_action(name, params)`
//! with browser-use's validation and error text,
//! `action_docs()`, Type-1/Type-2 param models.
//!
//! Error contract for [`Action::run`] implementations: return the Python
//! exception the action function would raise, as `ActionError{type_name,
//! message}` (`ValueError`, `TimeoutError`, `RuntimeError`, ...).
//! browser-use's `BrowserError` *with* `long_term_memory` is re-raised
//! unchanged by `execute_action`; return it with type name
//! [`BROWSER_ERROR_LTM`] (it is reported as `BrowserError`). Any other type,
//! including a plain `BrowserError` (the core's `From<BrowserError>`), is wrapped
//! like browser-use wraps it: `RuntimeError: Error executing action {name}: {e}`.

use super::builtin;
use super::model::ParamModel;
use crate::browser::pyfmt::py_repr;
use crate::browser::traits::{Action, ActionCtx, ActionError, ActionResult};
use indexmap::IndexMap;
use serde_json::{json, Map, Value};
use std::sync::Arc;

/// The `ActionError::type_name` of a browser-use `BrowserError` raised with
/// `long_term_memory` set: `execute_action` re-raises it as
/// `BrowserError: {message}` instead of wrapping it.
pub const BROWSER_ERROR_LTM: &str = "BrowserError(long_term_memory)";

/// browser-use: browser_use RegisteredAction
#[derive(Clone)]
pub struct RegisteredAction {
    pub name: String,
    pub description: String,
    pub action: Arc<dyn Action>,
    pub param_model: ParamModel,
    pub terminates_sequence: bool,
}

impl RegisteredAction {
    /// browser-use: RegisteredAction.prompt_description
    pub fn prompt_description(&self) -> String {
        let params = self.param_model.prompt_params();
        if params.is_empty() {
            format!("{}: {}", self.name, self.description)
        } else {
            format!("{}: {}. ({})", self.name, self.description, params.join(", "))
        }
    }
}

/// browser-use: browser_use Registry
#[derive(Clone, Default)]
pub struct Registry {
    actions: IndexMap<String, RegisteredAction>,
    exclude_actions: Vec<String>,
}

impl Registry {
    /// browser-use: Registry.__init__(exclude_actions)
    pub fn new(exclude_actions: &[&str]) -> Registry {
        Registry {
            actions: IndexMap::new(),
            exclude_actions: exclude_actions.iter().map(|s| s.to_string()).collect(),
        }
    }

    /// browser-use: Tools(exclude_actions=...) — every built-in, in registration order.
    pub fn browser_use(exclude_actions: &[&str]) -> Registry {
        let mut r = Registry::new(exclude_actions);
        for (action, model) in builtin::browser_use_actions() {
            r.register_with_model(action, model);
        }
        r
    }

    /// The contract's engine registry before its custom actions:
    /// `Tools(exclude_actions=['extract'])`.
    pub fn browser_engine() -> Registry {
        Registry::browser_use(&["extract"])
    }

    /// browser-use: Registry.action decorator with a Type-2 model built from the
    /// function signature (`{name}_Params`, extra forbidden).
    pub fn register(&mut self, action: Arc<dyn Action>) {
        let model = ParamModel::from_specs(action.name(), action.params());
        self.register_with_model(action, model);
    }

    /// browser-use: Registry.action decorator with an explicit `param_model`.
    /// Excluded names are skipped; a known name replaces its slot in place.
    pub fn register_with_model(&mut self, action: Arc<dyn Action>, model: ParamModel) {
        let name = action.name().to_string();
        if self.exclude_actions.contains(&name) {
            return;
        }
        let ra = RegisteredAction {
            name: name.clone(),
            description: action.description().to_string(),
            terminates_sequence: action.terminates_sequence(),
            action,
            param_model: model,
        };
        // IndexMap::insert keeps the original position of an existing key.
        self.actions.insert(name, ra);
    }

    /// browser-use: Tools.exclude_action
    pub fn exclude_action(&mut self, name: &str) {
        self.exclude_actions.push(name.to_string());
        self.actions.shift_remove(name);
    }

    pub fn get(&self, name: &str) -> Option<&RegisteredAction> {
        self.actions.get(name)
    }

    /// Registration order (`registry.actions.keys()`).
    pub fn names(&self) -> Vec<String> {
        self.actions.keys().cloned().collect()
    }

    /// `sorted(registry.actions.keys())` (`/start` `actions`).
    pub fn sorted_names(&self) -> Vec<String> {
        let mut v = self.names();
        v.sort();
        v
    }

    pub fn actions(&self) -> impl Iterator<Item = &RegisteredAction> {
        self.actions.values()
    }

    /// `/start` `action_docs`:
    /// `{name: {'description': description.strip(), 'params': [fields]}}`
    /// in registration order.
    pub fn action_docs(&self) -> Map<String, Value> {
        self.actions
            .values()
            .map(|a| {
                (
                    a.name.clone(),
                    json!({
                        "description": py_strip(&a.description),
                        "params": a.param_model.field_names(),
                    }),
                )
            })
            .collect()
    }

    /// browser-use: _coerce_params(name, params) — top-level exact floats for
    /// fields typed `int` (and not `float`) become `int(round(v))`, ties to
    /// even. Unknown actions pass through unchanged.
    pub fn coerce_params(&self, name: &str, params: &Map<String, Value>) -> Map<String, Value> {
        let Some(a) = self.actions.get(name) else {
            return params.clone();
        };
        let mut out = params.clone();
        for (key, value) in params {
            let Some(x) = value.as_number().filter(|n| n.is_f64()).and_then(|n| n.as_f64()) else {
                continue;
            };
            let Some(field) = a.param_model.field(key) else {
                continue;
            };
            if field.ty == super::model::Ty::Int && x.is_finite() {
                out.insert(key.clone(), json!(x.round_ties_even() as i64));
            }
        }
        out
    }

    /// browser-use: Registry.execute_action
    pub async fn execute_action(
        &self,
        action_name: &str,
        params: Map<String, Value>,
        ctx: &ActionCtx,
    ) -> Result<ActionResult, ActionError> {
        let Some(action) = self.actions.get(action_name) else {
            // Raised before the try: escapes as a plain ValueError.
            return Err(ActionError::value(format!("Action {action_name} not found")));
        };
        let validated = match action.param_model.validate(&params) {
            Ok(v) => v,
            Err(e) => {
                let inner = format!(
                    "Invalid parameters {} for action {}: <class 'pydantic_core._pydantic_core.ValidationError'>: {}",
                    py_repr(&Value::Object(params)),
                    action_name,
                    e
                );
                return Err(wrap_error(action_name, ActionError::value(inner)));
            }
        };
        match action.action.run(ctx, validated).await {
            Ok(r) => Ok(r),
            Err(e) => Err(wrap_error(action_name, e)),
        }
    }
}

/// execute_action's `except` ladder.
pub fn wrap_error(action_name: &str, e: ActionError) -> ActionError {
    match e.type_name.as_str() {
        BROWSER_ERROR_LTM => ActionError::new("BrowserError", e.message),
        "ValueError"
            if e.message.contains("requires browser_session but none provided")
                || e.message.contains("requires page_extraction_llm but none provided") =>
        {
            ActionError::runtime(e.message)
        }
        "TimeoutError" => ActionError::runtime(format!(
            "Error executing action {action_name} due to timeout."
        )),
        _ => ActionError::runtime(format!("Error executing action {action_name}: {}", e.message)),
    }
}

/// Python `str.isspace` (Rust's `char::is_whitespace` plus `\x1c`-`\x1f`).
pub fn py_isspace(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// Python `str.strip()`.
pub fn py_strip(s: &str) -> &str {
    s.trim_matches(py_isspace)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser::traits::EchoAction;

    #[test]
    fn registration_order_and_exclude() {
        let r = Registry::browser_engine();
        assert_eq!(
            r.names(),
            [
                "done", "search", "navigate", "go_back", "wait", "click", "input", "upload_file",
                "switch", "close", "search_page", "find_elements", "scroll", "send_keys",
                "find_text", "screenshot", "save_as_pdf", "dropdown_options", "select_dropdown",
                "write_file", "replace_file", "read_file", "evaluate"
            ]
        );
        let full = Registry::browser_use(&[]);
        assert_eq!(full.names()[10], "extract");
    }

    struct Named(&'static str);
    impl Action for Named {
        fn name(&self) -> &'static str {
            self.0
        }
        fn description(&self) -> &'static str {
            "  override  "
        }
        fn params(&self) -> &'static [crate::browser::traits::ParamSpec] {
            &[]
        }
        fn run<'a>(
            &'a self,
            _ctx: &'a ActionCtx,
            _params: Map<String, Value>,
        ) -> futures_util::future::BoxFuture<'a, Result<ActionResult, ActionError>> {
            Box::pin(async { Ok(ActionResult::default()) })
        }
    }

    #[test]
    fn override_keeps_slot_and_docs() {
        let mut r = Registry::browser_engine();
        r.register(Arc::new(Named("screenshot")));
        r.register(Arc::new(EchoAction));
        let names = r.names();
        assert_eq!(names[15], "screenshot");
        assert_eq!(names.last().unwrap(), "echo");
        let docs = r.action_docs();
        assert_eq!(docs["screenshot"]["description"], "override");
        assert_eq!(docs["search"]["description"], "");
        assert_eq!(docs["click"]["params"], json!(["index"]));
        assert_eq!(docs["input"]["params"], json!(["index", "text", "clear"]));
        assert_eq!(r.get("screenshot").unwrap().param_model.title, "screenshot_Params");
        r.exclude_action("screenshot");
        assert!(r.get("screenshot").is_none());
    }

    #[test]
    fn coerce_rounds_half_even_for_int_fields_only() {
        let r = Registry::browser_engine();
        let p = json!({"index": 632.5, "down": true}).as_object().unwrap().clone();
        assert_eq!(r.coerce_params("click", &p)["index"], json!(632));
        let p = json!({"index": 633.5}).as_object().unwrap().clone();
        assert_eq!(r.coerce_params("scroll", &p)["index"], json!(634));
        let p = json!({"pages": 1.5}).as_object().unwrap().clone();
        assert_eq!(r.coerce_params("scroll", &p)["pages"], json!(1.5));
        let p = json!({"x": 1.5}).as_object().unwrap().clone();
        assert_eq!(r.coerce_params("nope", &p)["x"], json!(1.5));
    }

    #[test]
    fn error_ladder() {
        let w = |t: &str, m: &str| wrap_error("click", ActionError::new(t, m)).to_string();
        assert_eq!(w(BROWSER_ERROR_LTM, "x"), "BrowserError: x");
        assert_eq!(w("BrowserError", "x"), "RuntimeError: Error executing action click: x");
        assert_eq!(w("TimeoutError", ""), "RuntimeError: Error executing action click due to timeout.");
        assert_eq!(
            w("ValueError", "Action extract requires page_extraction_llm but none provided."),
            "RuntimeError: Action extract requires page_extraction_llm but none provided."
        );
        assert_eq!(w("KeyError", "'a'"), "RuntimeError: Error executing action click: 'a'");
    }
}
