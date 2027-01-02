//! The names a tool takes beside those its schema shows: second names models
//! use for the same thing, and marks Meccha itself puts on a call. All stand
//! here and nowhere else. The rules on files read this list, so a second name
//! is judged as the first; a name that stands neither in the schema nor here
//! is taken off a call before the tool sees it.

use serde_json::Value;
use std::collections::BTreeSet;

/// Tool, name, and the schema's name for the same thing ("" where it is one
/// of its own).
pub const BESIDE: &[(&str, &str, &str)] = &[
    ("Agent", "subagentType", "subagent_type"),
    ("AgentWait", "id", "ids"),
    ("ApplyPatch", "input", "patch"),
    ("Bash", "sandbox", ""),
    ("BashOutput", "taskId", "task_id"),
    ("BashOutput", "bash_id", "task_id"),
    ("BashOutput", "shell_id", "task_id"),
    ("Board", "kind", ""),
    ("MemorySearch", "as_of", ""),
    ("MemorySearch", "since", ""),
    ("MemorySearch", "until", ""),
    ("Repl", "sandbox", ""),
    ("TaskStop", "taskId", "task_id"),
    ("TaskStop", "shell_id", "task_id"),
    ("Tell", "message", "text"),
    ("Terminal", "sandbox", ""),
    // A condition may be sent without its `condition` around it.
    ("Wait", "type", ""),
    ("Wait", "job", ""),
    ("Wait", "task_id", "job"),
    ("Wait", "pid", ""),
    ("Wait", "path", ""),
    ("Wait", "at", ""),
    ("Wait", "after_secs", ""),
    ("Wait", "seconds", "after_secs"),
    ("Wait", "minutes", ""),
    ("Wait", "hours", ""),
    ("Wait", "schedule", ""),
    ("Wait", "cron", "schedule"),
    ("Wait", "command", ""),
    ("Wait", "until", ""),
    ("Wait", "every_secs", ""),
    ("Wait", "who", ""),
    ("Wait", "after", ""),
    ("Wait", "store", ""),
    ("WebFetch", "query", "prompt"),
    ("Browser", "target", ""),
    ("Browser", "element", "target"),
    ("Browser", "ref", "target"),
    ("Browser", "from", ""),
    ("Browser", "does", ""),
    ("Browser", "value", "text"),
    ("Browser", "option", "text"),
    ("Browser", "script", "code"),
    ("Browser", "js", "code"),
    ("Browser", "expression", "code"),
    ("Browser", "function", ""),
    ("Browser", "shot", ""),
    ("Browser", "ms", "seconds"),
    ("Browser", "milliseconds", "seconds"),
    ("Browser", "duration_ms", "seconds"),
    ("Browser", "time_ms", "seconds"),
    ("Browser", "hold_ms", "seconds"),
    ("Browser", "secs", "seconds"),
    ("Browser", "sec", "seconds"),
    ("Browser", "duration", "seconds"),
    ("Browser", "time", "seconds"),
    ("Browser", "raw", ""),
    ("Browser", "state", ""),
    ("Browser", "sudden", ""),
    ("Browser", "again", ""),
    ("Browser", "clock", ""),
    ("Browser", "engine", ""),
    ("Browser", "look", ""),
    ("Browser", "about", ""),
    ("Browser", "topic", "about"),
    ("Browser", "name", "about"),
    ("Computer", "path", "name"),
    ("Computer", "url", "name"),
    ("Computer", "program", "name"),
    ("Computer", "arguments", "args"),
    ("Computer", "index", "target"),
    ("Computer", "element", "target"),
    ("Computer", "on", "target"),
    ("Computer", "into", "target"),
    ("Computer", "option", "value"),
    ("Computer", "checked", "value"),
    ("Computer", "key", "keys"),
    ("Computer", "actions", "steps"),
    ("Computer", "lines", "steps"),
    ("Computer", "clip", "region"),
    ("Computer", "coordinate", "x"),
    ("Computer", "point", "x"),
    ("Computer", "position", "x"),
    ("Computer", "width", "w"),
    ("Computer", "height", "h"),
    ("Computer", "timeout", "seconds"),
    ("Computer", "repeat", "times"),
    ("Computer", "replace", "clear"),
    ("Computer", "submit", "enter"),
    ("Computer", "double", ""),
    ("Computer", "limit", ""),
    ("Computer", "line", ""),
    ("Computer", "screen", ""),
    ("Computer", "state", ""),
    ("Computer", "sudden", ""),
    ("Computer", "again", ""),
    // Meccha's own marks.
    ("Computer", "opened", ""),
    ("Computer", "heard", ""),
    ("Computer", "people", ""),
    ("Computer", "waited", ""),
];

