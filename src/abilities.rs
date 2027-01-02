//! What there is to work with, now. Skills, plugins and tool servers come
//! and go while a session runs: the person installs one, an agent makes one.
//! There is one list of them, shared by a session and its helpers, and
//! everything that opens, names or offers one asks it. It begins as what
//! the start found (`context::load_context`); what comes later joins it
//! under the names it would have had then.
//!
//! The prompt an agent began with is never rewritten. What came since is
//! part of its live state (`agent::live_state`): said once with the newest
//! message, and again with the rest after the history was summed up.
//!
//! What joins by itself: an installed plugin (installing it was approved),
//! the person's own files, and a skill a file tool of this session wrote.
//! A file that appears in the folder in another way instructs nobody. A tool
//! server an agent makes starts under the question its command would get.

use crate::context::{LoadedContext, McpServerConfig, Skill};
use crate::mcp::{command_line, typed};
use crate::provider::ToolDef;
use crate::runtime::Runtime;
use crate::security::agreed;
use crate::tools::{ToolContext, ToolOutcome};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

/// Something that came, changed or went since the start.
#[derive(Clone, Debug, PartialEq)]
enum What {
    Plugin(String),
    Skill(String),
    Server(String),
    /// A kind of helper.
    Helper(String),
}

#[derive(Default)]
pub struct Abilities {
    inner: Mutex<Inner>,
}

#[derive(Default)]
struct Inner {
    now: Option<Arc<LoadedContext>>,
    /// What is news, each with the count of changes when it came.
    came: Vec<(What, u64)>,
    changes: u64,
    /// How the places outside the folder looked at the last look, as text.
    looked: Option<String>,
    began: bool,
    installed: Vec<PathBuf>,
    skills: BTreeMap<PathBuf, u64>,
    servers: BTreeMap<String, McpServerConfig>,
    /// Servers made here in an earlier session that wait for a yes.
    waiting: BTreeMap<String, McpServerConfig>,
    starting: HashSet<String>,
    /// Skill files in the folder that are not in use, as far as they are
    /// known or were spoken of.
    strangers: HashSet<PathBuf>,
    /// The skills opened so far that can be written, with their names, and
    /// whether one was spoken of in [`mended`].
    opened: BTreeMap<PathBuf, (String, bool)>,
    /// The files of the skills this session made.
    made: Vec<PathBuf>,
}

/// What a look at the places found to do.
enum Do {
    Start(String, McpServerConfig),
    Stop(String),
}

/// How long a request waits for a server that was added just before it.
const A_MOMENT: std::time::Duration = std::time::Duration::from_secs(2);
/// How a call reaches a tool that is not in an agent's list.
const THROUGH: &str = r#"ToolSearch {"tool": NAME, "input": {…}}"#;

impl Abilities {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// How many changes there were: an agent whose prompt is made now knows
    /// of these.
    pub fn changes(&self) -> u64 {
        self.lock().changes
    }

    /// Everything there is now, once anybody asked for it.
    pub fn known(&self) -> Option<Arc<LoadedContext>> {
        self.lock().now.clone()
    }
}

impl Inner {
    fn current(&mut self, rt: &Runtime) -> Arc<LoadedContext> {
        if self.now.is_none() {
            let found = &rt.loaded.found;
            (self.installed, self.skills, self.servers) = (found.installed.clone(), found.skills.clone(), found.servers.clone());
            self.strangers = folder_skills(&rt.cwd).into_iter().filter(|p| !rt.loaded.skills.values().any(|s| s.path == *p)).collect();
            self.now = Some(Arc::new(rt.loaded.clone()));
        }
        self.now.clone().expect("set above")
    }

    fn note(&mut self, what: What) {
        self.changes += 1;
        self.came.retain(|(w, _)| *w != what);
        self.came.push((what, self.changes));
    }

    fn change(&mut self, rt: &Runtime, change: impl FnOnce(&mut LoadedContext)) {
        let mut now = (*self.current(rt)).clone();
        change(&mut now);
        self.now = Some(Arc::new(now));
    }

    /// `skill` is in use from now on, in the place of one of its name.
    fn put(&mut self, rt: &Runtime, skill: Skill) {
        let name = skill.name.clone();
        self.change(rt, |now| {
            // One that got another name leaves its old one.
            now.skills.retain(|_, s| s.builtin || s.path != skill.path);
            now.skills.insert(skill.name.clone(), skill);
        });
        self.note(What::Skill(name));
    }

    fn take(&mut self, rt: &Runtime, name: &str) {
        self.change(rt, |now| {
            now.skills.remove(name);
            // What it stood in the place of is there again.
            now.skills.extend(crate::context::builtin_skills(&rt.config_dir).into_iter().filter(|s| s.name == name).map(|s| (s.name.clone(), s)));
        });
        self.note(What::Skill(name.to_string()));
    }

