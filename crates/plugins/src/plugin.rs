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
    /// Its own commands, for the shell the model works in.
    pub bin: Option<PathBuf>,
    /// What it asks its user for (`userConfig`).
    pub settings: Vec<Setting>,
    /// Other plugins it works with (`dependencies`): `name` or `name@market`.
    pub needs: Vec<String>,
    /// The programs it was made for, each with the version it says
    /// (`engines`, as in an npm package): `blender`, `>=5.2`.
    pub engines: Vec<(String, String)>,
    /// What else it needs, in its maker's words (`compatibility`).
    pub compatibility: String,
    /// Read from a project's own folder (`.claude`): its texts and scripts
    /// expect that folder where the work is.
    pub home: Option<&'static str>,
    /// What was left out, and why.
    pub notes: Vec<String>,
}

/// A value a plugin asks its user for.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Setting {
    pub key: String,
    /// What it is for, in the plugin's words.
    pub about: String,
    pub required: bool,
    /// Never shown, and never put in a text the model reads.
    pub secret: bool,
    pub value: Option<String>,
}

/// The moments Meccha runs hooks at; a hook on another one never runs.
pub const EVENTS: &[&str] = &["PreToolUse", "PostToolUse", "PostToolUseFailure", "PostToolBatch", "UserPromptSubmit", "SessionStart", "SessionEnd", "Stop", "SubagentStart", "SubagentStop", "PreCompact", "PostCompact", "Notification"];

/// Where a plugin's own values are kept, in its data folder.
pub const VALUES: &str = ".settings.json";

impl Plugin {
    pub fn is_empty(&self) -> bool {
        self.skills.is_empty() && self.commands.is_empty() && self.agents.is_empty() && self.hooks.is_empty() && self.servers.is_empty() && self.languages.is_empty() && self.instruments.is_empty() && self.bin.is_none()
    }

    /// `2 skills, 1 tool server`.
    pub fn brings(&self) -> String {
        let cards = self.instruments.iter().map(|d| listed(d, "json").len()).sum::<usize>();
        let hooks = self.hooks.iter().filter_map(|h| h.as_object()).map(|h| h.len()).sum::<usize>();
        let programs = self.bin.iter().map(|d| std::fs::read_dir(d).into_iter().flatten().count()).sum::<usize>();
        let parts: Vec<String> = [(self.skills.len(), "skill"), (self.commands.len(), "command"), (self.agents.len(), "agent"), (hooks, "hook"), (self.servers.len(), "tool server"), (self.languages.len(), "language server"), (cards, "instrument"), (programs, "shell command")]
            .into_iter()
            .filter(|(n, _)| *n > 0)
            .map(|(n, what)| format!("{n} {what}{}", if n == 1 { "" } else { "s" }))
            .collect();
        if parts.is_empty() { "nothing Meccha can use".into() } else { parts.join(", ") }
    }

    /// The commands it starts on this computer by itself, for the person to
    /// see before it is installed.
    pub fn runs(&self) -> Vec<String> {
        let secrets: Vec<&str> = self.settings.iter().filter(|s| s.secret).filter_map(|s| s.value.as_deref()).filter(|v| !v.is_empty()).collect();
        self.starts().into_iter().map(|line| secrets.iter().fold(line, |l, s| l.replace(s, "…"))).collect()
    }

