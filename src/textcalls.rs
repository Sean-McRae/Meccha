//! Tool calls a model wrote as text instead of as structured tool calls.
//!
//! Any model can do this when its serving stack's tool parser misses the
//! call: the markup arrives as plain text, is printed as prose, and the call
//! never runs. Dialects vary widely (`<tool_call>{json}`, `<function=X>`,
//! `<invoke name="X">`, `[TOOL_CALLS][…]`, special tokens, a bare JSON
//! object, a tool name followed by JSON, `to=functions.X`, `Action:` with its
//! `Action Input:`, `X(key="v")`…), so recognition is structural
//! rather than per model:
//!
//! - a call must name one of the *available* tools, so prose that merely
//!   looks similar is left alone;
//! - the name may come from an XML-ish tag or attribute, a JSON name field in
//!   any common spelling, or a tool name followed by a JSON arguments object;
//! - arguments come from parameter tags, child elements named after the
//!   tool's schema properties, or a JSON object, and are typed by the tool's
//!   schema (strings kept byte for byte).

use crate::provider::ToolDef;
use serde_json::{Map, Value};

/// A tool call recovered from text.
#[derive(Debug, Clone, PartialEq)]
pub struct TextCall {
    pub name: String,
    pub input: Value,
}

const BARS: [char; 3] = ['|', '｜', '/'];

/// Where tool-call markup may begin: an XML-ish tag or bracketed marker whose
/// word mentions a tool call, function, invoke… Only a candidate start;
/// `extract` decides.
fn marker_at(text: &str) -> Option<usize> {
    for (i, c) in text.char_indices() {
        if c != '<' && c != '[' {
            continue;
        }
        // `<|channel|>commentary to=functions.X`: only with its bars.
        if ["<|channel|>", "<|start|>assistant"].iter().any(|token| text[i..].starts_with(token)) {
            return Some(i);
        }
        let word: String = text[i + 1..]
            .trim_start_matches(BARS)
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '▁')
            .collect::<String>()
            .to_lowercase()
            .replace('▁', "_");
        if ["tool_call", "toolcall", "tool_use", "function", "invoke", "python_tag"].iter().any(|w| word.starts_with(w)) {
            return Some(i);
        }
    }
    None
}

/// Split `text` into the prose before any tool-call markup and the calls the
/// markup describes. `None` when the text holds no call to a known tool (the
/// text is then left as it is).
pub fn extract(text: &str, tools: &[ToolDef]) -> Option<(String, Vec<TextCall>)> {
    if let Some(start) = marker_at(text).or_else(|| text.find("to=functions.")) {
        let markup = &text[start..];
        let mut calls = parse_addressed(markup, tools);
        if calls.is_empty() {
            calls = parse_xml(markup, tools);
        }
        if calls.is_empty() {
            calls = parse_json_values(markup, tools);
        }
        if calls.is_empty() {
            calls = parse_name_then_json(markup, tools);
        }
        if calls.is_empty() {
            let code = markup.split_once(['>', ']']).map_or("", |(_, code)| code);
            calls = python_calls(code, tools).unwrap_or_default();
        }
        if !calls.is_empty() {
            return Some((text[..start].trim_end().to_string(), calls));
        }
    }
    // No markup: a reply that is nothing but JSON calls (optionally fenced).
    let bare = strip_fence(text.trim());
    if (bare.starts_with('{') || bare.starts_with('[')) && json_is_whole(bare) {
        let calls = parse_json_values(bare, tools);
        if !calls.is_empty() {
            return Some((String::new(), calls));
        }
    }
    if let Some(found) = parse_steps(text, tools).or_else(|| python_at_end(text, tools)) {
        return Some(found);
    }
    // As the last thing in a reply it waits for its result. Between sentences
    // it may also be an example, so only calls of the reading tools are
    // taken, never a command.
    let (prose, mut calls, last) = amid_prose(text, tools)?;
    if last {
        return Some((prose, calls));
    }
    let reads = calls.iter().take_while(|c| c.name != "Bash" && crate::agent::only_reads(&c.name, &c.input, std::path::Path::new("."))).count();
    calls.truncate(reads);
    (reads > 0).then_some((prose, calls))
}

/// The tool of a call that stands between sentences, or in a code fence at
/// the end, and was left alone.
pub fn left_alone(text: &str, tools: &[ToolDef]) -> Option<String> {
    insisted(text, tools).and_then(|(_, calls)| Some(calls.first()?.name.clone()))
}

/// The call [`left_alone`] found, for a model that was told how to make one
/// and wrote it the same way again: then it is no example. Only the first:
/// what follows was written without its result.
pub fn insisted(text: &str, tools: &[ToolDef]) -> Option<(String, Vec<TextCall>)> {
    let (prose, mut calls) = amid_prose(text, tools).map(|(prose, calls, _)| (prose, calls)).or_else(|| fenced_at_end(text, tools))?;
    calls.truncate(1);
    Some((prose, calls))
}

/// A call in the code fence a reply ends with.
fn fenced_at_end(text: &str, tools: &[ToolDef]) -> Option<(String, Vec<TextCall>)> {
    let body = text.trim_end().strip_suffix("```")?;
    let open = body.rfind("```")?;
    let inside = body[open..].split_once('\n')?.1.trim();
    let (call, len) = written_call(inside, tools)?;
    (len == inside.len()).then(|| (text[..open].trim_end().to_string(), vec![call]))
}