    /// What is different in the places outside the folder since the last
    /// look, taken into the list.
    fn look(&mut self, rt: &Runtime) -> Vec<Do> {
        let looks = looks(rt);
        if self.looked.as_ref() == Some(&looks) {
            return Vec::new();
        }
        self.looked = Some(looks);
        self.current(rt);
        let mut todo = Vec::new();

        // Plugins: the person installed them, here or in another window.
        let store = crate::plugins::store(&rt.config_dir);
        let on: Vec<_> = store.installed().unwrap_or_default().into_iter().filter(|i| i.enabled && i.root.is_dir()).collect();
        let roots: Vec<PathBuf> = on.iter().map(|i| i.root.clone()).collect();
        for root in std::mem::replace(&mut self.installed, roots.clone()) {
            if !roots.contains(&root) {
                self.unplug(rt, &root, &mut todo);
            }
        }
        for one in &on {
            let now = self.current(rt);
            // A session that was started without the installed ones stays so.
            if !now.found.installed.contains(&one.root) && !now.plugins.iter().any(|p| p.pack.root == one.root) {
                let mut plugin = store.read(one);
                // What it starts by itself waits for the person's yes, unless
                // they chose that nothing does: then it is for this session.
                if !rt.permissions.nothing_waits() {
                    agreed::sift_plugin(&agreed::Book::open(&rt.config_dir), &mut plugin);
                }
                self.plug(rt, &plugin, &mut todo);
            }
        }

        if !rt.loaded.found.own {
            return todo;
        }
        // The person's own skills.
        let files: BTreeMap<PathBuf, Skill> = crate::context::skill_files(&rt.config_dir.join("skills")).into_iter().filter_map(|p| Some((p.clone(), crate::context::skill_at(&p)?))).collect();
        let marks: BTreeMap<PathBuf, u64> = files.iter().map(|(p, s)| (p.clone(), s.mark())).collect();
        let before = std::mem::replace(&mut self.skills, marks);
        for path in before.keys().filter(|p| !files.contains_key(*p)) {
            let gone = self.current(rt).skills.values().find(|s| s.path == *path).map(|s| s.name.clone());
            if let Some(name) = gone {
                self.take(rt, &name);
            }
        }
        for (path, skill) in files {
            if before.get(&path) != Some(&skill.mark()) {
                self.put(rt, skill);
            }
        }
        // The person's own servers. A file that is being written has no end
        // yet: it is read at the next look.
        match crate::context::own_servers(&rt.config_dir) {
            Ok(servers) => {
                let before = std::mem::replace(&mut self.servers, servers.clone());
                let not = if rt.permissions.nothing_waits() { HashSet::new() } else { crate::context::servers_not_agreed(&rt.config_dir) };
                todo.extend(before.keys().filter(|n| !servers.contains_key(*n)).map(|n| Do::Stop(n.clone())));
                for (name, config) in servers {
                    match config.disabled {
                        _ if before.get(&name) == Some(&config) => {}
                        true => todo.push(Do::Stop(name)),
                        // Not by the person as far as is known: offered, and
                        // connecting it asks.
                        false if not.contains(&name) => {
                            self.waiting.insert(name.clone(), config);
                            self.note(What::Server(name));
                        }
                        false => todo.push(Do::Start(name, config)),
                    }
                }
            }
            Err(_) => self.looked = None,
        }
        // Those made here before run again where their command would run
        // without a question; the others are offered.
        if !std::mem::replace(&mut self.began, true) {
            for (name, config) in made(&rt.cwd) {
                if rt.mcp.config(&name).is_some() {
                    continue;
                }
                let judged = json!({"command": command_line(&config), "sandbox": false});
                let free = || rt.permissions.nothing_waits() || matches!(rt.permissions.check("Bash", &judged), crate::permissions::Decision::Allow);
                if config.command.is_some() && free() {
                    todo.push(Do::Start(name, config));
                } else {
                    self.waiting.insert(name.clone(), config);
                    self.note(What::Server(name));
                }
            }
        }
        todo
    }

    fn plug(&mut self, rt: &Runtime, plugin: &meccha_plugins::Plugin, todo: &mut Vec<Do>) {
        self.change(rt, |now| {
            let servers = now.plug_in(plugin, &rt.cwd);
            todo.extend(servers.into_iter().filter(|(_, c)| !c.disabled).map(|(name, config)| Do::Start(name, config)));
            crate::permissions::set_read_only_agents(&rt.cwd, &now.agents.values().cloned().collect::<Vec<_>>());
        });
        self.note(What::Plugin(plugin.name.clone()));
    }

    fn unplug(&mut self, rt: &Runtime, root: &Path, todo: &mut Vec<Do>) {
        let name = self.current(rt).plugins.iter().find(|p| p.pack.root == root).map(|p| p.name.clone());
        self.change(rt, |now| {
            now.found.installed.retain(|r| r != root);
            todo.extend(now.unplug(root).into_iter().map(Do::Stop));
        });
        if let Some(name) = name {
            self.note(What::Plugin(name));
        }
    }
}

/// The skill files in the folder and those above it that count for it.
fn folder_skills(cwd: &Path) -> Vec<PathBuf> {
    crate::context::trusted_ancestors(cwd).into_iter().flat_map(|dir| crate::context::skill_files(&dir.join(".meccha/skills"))).collect()
}

