//! Tool calls a model wrote as text instead of as structured tool calls.
//!
//! Local models (Qwen, Hermes-style fine-tunes, Mistral) sometimes emit their
//! native tool-call markup as plain text when the serving stack's tool parser
//! misses it, e.g.
//!
//! ```text
//! <tool_call>
//! <function=Edit>
//! <parameter=file_path>
//! /tmp/a.py
//! </parameter>
//! </function>
//! </tool_call>
//! ```
//!
//! Left alone, the markup is printed as prose and the call never runs. This
//! module recognizes the common formats, turns them into real calls (argument
//! values typed by the tool's schema), and keeps the markup off screen while
//! it streams.

use crate::provider::ToolDef;
use serde_json::{Map, Value};

/// Markers that start text-form tool-call markup.
const MARKERS: &[&str] = &["<tool_call>", "<function=", "[TOOL_CALLS]"];

/// A tool call recovered from text.
#[derive(Debug, Clone, PartialEq)]
pub struct TextCall {
    pub name: String,
    pub input: Value,
}

/// Split `text` into the prose before any tool-call markup and the calls the
/// markup describes. `None` when the text holds no recognizable call for a
/// known tool (the text is then left as it is).
pub fn extract(text: &str, tools: &[ToolDef]) -> Option<(String, Vec<TextCall>)> {
    let start = first_marker(text)?;
    let markup = &text[start..];
    let mut calls = Vec::new();
    calls.extend(parse_xml_functions(markup, tools));
    if calls.is_empty() {
        calls.extend(parse_json_tool_calls(markup, tools));
    }
    if calls.is_empty() {
        calls.extend(parse_mistral(markup, tools));
    }
    if calls.is_empty() {
        return None;
    }
    Some((text[..start].trim_end().to_string(), calls))
}

fn first_marker(text: &str) -> Option<usize> {
    MARKERS.iter().filter_map(|m| text.find(m)).min()
}

/// `<function=NAME> <parameter=KEY>VALUE</parameter> … </function>` (Qwen3
/// coder), with or without a `<tool_call>` wrapper.
fn parse_xml_functions(markup: &str, tools: &[ToolDef]) -> Vec<TextCall> {
    let mut calls = Vec::new();
    let mut rest = markup;
    while let Some(at) = rest.find("<function=") {
        let after = &rest[at + "<function=".len()..];
        let Some(close) = after.find('>') else { break };
        let name = after[..close].trim().trim_matches('"').to_string();
        let body_start = &after[close + 1..];
        let (body, next) = match body_start.find("</function>") {
            Some(end) => (&body_start[..end], &body_start[end + "</function>".len()..]),
            // A reply cut off before `</function>` still carries its
            // complete parameters.
            None => (body_start, ""),
        };
        let mut args = Map::new();
        let mut params = body;
        while let Some(p) = params.find("<parameter=") {
            let after_p = &params[p + "<parameter=".len()..];
            let Some(gt) = after_p.find('>') else { break };
            let key = after_p[..gt].trim().trim_matches('"').to_string();
            let value_start = &after_p[gt + 1..];
            let (raw, tail) = match value_start.find("</parameter>") {
                Some(end) => (&value_start[..end], &value_start[end + "</parameter>".len()..]),
                None => match value_start.find("<parameter=") {
                    Some(end) => (&value_start[..end], &value_start[end..]),
                    None => (value_start, ""),
                },
            };
            args.insert(key.clone(), typed_value(trim_one_newline(raw), param_type(tools, &name, &key)));
            params = tail;
        }
        if let Some(tool) = find_tool(tools, &name) {
            calls.push(TextCall { name: tool.name.clone(), input: Value::Object(args) });
        }
        rest = next;
    }
    calls
}

/// `<tool_call>{"name": …, "arguments": {…}}</tool_call>` (Hermes / Qwen2.5).
fn parse_json_tool_calls(markup: &str, tools: &[ToolDef]) -> Vec<TextCall> {
    let mut calls = Vec::new();
    let mut rest = markup;
    while let Some(at) = rest.find("<tool_call>") {
        let after = &rest[at + "<tool_call>".len()..];
        let (body, next) = match after.find("</tool_call>") {
            Some(end) => (&after[..end], &after[end + "</tool_call>".len()..]),
            None => (after, ""),
        };
        if let Ok(value) = serde_json::from_str::<Value>(body.trim()) {
            if let Some(call) = call_from_json(&value, tools) {
                calls.push(call);
            }
        }
        rest = next;
    }
    calls
}