/// Calls written out between sentences: a JSON object at the start of a line
/// (or of a list item) that names a tool, holds its arguments and nothing
/// else. Only the first counts, with those that follow it directly: what comes
/// after a sentence about their results was written without the results, so it
/// can only be made up. In a code fence it is an example. True when nothing
/// follows them.
fn amid_prose(text: &str, tools: &[ToolDef]) -> Option<(String, Vec<TextCall>, bool)> {
    let (mut at, mut fenced, mut until) = (0, false, 0);
    let mut prose = "";
    let mut calls: Vec<TextCall> = Vec::new();
    for line in text.split_inclusive('\n') {
        let begin = at;
        at += line.len();
        if begin < until && at <= until {
            continue; // inside the object just read
        }
        let body = after_list_mark(line);
        let start = at - body.len();
        if body.starts_with("```") {
            fenced = !fenced;
        }
        let found = (!fenced && begin >= until).then(|| written_call(&text[start..], tools)).flatten();
        match found {
            Some((call, len)) => {
                if calls.is_empty() {
                    prose = text[..begin].trim_end();
                }
                until = start + len;
                if !calls.contains(&call) {
                    calls.push(call);
                }
            }
            // What stands behind a call on its last line is no sentence yet.
            None if calls.is_empty() || body.trim().is_empty() || begin < until => {}
            None => break,
        }
    }
    let last = text[until..].trim_matches(|c: char| c.is_whitespace() || c == '`').is_empty();
    (!calls.is_empty()).then(|| (prose.to_string(), calls, last))
}

/// A line without its indent and list mark (`-`, `*`, `•`, `3.`, `3)`).
fn after_list_mark(line: &str) -> &str {
    let line = line.trim_start();
    let rest = line.trim_start_matches(|c: char| c.is_ascii_digit());
    let rest = if rest.len() < line.len() { rest.strip_prefix(['.', ')']) } else { rest.strip_prefix(['-', '*', '•']) };
    match rest.map(str::trim_start) {
        Some(item) if item.starts_with(['{', '`']) => item.strip_prefix('`').filter(|i| i.starts_with('{')).unwrap_or(item),
        _ => line,
    }
}

/// The call the JSON object at the start of `text` is, with its length.
fn written_call(text: &str, tools: &[ToolDef]) -> Option<(TextCall, usize)> {
    if !text.starts_with('{') {
        return None;
    }
    let mut stream = serde_json::Deserializer::from_str(text).into_iter::<Value>();
    let Some(Ok(Value::Object(object))) = stream.next() else { return None };
    let len = stream.byte_offset();
    if !object.keys().all(|k| matches!(k.as_str(), "name" | "tool" | "tool_name" | "function" | "type" | "id" | "arguments" | "parameters" | "input" | "args" | "params")) {
        return None;
    }
    let call = calls_in_json(&Value::Object(object), tools).into_iter().next()?;
    is_complete(&call, tools).then_some((call, len))
}

fn required(tool: &ToolDef) -> Vec<&str> {
    tool.input_schema["required"].as_array().into_iter().flatten().filter_map(Value::as_str).collect()
}

fn is_complete(call: &TextCall, tools: &[ToolDef]) -> bool {
    tools.iter().find(|t| t.name == call.name).is_some_and(|tool| required(tool).iter().all(|k| call.input.get(*k).is_some()))
}

fn strip_fence(text: &str) -> &str {
    let Some(body) = text.strip_prefix("```") else { return text };
    let body = body.split_once('\n').map_or("", |(_, b)| b);
    body.trim_end().strip_suffix("```").unwrap_or(body).trim()
}

/// True when `text` is one or more JSON values and nothing else.
fn json_is_whole(text: &str) -> bool {
    let mut stream = serde_json::Deserializer::from_str(text).into_iter::<Value>();
    let mut any = false;
    loop {
        match stream.next() {
            Some(Ok(_)) => any = true,
            Some(Err(_)) => return false,
            None => return any,
        }
    }
}

// ---------- XML-ish dialects ----------

/// An opening tag `<name attrs>` / `<name=value>` at the start of `s`.
struct Tag<'a> {
    name: String,
    /// `<function=Edit>` → "Edit"
    eq_value: Option<String>,
    attrs: &'a str,
    /// Byte length of the tag including `<` and `>`.
    len: usize,
}

fn open_tag(s: &str) -> Option<Tag<'_>> {
    let rest = s.strip_prefix('<')?;
    if rest.starts_with('/') {
        return None;
    }
    // A tag never holds a `<`: stop at the next one, so a run of `<`
    // without `>` costs one step each instead of a scan to the end.
    let close = rest.find(['>', '<']).filter(|at| rest[*at..].starts_with('>'))?;
    let inner = rest[..close].trim_matches(BARS).trim();
    if !inner.chars().next().is_some_and(char::is_alphabetic) {
        return None;
    }
    let name_end = inner.find(|c: char| c.is_whitespace() || c == '=').unwrap_or(inner.len());
    let name = inner[..name_end].to_lowercase();
    let after = &inner[name_end..];
    let (eq_value, attrs) = match after.strip_prefix('=') {
        Some(v) => (Some(unquote(v.trim()).to_string()), ""),
        None => (None, after),
    };
    Some(Tag { name, eq_value, attrs, len: close + 2 })
}

fn unquote(s: &str) -> &str {
    s.trim_matches(|c| c == '"' || c == '\'')
}

/// The value of `key="v"` (any of `keys`, in any case) inside a tag's
/// attributes.
fn attr<'a>(attrs: &'a str, keys: &[&str]) -> Option<&'a str> {
    // ASCII lowercasing keeps byte offsets intact.
    let lower = attrs.to_ascii_lowercase();
    for key in keys {
        let mut offset = 0;
        while let Some(found) = lower[offset..].find(key) {
            let at = offset + found;
            offset = at + key.len();
            if at > 0 && !attrs[..at].ends_with(char::is_whitespace) {
                continue;
            }
            let Some(v) = attrs[offset..].trim_start().strip_prefix('=') else { continue };
            let v = v.trim_start();
            return Some(match v.chars().next() {
                Some(q @ ('"' | '\'')) => v[1..].split(q).next().unwrap_or(""),
                _ => v.split(|c: char| c.is_whitespace() || c == '/').next().unwrap_or(""),
            });
        }
    }
    None
}

