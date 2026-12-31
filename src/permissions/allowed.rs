//! What an allow rule or a lasting answer lets run is what it names, and
//! nothing beside it.

use super::*;
use serde_json::json;

/// `<dir>/project` with `src`, a neighbour folder, and links.
fn project() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let cwd = meccha_sys::path::canonicalize(dir.path()).unwrap().join("project");
    std::fs::create_dir_all(cwd.join("src")).unwrap();
    std::fs::create_dir_all(cwd.join("../beside")).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink("../../beside", cwd.join("src/link")).unwrap();
    (dir, cwd)
}

fn engine(cwd: &Path, mode: PermissionMode, allow: &[&str]) -> PermissionEngine {
    let settings = PermissionsSettings { allow: allow.iter().map(|r| r.to_string()).collect(), ..Default::default() };
    PermissionEngine::new(cwd.to_path_buf(), vec![], mode, true, &settings, &[], &[])
}

fn allowed(e: &PermissionEngine, tool: &str, input: &Value) -> bool {
    e.check(tool, input) == Decision::Allow
}

#[test]
fn a_path_rule_allows_the_files_it_names() {
    let (_dir, cwd) = project();
    let write = |rule: &str, path: &str| allowed(&engine(&cwd, PermissionMode::Default, &[rule]), "Write", &json!({"file_path": path, "content": "x"}));
    let full = |path: &str| cwd.join(path).display().to_string();
    for (rule, path) in [
        ("Write(src/**)", "src/a.rs".to_string()),
        ("Write(src/**)", "./src/deep/a.rs".to_string()),
        ("Write(src/**)", "docs/../src/a.rs".to_string()),
        ("Write(src/**)", full("src/a.rs")),
        ("Write(./src/*)", "src/a.rs".to_string()),
        ("Write(/src/**)", "src/a.rs".to_string()),
        ("Write(**/*.md)", "a.md".to_string()),
        ("Write(**/*.md)", "docs/a.md".to_string()),
        ("Write(*.md)", "docs/a.md".to_string()),
        ("Write(app.py)", "app.py".to_string()),
        ("Write(../beside/**)", "../beside/a.md".to_string()),
        ("Write(*)", "../beside/a.md".to_string()),
        ("Write", "../beside/a.md".to_string()),
    ] {
        assert!(write(rule, &path), "{rule} does not allow {path}");
    }
    let named = format!("Write({}/**)", full("../beside").replace('\\', "/"));
    assert!(write(&named, "../beside/a.md"), "{named}");
    for (rule, path) in [
        ("Write(src/**)", "src/../a.rs"),
        ("Write(src/**)", "src/../../beside/a.rs"),
        ("Write(src/**)", "/src/a.rs"),
        ("Write(src/**)", "srcs/a.rs"),
        ("Write(*.md)", "../beside/a.md"),
        ("Write(**/*.md)", "../beside/a.md"),
        ("Write(app.py)", "../app.py"),
        ("Edit(src/**)", "src/a.rs"),
    ] {
        assert!(!write(rule, path), "{rule} allows {path}");
    }
    #[cfg(unix)]
    {
        assert!(!write("Write(src/**)", "src/link/a.rs"));
        assert!(write("Write(src/link/**)", "src/link/a.rs"), "the link itself was named");
    }
}

#[test]
fn a_call_is_judged_by_the_file_its_tool_goes_by() {
    let (_dir, cwd) = project();
    let write = json!({"file_path": "../beside/a.txt", "path": "src/a.txt", "notebook_path": "src/a.ipynb", "content": "x"});
    let notebook = json!({"notebook_path": "../beside/a.ipynb", "file_path": "src/a.ipynb", "path": "src/a.ipynb", "new_source": "x"});
    for (tool, call) in [("Write", &write), ("NotebookEdit", &notebook)] {
        assert!(!allowed(&engine(&cwd, PermissionMode::Default, &[&format!("{tool}(src/**)")]), tool, call), "{tool} by a rule");
        assert!(!allowed(&engine(&cwd, PermissionMode::AcceptEdits, &[]), tool, call), "{tool} where edits are accepted");
        let e = engine(&cwd, PermissionMode::Default, &[]);
        e.remember_session("Edit", &json!({"file_path": "src/b.txt"}));
        assert!(!allowed(&e, tool, call), "{tool} by an answer on this folder's files");
    }
}