/// `[TOOL_CALLS][{"name": …, "arguments": {…}}, …]` (Mistral).
fn parse_mistral(markup: &str, tools: &[ToolDef]) -> Vec<TextCall> {
    let Some(at) = markup.find("[TOOL_CALLS]") else { return Vec::new() };
    let body = markup[at + "[TOOL_CALLS]".len()..].trim();
    let mut stream = serde_json::Deserializer::from_str(body).into_iter::<Value>();
    match stream.next() {
        Some(Ok(Value::Array(items))) => items.iter().filter_map(|v| call_from_json(v, tools)).collect(),
        Some(Ok(value)) => call_from_json(&value, tools).into_iter().collect(),
        _ => Vec::new(),
    }
}

fn call_from_json(value: &Value, tools: &[ToolDef]) -> Option<TextCall> {
    let name = value.get("name")?.as_str()?;
    let tool = find_tool(tools, name)?;
    let args = value
        .get("arguments")
        .or_else(|| value.get("parameters"))
        .or_else(|| value.get("input"))
        .cloned()
        .unwrap_or_else(|| Value::Object(Map::new()));
    // Some models double-encode the arguments as a JSON string.
    let args = match args {
        Value::String(s) => serde_json::from_str(&s).unwrap_or(Value::Object(Map::new())),
        other => other,
    };
    args.is_object().then(|| TextCall { name: tool.name.clone(), input: args })
}

fn find_tool<'a>(tools: &'a [ToolDef], name: &str) -> Option<&'a ToolDef> {
    tools
        .iter()
        .find(|t| t.name == name)
        .or_else(|| tools.iter().find(|t| t.name.eq_ignore_ascii_case(name)))
}

/// The JSON Schema type of a tool parameter, when declared.
fn param_type(tools: &[ToolDef], tool: &str, key: &str) -> Option<String> {
    let schema = find_tool(tools, tool)?.input_schema.get("properties")?.get(key)?;
    match schema.get("type")? {
        Value::String(t) => Some(t.clone()),
        Value::Array(types) => types.iter().filter_map(|t| t.as_str()).find(|t| *t != "null").map(str::to_string),
        _ => None,
    }
}

/// Parameter text as the schema's type. Strings are kept verbatim (file
/// contents must survive byte for byte); other types are parsed as JSON,
/// falling back to the raw string when that fails.
fn typed_value(raw: &str, kind: Option<String>) -> Value {
    match kind.as_deref() {
        Some("string") => Value::String(raw.to_string()),
        Some("boolean") => match raw.trim().to_ascii_lowercase().as_str() {
            "true" => Value::Bool(true),
            "false" => Value::Bool(false),
            _ => Value::String(raw.to_string()),
        },
        Some(_) | None => match serde_json::from_str::<Value>(raw.trim()) {
            Ok(value) if kind.is_some() || !value.is_string() => value,
            _ => Value::String(raw.to_string()),
        },
    }
}

/// Qwen puts each value on its own lines: drop exactly one leading and one
/// trailing newline, keeping any other whitespace (indentation matters).
fn trim_one_newline(raw: &str) -> &str {
    let raw = raw.strip_prefix("\r\n").or_else(|| raw.strip_prefix('\n')).unwrap_or(raw);
    raw.strip_suffix("\r\n").or_else(|| raw.strip_suffix('\n')).unwrap_or(raw)
}

/// Passes streamed text through until tool-call markup begins, then holds
/// everything back. Text that might be the start of a marker (`<tool_c`) is
/// held until it is decided.
#[derive(Default)]
pub struct StreamFilter {
    pending: String,
    suppressing: bool,
}

impl StreamFilter {
    /// Feed a text delta; returns the part that is safe to show now.
    pub fn push(&mut self, delta: &str) -> String {
        if self.suppressing {
            return String::new();
        }
        self.pending.push_str(delta);
        if let Some(at) = first_marker(&self.pending) {
            self.suppressing = true;
            let shown = self.pending[..at].to_string();
            self.pending.clear();
            return shown;
        }
        // Hold back a suffix that could still grow into a marker.
        let hold = MARKERS
            .iter()
            .flat_map(|m| (1..m.len()).rev().map(move |n| &m[..n]))
            .filter(|prefix| self.pending.ends_with(prefix))
            .map(|prefix| prefix.len())
            .max()
            .unwrap_or(0);
        let cut = self.pending.len() - hold;
        let shown = self.pending[..cut].to_string();
        self.pending.drain(..cut);
        shown
    }