    fn starts(&self) -> Vec<String> {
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
                let args: String = hook["args"].as_array().into_iter().flatten().filter_map(Value::as_str).map(|a| format!(" {a}")).collect();
                if !what.is_empty() {
                    out.push(format!("on {event}: {what}{args}"));
                }
            }
        }
        out
    }

    /// `text` with the plugin's places and its user's values filled in, for
    /// a skill, command or agent. A secret is named, never shown.
    pub fn fill(&self, text: &str) -> String {
        let mut text = places(text, &self.root, &self.data);
        for s in &self.settings {
            let mark = format!("${{user_config.{}}}", s.key);
            if text.contains(&mark) {
                let value = if s.secret { format!("[{} is kept secret]", s.key) } else { s.value.clone().unwrap_or_else(|| format!("[{} is not set]", s.key)) };
                text = text.replace(&mark, &value);
            }
        }
        // Another agent names a plugin's tools after the plugin too.
        for server in self.servers.keys() {
            text = text.replace(&format!("mcp__plugin_{}_{server}__", self.name), &format!("mcp__{server}__"));
        }
        text
    }

    /// The skills in its folder beside those it brings: what lies inside
    /// another skill's folder, and what a marketplace left out. The files
    /// are here, so they open by name.
    pub fn more(&self) -> Vec<PathBuf> {
        let mut out = Vec::new();
        everywhere(&self.root, 7, &mut out);
        out.retain(|p| !self.skills.contains(p));
        out
    }

    /// What it still needs from its user.
    pub fn unset(&self) -> impl Iterator<Item = &Setting> {
        self.settings.iter().filter(|s| s.required && s.value.is_none())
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
    let (real, home) = (meccha_sys::path::canonicalize(&full).ok()?, meccha_sys::path::canonicalize(&root).ok()?);
    real.starts_with(home).then_some(full)
}

/// The files of `dir` with this ending, sorted, links left out.
fn listed(dir: &Path, ending: &str) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_file())).map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == ending)).collect();
    out.sort();
    out
}

/// The same, with the folders below. A folder's own README is for people.
fn listed_deep(dir: &Path, ending: &str, deep: usize) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = listed(dir, ending).into_iter().filter(|p| !p.file_stem().is_some_and(|s| s.eq_ignore_ascii_case("readme"))).collect();
    if deep > 0 {
        let mut below: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_dir())).map(|e| e.path()).collect();
        below.sort();
        out.extend(below.iter().flat_map(|d| listed_deep(d, ending, deep - 1)));
    }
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

/// Every skill below `dir`, also inside another one. What is hidden or
/// fetched by a program belongs to somebody else.
fn everywhere(dir: &Path, deep: usize, out: &mut Vec<PathBuf>) {
    let own = dir.join("SKILL.md");
    if own.symlink_metadata().is_ok_and(|m| m.is_file()) {
        out.push(own);
    }
    if deep == 0 {
        return;
    }
    let mut below: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_dir())).filter(|e| e.file_name().to_str().is_some_and(|n| !n.starts_with('.') && n != "node_modules")).map(|e| e.path()).collect();
    below.sort();
    below.iter().for_each(|d| everywhere(d, deep - 1, out));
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

fn places(text: &str, root: &Path, data: &Path) -> String {
    ["CLAUDE", "MECCHA", "CODEX"].iter().fold(text.to_string(), |s, name| {
        s.replace(&format!("${{{name}_PLUGIN_ROOT}}"), &meccha_sys::path::shown(root)).replace(&format!("${{{name}_PLUGIN_DATA}}"), &meccha_sys::path::shown(data))
    })
}

/// `value` with the plugin's own places and its user's values filled in.
fn filled(value: &Value, root: &Path, data: &Path, settings: &[Setting]) -> Value {
    match value {
        Value::String(s) => Value::String(settings.iter().fold(places(s, root, data), |s, one| s.replace(&format!("${{user_config.{}}}", one.key), one.value.as_deref().unwrap_or("")))),
        Value::Array(many) => many.iter().map(|v| filled(v, root, data, settings)).collect(),
        Value::Object(map) => Value::Object(map.iter().map(|(k, v)| (k.clone(), filled(v, root, data, settings))).collect()),
        other => other.clone(),
    }
}

/// What the plugin asks for, with what was given or its own default.
fn settings(asked: &Value, data: &Path) -> Vec<Setting> {
    let given = from_file(&data.join(VALUES)).unwrap_or_default();
    let plain = |v: &Value| match v {
        Value::Null => None,
        Value::String(s) => Some(s.clone()),
        other => Some(other.to_string()),
    };
    asked.as_object().into_iter().flatten().map(|(key, v)| {
        let said = |k: &str| v[k].as_str().unwrap_or("").trim().to_string();
        let about = [said("title"), said("description")].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(": ");
        let on = |k: &str| v[k].as_bool() == Some(true);
        Setting { key: key.clone(), about, required: on("required"), secret: on("sensitive"), value: plain(&given[key]).or_else(|| plain(&v["default"])) }
    }).collect()
}

