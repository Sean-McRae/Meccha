//! Tool-call repair, cheapest and most deterministic first: the tool name
//! (case, separators, namespaces, leaked special tokens, aliases from the
//! profile), then the argument JSON (invalid escapes, raw control
//! characters, trailing commas, single quotes, Python literals, unquoted
//! keys, a doubled encoding, unbalanced closers when the reply was not cut
//! off). Only when that fails does the model get an error, and the error
//! says exactly where and what. Code inside JSON strings is the expected
//! failure (escapes), so it is repaired rather than resampled.

use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

/// Marks a call whose arguments were repaired (the kinds, comma-joined);
/// stripped before the call runs, counted by the ledger.
pub const REPAIRED_KEY: &str = "__meccha_repaired";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Fix {
    Fence,
    Escape,
    ControlChar,
    TrailingComma,
    SingleQuotes,
    PythonLiteral,
    UnquotedKey,
    Closers,
    DoubleEncoded,
}

impl Fix {
    pub fn name(self) -> &'static str {
        match self {
            Fix::Fence => "fence",
            Fix::Escape => "escape",
            Fix::ControlChar => "control_char",
            Fix::TrailingComma => "trailing_comma",
            Fix::SingleQuotes => "single_quotes",
            Fix::PythonLiteral => "python_literal",
            Fix::UnquotedKey => "unquoted_key",
            Fix::Closers => "closers",
            Fix::DoubleEncoded => "double_encoded",
        }
    }
}

fn push_fix(fixes: &mut Vec<Fix>, fix: Fix) {
    if !fixes.contains(&fix) {
        fixes.push(fix);
    }
}