/// `needle` in `hay`, ignoring ASCII case, without copying `hay` (it is
/// searched once per element, and a reply can hold thousands).
fn find_ci(hay: &str, needle: &str) -> Option<usize> {
    let (hay, needle) = (hay.as_bytes(), needle.as_bytes());
    let first = *needle.first()?;
    let (lo, up) = (first.to_ascii_lowercase(), first.to_ascii_uppercase());
    let mut at = 0;
    while at + needle.len() <= hay.len() {
        let found = hay[at..].iter().position(|b| *b == lo || *b == up)?;
        let start = at + found;
        if hay.len() - start >= needle.len() && hay[start..start + needle.len()].eq_ignore_ascii_case(needle) {
            return Some(start);
        }
        at = start + 1;
    }
    None
}

/// The content after an opening tag up to its closing tag, and what follows.
/// Unclosed (a cut-off reply, or a dialect without closers): up to `stop`'s
/// next occurrence, or the end.
fn element<'a>(after_open: &'a str, name: &str, stop: Option<&str>) -> (&'a str, &'a str) {
    if let Some(end) = find_ci(after_open, &format!("</{name}")) {
        let after = &after_open[end..];
        let skip = after.find('>').map_or(after.len(), |g| g + 1);
        return (&after_open[..end], &after[skip..]);
    }
    match stop.and_then(|s| find_ci(after_open, s)) {
        Some(end) => (&after_open[..end], &after_open[end..]),
        None => (after_open, ""),
    }
}

/// Every element in `markup` that names a known tool: by `=value`, by a name
/// attribute, or by being named after the tool itself (`<Bash>…</Bash>`).
fn parse_xml(markup: &str, tools: &[ToolDef]) -> Vec<TextCall> {
    let mut calls = Vec::new();
    let mut rest = markup;
    while let Some(lt) = rest.find('<') {
        let here = &rest[lt..];
        let Some(tag) = open_tag(here) else {
            rest = &here[1..];
            continue;
        };
        let tool = tag
            .eq_value
            .as_deref()
            .or_else(|| attr(tag.attrs, &["name", "tool", "function", "tool_name"]))
            .and_then(|n| find_tool(tools, n))
            .or_else(|| find_tool(tools, &tag.name));
        match tool {
            Some(tool) => {
                let stop = format!("<{}", tag.name);
                let (body, next) = element(&here[tag.len..], &tag.name, Some(&stop));
                calls.push(TextCall { name: tool.name.clone(), input: Value::Object(xml_args(body, tool)) });
                rest = next;
            }
            None => {
                // `<tool_call>Bash` with the arguments in tags after it.
                let inside = &here[tag.len..];
                let word = inside.trim_start().split(|c: char| c.is_whitespace() || c == '<').next().unwrap_or("");
                match find_tool(tools, word).filter(|_| tag.name.contains("call") && inside.contains("<arg_key>")) {
                    Some(tool) => {
                        let (body, next) = element(inside, &tag.name, Some(&format!("<{}", tag.name)));
                        calls.push(TextCall { name: tool.name.clone(), input: Value::Object(xml_args(body, tool)) });
                        rest = next;
                    }
                    None => rest = inside,
                }
            }
        }
    }
    calls
}

/// Arguments in an element body: keyed parameter tags (`<parameter=k>`,
/// `<parameter name="k">`, `<arg key="k">`…), child elements named after a
/// schema property (`<command>ls</command>`), or a JSON object.
fn xml_args(body: &str, tool: &ToolDef) -> Map<String, Value> {
    let mut args = Map::new();
    let mut rest = body;
    while let Some(lt) = rest.find('<') {
        let here = &rest[lt..];
        let Some(tag) = open_tag(here) else {
            rest = &here[1..];
            continue;
        };
        // `<arg_key>k</arg_key><arg_value>v</arg_value>`
        if tag.name == "arg_key" {
            let (key, next) = element(&here[tag.len..], &tag.name, Some("<arg_value"));
            let value = next.find("<arg_value>").map(|at| element(&next[at + "<arg_value>".len()..], "arg_value", Some("<arg_key")));
            let key = property_name(tool, key.trim()).unwrap_or_else(|| key.trim().to_string());
            if let Some((raw, _)) = value {
                let kind = param_type(tool, &key);
                args.insert(key, typed_value(raw, kind));
            }
            rest = value.map_or(next, |(_, after)| after);
            continue;
        }
        let key = tag
            .eq_value
            .clone()
            .or_else(|| attr(tag.attrs, &["name", "key"]).map(str::to_string))
            .or_else(|| property_name(tool, &tag.name));
        let Some(key) = key else {
            rest = &here[tag.len..];
            continue;
        };
        let stop = format!("<{}", tag.name);
        let (raw, next) = element(&here[tag.len..], &tag.name, Some(&stop));
        let key = property_name(tool, &key).unwrap_or(key);
        let kind = param_type(tool, &key);
        args.insert(key, typed_value(trim_one_newline(raw), kind));
        rest = next;
    }
    if args.is_empty() {
        if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(strip_fence(body.trim())) {
            return unwrap_args(map);
        }
    }
    args
}

/// The schema's spelling of a property name, matched case-insensitively.
fn property_name(tool: &ToolDef, key: &str) -> Option<String> {
    tool.input_schema
        .get("properties")
        .and_then(Value::as_object)
        .and_then(|p| p.keys().find(|k| k.eq_ignore_ascii_case(key)).cloned())
}