/// The hooks Meccha can run, each with the environment its script expects;
/// the others are named in `notes`.
fn usable(hooks: &Value, environment: &Map<String, Value>, notes: &mut Vec<String>) -> Value {
    let mut out = Map::new();
    for (event, matchers) in hooks.as_object().into_iter().flatten().filter(|(event, _)| *event != "modules") {
        if !EVENTS.contains(&event.as_str()) {
            notes.push(format!("its hook on {event}: Meccha has no such moment"));
            continue;
        }
        let mut kept = Vec::new();
        for matcher in matchers.as_array().into_iter().flatten() {
            let mut matcher = matcher.clone();
            let own: Vec<Value> = matcher["hooks"].as_array().into_iter().flatten().filter_map(|hook| {
                let kind = hook["type"].as_str().unwrap_or("command");
                let command = hook["command"].as_str().unwrap_or("");
                if !matches!(kind, "command" | "http") {
                    notes.push(format!("its {kind} hook on {event}: Meccha runs commands and web addresses only"));
                    return None;
                }
                if command.contains("${user_config.") {
                    notes.push(format!("its hook on {event}: it puts a setting straight into a shell command"));
                    return None;
                }
                let mut hook = hook.clone();
                if kind == "command" {
                    hook["env"] = Value::Object(environment.clone());
                }
                Some(hook)
            }).collect();
            if !own.is_empty() && matcher.is_object() {
                matcher["hooks"] = Value::Array(own);
                kept.push(matcher);
            }
        }
        if !kept.is_empty() {
            out.insert(event.clone(), Value::Array(kept));
        }
    }
    Value::Object(out)
}

fn from_file(path: &Path) -> Result<Value, String> {
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| e.to_string())
}