/// Rewrite `raw` into valid JSON when the damage is one of the known kinds.
/// `allow_close` adds missing quotes and brackets (never for a reply that
/// hit the output limit: half a file must not be written).
pub fn repair_json(raw: &str, allow_close: bool) -> Option<(Value, Vec<Fix>)> {
    let mut fixes = Vec::new();
    let mut text = raw.trim();
    if let Some(body) = text.strip_prefix("```") {
        let body = body.split_once('\n').map_or("", |(_, b)| b);
        text = body.trim_end().strip_suffix("```").unwrap_or(body).trim();
        push_fix(&mut fixes, Fix::Fence);
    }
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len() + 16);
    let mut stack: Vec<char> = Vec::new();
    // Inside a string: the quote that opened it.
    let mut quote: Option<char> = None;
    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        if let Some(q) = quote {
            match c {
                '\\' => {
                    let next = chars.get(i + 1).copied();
                    match next {
                        Some(n @ ('"' | '\\' | '/' | 'b' | 'f' | 'n' | 'r' | 't')) => {
                            out.push('\\');
                            out.push(n);
                            i += 2;
                        }
                        Some('u') if chars.len() >= i + 6 && chars[i + 2..i + 6].iter().all(|h| h.is_ascii_hexdigit()) => {
                            out.extend(&chars[i..i + 6]);
                            i += 6;
                        }
                        Some('\'') => {
                            // `\'` is not a JSON escape: an apostrophe.
                            out.push('\'');
                            push_fix(&mut fixes, Fix::Escape);
                            i += 2;
                        }
                        Some(_) | None => {
                            // `\x`, `\d`, a Windows path: a literal backslash.
                            out.push_str("\\\\");
                            push_fix(&mut fixes, Fix::Escape);
                            i += 1;
                        }
                    }
                    continue;
                }
                c if c == q => {
                    out.push('"');
                    quote = None;
                }
                '"' => {
                    // A double quote inside a single-quoted string.
                    out.push_str("\\\"");
                }
                '\n' => {
                    out.push_str("\\n");
                    push_fix(&mut fixes, Fix::ControlChar);
                }
                '\r' => {
                    out.push_str("\\r");
                    push_fix(&mut fixes, Fix::ControlChar);
                }
                '\t' => {
                    out.push_str("\\t");
                    push_fix(&mut fixes, Fix::ControlChar);
                }
                c if (c as u32) < 0x20 => {
                    out.push_str(&format!("\\u{:04x}", c as u32));
                    push_fix(&mut fixes, Fix::ControlChar);
                }
                c => out.push(c),
            }
            i += 1;
            continue;
        }
        match c {
            '"' => {
                quote = Some('"');
                out.push('"');
            }
            '\'' => {
                quote = Some('\'');
                out.push('"');
                push_fix(&mut fixes, Fix::SingleQuotes);
            }
            '{' | '[' => {
                stack.push(if c == '{' { '}' } else { ']' });
                out.push(c);
            }
            '}' | ']' => {
                // Drop a comma right before a closer.
                let trimmed = out.trim_end().len();
                if out[..trimmed].ends_with(',') {
                    out.truncate(trimmed - 1);
                    push_fix(&mut fixes, Fix::TrailingComma);
                }
                if stack.last() == Some(&c) {
                    stack.pop();
                }
                out.push(c);
            }
            c if c.is_alphabetic() || c == '_' || c == '$' => {
                let start = i;
                while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_' || chars[i] == '$') {
                    i += 1;
                }
                let word: String = chars[start..i].iter().collect();
                let mut j = i;
                while j < chars.len() && chars[j].is_whitespace() {
                    j += 1;
                }
                let is_key = chars.get(j) == Some(&':') && matches!(stack.last(), Some('}'));
                match word.as_str() {
                    _ if is_key => {
                        out.push('"');
                        out.push_str(&word);
                        out.push('"');
                        push_fix(&mut fixes, Fix::UnquotedKey);
                    }
                    "true" | "false" | "null" => out.push_str(&word),
                    "True" => (out.push_str("true"), push_fix(&mut fixes, Fix::PythonLiteral)).0,
                    "False" => (out.push_str("false"), push_fix(&mut fixes, Fix::PythonLiteral)).0,
                    "None" => (out.push_str("null"), push_fix(&mut fixes, Fix::PythonLiteral)).0,
                    _ => out.push_str(&word),
                }
                continue;
            }
            c => out.push(c),
        }
        i += 1;
    }
    // Text that ends inside a string was cut short there: the rest of the
    // file, the command or the path is missing, and closing the quote would
    // run half of it. Only missing brackets are repaired.
    if quote.is_some() {
        return None;
    }
    if !stack.is_empty() {
        if !allow_close {
            return None;
        }
        let trimmed = out.trim_end().len();
        if out[..trimmed].ends_with(',') {
            out.truncate(trimmed - 1);
        }
        while let Some(closer) = stack.pop() {
            out.push(closer);
        }
        push_fix(&mut fixes, Fix::Closers);
    }
    let mut value: Value = serde_json::from_str(&out).ok()?;
    // A string that holds the arguments object, encoded twice.
    if let Value::String(inner) = &value {
        if let Ok(object @ Value::Object(_)) = serde_json::from_str::<Value>(inner) {
            value = object;
            push_fix(&mut fixes, Fix::DoubleEncoded);
        }
    }
    if fixes.is_empty() || !value.is_object() {
        return None;
    }
    Some((value, fixes))
}

/// The argument object of a tool call from its raw text: parsed, else
/// repaired (marked with [`REPAIRED_KEY`]), else an object carrying the
/// precise reason under `incomplete_key`, so the call is never run.
pub fn parse_arguments(raw: &str, cut_off: bool, repair: bool, incomplete_key: &str) -> Value {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return json!({});
    }
    let err = match serde_json::from_str::<Value>(trimmed) {
        Ok(Value::String(inner)) => match serde_json::from_str::<Value>(&inner) {
            Ok(mut object @ Value::Object(_)) => {
                object[REPAIRED_KEY] = json!(Fix::DoubleEncoded.name());
                return object;
            }
            _ => None,
        },
        Ok(value) => return value,
        Err(err) => Some(err),
    };
    if repair {
        if let Some((mut value, fixes)) = repair_json(trimmed, !cut_off) {
            let kinds: Vec<&str> = fixes.iter().map(|f| f.name()).collect();
            value[REPAIRED_KEY] = json!(kinds.join(","));
            return value;
        }
    }
    let detail = match err {
        Some(err) => describe_error(trimmed, &err),
        None => "the arguments are a JSON string, not an object".to_string(),
    };
    json!({ incomplete_key: detail })
}

