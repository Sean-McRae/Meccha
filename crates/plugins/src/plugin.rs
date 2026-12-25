//! What a plugin folder brings. The layout is the public one other coding
//! agents use, so a plugin made for them works here as it is: `skills/`,
//! `commands/`, `agents/`, `hooks/hooks.json`, `.mcp.json` and an optional
//! `.claude-plugin/plugin.json`. A folder that is only skills, or a project
//! that keeps them under `.claude/`, is read too. `instruments/` holds
//! Meccha's cards for models and programs.

use serde_json::{json, Map, Value};
use std::path::{Component, Path, PathBuf};

/// Where a manifest may be; the first one found is read.
pub const MANIFESTS: &[&str] = &[".meccha-plugin/plugin.json", ".claude-plugin/plugin.json", ".codex-plugin/plugin.json", "plugin.json"];

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Plugin {
    pub name: String,
    pub description: String,
    pub version: String,
    pub license: String,
    pub root: PathBuf,
    /// Kept across updates, for what the plugin itself stores.
    pub data: PathBuf,
    /// The skill files themselves.
    pub skills: Vec<PathBuf>,
    pub commands: Vec<PathBuf>,
    pub agents: Vec<PathBuf>,
    /// Hook maps, by event.
    pub hooks: Vec<Value>,
    /// Tool servers by name, their variables already filled in.
    pub servers: Map<String, Value>,
    /// Language servers by name: command, args, the endings they serve.
    pub languages: Map<String, Value>,
    /// Folders of instrument cards.
    pub instruments: Vec<PathBuf>,
    /// What was left out, and why.
    pub notes: Vec<String>,
}

impl Plugin {
    pub fn is_empty(&self) -> bool {
        self.skills.is_empty() && self.commands.is_empty() && self.agents.is_empty() && self.hooks.is_empty() && self.servers.is_empty() && self.languages.is_empty() && self.instruments.is_empty()
    }

    /// `2 skills, 1 tool server`.
    pub fn brings(&self) -> String {
        let cards = self.instruments.iter().map(|d| listed(d, "json").len()).sum::<usize>();
        let hooks = self.hooks.iter().filter_map(|h| h.as_object()).map(|h| h.len()).sum::<usize>();
        let parts: Vec<String> = [(self.skills.len(), "skill"), (self.commands.len(), "command"), (self.agents.len(), "agent"), (hooks, "hook"), (self.servers.len(), "tool server"), (self.languages.len(), "language server"), (cards, "instrument")]
            .into_iter()
            .filter(|(n, _)| *n > 0)
            .map(|(n, what)| format!("{n} {what}{}", if n == 1 { "" } else { "s" }))
            .collect();
        if parts.is_empty() { "nothing Meccha can use".into() } else { parts.join(", ") }
    }

    /// The commands it starts on this computer by itself, for the person to
    /// see before it is installed.
    pub fn runs(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for (name, server) in &self.servers {
            let command = server["command"].as_str().map(|c| {
                let args: Vec<&str> = server["args"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
                format!("{c} {}", args.join(" ")).trim().to_string()
            });
            out.push(format!("tool server {name}: {}", command.or_else(|| server["url"].as_str().map(str::to_string)).unwrap_or_default()));
        }
        for (name, server) in &self.languages {
            out.push(format!("language server {name}: {}", server["command"].as_str().unwrap_or("")));
        }
        for (event, matchers) in self.hooks.iter().filter_map(Value::as_object).flatten() {
            for hook in matchers.as_array().into_iter().flatten().flat_map(|m| m["hooks"].as_array().cloned().unwrap_or_default()) {
                let what = hook["command"].as_str().or(hook["url"].as_str()).unwrap_or("");
                if !what.is_empty() {
                    out.push(format!("on {event}: {what}"));
                }
            }
        }
        out
    }
}

/// `./a/b` inside `root`: relative, no way out, also not through a link.
pub fn inside(root: &Path, path: &str) -> Option<PathBuf> {
    let clean = Path::new(path.trim());
    if clean.components().any(|c| !matches!(c, Component::Normal(_) | Component::CurDir)) {
        return None;
    }
    // Without the `./` in it: these paths are shown and handed on.
    let full = clean.components().filter(|c| matches!(c, Component::Normal(_))).fold(root.to_path_buf(), |at, c| at.join(c));
    let (real, home) = (full.canonicalize().ok()?, root.canonicalize().ok()?);
    real.starts_with(home).then_some(full)
}

/// The files of `dir` with this ending, sorted, links left out.
fn listed(dir: &Path, ending: &str) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_file())).map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == ending)).collect();
    out.sort();
    out
}