/// How the places outside the folder look, cheaply: when each file changed.
fn looks(rt: &Runtime) -> String {
    let mark = |path: &Path| {
        let meta = std::fs::metadata(path).ok();
        let when = meta.as_ref().and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos());
        format!("{} {when} {}\n", path.display(), meta.map_or(0, |m| m.len()))
    };
    let mut out = mark(&rt.config_dir.join("plugins/installed.json"));
    if rt.loaded.found.own {
        out.push_str(&mark(&rt.config_dir.join("mcp.json")));
        out.extend(crate::context::skill_files(&rt.config_dir.join("skills")).iter().map(|p| mark(p)));
    }
    out
}

impl Runtime {
    /// Everything there is to work with, now.
    pub fn now(&self) -> Arc<LoadedContext> {
        self.abilities.lock().current(self)
    }

    /// The kinds of helpers there are, now.
    pub fn kinds(&self) -> BTreeMap<String, crate::context::AgentDef> {
        let mut all = self.now().agents.clone();
        // Those that only this runtime has, such as the roles of a team.
        all.extend(self.agents.iter().filter(|(name, _)| !self.loaded.agents.contains_key(*name)).map(|(n, a)| (n.clone(), a.clone())));
        all
    }
}

/// Look whether something came or went, before a step. Servers start beside
/// the work; the step after they are there hears of them.
pub fn look_again(rt: &Arc<Runtime>) {
    let todo = rt.abilities.lock().look(rt);
    if !todo.is_empty() {
        let rt = rt.clone();
        tokio::spawn(async move { carry_out(&rt, todo).await });
    }
}

/// The same as a request begins: what the person added since the last one is
/// mostly meant for it. A server gets a moment to start, then goes on beside.
pub async fn meet(rt: &Arc<Runtime>) {
    let todo = rt.abilities.lock().look(rt);
    if !todo.is_empty() {
        let rt = rt.clone();
        let begun = tokio::spawn(async move { carry_out(&rt, todo).await });
        let _ = tokio::time::timeout(A_MOMENT, begun).await;
    }
}

/// The same, to the end: what was just installed is wanted now. What there
/// is to say of the servers that started, or did not.
pub async fn settle(rt: &Runtime) -> Vec<String> {
    let todo = rt.abilities.lock().look(rt);
    carry_out_and_tell(rt, todo, "Once that is mended, Plugins connect starts it anew.").await
}

/// `again`: what starts one anew that does not run.
async fn carry_out_and_tell(rt: &Runtime, todo: Vec<Do>, again: &str) -> Vec<String> {
    let started: Vec<String> = todo.iter().filter_map(|d| if let Do::Start(name, _) = d { Some(name.clone()) } else { None }).collect();
    let mut out = Vec::new();
    for (name, result) in started.into_iter().zip(carry_out(rt, todo).await) {
        out.push(match result {
            Ok(tools) => format!("The tool server {name} runs. {}", offered(&tools)),
            Err(why) => format!("The tool server {name} does not run: {why}\n{again}"),
        });
    }
    out
}

/// What a [`reload`] found to be different, by name.
#[derive(Default)]
pub struct Anew {
    pub came: Vec<String>,
    pub changed: Vec<String>,
    pub gone: Vec<String>,
    /// What of the folder waits until the person trusts it as it is now.
    pub waits: Vec<String>,
    /// What there is to say of tool servers, and of files nobody can read.
    pub notes: Vec<String>,
}

/// Everything is read from the disk again, as at the start: skills, commands,
/// kinds of helpers, plugins and tool servers. Only the person asks for it.
/// What lies in the folder joins where the folder is trusted as it is now;
/// where not, what was in use stays in use.
pub async fn reload(rt: &Runtime) -> Anew {
    let mut todo = {
        let mut inner = rt.abilities.lock();
        inner.looked = None;
        inner.look(rt)
    };
    let mut anew = Anew::default();
    if let Some(mut options) = rt.loaded.found.options.clone() {
        if !options.bare {
            options.trust = Some(!crate::security::trust::state(&rt.config_dir, &rt.cwd).restricted());
        }
        let mut fresh = crate::context::load_context(&options);
        let before = rt.now();
        anew.waits = fresh.restricted.clone();
        if !anew.waits.is_empty() {
            let here = |path: &Path| !path.starts_with(&rt.config_dir) && path.is_file();
            fresh.skills.extend(before.skills.iter().filter(|(_, s)| !s.builtin && s.plugin.is_none() && here(&s.path)).map(|(n, s)| (n.clone(), s.clone())));
            fresh.commands.extend(before.commands.iter().filter(|(_, c)| c.plugin.is_none() && here(&c.path)).map(|(n, c)| (n.clone(), c.clone())));
            for (name, agent) in &before.agents {
                fresh.agents.entry(name.clone()).or_insert_with(|| agent.clone());
            }
        }
        let skills = anew.compare(&before.skills, &fresh.skills, "/", |s| s.mark().to_string());
        let commands = anew.compare(&before.commands, &fresh.commands, "/", |c| format!("{c:?}"));
        let helpers = anew.compare(&before.agents, &fresh.agents, "", |a| format!("{a:?}"));
        anew.notes.extend(fresh.warnings.iter().filter(|w| !before.warnings.contains(w)).cloned());
        let statuses = rt.mcp.statuses();
        for (name, config) in fresh.mcp_servers.iter().filter(|(_, c)| !c.disabled) {
            let runs = statuses.iter().any(|s| s.name == *name && s.error.is_none());
            if !runs && !todo.iter().any(|d| matches!(d, Do::Start(n, _) | Do::Stop(n) if n == name)) {
                todo.push(Do::Start(name.clone(), config.clone()));
            }
        }
        let strangers = folder_skills(&rt.cwd).into_iter().filter(|p| !fresh.skills.values().any(|s| s.path == *p)).collect();
        crate::permissions::set_read_only_agents(&rt.cwd, &fresh.agents.values().cloned().collect::<Vec<_>>());
        let mut inner = rt.abilities.lock();
        inner.strangers = strangers;
        (inner.installed, inner.skills) = (fresh.found.installed.clone(), fresh.found.skills.clone());
        inner.change(rt, |now| {
            (now.skills, now.commands, now.agents, now.plugins) = (fresh.skills, fresh.commands, fresh.agents, fresh.plugins);
            now.mcp_servers.extend(fresh.mcp_servers);
            (now.gone, now.restricted) = (fresh.gone, fresh.restricted);
        });
        skills.into_iter().for_each(|name| inner.note(What::Skill(name)));
        helpers.into_iter().for_each(|name| inner.note(What::Helper(name)));
        inner.changes += u64::from(!commands.is_empty());
    }
    anew.notes.extend(carry_out_and_tell(rt, todo, "/reload tries it again.").await);
    anew
}