/// The programs a manifest or a list names: `"engines": {"node": ">=22"}`.
pub fn engines(said: &Value) -> Vec<(String, String)> {
    said["engines"].as_object().into_iter().flatten().filter_map(|(name, version)| Some((name.trim().to_string(), version.as_str()?.trim().to_string()))).filter(|(name, _)| !name.is_empty() && !name.starts_with('-') && name.chars().all(|c| c.is_ascii_alphanumeric() || "._+-".contains(c))).collect()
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
    // A list that names some skills of its own repository means only those.
    let picked = !entry["skills"].is_null() && manifest["skills"].is_null() && entry["source"].as_str().is_some_and(|s| s.trim_matches(['.', '/']).is_empty());
    let mut skills = if picked { Vec::new() } else { skills_in(&root.join("skills"), 4) };
    for path in named("skills") {
        if let Some(dir) = at(&path) {
            skills.extend(skills_in(&dir, 4));
        }
    }
    let mut files = |key: &str| {
        let own = named(key);
        if own.is_empty() {
            return listed_deep(&root.join(key), "md", 3);
        }
        own.iter().filter_map(|p| at(p)).flat_map(|p| if p.is_dir() { listed_deep(&p, "md", 3) } else { vec![p] }).collect()
    };
    (out.commands, out.agents) = (files("commands"), files("agents"));
    if skills.is_empty() {
        skills = skills_in(root, 0);
    }

    let asked = if manifest["userConfig"].is_object() { &manifest["userConfig"] } else { &entry["userConfig"] };
    out.settings = settings(asked, data);
    out.needs = [&manifest, entry].iter().flat_map(|v| v["dependencies"].as_array().cloned().unwrap_or_default()).filter_map(|d| {
        let name = d.as_str().or(d["name"].as_str())?.to_string();
        Some(d["marketplace"].as_str().map_or(name.clone(), |m| format!("{name}@{m}")))
    }).collect();
    out.needs.dedup();
    out.compatibility = text("compatibility");
    out.engines = engines(&manifest);
    for one in engines(entry) {
        if !out.engines.iter().any(|(name, _)| *name == one.0) {
            out.engines.push(one);
        }
    }
    out.bin = inside(root, "bin").filter(|b| std::fs::read_dir(b).is_ok_and(|mut d| d.next().is_some()));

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
                list.push(inner);
            }
        }
    }
    let mut environment = Map::new();
    environment.insert("CLAUDE_PLUGIN_ROOT".into(), json!(meccha_sys::path::shown(root)));
    environment.insert("CLAUDE_PLUGIN_DATA".into(), json!(meccha_sys::path::shown(data)));
    environment.insert("CLAUDE_PROJECT_DIR".into(), json!("${CLAUDE_PROJECT_DIR}"));
    for (name, server) in servers.iter().filter_map(Value::as_object).flatten() {
        let mut server = filled(server, root, data, &out.settings);
        if server["command"].is_string() {
            let mut all = environment.clone();
            all.extend(server["env"].as_object().cloned().unwrap_or_default());
            server["env"] = Value::Object(all);
        }
        out.servers.insert(name.clone(), server);
    }
    for (name, server) in languages.iter().filter_map(Value::as_object).flatten() {
        let server = &filled(server, root, data, &out.settings);
        // Each ending with its language there; here the endings are enough.
        let endings: Vec<String> = server["extensionToLanguage"].as_object().into_iter().flatten().map(|(e, _)| e.trim_start_matches('.').to_string()).collect();
        if server["command"].is_string() && !endings.is_empty() {
            out.languages.insert(name.clone(), json!({"command": server["command"], "args": server["args"].as_array().cloned().unwrap_or_default(), "filetypes": endings, "env": server["env"].as_object().cloned().unwrap_or_default(), "initOptions": server["initializationOptions"], "settings": server["settings"]}));
        }
    }
    for one in &out.settings {
        if let Some(value) = &one.value {
            environment.insert(format!("CLAUDE_PLUGIN_OPTION_{}", one.key.to_uppercase()), json!(value));
        }
    }
    out.hooks = hooks.iter().map(|h| filled(&usable(h, &environment, &mut out.notes), root, data, &out.settings)).filter(|h| h.as_object().is_some_and(|h| !h.is_empty())).collect();
    out.hooks.dedup();
    if root.join("instruments").is_dir() {
        out.instruments.push(root.join("instruments"));
    }

    // A project that keeps its skills where an agent finds them while
    // working in it, and says nothing about being a plugin.
    out.skills = skills;
    if out.is_empty() {
        for name in [".meccha", ".claude", ".agents", ".codex"] {
            let home = root.join(name);
            let (s, c, a) = (skills_in(&home.join("skills"), 4), listed_deep(&home.join("commands"), "md", 3), listed_deep(&home.join("agents"), "md", 3));
            if !(s.is_empty() && c.is_empty() && a.is_empty()) {
                (out.skills, out.commands, out.agents, out.home) = (s, c, a, Some(name));
                break;
            }
        }
    }
    // Or simply a folder of skills.
    if out.is_empty() {
        out.skills = skills_in(root, 2);
    }
    let mut seen = std::collections::BTreeSet::new();
    out.skills.retain(|p| seen.insert(meccha_sys::path::canonicalize(&p).unwrap_or_else(|_| p.clone())));
    notes.dedup();
    out.notes.extend(notes);
    for (key, folder, what) in [("outputStyles", "output-styles", "output styles"), ("workflows", "workflows", "workflows"), ("channels", "", "channels"), ("monitors", "monitors/monitors.json", "monitors"), ("themes", "themes", "themes")] {
        let said = [&manifest, entry].iter().any(|v| !v[key].is_null() || !v["experimental"][key].is_null());
        // The usual folder counts only where there is a plugin to speak of.
        if said || (manifest.is_object() && !folder.is_empty() && root.join(folder).exists()) {
            out.notes.push(format!("its {what} are not used by Meccha"));
        }
    }
    out
}