    /// End of the reply: release held text when it never became markup.
    pub fn finish(&mut self) -> String {
        let out = if self.suppressing { String::new() } else { std::mem::take(&mut self.pending) };
        *self = Self::default();
        out
    }

    /// Start over (the reply was discarded and is being requested again).
    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tools() -> Vec<ToolDef> {
        vec![
            ToolDef {
                name: "Edit".into(),
                description: String::new(),
                input_schema: json!({"type": "object", "properties": {
                    "file_path": {"type": "string"},
                    "old_string": {"type": "string"},
                    "new_string": {"type": "string"},
                    "replace_all": {"type": "boolean"}
                }}),
            },
            ToolDef {
                name: "Bash".into(),
                description: String::new(),
                input_schema: json!({"type": "object", "properties": {
                    "command": {"type": "string"},
                    "timeout": {"type": "integer"}
                }}),
            },
        ]
    }

    #[test]
    fn qwen_xml_call_is_recovered_with_typed_args_and_verbatim_strings() {
        let text = "I'll fix it.\n\n<tool_call>\n<function=Edit>\n<parameter=file_path>\n/tmp/a.py\n</parameter>\n<parameter=new_string>\nwith x:\n    b = 1\n\n</parameter>\n<parameter=replace_all>\ntrue\n</parameter>\n</function>\n</tool_call>";
        let (prose, calls) = extract(text, &tools()).unwrap();
        assert_eq!(prose, "I'll fix it.");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "Edit");
        assert_eq!(calls[0].input["file_path"], "/tmp/a.py");
        assert_eq!(calls[0].input["new_string"], "with x:\n    b = 1\n");
        assert_eq!(calls[0].input["replace_all"], true);
    }

    #[test]
    fn several_calls_and_a_cut_off_last_one() {
        let text = "<function=Bash>\n<parameter=command>\nls\n</parameter>\n<parameter=timeout>\n5000\n</parameter>\n</function>\n<function=Bash>\n<parameter=command>\npwd\n</parameter>\n";
        let (_, calls) = extract(text, &tools()).unwrap();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].input, json!({"command": "ls", "timeout": 5000}));
        assert_eq!(calls[1].input, json!({"command": "pwd"}));
    }

    #[test]
    fn hermes_json_and_mistral_formats() {
        let hermes = "<tool_call>\n{\"name\": \"Bash\", \"arguments\": {\"command\": \"ls -la\"}}\n</tool_call>";
        let (_, calls) = extract(hermes, &tools()).unwrap();
        assert_eq!(calls[0].input, json!({"command": "ls -la"}));
        let encoded = "<tool_call>{\"name\":\"bash\",\"arguments\":\"{\\\"command\\\":\\\"pwd\\\"}\"}</tool_call>";
        let (_, calls) = extract(encoded, &tools()).unwrap();
        assert_eq!((calls[0].name.as_str(), &calls[0].input), ("Bash", &json!({"command": "pwd"})));
        let mistral = "[TOOL_CALLS][{\"name\": \"Bash\", \"arguments\": {\"command\": \"git status\"}}]";
        let (_, calls) = extract(mistral, &tools()).unwrap();
        assert_eq!(calls[0].input, json!({"command": "git status"}));
    }

    #[test]
    fn prose_and_unknown_tools_are_left_alone() {
        assert!(extract("Use `<tool_call>` tags? No, just prose.", &tools()).is_none());
        assert!(extract("<function=Nope>\n<parameter=x>\n1\n</parameter>\n</function>", &tools()).is_none());
        assert!(extract("plain answer", &tools()).is_none());
    }

    #[test]
    fn stream_filter_hides_markup_split_across_deltas() {
        let mut f = StreamFilter::default();
        let mut shown = String::new();
        for delta in ["Fixing it.\n<tool", "_ca", "ll>\n<function=Edit>", "\n<parameter=file_path>/a</parameter>"] {
            shown.push_str(&f.push(delta));
        }
        shown.push_str(&f.finish());
        assert_eq!(shown, "Fixing it.\n");
    }

    #[test]
    fn stream_filter_releases_a_false_alarm() {
        let mut f = StreamFilter::default();
        let mut shown = f.push("a < b and <tool");
        shown.push_str(&f.push("s> are fine"));
        shown.push_str(&f.finish());
        assert_eq!(shown, "a < b and <tools> are fine");
    }
}