#[test]
fn a_lasting_answer_on_a_change_here_covers_none_elsewhere() {
    let (_dir, cwd) = project();
    let patch = |path: &str| json!({"patch": format!("*** Begin Patch\n*** Add File: {path}\n+x\n*** End Patch")});
    let symbol = |path: &str| json!({"file_path": path, "symbol": "main", "new_source": "fn main() {}"});
    let picture = |path: &str| json!({"action": "run", "name": "picture", "input": {"prompt": "a fox"}, "to": path});
    for (tool, here, there) in [("ApplyPatch", patch("src/a.rs"), patch("../beside/a.rs")), ("SymbolEdit", symbol("src/a.rs"), symbol("../beside/a.rs")), ("Generate", picture("src/a.png"), picture("../beside/a.png"))] {
        let e = engine(&cwd, PermissionMode::Default, &[]);
        assert!(!allowed(&e, tool, &here) && !allowed(&e, tool, &there), "{tool} asks first");
        e.remember_session(tool, &here);
        assert!(allowed(&e, tool, &here), "{tool} is asked about again");
        assert!(!allowed(&e, tool, &there), "{tool} goes elsewhere");
        // One elsewhere is allowed as it was shown, and no other.
        e.remember_session(tool, &there);
        assert!(allowed(&e, tool, &there), "{tool}");
    }
    let e = engine(&cwd, PermissionMode::Default, &[]);
    let install = |name: &str| json!({"action": "install", "name": name});
    e.remember_session("Plugins", &install("one"));
    assert!(allowed(&e, "Plugins", &install("one")) && !allowed(&e, "Plugins", &install("two")));
}

#[test]
fn the_rule_saved_for_edits_in_this_folder_stays_in_it() {
    let (_dir, cwd) = project();
    let e = engine(&cwd, PermissionMode::Default, &[&SessionGrant::WorkspaceEdits.rule_text()]);
    let edit = |path: &str| allowed(&e, "Edit", &json!({"file_path": path, "old_string": "a", "new_string": "b"}));
    assert!(edit("a.rs") && edit("src/deep/a.rs"));
    assert!(!edit("../beside/a.rs") && !edit(&cwd.join("../a.rs").display().to_string()) && !edit(".git/config"));
}

#[test]
fn letting_a_host_be_reached_allows_no_command() {
    let (_dir, cwd) = project();
    let send = json!({"command": "make upload TO=allowed-host.example"});
    let host = || SessionGrant::Domain("allowed-host.example".into());
    // The question came up, and was answered with no.
    crate::security::egress::set_grant_hint("Bash", &send, host());
    let e = engine(&cwd, PermissionMode::Default, &[]);
    e.grant_host("allowed-host.example");
    assert!(e.host_granted("allowed-host.example"));
    assert!(!allowed(&e, "Bash", &send));
    // Answered with "don't ask again", this command is covered as it stands.
    e.remember_session("Bash", &send);
    assert!(allowed(&e, "Bash", &send));
    assert!(!allowed(&e, "Bash", &json!({"command": "make install TO=allowed-host.example"})));
}

/// Calls of every tool, with something in every field, for every action.
fn every_call() -> Vec<(String, Value)> {
    fn filled(name: &str, about: &Value, yes: bool) -> Value {
        if let Some(first) = about["enum"].as_array().and_then(|all| all.first()) {
            return first.clone();
        }
        let kind = about["type"].as_str().or_else(|| about["type"].as_array().and_then(|kinds| kinds.first()?.as_str())).unwrap_or("string");
        match kind {
            "integer" | "number" => json!(1),
            "boolean" => json!(yes),
            "array" => json!([filled(name, &about["items"], yes)]),
            "object" => Value::Object(about["properties"].as_object().into_iter().flatten().map(|(name, about)| (name.clone(), filled(name, about, yes))).collect()),
            _ => match name {
                "command" | "code" | "check" => json!("touch made"),
                "patch" => json!("*** Begin Patch\n*** Add File: src/made.txt\n+x\n*** End Patch"),
                "url" => json!("https://example.org/x"),
                "path" | "file" | "file_path" | "to" | "program" => json!("src/made.txt"),
                "notebook_path" => json!("src/made.ipynb"),
                _ => json!("x"),
            },
        }
    }
    let mut out = Vec::new();
    for def in crate::tools::builtin_tool_defs() {
        let mut actions: Vec<Value> = def.input_schema["properties"]["action"]["enum"].as_array().cloned().unwrap_or_default();
        if def.name == "Browser" {
            use crate::tools::browser::{BROWSER_ACTIONS, ENDPOINTS};
            actions = BROWSER_ACTIONS.iter().map(|(action, _)| json!(action)).chain(ENDPOINTS.iter().map(|(action, ..)| json!(action))).collect();
        }
        for yes in [false, true] {
            let call = filled("", &json!({"type": "object", "properties": def.input_schema["properties"]}), yes);
            if actions.is_empty() {
                out.push((def.name.clone(), call));
                continue;
            }
            for action in &actions {
                let mut call = call.clone();
                call["action"] = action.clone();
                out.push((def.name.clone(), call));
            }
        }
    }
    for tool in ["mcp__files__write_file", "mcp__files__read_file", "mcp__other__send"] {
        out.push((tool.into(), json!({"path": "src/made.txt", "content": "x"})));
    }
    out
}