/// The schema's name for a second name of `tool`.
pub fn means(tool: &str, name: &str) -> Option<&'static str> {
    BESIDE.iter().find(|(t, second, _)| *t == tool && *second == name).map(|(_, _, first)| *first).filter(|first| !first.is_empty())
}

/// What a call gives for `first`, under whichever of its names.
pub fn given<'v>(tool: &str, input: &'v Value, first: &str) -> Option<&'v Value> {
    let others = BESIDE.iter().filter(|(t, _, f)| *t == tool && *f == first).map(|(_, second, _)| *second);
    std::iter::once(first).chain(others).find_map(|name| input.get(name))
}

/// Every name a call of one of Meccha's own tools may carry. (Of the browser's
/// own actions, those its lists tell of.)
pub fn known(tool: &str) -> Option<BTreeSet<&'static str>> {
    let def = super::builtin_tools().iter().find(|def| def.name == tool)?;
    let shown = def.input_schema["properties"].as_object().into_iter().flatten().map(|(name, _)| name.as_str());
    let mut all: BTreeSet<&str> = shown.chain(BESIDE.iter().filter(|(t, ..)| *t == tool).map(|(_, name, _)| *name)).collect();
    if tool == "Browser" {
        use super::browser::{BROWSER_ACTIONS, ENDPOINTS};
        let lists = BROWSER_ACTIONS.iter().map(|(_, params)| *params).chain(ENDPOINTS.iter().chain(crate::pilot::OWN).map(|(_, params, _)| *params));
        all.extend(lists.flat_map(|params| params.split([',', '|', ' ', '?', '&'])).filter(|name| !name.is_empty()));
    }
    Some(all)
}

/// Take off a call what its tool does not know, in the steps of a batch too,
/// and say what that was. The browser's own actions refuse such a name
/// themselves, and say which they take.
pub fn leave_out_unknown(tool: &str, input: &mut Value) -> Vec<String> {
    let mut out = Vec::new();
    if tool != "Browser" {
        if let Some(known) = known(tool) {
            only_known(tool, &known, input, &mut out);
        }
    }
    out
}

fn only_known(tool: &str, known: &BTreeSet<&str>, call: &mut Value, out: &mut Vec<String>) {
    let Some(call) = call.as_object_mut() else { return };
    // `@…` and `_…` are never a model's to send, and kept for who put them.
    call.retain(|name, _| {
        let keep = known.contains(name.as_str()) || name.starts_with(['@', '_']);
        if !keep && !out.contains(name) {
            out.push(name.clone());
        }
        keep
    });
    if !super::computer::takes_steps(tool) {
        return;
    }
    for (_, steps) in call.iter_mut().filter(|(name, _)| *name == "steps" || means(tool, name) == Some("steps")) {
        // Some models send the list as text.
        let text = steps.as_str().and_then(|text| serde_json::from_str::<Value>(text).ok()).filter(Value::is_array);
        if let Some(list) = text {
            *steps = list;
        }
        for step in steps.as_array_mut().into_iter().flatten() {
            only_known(tool, known, step, out);
        }
    }
}