/// The skills in a folder: itself one, or one in each folder below.
fn skills_in(dir: &Path, deep: usize) -> Vec<PathBuf> {
    let own = dir.join("SKILL.md");
    if own.symlink_metadata().is_ok_and(|m| m.is_file()) {
        return vec![own];
    }
    if deep == 0 {
        return Vec::new();
    }
    let mut below: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_dir())).map(|e| e.path()).collect();
    below.sort();
    below.iter().flat_map(|d| skills_in(d, deep - 1)).collect()
}

/// A field that is a path or a list of them.
fn paths(value: &Value) -> Vec<String> {
    match value {
        Value::String(one) => vec![one.clone()],
        Value::Array(many) => many.iter().filter_map(|v| v.as_str().map(str::to_string)).collect(),
        // `{"name": {"source": "./x.md"}}`
        Value::Object(map) => map.values().filter_map(|v| v["source"].as_str().map(str::to_string)).collect(),
        _ => Vec::new(),
    }
}

/// `value` with the plugin's own places filled in.
fn filled(value: &Value, root: &Path, data: &Path) -> Value {
    match value {
        Value::String(s) => {
            let mut s = s.clone();
            for name in ["CLAUDE", "MECCHA", "CODEX"] {
                s = s.replace(&format!("${{{name}_PLUGIN_ROOT}}"), &root.to_string_lossy()).replace(&format!("${{{name}_PLUGIN_DATA}}"), &data.to_string_lossy());
            }
            Value::String(s)
        }
        Value::Array(many) => many.iter().map(|v| filled(v, root, data)).collect(),
        Value::Object(map) => Value::Object(map.iter().map(|(k, v)| (k.clone(), filled(v, root, data))).collect()),
        other => other.clone(),
    }
}

fn from_file(path: &Path) -> Result<Value, String> {
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| e.to_string())
}