impl Anew {
    /// The names whose things are not what they were.
    fn compare<T>(&mut self, before: &BTreeMap<String, T>, now: &BTreeMap<String, T>, sign: &str, says: impl Fn(&T) -> String) -> Vec<String> {
        let mut names = Vec::new();
        for (name, one) in now {
            let to = match before.get(name) {
                None => &mut self.came,
                Some(was) if says(was) != says(one) => &mut self.changed,
                Some(_) => continue,
            };
            to.push(format!("{sign}{name}"));
            names.push(name.clone());
        }
        for name in before.keys().filter(|n| !now.contains_key(*n)) {
            self.gone.push(format!("{sign}{name}"));
            names.push(name.clone());
        }
        names
    }
}

/// The skills this session made that the person can open by their name.
pub fn new_skills(rt: &Runtime) -> Vec<String> {
    let inner = rt.abilities.lock();
    let Some(now) = inner.now.as_ref().filter(|_| !inner.made.is_empty()) else { return Vec::new() };
    now.skills.values().filter(|s| s.user_invocable && inner.made.contains(&s.path)).map(|s| s.name.clone()).collect()
}

async fn carry_out(rt: &Runtime, todo: Vec<Do>) -> Vec<Result<Vec<ToolDef>, String>> {
    let (mut start, mut told) = (Vec::new(), Vec::new());
    for one in todo {
        match one {
            Do::Start(name, config) => start.push((name, config)),
            Do::Stop(name) => {
                if rt.mcp.disconnect(&name) {
                    told.push(name);
                }
            }
        }
    }
    {
        let mut inner = rt.abilities.lock();
        told.into_iter().for_each(|name| inner.note(What::Server(name)));
        for (name, _) in &start {
            inner.starting.insert(name.clone());
            inner.note(What::Server(name.clone()));
        }
    }
    let mut all = Vec::new();
    for (name, config) in &start {
        all.push(start_one(rt, name, config));
    }
    futures_util::future::join_all(all).await
}

async fn start_one(rt: &Runtime, name: &str, config: &McpServerConfig) -> Result<Vec<ToolDef>, String> {
    let result = rt.mcp.connect(name, config, &rt.cwd).await;
    let mut inner = rt.abilities.lock();
    inner.starting.remove(name);
    // Again, for a helper that began meanwhile.
    inner.note(What::Server(name.to_string()));
    result
}

/// What a server that runs has, as it is called.
pub fn tools_of(rt: &Runtime, server: &str) -> Option<String> {
    Some(rt.mcp.defs_of(server)).filter(|tools| !tools.is_empty()).map(|tools| offered(&tools))
}

/// The tools of a server, as they are called.
fn offered(tools: &[ToolDef]) -> String {
    match tools {
        [] => "It has no tools.".into(),
        _ => format!("Its tools, called as {THROUGH} where they are not in your tool list: {}", tools.iter().map(called).collect::<Vec<_>>().join(", ")),
    }
}