/// The browser's own actions with the parameters they declare.
#[cfg(test)]
pub(crate) fn declared() -> Vec<(String, Vec<&'static str>)> {
    let wiring = crate::browser::control::Wiring::default();
    crate::browser::control::wire_packages(&wiring);
    let all = wiring.build_registry();
    all.names().into_iter().map(|name| (name.clone(), all.params(&name).unwrap_or_default().iter().map(|p| p.name).collect())).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::path::{Path, PathBuf};

    #[test]
    fn a_name_no_list_holds_is_taken_off_the_call() {
        let mut call = json!({"task_id": "bg_1", "handle": "bg_2", "@mark": 1});
        assert_eq!(leave_out_unknown("BashOutput", &mut call), ["handle"]);
        assert_eq!(call, json!({"task_id": "bg_1", "@mark": 1}));
        let steps = json!([{"action": "open", "name": "editor", "attach": "a.txt"}, "wait change"]);
        for sent in [steps.clone(), json!(steps.to_string())] {
            let mut call = json!({"action": "batch", "steps": sent});
            assert_eq!(leave_out_unknown("Computer", &mut call), ["attach"]);
            assert_eq!(call["steps"], json!([{"action": "open", "name": "editor"}, "wait change"]));
        }
        // What is free to be named is left as it is, and so are the tools of others.
        let mut call = json!({"action": "set", "fields": {"Attach": "x"}});
        assert!(leave_out_unknown("Computer", &mut call).is_empty() && call["fields"]["Attach"] == "x");
        assert!(leave_out_unknown("mcp__files__read", &mut json!({"anything": 1})).is_empty());
    }

    #[test]
    fn the_list_names_tools_that_are_there_and_nothing_twice() {
        let mut wrong = Vec::new();
        for (i, (tool, name, first)) in BESIDE.iter().enumerate() {
            let Some(known) = known(tool) else {
                wrong.push(format!("no tool {tool}"));
                continue;
            };
            if !first.is_empty() && !known.contains(first) {
                wrong.push(format!("{tool} {name}: it has no {first}"));
            }
            if BESIDE[..i].iter().any(|(t, n, _)| t == tool && n == name) {
                wrong.push(format!("{tool} {name} stands here twice"));
            }
        }
        assert!(wrong.is_empty(), "{wrong:?}");
    }

    /// The two tools with many names read them all over their source: every
    /// one that is read there is in a schema or in the list.
    #[test]
    fn the_desktop_and_the_browser_read_no_name_that_no_list_holds() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let sources = |dirs: &[&str]| -> Vec<PathBuf> {
            let all = dirs.iter().flat_map(|dir| walkdir::WalkDir::new(root.join(dir)).into_iter().flatten()).map(|e| e.into_path());
            all.filter(|p| p.extension().is_some_and(|e| e == "rs") && !p.file_name().unwrap().to_string_lossy().contains("test")).collect()
        };
        let read = |patterns: &[&str], files: Vec<PathBuf>| -> BTreeSet<String> {
            let word = regex::Regex::new(r#""([A-Za-z_]+)""#).unwrap();
            let patterns: Vec<regex::Regex> = patterns.iter().map(|p| regex::Regex::new(p).unwrap()).collect();
            let mut names = BTreeSet::new();
            for file in files {
                let text = std::fs::read_to_string(&file).unwrap();
                let text = text.split("#[cfg(test)]\nmod ").next().unwrap();
                for found in patterns.iter().flat_map(|p| p.captures_iter(text)) {
                    names.extend(word.captures_iter(&found[1]).map(|w| w[1].to_string()));
                }
            }
            names
        };
        let desk = read(
            &[r#"\b(?:get|num|word|yes)\((?:step|input), (&\[[^\]]*\]|"[a-z_]+")"#, r#"\b(?:step|input)(?:\.get\(|\[)("[a-z_]+")"#],
            sources(&["crates/desk/src/hands.rs", "crates/desk/src/hands", "src/tools/computer.rs", "src/tools/listen.rs"]),
        );
        let web = read(
            &[
                r#"\b(?:call|c|s|step|self)\.params(?:\.get\(|\.contains_key\(|\.shift_remove\(|\[)("[a-z_]+")"#,
                r#"[^.\w]params(?:\.get\(|\.contains_key\(|\.shift_remove\(|\[)("[a-z_]+")"#,
                r#"\brename\(params, ("[a-z_]+", "[a-z_]+")"#,
                r#"for name in \[("[^\]]*)\]"#,
                r#"\[("[^\]]*)\]\s*\.iter\(\)\.(?:any|find_map|filter_map)\(\|k\| (?:call|c|s|self)\.params"#,
            ],
            sources(&["src/pilot", "src/tools/browser.rs"]),
        );
        assert!(desk.contains("coordinate") && web.contains("script") && web.contains("duration_ms"), "the source reads otherwise now: {desk:?} {web:?}");
        // What the browser's own actions declare they refuse others by.
        let declared: Vec<&str> = declared().into_iter().flat_map(|(_, names)| names).collect();
        for (tool, read) in [("Computer", desk), ("Browser", web)] {
            let known = known(tool).unwrap();
            let hidden: Vec<&String> = read.iter().filter(|name| !known.contains(name.as_str()) && !(tool == "Browser" && declared.contains(&name.as_str()))).collect();
            assert!(hidden.is_empty(), "{tool} reads names that stand in no schema and not in src/tools/names.rs: {hidden:?}");
        }
    }
}