// ---------- JSON dialects ----------

/// JSON values anywhere in `markup` (trying each `{` / `[`) that describe
/// calls to known tools.
fn parse_json_values(markup: &str, tools: &[ToolDef]) -> Vec<TextCall> {
    let mut calls = Vec::new();
    // A value can only start where a closer of its kind follows: a flood of
    // unclosed brackets (a reply cut off inside a structure) is skipped in
    // one step each instead of parsed from every one of them.
    let last_close = |open: u8| markup.bytes().rposition(|b| b == if open == b'{' { b'}' } else { b']' });
    let (last_brace, last_bracket) = (last_close(b'{'), last_close(b'['));
    let mut i = 0;
    while let Some(off) = markup[i..].find(['{', '[']) {
        let at = i + off;
        let closer = if markup.as_bytes()[at] == b'{' { last_brace } else { last_bracket };
        if closer.is_none_or(|c| c < at) {
            i = at + 1;
            continue;
        }
        let mut stream = serde_json::Deserializer::from_str(&markup[at..]).into_iter::<Value>();
        if let Some(Ok(value)) = stream.next() {
            let found = calls_in_json(&value, tools);
            if !found.is_empty() {
                calls.extend(found);
                i = at + stream.byte_offset().max(1);
                continue;
            }
        }
        i = at + 1;
    }
    calls
}

fn calls_in_json(value: &Value, tools: &[ToolDef]) -> Vec<TextCall> {
    match value {
        Value::Array(items) => items.iter().flat_map(|v| calls_in_json(v, tools)).collect(),
        Value::Object(map) => {
            for key in ["tool_calls", "calls", "tool_uses"] {
                if let Some(inner) = map.get(key) {
                    return calls_in_json(inner, tools);
                }
            }
            for key in ["function", "function_call", "tool_call", "tool"] {
                if let Some(inner @ Value::Object(_)) = map.get(key) {
                    return calls_in_json(inner, tools);
                }
            }
            let tool = ["name", "tool", "tool_name", "function", "recipient_name"]
                .iter()
                .find_map(|k| map.get(*k).and_then(Value::as_str))
                .and_then(|n| find_tool(tools, n));
            let Some(tool) = tool else { return Vec::new() };
            let args = ["arguments", "parameters", "input", "args", "params"]
                .iter()
                .find_map(|k| map.get(*k))
                .cloned()
                .unwrap_or_else(|| Value::Object(Map::new()));
            match decode_args(args) {
                Some(args) => vec![TextCall { name: tool.name.clone(), input: Value::Object(args) }],
                None => Vec::new(),
            }
        }
        _ => Vec::new(),
    }
}

/// Arguments as an object; some models double-encode them as a JSON string.
fn decode_args(args: Value) -> Option<Map<String, Value>> {
    match args {
        Value::Object(map) => Some(map),
        Value::String(s) => match serde_json::from_str(&s) {
            Ok(Value::Object(map)) => Some(map),
            _ => None,
        },
        _ => None,
    }
}

fn unwrap_args(map: Map<String, Value>) -> Map<String, Value> {
    for key in ["arguments", "parameters", "input", "args"] {
        if let Some(Value::Object(inner)) = map.get(key) {
            return inner.clone();
        }
    }
    map
}

/// A known tool name followed by its JSON arguments, separated only by
/// punctuation, whitespace, special tokens or a code fence
/// (`…tool_sep|>Bash\n```json\n{…}`, `functions.Bash:{…}`). The keys must be
/// the tool's own parameters.
fn parse_name_then_json(markup: &str, tools: &[ToolDef]) -> Vec<TextCall> {
    let mut calls = Vec::new();
    for (at, _) in markup.match_indices('{') {
        let before = markup[..at].trim_end();
        let before = before.strip_suffix("```json").or_else(|| before.strip_suffix("```")).unwrap_or(before);
        let before = before.trim_end().trim_end_matches([':', '=', '(']).trim_end();
        // `[TOOL_CALLS]Bash[CALL_ID]x1[ARGS]{…}`
        let before = before.strip_suffix("[ARGS]").map_or(before, |b| b.split_at(b.rfind("[CALL_ID]").unwrap_or(b.len())).0);
        let word: String = before
            .chars()
            .rev()
            .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '-')
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        let Some(tool) = find_tool(tools, &word) else { continue };
        let Some(Ok(Value::Object(args))) = serde_json::Deserializer::from_str(&markup[at..]).into_iter::<Value>().next() else {
            continue;
        };
        let known = args.keys().all(|k| property_name(tool, k).is_some());
        if known && !args.is_empty() {
            calls.push(TextCall { name: tool.name.clone(), input: Value::Object(args) });
        }
    }
    calls
}

/// `to=functions.Bash <|constrain|>json<|message|>{…}`: the call is addressed
/// to the tool, and only special tokens stand before its JSON.
fn parse_addressed(markup: &str, tools: &[ToolDef]) -> Vec<TextCall> {
    let mut calls = Vec::new();
    for (at, to) in markup.match_indices("to=") {
        let rest = &markup[at + to.len()..];
        let end = rest.find(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '-' | '.'))).unwrap_or(rest.len());
        let (Some(tool), Some(open)) = (find_tool(tools, &rest[..end]), rest.find('{')) else { continue };
        let between = rest[end..open.max(end)].replace("<|constrain|>", "").replace("<|message|>", "").replace("<|channel|>", "").replace("commentary", "").replace("json", "").replace("code", "");
        if !between.trim().is_empty() {
            continue;
        }
        if let Some(Ok(Value::Object(args))) = serde_json::Deserializer::from_str(&rest[open..]).into_iter::<Value>().next() {
            calls.push(TextCall { name: tool.name.clone(), input: Value::Object(args) });
        }
    }
    calls
}