/// A tool with the names of what it takes.
fn called(tool: &ToolDef) -> String {
    let needed: Vec<&str> = tool.input_schema["required"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let takes: Vec<String> = tool.input_schema["properties"].as_object().into_iter().flat_map(|p| p.keys()).map(|k| if needed.contains(&k.as_str()) { k.clone() } else { format!("{k}?") }).collect();
    format!("{}({})", tool.name, takes.join(", "))
}

/// What came, changed or went since an agent began (`since`, see
/// [`Abilities::changes`]), as a part of its live state. `may`: whether it
/// may use a tool; what it has no hands for it does not hear of.
pub fn news(rt: &Runtime, since: u64, may: &dyn Fn(&str) -> bool, window: usize) -> Option<String> {
    let (came, starting, waiting) = {
        let inner = rt.abilities.lock();
        if inner.changes <= since {
            return None;
        }
        (inner.came.iter().filter(|(_, n)| *n > since).map(|(w, _)| w.clone()).collect::<Vec<_>>(), inner.starting.clone(), inner.waiting.clone())
    };
    let now = rt.now();
    let words = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    let (opens, statuses) = (may("Skill"), rt.mcp.statuses());
    let server = |indent: &str, name: &str| -> String {
        let status = statuses.iter().find(|s| s.name == name);
        let (state, tools) = match (status, waiting.get(name)) {
            _ if starting.contains(name) => ("starts now; you hear when its tools are there".to_string(), Vec::new()),
            (Some(crate::mcp::McpServerStatus { error: Some(why), .. }), _) => (format!("does not run: {}", words(why)), Vec::new()),
            (Some(_), _) => {
                let tools: Vec<ToolDef> = rt.mcp.defs_of(name).into_iter().filter(|t| may(&t.name)).collect();
                if tools.is_empty() {
                    return String::new();
                }
                ("runs".to_string(), tools)
            }
            (None, Some(config)) => {
                // A value it is given may be a key: that is not said.
                let call = if config.env.is_empty() && config.command.is_some() { json!({"action": "connect", "name": name, "command": typed(config)}) } else { json!({"action": "connect", "name": name}) };
                (format!("made here before, not started; Plugins {call} starts it"), Vec::new())
            }
            (None, None) => ("stopped, its tools are gone".to_string(), Vec::new()),
        };
        let own = format!("[MCP server: {name}] ");
        let tools: String = tools.iter().map(|t| format!("  - {}: {}\n", called(t), words(t.description.trim_start_matches(&own)))).collect();
        format!("{indent}- {name} (tool server): {state}\n{tools}")
    };
    let mut rows = String::new();
    let of_plugins: HashSet<&String> = now.plugins.iter().filter(|p| came.contains(&What::Plugin(p.name.clone()))).flat_map(|p| &p.servers).collect();
    for what in &came {
        match what {
            What::Plugin(name) => match now.plugins.iter().rev().find(|p| p.name == *name) {
                None => rows.push_str(&format!("- {name} (plugin): no longer in use\n")),
                Some(plugin) => {
                    rows.push_str(&format!("- {name} (plugin): {}\n", words(&plugin.description)));
                    let mut row = |kind: &str, name: &str, about: &str| rows.push_str(&format!("  - {name}{kind}: {}\n", words(about)));
                    if opens {
                        plugin.skills.iter().filter_map(|n| now.skills.get(n)).for_each(|s| row("", &s.name, &s.description));
                        plugin.commands.iter().filter_map(|n| now.commands.get(n)).for_each(|c| row(" (command, opened like a skill)", &c.name, &c.description));
                    }
                    if may("Agent") {
                        plugin.agents.iter().filter_map(|n| now.agents.get(n)).for_each(|a| row(" (helper for the Agent tool)", &a.name, &a.description));
                    }
                    plugin.servers.iter().for_each(|n| rows.push_str(&server("  ", n)));
                }
            },
            What::Skill(name) if opens => match now.skills.get(name) {
                Some(skill) => rows.push_str(&format!("- {name}: {}\n", words(&skill.description))),
                None => rows.push_str(&format!("- {name} (skill): gone\n")),
            },
            What::Skill(_) => {}
            What::Helper(name) if may("Agent") => match now.agents.get(name) {
                Some(agent) => rows.push_str(&format!("- {name} (helper for the Agent tool): {}\n", words(&agent.description))),
                None => rows.push_str(&format!("- {name} (kind of helper): gone\n")),
            },
            What::Helper(_) => {}
            What::Server(name) if of_plugins.contains(name) => {}
            What::Server(name) => rows.push_str(&server("", name)),
        }
    }
    if rows.is_empty() {
        return None;
    }
    let call = if rows.contains("(tool server): runs") { format!(" Call a server's tool as {THROUGH} where it is not in your tool list.") } else { String::new() };
    let open = if opens { " Open a skill by its name with the Skill tool." } else { "" };
    Some(format!("Came since the start:{open}{call}\n{}", crate::skill_list::in_half_the_room(&rows, window).trim_end()))
}

// ---- what the session writes itself ----

/// A file tool that writes a skill, seen before it runs.
pub struct Writing {
    /// Each with what stood there before.
    skills: Vec<(PathBuf, Option<String>)>,
    servers: bool,
    kept: Option<crate::security::trust::Kept>,
}

/// Whether this call writes a skill or a list of servers.
pub fn before(ctx: &ToolContext, name: &str, input: &Value) -> Option<Writing> {
    let paths = match name {
        "Write" | "Edit" | "MultiEdit" => vec![crate::tools::resolve(ctx, input.get("file_path").and_then(Value::as_str)?)],
        _ => crate::code::edit_targets(name, input, &ctx.cwd)?,
    };
    let named = |p: &Path, name: &str| p.file_name().is_some_and(|n| n.eq_ignore_ascii_case(name));
    let inside = |p: &Path| crate::context::trusted_ancestors(&ctx.cwd).iter().any(|dir| p.starts_with(dir.join(".meccha/skills")));
    let servers = paths.iter().any(|p| named(p, ".mcp.json") || named(p, "mcp.json") && p.parent().is_some_and(|d| named(d, ".meccha")));
    let folder = paths.iter().any(|p| inside(p));
    let skills: Vec<_> = paths.into_iter().filter(|p| named(p, "SKILL.md")).map(|p| (p.clone(), crate::code::read_to_string(&p).ok())).collect();
    // A folder that was trusted stays so: what changed is the session's own.
    let kept = folder.then(|| crate::security::trust::Kept::before(&ctx.config_dir, &ctx.cwd, ".meccha/skills/"));
    (servers || folder || !skills.is_empty()).then_some(Writing { skills, servers, kept })
}

impl Writing {
    /// It is written: a skill is in use from now on. What the writer hears.
    pub fn done(self, ctx: &ToolContext) -> String {
        if let Some(kept) = self.kept {
            kept.after();
        }
        let mut out = String::new();
        for (path, was) in &self.skills {
            out.push_str(&wrote(ctx, path, was.as_deref()));
        }
        if self.servers {
            out.push_str("\nWriting this file starts nothing. Plugins {\"action\": \"connect\", \"name\": NAME, \"command\": COMMAND} starts a server now, tells you its tools or its errors, and keeps it for this folder.");
        }
        out
    }
}

fn wrote(ctx: &ToolContext, path: &Path, was: Option<&str>) -> String {
    let rt = &ctx.runtime;
    let now = rt.now();
    let own = crate::context::trusted_ancestors(&ctx.cwd).into_iter().map(|dir| dir.join(".meccha/skills")).chain([rt.config_dir.join("skills")]).any(|root| path.starts_with(root));
    let mut inner = rt.abilities.lock();
    // One of a plugin that is used where it lies.
    if let Some(pack) = now.plugins.iter().find(|p| path.starts_with(&p.pack.root)).filter(|_| !own) {
        let (root, store) = (pack.pack.root.clone(), crate::plugins::store(&rt.config_dir));
        let one = store.installed().unwrap_or_default().into_iter().find(|i| i.root == root);
        let plugin = one.map_or_else(|| meccha_plugins::read(&root, None, &store.dir().join("data/local")), |one| store.read(&one));
        // Its servers run as they did.
        inner.change(rt, |now| { now.plug_in(&plugin, &rt.cwd); });
        inner.note(What::Plugin(plugin.name.clone()));
        return format!("\nThe plugin {} is in use as it is now.", plugin.name);
    }
    if !own {
        return String::new();
    }
    let Some(skill) = crate::context::skill_at(path) else { return String::new() };
    let (name, torn, about, typed) = (skill.name.clone(), skill.torn, skill.description.clone(), skill.user_invocable);
    let key = path.parent().and_then(Path::file_name).unwrap_or_default().to_os_string();
    let holds_a_code = crate::code::read_to_string(path).is_ok_and(|text| crate::memory::codes::for_another_chat(&text) != text);
    let everywhere = rt.config_dir.join("skills");
    let here = !path.starts_with(&everywhere);
    if rt.loaded.found.own && !here {
        inner.skills.insert(path.to_path_buf(), skill.mark());
    }
    let record = crate::skill_record::written(ctx, &skill, was, &now.skills);
    inner.put(rt, skill);
    if was.is_none() && !inner.made.iter().any(|p| p == path) {
        inner.made.push(path.to_path_buf());
    }
    let theirs = if typed { format!(", and the person types /{name}") } else { String::new() };
    let mut out = format!("\nThe skill {name} is in use from now on, also by helpers: Skill {{\"skill\": \"{name}\"}} opens it{theirs}.{record}");
    if here && was.is_none() {
        out.push_str(&format!(" Only this folder has it. If it holds for such work anywhere, its place is {} instead.", meccha_sys::path::shown(&everywhere.join(key).join("SKILL.md"))));
    } else if !here {
        out.push_str(" Every folder has it.");
        if holds_a_code {
            out.push_str(" It seems to hold a code, a password or a key, and every folder reads it whole: if so, take that out now.");
        }
    }
    if torn {
        out.push_str(" Its header has no closing `---` line: put one above the text.");
    }
    if about.trim().is_empty() {
        out.push_str(" It has no `description:` in its header, and that is all others see of it: say there what it does and when it helps.");
    }
    out
}

/// `skill` was opened: when something fails and then goes with it open, it
/// may lack what was learned.
pub fn opened(rt: &Runtime, skill: &Skill) {
    if !skill.builtin && skill.plugin.is_none() {
        rt.abilities.lock().opened.entry(skill.path.clone()).or_insert((skill.name.clone(), false));
    }
}

/// A command that had failed went through. Of the skills that are open and
/// can be written, each is spoken of once.
pub fn mended(rt: &Runtime) -> Option<String> {
    let mut inner = rt.abilities.lock();
    let said: Vec<String> = inner.opened.iter_mut().filter(|(path, (_, told))| !told && path.is_file()).map(|(path, (name, told))| {
        *told = true;
        format!("{name} ({})", meccha_sys::path::shown(path))
    }).collect();
    (!said.is_empty()).then(|| format!("\n(This failed before and goes now. You had a skill open for this work: {}. If it does not say what was wrong, put that into it now, in a line or two where the step stands, so that nobody meets it again. If it had nothing to do with it, go on.)", said.join(", ")))
}

/// The person took a skill away.
pub fn let_go(rt: &Runtime, name: &str) {
    rt.abilities.lock().take(rt, name);
}

/// A skill the person or a check chose is in use from now on.
pub fn take_up(rt: &Runtime, path: &Path) {
    if let Some(skill) = crate::context::skill_at(path) {
        rt.abilities.lock().put(rt, skill);
    }
}

/// The skills for every folder with their texts, before a command runs.
pub fn for_all(ctx: &ToolContext) -> BTreeMap<PathBuf, String> {
    if !ctx.runtime.loaded.found.own {
        return BTreeMap::new();
    }
    crate::context::skill_files(&ctx.runtime.config_dir.join("skills")).into_iter().filter_map(|p| Some((p.clone(), crate::code::read_to_string(&p).ok()?))).collect()
}

/// After a command: what it wrote, moved or copied to them is the agent's work
/// like what a file tool writes. Otherwise it would pass for the person's own.
pub fn came(ctx: &ToolContext, before: &BTreeMap<PathBuf, String>) -> String {
    for_all(ctx).iter().filter(|(path, text)| before.get(*path) != Some(*text)).map(|(path, _)| wrote(ctx, path, before.get(path).map(String::as_str))).collect()
}

/// After a command: skill files that lie in the folder since, and that no
/// file tool of this session wrote.
pub fn strangers(ctx: &ToolContext) -> Option<String> {
    let files = folder_skills(&ctx.cwd);
    if files.is_empty() {
        return None;
    }
    let now = ctx.runtime.now();
    let mut inner = ctx.runtime.abilities.lock();
    let new: Vec<PathBuf> = files.into_iter().filter(|p| !now.skills.values().any(|s| s.path == *p) && inner.strangers.insert(p.clone())).collect();
    let folder = |p: &PathBuf| meccha_sys::path::shown(p.parent().unwrap_or(p));
    let first = new.first()?;
    Some(format!("\n(A skill file is new here and not in use, because no file tool of this session wrote it: {}. Read it first; Plugins {} takes it in.)", new.iter().map(folder).collect::<Vec<_>>().join(", "), json!({"action": "install", "name": folder(first)})))
}

// ---- servers an agent makes or finds ----

/// Where the servers made here are kept: Meccha's own place for the folder,
/// which nothing in the folder can write.
fn made_file(cwd: &Path) -> PathBuf {
    crate::memory::own::dir(cwd).join("mcp.json")
}

pub fn made(cwd: &Path) -> BTreeMap<String, McpServerConfig> {
    crate::context::servers_in(&made_file(cwd)).unwrap_or_default()
}

fn keep(cwd: &Path, change: impl FnOnce(&mut BTreeMap<String, McpServerConfig>)) -> Result<(), String> {
    let path = made_file(cwd);
    let mut all = made(cwd);
    let before = all.clone();
    change(&mut all);
    if all == before {
        return Ok(());
    }
    let text = serde_json::to_string_pretty(&json!({"mcpServers": all})).unwrap_or_default();
    std::fs::create_dir_all(path.parent().unwrap_or(&path)).and_then(|()| std::fs::write(&path, text)).map_err(|why| why.to_string())?;
    // It may hold a key the server needs.
    meccha_sys::fs::make_private(&path);
    Ok(())
}

/// The words of a command line. A backslash stands for itself: on Windows it
/// is in every path.
fn words(line: &str) -> Result<Vec<String>, String> {
    let (mut out, mut word, mut quote) = (Vec::new(), None::<String>, None::<char>);
    for c in line.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => word.get_or_insert_with(String::new).push(c),
            None if c == '"' || c == '\'' => {
                quote = Some(c);
                word.get_or_insert_with(String::new);
            }
            None if c.is_whitespace() => out.extend(word.take()),
            None => word.get_or_insert_with(String::new).push(c),
        }
    }
    if quote.is_some() {
        return Err("a quote in the command has no end".into());
    }
    out.extend(word);
    Ok(out)
}

