//! The files a call names, wherever in it they stand: in a list, in the
//! steps of a batch, in arguments sent as text, as a `file://` address. The
//! rules on files, the sealed checks and the protected files all go by this,
//! so that a rule holds whichever tool gets to a file. A tool's new field
//! that takes a file fails `files_tests` until it is named here. Its second
//! names ([`crate::tools::names`]) are judged as the first.

use super::is_edit_tool;
use crate::config::resolve_user_path;
use crate::tools::names::means;
use meccha_desk::hands;
use serde_json::Value;
use std::path::{Path, PathBuf};

/// How a field names files.
#[derive(Clone, Copy, PartialEq)]
enum Names {
    /// It is read (by an edit tool, or a server's tool that says it changes
    /// files, written too).
    File,
    /// It is made or changed.
    Made,
    /// Any text, a file only where one of that name is there.
    Perhaps,
}

/// What names a file in any tool, a server's too.
const ANYWHERE: &[&str] = &["file_path", "notebook_path", "path", "paths", "file", "files", "source", "destination"];

/// What else does, tool by tool.
const OF_TOOL: &[(&str, &[(&str, Names)])] = &[
    (
        "Browser",
        &[
            ("file_name", Names::File),
            ("files_to_display", Names::File),
            ("shot_a", Names::File),
            ("shot_b", Names::File),
            ("img_a", Names::File),
            ("img_b", Names::File),
            ("har", Names::Made),
            // A field that takes a file is given one by its name.
            ("fields", Names::Perhaps),
        ],
    ),
    // A program opened with a file, by any of the names `open` goes by, a path
    // typed into its file dialog, and a file dragged or clicked by its name.
    (
        "Computer",
        &[
            ("name", Names::Perhaps),
            ("url", Names::Perhaps),
            ("program", Names::Perhaps),
            ("target", Names::Perhaps),
            ("to", Names::Perhaps),
            ("args", Names::Perhaps),
            ("text", Names::Perhaps),
            ("value", Names::Perhaps),
            ("fields", Names::Perhaps),
            // The sound that `listen` saves.
            ("keep", Names::Made),
        ],
    ),
    ("Generate", &[("to", Names::Made), ("input", Names::Perhaps)]),
    ("Monitor", &[("watch", Names::File)]),
    // A plugin in a folder, and the file every attempt makes.
    ("Plugins", &[("name", Names::File)]),
    ("BestOf", &[("result", Names::File)]),
];

/// Tools whose every text may hold an address they open.
const OPENS_ADDRESSES: &[&str] = &["Browser", "Computer"];

fn names(tool: &str, field: &str) -> Option<Names> {
    let own = OF_TOOL.iter().find(|(t, _)| *t == tool).and_then(|(_, fields)| fields.iter().find(|(f, _)| *f == field));
    let known = own.map(|(_, how)| *how).or_else(|| ANYWHERE.contains(&field).then_some(Names::File));
    known.or_else(|| names(tool, means(tool, field)?))
}

/// The rules know that `field` may name a file.
#[cfg(test)]
pub(super) fn may_name_a_file(tool: &str, field: &str) -> bool {
    names(tool, field).is_some()
}

/// The files a call reads or changes, as far as its arguments name them,
/// whichever tool it is; `true` for the ones it changes.
pub(super) fn files_of(tool: &str, input: &Value, cwd: &Path) -> Vec<(PathBuf, bool)> {
    if let Some(targets) = crate::code::edit_targets(tool, input, cwd) {
        return targets.into_iter().map(|path| (path, true)).collect();
    }
    // A command's files are found by what it does (`reached`).
    if tool == "Bash" {
        return Vec::new();
    }
    let mut out = Vec::new();
    // What a tool itself says it reads or makes.
    let read = crate::tools::registry::reads(tool, input).unwrap_or_default();
    let (made, from) = crate::tools::registry::makes(tool, input).map(|(file, from)| (Some(file), from)).unwrap_or_default();
    out.extend(read.iter().chain(&from).map(|raw| (resolve_user_path(raw, cwd), false)));
    out.extend(made.iter().filter(|raw| !raw.trim().is_empty()).map(|raw| (resolve_user_path(raw, cwd), true)));
    // A server's tool is known by its name only: one that says it changes
    // files is held to the rules on changing them too.
    let changes = tool.starts_with("mcp__") && ["write", "edit", "create", "delete", "remove", "move", "append", "update"].iter().any(|verb| tool.to_ascii_lowercase().contains(verb));
    let mut walk = Walk { tool, cwd, changes, opens: false, out: &mut out };
    walk.value("", None, input);
    out
}