/// `Action: Bash` with `Action Input: …` on the next line. Only the first:
/// the observation after it is made up. An input that is no JSON is the one
/// argument the tool needs.
fn parse_steps(text: &str, tools: &[ToolDef]) -> Option<(String, Vec<TextCall>)> {
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        let begin = at;
        at += line.len();
        let Some(name) = labelled(line, "action:") else { continue };
        let Some(tool) = tools.iter().find(|t| t.name.eq_ignore_ascii_case(name.trim().trim_matches(['*', '`', ' ']))) else { continue };
        let Some(input) = labelled(text[at..].trim_start(), "action input:") else { continue };
        let end = ["\nObservation", "\nThought", "\n**Observation"].iter().filter_map(|stop| input.find(stop)).min().unwrap_or(input.len());
        let input = strip_fence(input[..end].trim_start_matches('*').trim());
        let args = match serde_json::Deserializer::from_str(input).into_iter::<Value>().next() {
            Some(Ok(Value::Object(args))) => args,
            _ => match required(tool)[..] {
                [only] if !input.is_empty() => Map::from_iter([(only.to_string(), typed_value(input.trim_matches(['`', '"']), param_type(tool, only)))]),
                _ => continue,
            },
        };
        let call = TextCall { name: tool.name.clone(), input: Value::Object(args) };
        if is_complete(&call, tools) {
            return Some((text[..begin].trim_end().to_string(), vec![call]));
        }
    }
    None
}

/// What follows `label` (lowercase) at the start of `text`, which may be bold.
fn labelled<'a>(text: &'a str, label: &str) -> Option<&'a str> {
    let text = text.trim_start().trim_start_matches('*');
    text.get(..label.len()).filter(|start| start.eq_ignore_ascii_case(label)).map(|_| &text[label.len()..])
}

// ---------- calls as code ----------

/// `[Bash(command="ls")]` or `Bash(command="ls")` as the last thing in a
/// reply: from the start of a line to the end nothing but calls.
fn python_at_end(text: &str, tools: &[ToolDef]) -> Option<(String, Vec<TextCall>)> {
    let whole = strip_fence(text.trim());
    if let Some(calls) = python_calls(whole, tools) {
        return Some((String::new(), calls));
    }
    let (mut at, mut fenced) = (0, false);
    for line in text.split_inclusive('\n') {
        let begin = at;
        at += line.len();
        fenced ^= line.trim_start().starts_with("```");
        let name = line.trim_start().trim_start_matches('[').split('(').next().unwrap_or("");
        if fenced || name.len() == line.len() || find_tool(tools, name).is_none() {
            continue;
        }
        if let Some(calls) = python_calls(&text[begin..], tools) {
            return Some((text[..begin].trim_end().to_string(), calls));
        }
    }
    None
}

/// `text` as calls of known tools with their own parameters, and nothing else.
fn python_calls(text: &str, tools: &[ToolDef]) -> Option<Vec<TextCall>> {
    let mut code = Code(text.trim());
    let listed = code.eat("[");
    let mut calls = Vec::new();
    while !code.0.is_empty() && !(listed && code.eat("]")) {
        let tool = find_tool(tools, code.word()?.trim_end_matches(".call"))?;
        if !code.eat("(") {
            return None;
        }
        let mut args = Map::new();
        while !code.eat(")") {
            let before = code.0;
            let key = code.word().map(str::to_string).filter(|_| code.eat("="));
            let key = match (key, &required(tool)[..]) {
                (Some(key), _) => property_name(tool, &key)?,
                (None, [only]) if args.is_empty() => {
                    code.0 = before;
                    only.to_string()
                }
                _ => return None,
            };
            args.insert(key, code.value(0)?);
            code.eat(",");
        }
        let call = TextCall { name: tool.name.clone(), input: Value::Object(args) };
        if call.input.as_object().is_none_or(Map::is_empty) || !is_complete(&call, tools) {
            return None;
        }
        calls.push(call);
        let _ = code.eat(",") || code.eat(";");
    }
    (code.0.is_empty() && !calls.is_empty()).then_some(calls)
}

/// What is left to read of a piece of code.
struct Code<'a>(&'a str);

impl<'a> Code<'a> {
    fn eat(&mut self, token: &str) -> bool {
        let rest = self.0.trim_start().strip_prefix(token);
        self.0 = rest.map_or(self.0, str::trim_start);
        rest.is_some()
    }

    fn word(&mut self) -> Option<&'a str> {
        let end = self.0.find(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '.' | '-' | '+'))).unwrap_or(self.0.len());
        let (word, rest) = self.0.split_at(end);
        self.0 = rest.trim_start();
        (!word.is_empty()).then_some(word)
    }

    /// A literal: text, a number, a constant, a list or a dictionary.
    fn value(&mut self, depth: usize) -> Option<Value> {
        if depth > 32 {
            return None;
        }
        if self.0.starts_with(['"', '\'']) {
            return self.text().map(Value::String);
        }
        if self.eat("[") {
            let mut items = Vec::new();
            while !self.eat("]") {
                items.push(self.value(depth + 1)?);
                self.eat(",");
            }
            return Some(Value::Array(items));
        }
        if self.eat("{") {
            let mut map = Map::new();
            while !self.eat("}") {
                let key = self.text()?;
                if !self.eat(":") {
                    return None;
                }
                map.insert(key, self.value(depth + 1)?);
                self.eat(",");
            }
            return Some(Value::Object(map));
        }
        match self.word()? {
            "True" | "true" => Some(Value::Bool(true)),
            "False" | "false" => Some(Value::Bool(false)),
            "None" | "null" => Some(Value::Null),
            number => serde_json::from_str::<serde_json::Number>(number).ok().map(Value::Number),
        }
    }

    fn text(&mut self) -> Option<String> {
        let quote = ["\"\"\"", "'''", "\"", "'"].into_iter().find(|q| self.0.starts_with(q))?;
        let body = &self.0[quote.len()..];
        let (mut out, mut at) = (String::new(), 0);
        while !body[at..].starts_with(quote) {
            let mut chars = body[at..].chars();
            let c = chars.next()?;
            at += c.len_utf8();
            if c != '\\' {
                out.push(c);
                continue;
            }
            let escaped = chars.next()?;
            at += escaped.len_utf8();
            match escaped {
                'n' => out.push('\n'),
                't' => out.push('\t'),
                'r' => out.push('\r'),
                '\n' => {}
                '\\' | '"' | '\'' => out.push(escaped),
                // As the language has it: unknown ones stay as written.
                other => out.extend(['\\', other]),
            }
        }
        self.0 = body[at + quote.len()..].trim_start();
        Some(out)
    }
}

