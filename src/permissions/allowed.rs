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