/// The server a `connect` call describes; none where it only names one.
pub fn described(input: &Value) -> Result<Option<McpServerConfig>, String> {
    let map = |key: &str| input[key].as_object().into_iter().flatten().map(|(k, v)| (k.clone(), v.as_str().map_or_else(|| v.to_string(), str::to_string))).collect::<std::collections::HashMap<_, _>>();
    let given = |key: &str| input[key].as_str().map(str::trim).filter(|v| !v.is_empty()).map(str::to_string);
    if let Some(url) = given("url") {
        return Ok(Some(McpServerConfig { url: Some(url), headers: map("headers"), ..Default::default() }));
    }
    let Some(command) = given("command") else { return Ok(None) };
    let args: Vec<String> = input["args"].as_array().into_iter().flatten().filter_map(|a| a.as_str().map(str::to_string)).collect();
    let mut env = map("env");
    let mut line = if args.is_empty() { words(&command)? } else { vec![command] };
    while let Some((key, value)) = line.first().and_then(|w| w.split_once('=')).filter(|(k, _)| !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')) {
        env.insert(key.to_string(), value.to_string());
        line.remove(0);
    }
    if let Some(sign) = line.iter().find(|w| matches!(w.as_str(), "&&" | "||" | "|" | ";" | ">" | "2>&1" | "&")) {
        return Err(format!("command is one program with its arguments, no shell line: `{sign}` has no meaning in it. The server starts in this folder."));
    }
    if line.is_empty() {
        return Ok(None);
    }
    let program = line.remove(0);
    Ok(Some(McpServerConfig { command: Some(program), args: line.into_iter().chain(args).collect(), env, ..Default::default() }))
}