/// Take the repair marker off a call's arguments: the kinds repaired.
pub fn take_marker(input: &mut Value) -> Option<String> {
    input.as_object_mut()?.remove(REPAIRED_KEY).and_then(|v| v.as_str().map(str::to_string))
}

/// `invalid escape at offset 412 (line 3, column 17) in "new_string": …\q…`
pub fn describe_error(raw: &str, err: &serde_json::Error) -> String {
    let offset = offset_of(raw, err.line(), err.column());
    let what = err.to_string();
    let what = what.split(" at line ").next().unwrap_or(&what).to_string();
    let chars: Vec<char> = raw.chars().collect();
    let at = offset.min(chars.len());
    let start = at.saturating_sub(24);
    let end = (at + 24).min(chars.len());
    let excerpt: String = chars[start..end].iter().collect::<String>().replace('\n', "\\n");
    let field = field_before(&chars[..at]);
    let field = field.map(|f| format!(" in `{f}`")).unwrap_or_default();
    format!(
        "{what} at character {at} of {} (line {}, column {}){field}, near `{excerpt}`",
        chars.len(),
        err.line(),
        err.column()
    )
}

fn offset_of(raw: &str, line: usize, column: usize) -> usize {
    let mut offset = 0usize;
    for (n, text) in raw.split('\n').enumerate() {
        if n + 1 == line {
            return offset + column.saturating_sub(1).min(text.chars().count());
        }
        offset += text.chars().count() + 1;
    }
    raw.chars().count()
}

/// The key whose value contains this position: the last `"key":` before it.
fn field_before(chars: &[char]) -> Option<String> {
    let text: String = chars.iter().collect();
    let mut best = None;
    let mut search = text.as_str();
    let mut base = 0usize;
    while let Some(pos) = search.find("\":") {
        let abs = base + pos;
        let before = &text[..abs];
        if let Some(open) = before.rfind('"') {
            let key = &before[open + 1..];
            if !key.is_empty() && key.len() <= 64 && key.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '-') {
                best = Some(key.to_string());
            }
        }
        base = abs + 2;
        search = &text[base..];
    }
    best
}

fn fold(name: &str) -> String {
    name.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_lowercase()
}