/// Whichever tool acts on a page or a screen: a yes to working there covers
/// nothing that sends, buys, deletes or gives access, and a mission holds all
/// of it. Only a yes to sending lasts.
#[test]
fn what_cannot_be_taken_back_is_asked_each_time() {
    use super::acts::{ADMITS, DELETES, POSTS, SPENDS};
    let (_dir, cwd) = project();
    let mut tried = std::collections::HashSet::new();
    for (tool, call) in every_call() {
        let placed = match tool.as_str() {
            "Browser" => json!({"@page": {"sites": ["shop.example"]}}),
            "Computer" => json!({"program": "Mail", "@desk": {}}),
            _ => continue,
        };
        let with = |acts: &[&str]| {
            let mut call = call.clone();
            // Its own words are judged as well; here only what was looked up.
            ["does", "target", "element"].iter().for_each(|k| drop(call.as_object_mut().unwrap().remove(*k)));
            for (key, value) in placed.as_object().unwrap() {
                call[key] = value.clone();
            }
            call[if tool == "Browser" { "@page" } else { "@desk" }]["acts"] = json!(acts);
            call
        };
        let e = engine(&cwd, PermissionMode::Default, &[]);
        if !matches!(e.check(&tool, &with(&[])), Decision::Ask(_)) {
            continue;
        }
        e.remember_session(&tool, &with(&[]));
        if !allowed(&e, &tool, &with(&[])) {
            continue;
        }
        tried.insert(tool.clone());
        for act in [SPENDS, DELETES, ADMITS, POSTS] {
            assert_eq!(super::external_effect(&tool, &with(&[act]), &cwd, &|_| true).as_deref(), Some(act), "{tool} {call}");
            assert!(!allowed(&e, &tool, &with(&[act])), "{tool}: {act}: {call}");
            let asked = e.as_asked(&tool, with(&[act]));
            e.remember_session(&tool, &asked);
            assert_eq!(allowed(&e, &tool, &with(&[act])), act == POSTS, "{tool}: {act} after a lasting yes: {call}");
        }
    }
    assert_eq!(tried.len(), 2, "{tried:?}");
}

/// The tool whose rules a call is meant to go by: a terminal's command is
/// one of Bash, a picture made from others is written.
fn judged_as(tool: &str, call: &Value) -> String {
    if let Some((tool, call)) = crate::tools::registry::permission_alias(tool, call) {
        return judged_as(&tool, &call);
    }
    if crate::tools::registry::makes(tool, call).is_some() { "Write".into() } else { tool.into() }
}

/// The calls somebody is asked about in a project without rules.
fn asked(cwd: &Path) -> Vec<(String, Value)> {
    let plain = engine(cwd, PermissionMode::Default, &[]);
    let all: Vec<(String, Value)> = every_call().into_iter().filter(|(tool, call)| matches!(plain.check(tool, call), Decision::Ask(_))).collect();
    for tool in ["Bash", "Write", "Edit", "MultiEdit", "NotebookEdit", "ApplyPatch", "SymbolEdit", "Terminal", "Browser", "Computer", "Agent", "Generate", "Plugins", "mcp__other__send"] {
        assert!(all.iter().any(|(asked, _)| asked == tool), "nobody is asked about {tool}: this test says nothing of it");
    }
    all
}

#[test]
fn a_rule_that_allows_one_tool_allows_no_other() {
    let (_dir, cwd) = project();
    let asked = asked(&cwd);
    let mut names: Vec<String> = every_call().into_iter().map(|(tool, _)| tool).collect();
    names.dedup();
    let mut wrong = Vec::new();
    for name in &names {
        for rule in [name.clone(), format!("{name}(*)"), format!("{name}(**)"), format!("{name}(src/**)")] {
            let e = engine(&cwd, PermissionMode::Default, &[&rule]);
            for (tool, call) in &asked {
                let own = judged_as(tool, call) == *name;
                let runs = allowed(&e, tool, call);
                if runs && !own {
                    wrong.push(format!("{rule} allows {tool} {call}"));
                }
                if !runs && own && rule == *name {
                    wrong.push(format!("{rule} does not allow {tool} {call}"));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn a_lasting_answer_on_one_tool_covers_no_other() {
    let (_dir, cwd) = project();
    // Every tool that changes files does so under one answer.
    let kind = |tool: &str, call: &Value| {
        let tool = judged_as(tool, call);
        if is_edit_tool(&tool) || crate::code::edit_targets(&tool, call, &cwd).is_some_and(|files| !files.is_empty()) { "files".to_string() } else { tool }
    };
    let mut seen = std::collections::HashMap::<String, usize>::new();
    let some: Vec<(String, Value)> = asked(&cwd)
        .into_iter()
        .filter(|(tool, _)| {
            let n = seen.entry(tool.clone()).or_default();
            *n += 1;
            *n <= 8
        })
        .collect();
    let mut wrong = Vec::new();
    for (tool, call) in &some {
        let e = engine(&cwd, PermissionMode::Default, &[]);
        e.remember_session(tool, call);
        for (other, its) in &some {
            if allowed(&e, other, its) && kind(tool, call) != kind(other, its) {
                wrong.push(format!("an answer on {tool} {call} covers {other} {its}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
