//! What an agent says it expects of a step, beside what came.
//!
//! By the time a result is read, the thought that led to the call may be far
//! away, and whatever came looks as if it had been meant to. A call that acts
//! or checks can therefore carry one sentence on what it should show. Which
//! step is worth one, and whether the result fits, is for the agent to judge:
//! nothing is compared here, asked or held up.
//!
//! The call in the history stays as the model wrote it, and the sentence is
//! put above the result when the history is sent ([`beside`]). What runs, and
//! what rules, hooks and the person see, is the call without it
//! ([`without`]), and a kept result is what came and nothing else: the
//! agent's own words are no finding.
//!
//! Not measured yet: only with `MECCHA_TRY_REMARK=expect`
//! ([`crate::again::left_out`]).

use crate::provider::{Block, Message, ToolDef};
use serde_json::{json, Value};
use std::borrow::Cow;
use std::collections::HashMap;

const FIELD: &str = "expect";

fn takes(tool: &str) -> bool {
    matches!(tool, "Bash" | "Browser" | "Computer" | "Script")
}

/// Whether agents are offered it. A test says so for its own agent.
pub fn on() -> bool {
    !cfg!(test) && !crate::again::left_out(FIELD)
}

/// Add the field to a tool that has it.
pub fn offer(def: &mut ToolDef) {
    if !takes(&def.name) {
        return;
    }
    if let Some(fields) = def.input_schema.get_mut("properties").and_then(Value::as_object_mut) {
        fields.insert(FIELD.into(), json!({"type": "string", "description": "What you expect to see, where a surprise would change what you do next. It stands above the result."}));
    }
}

/// The call itself.
pub fn without<'a>(tool: &str, input: &'a Value) -> Cow<'a, Value> {
    if !takes(tool) || input.get(FIELD).is_none() {
        return Cow::Borrowed(input);
    }
    let mut input = input.clone();
    if let Some(fields) = input.as_object_mut() {
        // The others keep their order.
        fields.shift_remove(FIELD);
    }
    Cow::Owned(input)
}

/// Put what was expected above each result, in messages about to be sent.
pub fn beside(messages: &mut [Message]) {
    let mut expected: HashMap<String, String> = HashMap::new();
    for block in messages.iter_mut().flat_map(|m| &mut m.content) {
        match block {
            Block::ToolUse { id, name, input } if takes(name) => {
                let said = input.get(FIELD).and_then(Value::as_str).unwrap_or("").split_whitespace().collect::<Vec<_>>().join(" ");
                if !said.is_empty() {
                    expected.insert(id.clone(), said);
                }
            }
            Block::ToolResult { tool_use_id, content, .. } => {
                if let Some(said) = expected.remove(tool_use_id.as_str()) {
                    *content = format!("[You expected: {said}]\n{content}");
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_tools_that_act_or_check_have_it_and_the_rest_of_them_stays() {
        let all = crate::tools::builtin_tool_defs();
        assert!(all.iter().filter(|d| takes(&d.name)).all(|d| d.input_schema["properties"].get(FIELD).is_none()), "off: as they were");
        let mut changed = Vec::new();
        for was in all {
            let mut def = was.clone();
            offer(&mut def);
            if def.input_schema != was.input_schema {
                changed.push(def.name.clone());
                def.input_schema["properties"].as_object_mut().unwrap().shift_remove(FIELD);
            }
            assert_eq!((def.description, def.input_schema.to_string()), (was.description, was.input_schema.to_string()));
        }
        changed.sort();
        assert_eq!(changed, ["Bash", "Browser", "Computer", "Script"]);
    }

    #[test]
    fn the_call_without_it_is_the_same_call() {
        let plain = json!({"command": "make", "timeout": 5000, "description": "build"});
        let with = json!({"command": "make", "expect": "no error", "timeout": 5000, "description": "build"});
        assert_eq!(without("Bash", &with).to_string(), plain.to_string());
        assert!(matches!(without("Bash", &plain), Cow::Borrowed(_)));
        // A field of that name elsewhere is that tool's own.
        assert_eq!(without("mcp__tests__run", &with).as_ref(), &with);
    }
}