/// The tool `name` was meant to call, when exactly one available tool
/// matches after removing leaked special tokens and namespaces, folding
/// case and separators, or looking it up in the profile's aliases.
/// `None` when `name` is already exact, or nothing (or more than one
/// tool) matches.
pub fn repair_name(name: &str, available: &[&str], aliases: &BTreeMap<String, String>) -> Option<String> {
    if available.contains(&name) {
        return None;
    }
    let unique = |pred: &dyn Fn(&str) -> bool| -> Option<String> {
        let found: Vec<&&str> = available.iter().filter(|t| pred(t)).collect();
        (found.len() == 1).then(|| found[0].to_string())
    };
    // Special tokens leaked into the name: `Read<|channel|>commentary`,
    // `<|tool|>Read`.
    let mut cleaned = name.trim().to_string();
    if let Some(at) = cleaned.find("<|") {
        let (head, tail) = cleaned.split_at(at);
        cleaned = if head.trim().is_empty() {
            tail.rsplit("|>").next().unwrap_or("").to_string()
        } else {
            head.to_string()
        };
    }
    let cleaned = cleaned.trim().trim_matches(|c: char| c == '"' || c == '\'' || c == '`').to_string();
    let mut candidates = vec![cleaned.clone()];
    // Namespaces: `functions.Read`, `tools:Read`, `default_api.read`.
    if let Some(short) = cleaned.rsplit(['.', ':', '/']).next() {
        candidates.push(short.to_string());
    }
    for prefix in ["functions_", "function_", "tools_", "tool_", "default_api_"] {
        if let Some(rest) = cleaned.strip_prefix(prefix) {
            candidates.push(rest.to_string());
        }
    }
    for candidate in &candidates {
        if candidate.is_empty() {
            continue;
        }
        if available.contains(&candidate.as_str()) {
            return Some(candidate.clone());
        }
        if let Some(hit) = unique(&|t: &str| t.eq_ignore_ascii_case(candidate)) {
            return Some(hit);
        }
        let folded = fold(candidate);
        if folded.is_empty() {
            continue;
        }
        if let Some(hit) = unique(&|t: &str| fold(t) == folded) {
            return Some(hit);
        }
        let alias = aliases.iter().find(|(k, _)| fold(k) == folded).map(|(_, v)| v.clone());
        if let Some(target) = alias {
            if available.contains(&target.as_str()) {
                return Some(target);
            }
        }
    }
    None
}

/// Close names for an unknown tool, for the error the model reads.
pub fn suggestions(name: &str, available: &[&str]) -> Vec<String> {
    let folded = fold(name);
    let mut scored: Vec<(usize, &str)> = available
        .iter()
        .map(|t| (edit_distance(&fold(t), &folded), *t))
        .filter(|(d, t)| *d <= (fold(t).len() / 2).max(2))
        .collect();
    scored.sort();
    scored.into_iter().take(3).map(|(_, t)| t.to_string()).collect()
}

fn edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut cur = vec![i; b.len() + 1];
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            cur[j] = (prev[j] + 1).min(cur[j - 1] + 1).min(prev[j - 1] + cost);
        }
        prev = cur;
    }
    prev[b.len()]
}