// ---------- shared ----------

/// A tool by name, ignoring case and a namespace prefix (`functions.Bash`).
fn find_tool<'a>(tools: &'a [ToolDef], name: &str) -> Option<&'a ToolDef> {
    let name = name.trim();
    let short = name.rsplit(['.', ':']).next().unwrap_or(name);
    [name, short].into_iter().find_map(|n| {
        tools.iter().find(|t| t.name == n).or_else(|| tools.iter().find(|t| t.name.eq_ignore_ascii_case(n)))
    })
}

/// The JSON Schema type of a tool parameter, when declared.
fn param_type(tool: &ToolDef, key: &str) -> Option<String> {
    let schema = tool.input_schema.get("properties")?.get(key)?;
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

/// Values often sit on their own lines: drop exactly one leading and one
/// trailing newline, keeping any other whitespace (indentation matters).
fn trim_one_newline(raw: &str) -> &str {
    let raw = raw.strip_prefix("\r\n").or_else(|| raw.strip_prefix('\n')).unwrap_or(raw);
    raw.strip_suffix("\r\n").or_else(|| raw.strip_suffix('\n')).unwrap_or(raw)
}

/// Passes streamed text through until it might be tool-call markup, then
/// holds it back; at the end of the reply the agent either runs the calls or
/// shows the held text after all, so nothing is lost.
#[derive(Default)]
pub struct StreamFilter {
    pending: String,
    holding: bool,
    started: bool,
    /// What was shown last ended its line.
    line_ended: bool,
}

/// Longest unfinished tag held while undecided (`<tool_ca` …).
const MAX_PARTIAL: usize = 32;

/// Where a line begins with an object whose first key is one a call begins
/// with: true once that is certain, false while its beginning is still coming.
/// `text` itself starts a line where `fresh`.
fn object_at_line_start(text: &str, fresh: bool) -> Option<(usize, bool)> {
    let first = (fresh && text.starts_with('{')).then_some(0);
    for at in first.into_iter().chain(text.match_indices("\n{").map(|(at, _)| at + 1)) {
        let rest = text[at + 1..].trim_start();
        let Some(key) = rest.strip_prefix('"') else {
            if rest.is_empty() {
                return Some((at, false));
            }
            continue;
        };
        match key.split_once('"') {
            Some((key, _)) if matches!(key, "name" | "tool" | "tool_name" | "function" | "tool_calls" | "recipient_name") => return Some((at, true)),
            Some(_) => {}
            None if key.len() < MAX_PARTIAL => return Some((at, false)),
            None => {}
        }
    }
    None
}

impl StreamFilter {
    /// Feed a text delta; returns the part that is safe to show now.
    pub fn push(&mut self, delta: &str) -> String {
        let shown = self.release(delta);
        if !shown.is_empty() {
            self.line_ended = shown.ends_with('\n');
        }
        shown
    }

    fn release(&mut self, delta: &str) -> String {
        self.pending.push_str(delta);
        if self.holding {
            return String::new();
        }
        if !self.started {
            // A reply that opens with JSON (maybe fenced) may be a bare call.
            let lead = self.pending.trim_start();
            let body = lead.strip_prefix("```").map(|b| b.split_once('\n').map(|(_, b)| b.trim_start()));
            let undecided = lead.is_empty()
                || lead == "["
                || "```".starts_with(lead)
                || matches!(body, Some(None) | Some(Some("")));
            if undecided {
                return String::new();
            }
            let json = lead.starts_with('{') || lead.starts_with("[{") || matches!(body, Some(Some(b)) if b.starts_with('{'));
            if json {
                self.holding = true;
                return String::new();
            }
            self.started = true;
        }
        if let Some(at) = marker_at(&self.pending) {
            self.holding = true;
            return self.pending.drain(..at).collect();
        }
        // An object at the start of a line that opens as a call does.
        match object_at_line_start(&self.pending, self.line_ended) {
            Some((at, true)) => {
                self.holding = true;
                return self.pending.drain(..at).collect();
            }
            Some((at, false)) => return self.pending.drain(..at).collect(),
            None => {}
        }
        let hold = match self.pending.rfind(['<', '[']) {
            Some(at) if self.pending.len() - at <= MAX_PARTIAL && !self.pending[at..].contains(['>', ']', ' ', '\n']) => {
                self.pending.len() - at
            }
            _ => 0,
        };
        let cut = self.pending.len() - hold;
        self.pending.drain(..cut).collect()
    }

    /// End of the reply: everything not yet shown.
    pub fn finish(&mut self) -> String {
        let out = std::mem::take(&mut self.pending);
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

    fn one(text: &str) -> (String, TextCall) {
        let (prose, calls) = extract(text, &tools()).unwrap_or_else(|| panic!("no call in {text:?}"));
        assert_eq!(calls.len(), 1, "{text}: {calls:?}");
        (prose, calls[0].clone())
    }

    #[test]
    fn the_first_call_between_sentences_runs_and_the_rest_is_dropped() {
        let tools = [ToolDef::new("Read", "", serde_json::json!({"type": "object", "properties": {"file_path": {"type": "string"}}, "required": ["file_path"]}))];
        let text = "I will read it.\n\n{\"name\": \"Read\", \"parameters\": {\"file_path\": \"a.txt\"}} \n\nWe'll assume it says 5.\n{\"name\": \"Read\", \"parameters\": {\"file_path\": \"b.txt\"}}\nSo: 5.";
        let (prose, calls) = extract(text, &tools).unwrap();
        assert_eq!((prose.as_str(), calls.len(), calls[0].input["file_path"].as_str()), ("I will read it.", 1, Some("a.txt")));
        let list = "Two files:\n\n1. {\"name\": \"Read\", \"parameters\": {\"file_path\": \"a.txt\"}}\n2. {\"name\": \"Read\", \"parameters\": {\"file_path\": \"b.txt\"}}\n3. {\"name\": \"Read\", \"parameters\": {\"file_path\": \"a.txt\"}}\n\nThey say 5.\n{\"name\": \"Read\", \"parameters\": {\"file_path\": \"c.txt\"}}";
        let (prose, calls) = extract(list, &tools).unwrap();
        assert_eq!((prose.as_str(), calls.iter().map(|c| c.input["file_path"].as_str().unwrap()).collect::<Vec<_>>()), ("Two files:", vec!["a.txt", "b.txt"]));
        let bash = [ToolDef::new("Bash", "", serde_json::json!({"type": "object", "properties": {"command": {"type": "string"}}, "required": ["command"]}))];
        let text = "I run it.\n{\"name\": \"Bash\", \"arguments\": {\"command\": \"rm a\"}}\nDone.";
        assert!(extract(text, &bash).is_none());
        assert_eq!(left_alone(text, &bash).as_deref(), Some("Bash"));
        assert_eq!(insisted(text, &bash).unwrap(), ("I run it.".to_string(), vec![TextCall { name: "Bash".into(), input: json!({"command": "rm a"}) }]));
        // As the last thing it waits for its result, whatever the tool.
        let (prose, calls) = extract("I look at it first.\n\n{\"name\": \"Bash\", \"parameters\": {\"command\": \"curl -v http://127.0.0.1:1\"}}\n", &bash).unwrap();
        assert_eq!((prose.as_str(), calls.len(), calls[0].input["command"].as_str()), ("I look at it first.", 1, Some("curl -v http://127.0.0.1:1")));
        // In a fence it may be an example: said, and taken when it comes again.
        let fenced = "I run it.\n```json\n{\"name\": \"Bash\", \"arguments\": {\"command\": \"ls\"}}\n```\n";
        assert!(extract(fenced, &bash).is_none());
        assert_eq!(left_alone(fenced, &bash).as_deref(), Some("Bash"));
        assert_eq!(insisted(fenced, &bash).unwrap().1[0].input["command"], "ls");
        assert!(left_alone("I run it.\n```sh\nls\n```", &bash).is_none());
        for prose in ["Send this:\n```json\n{\"name\": \"Read\", \"parameters\": {\"file_path\": \"a\"}}\n```\nDone.", "The user is\n{\"name\": \"Read\", \"age\": 5}\nin the file.", "As in\n{\"name\": \"Read\", \"parameters\": {}}\nwithout a file."] {
            assert!(extract(prose, &tools).is_none(), "{prose}");
        }
    }

    #[test]
    fn typed_args_and_verbatim_strings() {
        let text = "I'll fix it.\n\n<tool_call>\n<function=Edit>\n<parameter=file_path>\n/tmp/a.py\n</parameter>\n<parameter=new_string>\nwith x:\n    b = 1\n\n</parameter>\n<parameter=replace_all>\ntrue\n</parameter>\n</function>\n</tool_call>";
        let (prose, call) = one(text);
        assert_eq!(prose, "I'll fix it.");
        assert_eq!(call.name, "Edit");
        assert_eq!(call.input["file_path"], "/tmp/a.py");
        assert_eq!(call.input["new_string"], "with x:\n    b = 1\n");
        assert_eq!(call.input["replace_all"], true);
    }

    #[test]
    fn many_dialects_one_meaning() {
        let cases = [
            // XML-ish
            "<invoke name=\"Bash\"><parameter name=\"command\">ls</parameter></invoke>",
            "<function_calls><invoke name='bash'><parameter name='command'>ls</parameter></invoke></function_calls>",
            "<tool_call name=\"Bash\"><arg key=\"command\">ls</arg></tool_call>",
            "<function name=\"Bash\">{\"command\": \"ls\"}</function>",
            "<tool_use><Bash><command>ls</command></Bash></tool_use>",
            "<|tool_call|><function=Bash><parameter=command>ls",
            "a < b, so: <function=Bash><parameter=command>ls</parameter></function>",
            // JSON
            "<tool_call>\n{\"name\": \"Bash\", \"arguments\": {\"command\": \"ls\"}}\n</tool_call>",
            "<tool_call>{\"name\":\"bash\",\"arguments\":\"{\\\"command\\\":\\\"ls\\\"}\"}</tool_call>",
            "[TOOL_CALLS][{\"name\": \"Bash\", \"arguments\": {\"command\": \"ls\"}}]",
            "<|python_tag|>{\"name\": \"Bash\", \"parameters\": {\"command\": \"ls\"}}",
            "{\"tool_calls\": [{\"type\": \"function\", \"function\": {\"name\": \"Bash\", \"arguments\": \"{\\\"command\\\": \\\"ls\\\"}\"}}]}",
            "```json\n{\"tool\": \"Bash\", \"args\": {\"command\": \"ls\"}}\n```",
            "{\"name\": \"functions.Bash\", \"input\": {\"command\": \"ls\"}}",
            // Name, then JSON arguments
            "<｜tool▁calls▁begin｜><｜tool▁call▁begin｜>function<｜tool▁sep｜>Bash\n```json\n{\"command\": \"ls\"}\n```<｜tool▁call▁end｜>",
            "<tool_call>functions.Bash:{\"command\": \"ls\"}</tool_call>",
            "[TOOL_CALLS]Bash[ARGS]{\"command\": \"ls\"}",
            "[TOOL_CALLS]Bash[CALL_ID]a1b2[ARGS]{\"command\": \"ls\"}",
            "<tool_call>Bash\n<arg_key>command</arg_key>\n<arg_value>ls</arg_value>\n</tool_call>",
            "<|channel|>commentary to=functions.Bash <|constrain|>json<|message|>{\"command\": \"ls\"}<|call|>",
            "<|start|>assistant<|channel|>commentary to=functions.Bash json<|message|>{\"command\": \"ls\"}",
            // Steps
            "Thought: I look.\nAction: Bash\nAction Input: {\"command\": \"ls\"}\nObservation: a.txt\nFinal Answer: one file",
            "**Action:** Bash\n**Action Input:** {\"command\": \"ls\"}",
            // Code
            "[Bash(command=\"ls\")]",
            "I look.\nBash(command='ls')",
            "<|python_tag|>Bash.call(command=\"ls\")",
            "```tool_code\nBash(command=\"\"\"ls\"\"\")\n```",
        ];
        for text in cases {
            let (_, call) = one(text);
            assert_eq!((call.name.as_str(), &call.input), ("Bash", &json!({"command": "ls"})), "{text}");
        }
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
    fn prose_examples_and_unknown_tools_are_left_alone() {
        for text in [
            "Use `<tool_call>` tags? No, just prose.",
            "<function=Nope>\n<parameter=x>\n1\n</parameter>\n</function>",
            "plain answer",
            "Here is the config:\n{\"name\": \"Bash\", \"arguments\": {\"command\": \"ls\"}}\nThat's how a call looks.",
            "{\"name\": \"my-package\", \"version\": \"1.0.0\"}",
            "In HTML, <function> isn't a tag and a < b.",
            "Call the function Bash {\"colour\": \"red\"} later.",
            "Use Bash(command=\"ls\") for that.",
            "Bash(command=\"ls\")\nshows the files.",
            "It ends with\nBash(colour=\"red\")",
            "Action: Bash\nis what I would take.",
            "Send it to=nobody {\"command\": \"ls\"}",
            "print(\"Bash\")",
        ] {
            assert!(extract(text, &tools()).is_none(), "{text}");
        }
    }

    fn stream(deltas: &[&str]) -> (String, String) {
        let mut f = StreamFilter::default();
        let mut shown = String::new();
        for d in deltas {
            shown.push_str(&f.push(d));
        }
        (shown, f.finish())
    }

    #[test]
    fn stream_filter_holds_markup_split_across_deltas() {
        let (shown, held) = stream(&["Fixing it.\n<tool", "_ca", "ll>\n<function=Edit>", "\n<parameter=file_path>/a</parameter>"]);
        assert_eq!(shown, "Fixing it.\n");
        assert!(held.starts_with("<tool_call>"), "{held}");
    }

    #[test]
    fn stream_filter_passes_ordinary_text_and_tags() {
        let (shown, held) = stream(&["a < b and <di", "v> are fine [", "1] ok"]);
        assert_eq!(shown + &held, "a < b and <div> are fine [1] ok");
        let (shown, held) = stream(&["Hello", " world"]);
        assert_eq!((shown.as_str(), held.as_str()), ("Hello world", ""));
        let (shown, _) = stream(&["[", "1] first", " point"]);
        assert_eq!(shown, "[1] first point");
        let (shown, held) = stream(&["As JSON:\n{", "\"a", "ge\": 5}", "\nand\n{ x }"]);
        assert_eq!((shown.as_str(), held.as_str()), ("As JSON:\n{\"age\": 5}\nand\n{ x }", ""));
        let (shown, held) = stream(&["I run it.\n", "{\"na", "me\": \"Bash\"", ", \"arguments\": {}}"]);
        assert_eq!((shown.as_str(), held.as_str()), ("I run it.\n", "{\"name\": \"Bash\", \"arguments\": {}}"));
    }

    #[test]
    fn code_values_keep_their_types() {
        let (calls, tools) = ("Edit(file_path=\"a.py\", old_string='it\\'s\\n', new_string=\"\"\"a \"b\"\n  c\"\"\", replace_all=True)\nBash(command=\"grep '\\d' é\", timeout=5)", tools());
        let calls = python_calls(calls, &tools).unwrap();
        assert_eq!(calls[0].input, json!({"file_path": "a.py", "old_string": "it's\n", "new_string": "a \"b\"\n  c", "replace_all": true}));
        assert_eq!(calls[1].input, json!({"command": "grep '\\d' é", "timeout": 5}));
        assert!(python_calls("Bash(command=\"ls", &tools).is_none());
    }

    #[test]
    fn stream_filter_holds_a_reply_that_opens_with_json() {
        let (shown, held) = stream(&["  {\"name\": ", "\"Bash\"}"]);
        assert_eq!(shown, "");
        assert_eq!(held.trim(), "{\"name\": \"Bash\"}");
        let (shown, held) = stream(&["``", "`rust\nfn main() {}\n```\nDone"]);
        assert_eq!(shown + &held, "```rust\nfn main() {}\n```\nDone");
    }
}