/// Read the plugin in `root`. `entry` is what a marketplace says about it.
pub fn read(root: &Path, entry: Option<&Value>, data: &Path) -> Plugin {
    let mut out = Plugin { root: root.to_path_buf(), data: data.to_path_buf(), ..Default::default() };
    let nothing = Value::Null;
    let entry = entry.unwrap_or(&nothing);
    let mut manifest = Value::Null;
    if let Some(path) = MANIFESTS.iter().map(|m| root.join(m)).find(|p| p.is_file()) {
        match from_file(&path) {
            Ok(v) if v.is_object() => manifest = v,
            Ok(_) => out.notes.push(format!("{} is not an object", path.display())),
            Err(why) => out.notes.push(format!("{}: {why}", path.display())),
        }
    }
    let text = |key: &str| [&manifest, entry].iter().find_map(|v| v[key].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string)).unwrap_or_default();
    out.name = text("name");
    if out.name.is_empty() {
        out.name = root.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    }
    (out.description, out.version, out.license) = (text("description"), text("version"), text("license"));

    let mut notes = Vec::new();
    let mut at = |path: &str| {
        let found = inside(root, path);
        if found.is_none() {
            notes.push(format!("{path} is not in the plugin"));
        }
        found
    };
    // Named folders and the usual one are both skills; for commands and
    // agents a named place stands instead of the usual one.
    let named = |key: &str| [&manifest, entry].iter().flat_map(|v| paths(&v[key])).collect::<Vec<String>>();
    let mut skills = skills_in(&root.join("skills"), 4);
    for path in named("skills") {
        if let Some(dir) = at(&path) {
            skills.extend(skills_in(&dir, 4));
        }
    }
    let mut files = |key: &str| {
        let own = named(key);
        if own.is_empty() {
            return listed(&root.join(key), "md");
        }
        own.iter().filter_map(|p| at(p)).flat_map(|p| if p.is_dir() { listed(&p, "md") } else { vec![p] }).collect()
    };
    (out.commands, out.agents) = (files("commands"), files("agents"));
    if skills.is_empty() {
        skills = skills_in(root, 0);
    }

    // `hooks/hooks.json` first, then what the manifests say.
    let mut hooks: Vec<Value> = Vec::new();
    let mut servers: Vec<Value> = Vec::new();
    let mut languages: Vec<Value> = Vec::new();
    for (list, usual, key, wrap) in [(&mut hooks, "hooks/hooks.json", "hooks", "hooks"), (&mut servers, ".mcp.json", "mcpServers", "mcpServers"), (&mut languages, ".lsp.json", "lspServers", "lspServers")] {
        let mut from: Vec<Value> = Vec::new();
        if root.join(usual).is_file() {
            from.push(Value::String(usual.into()));
        }
        for v in [&manifest, entry] {
            match &v[key] {
                Value::Array(many) => from.extend(many.iter().cloned()),
                Value::Null => {}
                one => from.push(one.clone()),
            }
        }
        for item in from {
            let value = match &item {
                Value::String(path) => match at(path).map(|p| from_file(&p)) {
                    Some(Ok(v)) => v,
                    Some(Err(why)) => {
                        out.notes.push(format!("{path}: {why}"));
                        continue;
                    }
                    None => continue,
                },
                other => other.clone(),
            };
            let inner = if value[wrap].is_object() { value[wrap].clone() } else { value };
            if inner.is_object() {
                list.push(filled(&inner, root, data));
            }
        }
    }
    for map in servers {
        out.servers.extend(map.as_object().cloned().unwrap_or_default());
    }
    for (name, server) in languages.iter().filter_map(Value::as_object).flatten() {
        // Each ending with its language there; here the endings are enough.
        let endings: Vec<String> = server["extensionToLanguage"].as_object().into_iter().flatten().map(|(e, _)| e.trim_start_matches('.').to_string()).collect();
        if server["command"].is_string() && !endings.is_empty() {
            out.languages.insert(name.clone(), json!({"command": server["command"], "args": server["args"].as_array().cloned().unwrap_or_default(), "filetypes": endings, "env": server["env"].as_object().cloned().unwrap_or_default(), "initOptions": server["initializationOptions"], "settings": server["settings"]}));
        }
    }
    out.hooks = hooks;
    out.hooks.dedup();
    if root.join("instruments").is_dir() {
        out.instruments.push(root.join("instruments"));
    }

    // A project that keeps its skills where an agent finds them while
    // working in it, and says nothing about being a plugin.
    out.skills = skills;
    if out.is_empty() {
        for home in [".meccha", ".claude", ".agents", ".codex"] {
            let home = root.join(home);
            let (s, c, a) = (skills_in(&home.join("skills"), 4), listed(&home.join("commands"), "md"), listed(&home.join("agents"), "md"));
            if !(s.is_empty() && c.is_empty() && a.is_empty()) {
                (out.skills, out.commands, out.agents) = (s, c, a);
                break;
            }
        }
    }
    // Or simply a folder of skills.
    if out.is_empty() {
        out.skills = skills_in(root, 2);
    }
    let mut seen = std::collections::BTreeSet::new();
    out.skills.retain(|p| seen.insert(p.canonicalize().unwrap_or_else(|_| p.clone())));
    notes.dedup();
    out.notes.extend(notes);
    for (key, what) in [("outputStyles", "output styles"), ("workflows", "workflows"), ("channels", "channels")] {
        if !manifest[key].is_null() || !entry[key].is_null() {
            out.notes.push(format!("its {what} are not used by Meccha"));
        }
    }
    out
}
