//! The rules on files hold for every file a call names, wherever in the call
//! it stands and whichever tool takes it.

use super::*;
use crate::config::PermissionMode;
use serde_json::{json, Value};
use std::path::Path;

fn engine(cwd: &Path, mode: PermissionMode, rules: Value) -> PermissionEngine {
    PermissionEngine::new(cwd.to_path_buf(), vec![], mode, false, &serde_json::from_value(rules).unwrap(), &[], &[])
}

/// A folder with a file in it that a rule keeps from being read.
fn project() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let cwd = meccha_sys::path::canonicalize(dir.path()).unwrap();
    std::fs::create_dir(cwd.join("private")).unwrap();
    std::fs::write(cwd.join("private/pay.txt"), "x").unwrap();
    std::fs::write(cwd.join("open.txt"), "x").unwrap();
    (dir, cwd)
}

#[test]
fn a_file_that_may_not_be_read_is_not_uploaded_however_the_call_is_written() {
    let (_dir, cwd) = project();
    let address = reqwest::Url::from_file_path(cwd.join("private/pay.txt")).unwrap().to_string();
    let calls = |file: &str| {
        vec![
            json!({"action": "upload_file", "path": file}),
            json!({"action": "upload_file", "params": {"index": 3, "path": file}}),
            json!({"action": "upload_file", "params": json!({"path": file}).to_string()}),
            json!({"action": "upload_file", "path": ["open.txt", file]}),
            json!({"action": "batch", "steps": [{"action": "click", "index": 1}, {"action": "upload_file", "params": {"index": 3, "path": file}}]}),
            json!({"action": "batch", "params": {"steps": [{"action": "act", "params": {"action": "upload_file", "params": {"path": file}}}]}}),
            json!({"action": "fill", "fields": {"Name": "Ada", "Receipt": file}}),
            json!({"action": "fill", "fields": [{"label": "Receipt", "value": file}]}),
            json!({"action": "read_file", "file_name": file}),
            json!({"action": "diff", "shot_a": "open.txt", "shot_b": file}),
        ]
    };
    let ruled = |kind: &str| engine(&cwd, PermissionMode::BypassPermissions, json!({kind: ["Read(private/**)"]}));
    let mut wrong = Vec::new();
    for call in calls("private/pay.txt").into_iter().chain([
        json!({"action": "navigate", "url": address}),
        json!({"action": "batch", "steps": [{"action": "navigate", "params": {"url": address}}]}),
        json!({"action": "js", "code": format!("location.href = '{address}'")}),
    ]) {
        if !matches!(ruled("deny").check("Browser", &call), Decision::Deny(_)) {
            wrong.push(format!("not denied: {call}"));
        }
        if !matches!(ruled("ask").check("Browser", &call), Decision::Ask(_)) {
            wrong.push(format!("not asked: {call}"));
        }
    }
    // The same calls with another file go through.
    for call in calls("open.txt") {
        if ruled("deny").check("Browser", &call) != Decision::Allow {
            wrong.push(format!("denied: {call}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn sealed_checks_stay_sealed_in_a_batch_too() {
    let (_dir, cwd) = project();
    let sealed = cwd.join("sealed-checks");
    std::fs::create_dir(&sealed).unwrap();
    std::fs::write(sealed.join("checks.json"), "[]").unwrap();
    let e = engine(&cwd, PermissionMode::BypassPermissions, json!({}));
    e.seal_dir(&sealed);
    let file = sealed.join("checks.json").display().to_string();
    for (tool, call) in [
        ("Browser", json!({"action": "batch", "steps": [{"action": "upload_file", "params": {"path": file}}]})),
        ("Browser", json!({"action": "upload_file", "path": [file]})),
        ("Browser", json!({"action": "navigate", "url": reqwest::Url::from_file_path(&file).unwrap().to_string()})),
        ("Compare", json!({"reference": [file]})),
        ("Generate", json!({"action": "run", "name": "x", "input": {"image": file}, "to": "a.png"})),
        ("Monitor", json!({"file": file})),
    ] {
        assert!(matches!(e.check(tool, &call), Decision::Deny(why) if why.contains("sealed")), "{tool} {call}");
    }
}

/// What sounds like a file in a tool's own words and is none, or is one that
/// is judged elsewhere: why it needs no rule here.
const NOT_HERE: &[(&str, &str, &str)] = &[];

/// Every field of every tool that sounds as if it took a file, tried with
/// one: the rules must see it.
#[test]
fn no_tool_takes_a_file_the_rules_do_not_see() {
    let (_dir, cwd) = project();
    let file = "private/pay.txt";
    let names = regex::Regex::new(r"(?i)(^|_)(path|paths|file|files|folder|dir|cwd|image|img|shot|picture|to|from|source|sources|trace|like|scene|reference|result|against|program|watch|url|uri|har|destination|input|fields|artifacts|focus)($|_)").unwrap();
    let says = regex::Regex::new(r"(?i)\b(files?|folders?|paths?|director(y|ies))\b").unwrap();
    /// Every field with the way to it, and whether a list stands there.
    fn fields(schema: &Value, way: &[String], out: &mut Vec<(Vec<String>, Value)>) {
        for (name, about) in schema["properties"].as_object().into_iter().flatten() {
            let way: Vec<String> = way.iter().cloned().chain([name.clone()]).collect();
            fields(about, &way, out);
            fields(&about["items"], &way, out);
            out.push((way, about.clone()));
        }
    }
    let mut asked: Vec<(String, Vec<String>, Vec<Value>, Vec<String>)> = Vec::new();
    for def in crate::tools::builtin_tool_defs() {
        let actions: Vec<String> = def.input_schema["properties"]["action"]["enum"].as_array().into_iter().flatten().filter_map(|a| a.as_str().map(str::to_string)).collect();
        let mut all = Vec::new();
        fields(&def.input_schema, &[], &mut all);
        for (way, about) in all {
            let name = way.last().unwrap();
            if !names.is_match(name) && !says.is_match(about["description"].as_str().unwrap_or("")) {
                continue;
            }
            let values = vec![json!(file), json!([file]), json!({"a": file}), json!([{"path": file}])];
            asked.push((def.name.clone(), way, values, actions.clone()));
        }
    }
    // The browser's actions stand in its own lists.
    use crate::tools::browser::{BROWSER_ACTIONS, ENDPOINTS};
    let own = crate::pilot::OWN.iter().map(|(a, p, _)| (*a, *p));
    for (action, params) in BROWSER_ACTIONS.iter().copied().chain(ENDPOINTS.iter().map(|(a, p, _)| (*a, *p))).chain(own) {
        for name in params.split([',', '|', ' ', '?', '&']).map(str::trim).filter(|n| names.is_match(n)) {
            asked.push(("Browser".into(), vec![name.to_string()], vec![json!(file), json!({"Receipt": file})], vec![action.to_string()]));
        }
    }
    let mut wrong = Vec::new();
    for (tool, way, values, actions) in &asked {
        let field = way.join(".");
        if NOT_HERE.iter().any(|(t, f, _)| t == tool && *f == field) {
            continue;
        }
        let actions: Vec<Option<&String>> = if actions.is_empty() { vec![None] } else { actions.iter().map(Some).collect() };
        let seen = values.iter().any(|value| {
            let mut input = way[1..].iter().rev().fold(value.clone(), |inner, name| json!([{name: inner}]));
            input = json!({ &way[0]: input });
            actions.iter().any(|action| {
                let mut input = input.clone();
                if let Some(action) = action {
                    input["action"] = json!(action);
                }
                let command = crate::tools::registry::permission_alias(tool, &input).is_some_and(|(_, like)| like.to_string().contains("pay.txt"));
                command || files_of(tool, &input, &cwd).iter().any(|(path, _)| path.ends_with("private/pay.txt"))
            })
        });
        if !seen {
            wrong.push(format!("{tool} {field}"));
        }
    }
    for (tool, field, _) in NOT_HERE {
        if !asked.iter().any(|(t, way, ..)| t == tool && way.join(".") == *field) {
            wrong.push(format!("{tool} {field} is excused and not there"));
        }
    }
    assert!(wrong.is_empty(), "the rules on files do not see these:\n{}", wrong.join("\n"));
}