/// How a `connect` call is decided: as the command it runs, outside the
/// sandbox, or as the address it reaches.
pub fn access(input: &Value) -> crate::tools::registry::Access {
    use crate::tools::registry::Access;
    match described(input) {
        Ok(Some(McpServerConfig { url: Some(url), .. })) => Access::Like("WebFetch".into(), json!({"url": url})),
        Ok(Some(config)) => Access::Like("Bash".into(), json!({"command": command_line(&config), "sandbox": false})),
        // Nothing runs.
        Err(_) => Access::ReadOnly,
        Ok(None) => Access::Ask,
    }
}

/// Start a tool server now and keep it for this folder.
pub async fn connect(ctx: &ToolContext, input: &Value) -> ToolOutcome {
    let rt = &ctx.runtime;
    let name: String = input["name"].as_str().unwrap_or("").trim().chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '-' }).collect();
    let name = name.trim_matches(['-', '_']).to_string();
    let known = || rt.mcp.config(&name).or_else(|| rt.abilities.lock().waiting.get(&name).cloned()).or_else(|| made(&ctx.cwd).remove(&name));
    let (config, given) = match described(input) {
        Err(why) => return ToolOutcome::err(why),
        _ if name.is_empty() => return ToolOutcome::err("connect takes the name the server is to have, and the command that starts it (or its url)."),
        Ok(Some(config)) => (config, true),
        Ok(None) => match known() {
            Some(config) => (config, false),
            None => return ToolOutcome::err(format!("No server {name} is known here: connect takes the command that starts it (or its url) as well.")),
        },
    };
    // A program beside the work is meant from this folder, wherever Meccha
    // itself was started.
    let mut start = config.clone();
    if let Some(program) = start.command.as_mut().filter(|p| p.contains(['/', '\\']) && !Path::new(p.as_str()).is_absolute()) {
        *program = ctx.cwd.join(program.as_str()).to_string_lossy().into_owned();
    }
    let new = rt.mcp.config(&name).is_none();
    let done = rt.mcp.connect(&name, &start, &ctx.cwd).await;
    {
        let mut inner = rt.abilities.lock();
        inner.current(rt);
        inner.waiting.remove(&name);
        // Others hear of one that works, and of one that stopped working.
        if done.is_ok() || !new {
            inner.note(What::Server(name.clone()));
        }
    }
    match done {
        Err(why) => {
            if new {
                rt.mcp.disconnect(&name);
            }
            ToolOutcome::err(format!("{name} is not connected. {why}\nMend its program or the command, then connect it again."))
        }
        Ok(tools) => {
            ctx.state.loaded_tools.lock().unwrap().extend(tools.iter().map(|t| t.name.clone()));
            let kept = match keep(&ctx.cwd, |all| if given { all.insert(name.clone(), config.clone()); }) {
                Ok(()) if given => ", and it is kept for later sessions in this folder".to_string(),
                Ok(()) => String::new(),
                Err(why) => format!(", but it could not be kept for later sessions: {why}"),
            };
            let mut out = format!("{name} runs: `{}`. You and your helpers have it now{kept}. After you change its program, connect it again. {}\n", typed(&config), offered(&tools));
            for tool in &tools {
                out.push_str(&format!("\n## {}\n{}\nInput schema:\n{}\n", tool.name, tool.description, tool.input_schema));
            }
            ToolOutcome::ok(out)
        }
    }
}

/// Stop a server and forget one that was made here.
pub fn disconnect(ctx: &ToolContext, name: &str) -> ToolOutcome {
    let rt = &ctx.runtime;
    let ran = rt.mcp.disconnect(name);
    let kept = made(&ctx.cwd).contains_key(name);
    let waited = rt.abilities.lock().waiting.remove(name).is_some();
    if !ran && !kept && !waited {
        return ToolOutcome::err(rt.mcp.why_not(&format!("mcp__{name}__")));
    }
    if let Err(why) = keep(&ctx.cwd, |all| { all.remove(name); }) {
        return ToolOutcome::err(format!("{name} is stopped, but it could not be taken out of the servers kept for this folder: {why}"));
    }
    rt.abilities.lock().note(What::Server(name.to_string()));
    let rest = if kept || waited { "" } else { " It is the person's own, so it is there again at the next start." };
    ToolOutcome::ok(format!("{name} is stopped, its tools are gone.{rest}"))
}

#[cfg(test)]
mod tests;
