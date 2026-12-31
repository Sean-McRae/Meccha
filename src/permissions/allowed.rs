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