struct Walk<'a> {
    tool: &'a str,
    cwd: &'a Path,
    changes: bool,
    /// The step that is walked opens what it names: a folder too, and that
    /// shows what is in it.
    opens: bool,
    out: &'a mut Vec<(PathBuf, bool)>,
}

impl Walk<'_> {
    fn value(&mut self, field: &str, how: Option<Names>, value: &Value) {
        match value {
            Value::Object(o) => {
                let around = self.opens;
                if self.tool == "Computer" && (field.is_empty() || o.contains_key("action")) {
                    self.opens = hands::action(value) == "open";
                }
                for (key, inner) in o {
                    // What is set below a field that may hold files may too.
                    let below = how.filter(|h| *h == Names::Perhaps);
                    self.value(key, names(self.tool, key).or(below), inner);
                }
                self.opens = around;
            }
            Value::Array(all) => all.iter().for_each(|one| self.value(field, how, one)),
            Value::String(text) => self.text(field, how, text),
            _ => {}
        }
    }

    fn there(&self, path: &Path) -> bool {
        path.is_file() || self.opens && path.is_dir()
    }

    fn text(&mut self, field: &str, how: Option<Names>, text: &str) {
        // Some models send a list or an object as text, and the tools read it.
        if (how.is_some() || matches!(field, "params" | "steps") || means(self.tool, field) == Some("steps")) && text.trim_start().starts_with(['{', '[']) {
            if let Ok(inner @ (Value::Object(_) | Value::Array(_))) = serde_json::from_str::<Value>(text) {
                return self.value(field, how, &inner);
            }
        }
        if how.is_some() || matches!(field, "url" | "uri" | "href") || OPENS_ADDRESSES.contains(&self.tool) {
            for file in addressed(text) {
                self.push(file, Names::File);
            }
        }
        let raw = text.trim();
        let Some(how) = how.filter(|_| !raw.is_empty() && !raw.contains("://")) else { return };
        if how == Names::Perhaps && (raw.len() > 1_000 || raw.contains('\n')) {
            return;
        }
        let path = resolve_user_path(raw, self.cwd);
        if how != Names::Perhaps || self.there(&path) {
            self.push(path, how);
        } else if field == "args" || means(self.tool, field) == Some("args") {
            // What a program is started with: several in one text, and a file
            // behind the name of an option (`--open=notes.txt`).
            for word in raw.split_whitespace() {
                let bare = |w: &str| resolve_user_path(w.trim_matches(['"', '\'']), self.cwd);
                let behind = word.split_once('=').map(|(_, file)| bare(file));
                for path in [Some(bare(word)), behind].into_iter().flatten() {
                    if self.there(&path) {
                        self.push(path, how);
                    }
                }
            }
        }
    }

    fn push(&mut self, path: PathBuf, how: Names) {
        let edits = is_edit_tool(self.tool);
        if how != Names::Made && !edits {
            self.out.push((path.clone(), false));
        }
        if how == Names::Made || edits || self.changes {
            self.out.push((path, true));
        }
    }
}

/// The local files whose addresses stand in `text`.
fn addressed(text: &str) -> Vec<PathBuf> {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| regex::Regex::new(r#"(?i)\bfile:/[^\s'"`<>]*"#).expect("a valid pattern"));
    re.find_iter(text)
        .filter_map(|m| {
            let url = reqwest::Url::parse(m.as_str().trim_end_matches([')', ']', '}', ',', ';'])).ok()?;
            let path = url.to_file_path().unwrap_or_else(|_| PathBuf::from(url.path()));
            Some(crate::security::paths::resolve_real(&crate::config::normalize_path(&path)))
        })
        .collect()
}
