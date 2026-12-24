//! Text tool-call mode (`calls.mode = "text"`): for serving stacks whose
//! native tool parser misses a model's format (the ledger notices when most
//! calls arrive written as text). The tools are described in the system
//! prompt, calls are read from the reply by `textcalls`, and past calls and
//! results are replayed as the same text, so the model sees one consistent
//! format.

use crate::provider::ToolDef;
use serde_json::Value;

/// The tool catalog appended to the system prompt in text mode.
pub fn catalog(tools: &[ToolDef]) -> String {
    let mut out = String::from(
        "\n# Tool calls\nCall a tool by writing exactly this, and nothing after it until the result arrives:\n<tool_call>\n{\"name\": \"ToolName\", \"arguments\": {\"param\": \"value\"}}\n</tool_call>\nSeveral independent calls may follow one another. Tools (required parameters first, optional ones marked ?):\n",
    );
    for tool in tools {
        let props = tool.input_schema.get("properties").and_then(Value::as_object);
        let required: Vec<&str> = tool
            .input_schema
            .get("required")
            .and_then(Value::as_array)
            .map(|r| r.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        let mut params: Vec<String> = Vec::new();
        if let Some(props) = props {
            let mut keys: Vec<&String> = props.keys().collect();
            keys.sort_by_key(|k| (!required.contains(&k.as_str()), k.as_str()));
            for key in keys {
                let kind = props[key.as_str()].get("type").and_then(Value::as_str).unwrap_or("any");
                let optional = if required.contains(&key.as_str()) { "" } else { "?" };
                params.push(format!("{key}{optional}: {kind}"));
            }
        }
        out.push_str(&format!("- {}({}): {}\n", tool.name, params.join(", "), super::tier::first_sentence(&tool.description)));
    }
    out
}

/// A past call as the text the model writes.
pub fn call_text(name: &str, input: &Value) -> String {
    let call = serde_json::json!({"name": name, "arguments": input});
    format!("<tool_call>\n{call}\n</tool_call>")
}

/// A tool result as the text the model reads.
pub fn result_text(name: Option<&str>, content: &str, is_error: bool) -> String {
    let name = name.map(|n| format!(" name=\"{n}\"")).unwrap_or_default();
    let error = if is_error { " error=\"true\"" } else { "" };
    format!("<tool_result{name}{error}>\n{content}\n</tool_result>")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_catalog_round_trips_through_textcalls() {
        let tools = vec![ToolDef::new(
            "Bash",
            "Run a shell command. Long description follows.",
            json!({"type": "object", "properties": {"command": {"type": "string"}, "timeout": {"type": "integer"}}, "required": ["command"]}),
        )];
        let catalog = catalog(&tools);
        assert!(catalog.contains("- Bash(command: string, timeout?: integer): Run a shell command."), "{catalog}");
        let written = call_text("Bash", &json!({"command": "ls"}));
        let (_, calls) = crate::textcalls::extract(&written, &tools).unwrap();
        assert_eq!(calls[0].input, json!({"command": "ls"}));
        assert!(result_text(Some("Bash"), "ok", true).starts_with("<tool_result name=\"Bash\" error=\"true\">"));
    }
}