/// Strip markers from an object for display or replay.
pub fn without_marker(input: &Value) -> Value {
    match input {
        Value::Object(map) if map.contains_key(REPAIRED_KEY) => {
            let mut map: Map<String, Value> = map.clone();
            map.remove(REPAIRED_KEY);
            Value::Object(map)
        }
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "__incomplete";

    fn fixed(raw: &str) -> (Value, String) {
        let mut value = parse_arguments(raw, false, true, KEY);
        assert!(value.get(KEY).is_none(), "{raw} → {value}");
        let marker = take_marker(&mut value).unwrap_or_default();
        (value, marker)
    }

    #[test]
    fn code_in_json_strings_survives_bad_escapes_and_raw_newlines() {
        let (v, m) = fixed(r#"{"file_path": "a.py", "new_string": "print('it\'s')\n"}"#);
        assert_eq!(v["new_string"], "print('it's')\n");
        assert_eq!(m, "escape");
        let (v, m) = fixed("{\"command\": \"echo a\nb\tc\"}");
        assert_eq!(v["command"], "echo a\nb\tc");
        assert_eq!(m, "control_char");
        let (v, _) = fixed(r#"{"pattern": "\d+\.\w", "path": "C:\Users\me"}"#);
        assert_eq!(v["pattern"], "\\d+\\.\\w");
        assert_eq!(v["path"], "C:\\Users\\me");
        let (v, _) = fixed(r#"{"s": "\x41\u0042"}"#);
        assert_eq!(v["s"], "\\x41B");
    }

    #[test]
    fn structural_slips_are_repaired() {
        assert_eq!(fixed(r#"{"a": 1, "b": [1, 2,],}"#), (json!({"a": 1, "b": [1, 2]}), "trailing_comma".into()));
        assert_eq!(fixed("{'command': 'ls -la'}"), (json!({"command": "ls -la"}), "single_quotes".into()));
        assert_eq!(fixed(r#"{"replace_all": True, "x": None}"#).0, json!({"replace_all": true, "x": null}));
        assert_eq!(fixed(r#"{command: "ls"}"#), (json!({"command": "ls"}), "unquoted_key".into()));
        assert_eq!(fixed(r#""{\"command\": \"ls\"}""#), (json!({"command": "ls"}), "double_encoded".into()));
        assert_eq!(fixed("```json\n{\"a\": 1,}\n```").0, json!({"a": 1}));
        assert_eq!(fixed("{\"command\": \"ls\""), (json!({"command": "ls"}), "closers".into()));
        // Text that stops inside a string is half a command or half a file,
        // whatever the server gave as the reason for stopping.
        for half in ["{\"command\": \"ls ", "{\"file_path\": \"a.toml\", \"content\": \"[data"] {
            assert!(parse_arguments(half, false, true, KEY).get(KEY).is_some(), "{half}");
        }
    }

    #[test]
    fn valid_json_passes_through_unchanged() {
        for raw in [r#"{"a": "b\\n", "c": [1, {"d": null}], "e": "it's \"q\" \u00e9"}"#, "{}", r#"{"x": true}"#] {
            assert_eq!(parse_arguments(raw, false, true, KEY), serde_json::from_str::<Value>(raw).unwrap(), "{raw}");
        }
        // Property-style: anything serde writes parses back unchanged.
        for value in [json!({"code": "fn main() {\n\tprintln!(\"{}\", '\\'');\n}"}), json!({"n": 1.5, "s": "\u{1F600}"})] {
            let raw = value.to_string();
            assert_eq!(parse_arguments(&raw, false, true, KEY), value);
        }
    }

    #[test]
    fn a_cut_off_call_is_never_closed_and_errors_name_the_spot() {
        let raw = r#"{"file_path": "a.txt", "content": "half a fi"#;
        let value = parse_arguments(raw, true, true, KEY);
        let detail = value[KEY].as_str().unwrap();
        assert!(detail.contains("`content`"), "{detail}");
        assert!(detail.contains("character"), "{detail}");
        let bad = parse_arguments(r#"{"a": 1 "b": 2}"#, false, true, KEY);
        let detail = bad[KEY].as_str().unwrap();
        assert!(detail.contains("expected") && detail.contains("line 1"), "{detail}");
        assert!(parse_arguments(r#"{"a": 1 "b": 2}"#, false, false, KEY).get(KEY).is_some());
    }

    #[test]
    fn names_are_repaired_only_when_one_tool_matches() {
        let tools = ["Read", "Write", "Edit", "MultiEdit", "Bash", "WebFetch", "mcp__fs__read_file"];
        let aliases: BTreeMap<String, String> = [("read_file", "Read"), ("run_shell", "Bash"), ("str_replace", "Edit")]
            .into_iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect();
        let fix = |n: &str| repair_name(n, &tools, &aliases);
        assert_eq!(fix("Read"), None, "already exact");
        assert_eq!(fix("read").as_deref(), Some("Read"));
        assert_eq!(fix("functions.Bash").as_deref(), Some("Bash"));
        assert_eq!(fix("Read<|channel|>commentary").as_deref(), Some("Read"));
        assert_eq!(fix("<|tool|>bash").as_deref(), Some("Bash"));
        assert_eq!(fix("web_fetch").as_deref(), Some("WebFetch"));
        assert_eq!(fix("multi-edit").as_deref(), Some("MultiEdit"));
        assert_eq!(fix("run_shell").as_deref(), Some("Bash"));
        assert_eq!(fix("str_replace").as_deref(), Some("Edit"));
        assert_eq!(fix("read_file").as_deref(), Some("Read"), "the alias, not a fuzzy MCP match");
        assert_eq!(fix("Delete"), None);
        assert_eq!(suggestions("Wrte", &tools), vec!["Write"]);
    }
}
