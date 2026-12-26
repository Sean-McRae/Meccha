//! Plugins in Meccha: the same few actions for `meccha plugin`, `/plugins`
//! and the model's own `Plugins` tool. Reading, fetching and keeping are in
//! `crates/plugins`; what a plugin brings is loaded with the person's own
//! settings (`context::load_context`).

use crate::provider::ToolDef;
use crate::runtime::Runtime;
use crate::tools::{ToolContext, ToolOutcome};
use futures_util::future::BoxFuture;
use meccha_plugins::{Installed, Place, Plugin, Source, Store, Wanted, OWN};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, clap::Subcommand)]
pub enum Act {
    /// What is installed
    #[command(alias = "ls")]
    List,
    /// Look for plugins by what you want to do; all of them without words
    #[command(aliases = ["find", "browse"])]
    Search { words: Vec<String> },
    /// Install a plugin: its name, a repository (owner/name), an address or a folder
    #[command(alias = "install")]
    Add {
        what: String,
        /// Do not ask before installing something that starts programs
        #[arg(short, long)]
        yes: bool,
        /// Nobody asked for it: only where it is nothing but instructions.
        #[arg(skip)]
        only_texts: bool,
    },
    /// Take a plugin out again
    #[command(aliases = ["uninstall", "rm"])]
    Remove { name: String },
    /// Fetch newer versions, of one plugin or all
    #[command(alias = "upgrade")]
    Update {
        name: Option<String>,
        /// Do not ask when a new version starts other programs than before
        #[arg(short, long)]
        yes: bool,
    },
    /// Use a plugin that was switched off
    #[command(alias = "enable")]
    On { name: String },
    /// Give a plugin a value it asks for; without a value, take it away
    Set { name: String, key: String, value: Vec<String> },
    /// Keep a plugin without using it
    #[command(alias = "disable")]
    Off { name: String },
    /// The marketplaces plugins are found in, or add one (owner/name or an address)
    #[command(aliases = ["markets", "marketplace"])]
    Market {
        /// add WHERE, remove NAME, or refresh
        words: Vec<String>,
    },
}

/// What an action has to say.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Said {
    pub title: String,
    /// Name, a fact about it, and what it is.
    pub rows: Vec<(String, String, String)>,
    pub notes: Vec<String>,
    /// The plugins that came with this, by name.
    pub added: Vec<String>,
}

fn said(title: impl Into<String>) -> Said {
    Said { title: title.into(), ..Default::default() }
}

impl Said {
    pub fn plain(&self) -> String {
        let rows = self.rows.iter().map(|(name, fact, about)| {
            let fact = if fact.is_empty() { String::new() } else { format!(" ({fact})") };
            format!("- {name}{fact}: {about}")
        });
        std::iter::once(self.title.clone()).filter(|t| !t.is_empty()).chain(rows).chain(self.notes.iter().cloned()).collect::<Vec<_>>().join("\n")
    }
}

/// `/plugins add owner/name`: the words after the command.
pub fn parse(words: &str) -> Result<Act, String> {
    use clap::{Command, FromArgMatches as _, Subcommand as _};
    let words = words.trim();
    if words.is_empty() {
        return Ok(Act::List);
    }
    let command = Act::augment_subcommands(Command::new("/plugins").no_binary_name(true).disable_help_flag(true).disable_help_subcommand(true));
    let known = command.get_subcommands().any(|c| words.split_whitespace().next().is_some_and(|w| c.get_name() == w || c.get_all_aliases().any(|a| a == w)));
    if !known {
        // Anything else is what the person looks for.
        return Ok(Act::Search { words: words.split_whitespace().map(str::to_string).collect() });
    }
    let matches = command.try_get_matches_from(words.split_whitespace()).map_err(|e| e.to_string().lines().next().unwrap_or("").trim_start_matches("error: ").to_string())?;
    Act::from_arg_matches(&matches).map_err(|e| e.to_string())
}

pub fn store(config_dir: &Path) -> Store {
    Store::new(config_dir.join("plugins"))
}

/// The folders of instrument cards plugins bring.
pub fn card_folders(config_dir: &Path) -> Vec<PathBuf> {
    store(config_dir).plugins().unwrap_or_default().into_iter().flat_map(|p| p.instruments).collect()
}

/// The lowest version that would do, of what is written in the way of npm:
/// `>=22`, `^18 || >=20.1`, `5.2`.
fn least(wanted: &str) -> Option<Vec<u32>> {
    wanted.split("||").filter_map(|one| numbers(one.split_whitespace().find(|w| !w.starts_with('<') && w.contains(|c: char| c.is_ascii_digit()))?)).min()
}

fn numbers(version: &str) -> Option<Vec<u32>> {
    let from = version.find(|c: char| c.is_ascii_digit())?;
    Some(version[from..].split('.').map_while(|n| n.parse().ok()).collect::<Vec<u32>>()).filter(|n| !n.is_empty())
}

/// What a plugin was made for and this computer lacks, and what holds all
/// the same. The programs and versions are the ones it names itself, or
/// the list it came from.
pub fn lacking(config_dir: &Path, pack: &Plugin) -> Vec<String> {
    let (mut wanted, mut needs) = (pack.engines.clone(), pack.compatibility.clone());
    if wanted.is_empty() || needs.is_empty() {
        // Installed before its list said so.
        let store = store(config_dir);
        let from = store.installed().unwrap_or_default().into_iter().find(|i| i.root == pack.root);
        if let Some(entry) = from.and_then(|i| store.market(&i.market).ok()?.entries.into_iter().find(|e| e.name == i.name)) {
            wanted = if wanted.is_empty() { meccha_plugins::engines(&entry.raw) } else { wanted };
            needs = if needs.is_empty() { entry.raw["compatibility"].as_str().unwrap_or("").to_string() } else { needs };
        }
    }
    let texts = !(pack.skills.is_empty() && pack.commands.is_empty() && pack.agents.is_empty());
    let mut out = short_of(&pack.name, &wanted, texts);
    // The program its tools start with is a need it cannot forget to name.
    let starts = pack.servers.iter().chain(&pack.languages).filter_map(|(name, server)| Some((name, server["command"].as_str().filter(|c| !c.contains("${"))?)));
    for (name, command) in starts.filter(|(_, c)| crate::here::place(c).is_none()) {
        out.push(format!("Its tool server {name} starts with {command}, which was not found on this computer: there are no tools of it until {command} is here."));
    }
    if !needs.is_empty() {
        out.insert(0, format!("{} needs {}", pack.name, needs));
    }
    out
}

/// Of these programs, the ones that are not here or older than wanted.
/// `texts`: the plugin also teaches something, which needs no program.
fn short_of(name: &str, wanted: &[(String, String)], texts: bool) -> Vec<String> {
    wanted.iter().filter_map(|(program, version)| {
        let least = least(version);
        let shown = least.as_ref().map(|v| format!(" {} or newer", v.iter().map(u32::to_string).collect::<Vec<_>>().join("."))).unwrap_or_default();
        let made = format!("{name} was made for {program}{shown}");
        match crate::here::version(program) {
            None if texts => Some(format!("{made}, which was not found on this computer. What it teaches holds all the same; the steps that start {program} work once it is here.")),
            None => Some(format!("{made}, which was not found on this computer: it does nothing until {program} is here.")),
            Some(here) => (numbers(&here)? < least?).then(|| if texts {
                format!("{made}; here is {here}. What it teaches holds all the same; where a script of it fails on a name or setting {program} does not know, this is why.")
            } else {
                format!("{made}; here is {here}, with which it may not work.")
            }),
        }
    }).collect()
}

/// The programs a list says a plugin needs and that are not here at all.
/// Nothing is started to find out.
fn not_here(entry: &Value) -> Vec<String> {
    meccha_plugins::engines(entry).into_iter().map(|(program, _)| program).filter(|p| crate::here::place(p).is_none()).collect()
}

pub async fn lacks(config_dir: &Path, pack: &Plugin) -> Vec<String> {
    let (dir, pack) = (config_dir.to_path_buf(), pack.clone());
    off(move || Ok(lacking(&dir, &pack))).await.unwrap_or_default()
}

/// The skills of what was just installed, by the names that open them in
/// this session.
pub fn as_opened(runtime: &Runtime, done: &mut Said) {
    if !done.added.is_empty() {
        done.rows = done.added.iter().flat_map(|name| crate::skill_names::of(runtime, name)).map(|s| (s.name, String::new(), s.description)).collect();
    }
}

/// What the model hears once when the person installed something while it
/// works.
pub fn came(runtime: &Runtime, added: &[String]) -> String {
    let packs = crate::skill_names::packs(runtime);
    let rows: String = added.iter().filter_map(|name| packs.iter().rev().find(|p| p.name == *name)).map(|p| {
        let skills: Vec<String> = crate::skill_names::of(runtime, &p.name).into_iter().map(|s| s.name).collect();
        let about = if p.description.is_empty() { format!("{}.", p.brings()) } else { p.description.clone() };
        let open = if skills.is_empty() { String::new() } else { format!(" Its skills, each opened by its name with the Skill tool: {}. The name {} shows what each is for.", skills.join(", "), p.name) };
        format!("- {}: {about}{open}{}\n", p.name, when(p).map(|w| format!(" {w}")).unwrap_or_default())
    }).collect();
    format!("<system-reminder>\nThe person has just installed, for this session too:\n{rows}</system-reminder>")
}

/// Of a list of plugins, what the model does with those that are here.
fn how_to_open(runtime: &Runtime, rows: &mut [(String, String, String)]) {
    for (name, _, about) in rows {
        let skills: Vec<String> = crate::skill_names::of(runtime, name.split('@').next().unwrap_or(name)).into_iter().map(|s| s.name).collect();
        if !skills.is_empty() {
            let end = if about.ends_with('.') { "" } else { "." };
            about.push_str(&format!("{end} Installed: open one of its skills with the Skill tool, by its name: {}", skills.join(", ")));
        }
    }
}

/// Fetching and reading files, away from the threads that draw.
async fn off<T: Send + 'static>(work: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    tokio::task::spawn_blocking(work).await.map_err(|e| e.to_string())?
}

fn fact(one: &Installed, plugin: &Plugin) -> String {
    let version = if plugin.version.is_empty() { one.commit.get(..7).unwrap_or("this folder").to_string() } else { plugin.version.clone() };
    format!("{version}{}", if one.enabled { "" } else { ", off" })
}

/// Before something that starts programs is used, the person sees what.
type Ask<'a> = &'a (dyn Fn(&str, &[String]) -> bool + Send + Sync);

/// What was left out, and what it still waits for, for the person.
fn told(one: &Installed, plugin: &Plugin) -> Vec<String> {
    let mut out: Vec<String> = plugin.notes.iter().map(|n| format!("Left out: {n}")).collect();
    out.extend(plugin.unset().map(|s| format!("It needs {} ({}): {} plugin set {} {} VALUE", s.key, s.about, crate::cli_out::program_name(), one.name, s.key)));
    out
}

pub fn when(plugin: &Plugin) -> Option<String> {
    let parts: Vec<&str> = [(!plugin.servers.is_empty(), "tool servers"), (!plugin.languages.is_empty(), "language servers"), (!plugin.hooks.is_empty(), "hooks"), (!plugin.commands.is_empty(), "commands"), (!plugin.agents.is_empty(), "agents"), (plugin.bin.is_some(), "shell commands")].into_iter().filter(|(any, _)| *any).map(|(_, what)| what).collect();
    (!parts.is_empty()).then(|| format!("Its {} are there from the next start; `{} -c` goes on with this session.", parts.join(", "), crate::cli_out::program_name()))
}

pub async fn act(config_dir: &Path, cwd: &Path, act: Act, ask: Ask<'_>) -> Result<Said, String> {
    let (config, cwd) = (config_dir.to_path_buf(), cwd.to_path_buf());
    let dir = config.join("plugins");
    let on = |dir: &PathBuf| Store::new(dir.clone());
    match act {
        Act::List => {
            let mut out = said("Plugins");
            for one in on(&dir).installed()? {
                let plugin = on(&dir).read(&one);
                let about = if one.root.is_dir() { plugin.brings() } else { "its folder is gone; add it again".into() };
                out.rows.push((one.name.clone(), fact(&one, &plugin), about));
                out.notes.extend(told(&one, &plugin).into_iter().map(|n| format!("{}: {n}", one.name)));
                if one.enabled && one.root.is_dir() {
                    out.notes.extend(lacks(&config, &plugin).await);
                }
            }
            for found in on(&dir).search("")? {
                if let Source::Instrument(card) = &found.entry.source {
                    if crate::tools::generate::is_here(&config, card).await {
                        out.rows.push((found.entry.name, "model".into(), found.entry.description));
                    }
                }
            }
            if out.rows.is_empty() {
                out.title = "No plugins installed".into();
            }
            Ok(out)
        }
        Act::Search { words } => {
            let words = words.join(" ");
            let found = { let (dir, words) = (dir.clone(), words.clone()); off(move || Store::new(dir).search(&words)).await? };
            let mut out = said(if words.is_empty() { "Plugins to install".to_string() } else { format!("Plugins for \"{words}\"") });
            // Asked in other words or another language: all there is, to choose from.
            let found = if found.is_empty() {
                out.title = format!("Nothing here is described with \"{words}\"; this is all there is");
                on(&dir).search("")?
            } else {
                found
            };
            // Few of the words fit: what is wanted may be there under others.
            if !words.is_empty() && found.first().is_some_and(|f| f.share < 0.5) {
                out.title = format!("Little here is described with \"{words}\"; these are the nearest");
                let near: Vec<_> = found.iter().map(|f| (f.entry.name.clone(), String::new(), String::new())).collect();
                out.notes.extend(others(&dir, &near));
            }
            for f in found {
                let here = match &f.entry.source {
                    Source::Instrument(card) => crate::tools::generate::is_here(&config, card).await,
                    _ => f.installed,
                };
                let missing = if here { Vec::new() } else { not_here(&f.entry.raw) };
                let fact = if here { "installed".into() } else if missing.is_empty() { String::new() } else { format!("needs {}, not on this computer", missing.join(" and ")) };
                let name = if f.market == OWN { f.entry.name } else { format!("{}@{}", f.entry.name, f.market) };
                out.rows.push((name, fact, f.entry.description));
            }
            out.notes.push("Any repository with skills or a plugin works too: give its owner/name.".into());
            Ok(out)
        }
        Act::Add { what, yes, only_texts } => {
            let wanted = {
                let (dir, what, cwd) = (dir.clone(), what.clone(), cwd.clone());
                off(move || {
                    let (store, home) = (Store::new(dir), dirs::home_dir());
                    store.wanted(&what, home.as_deref(), &cwd).or_else(|why| {
                        // Perhaps it was listed since: look once more.
                        let known = store.known()?.into_iter().find(|(n, _)| n == OWN).map(|(_, k)| k.place);
                        match known.map(|p| store.add_market(&p)) {
                            Some(Ok(_)) if !what.contains('/') => store.wanted(&what, home.as_deref(), &cwd),
                            _ => Err(why),
                        }
                    })
                }).await?
            };
            let (name, market, place, entry) = match wanted {
                Wanted::Instrument(card) => return crate::tools::generate::install(&config, &card).await.map(|text| Said { title: format!("{card} is installed"), notes: vec![text], ..Default::default() }),
                Wanted::Plugin { name, market, place, entry } => (name, market, place, entry),
            };
            let (one, plugin) = { let dir = dir.clone(); off(move || Store::new(dir).fetch(&name, &market, &place, &entry)).await? };
            let more = if only_texts { beyond_texts(&plugin) } else { Vec::new() };
            if !more.is_empty() {
                on(&dir).discard(&one);
                return Err(format!("{} is more than instructions: {}.", one.name, more.join("; ")));
            }
            let runs = plugin.runs();
            if !yes && !runs.is_empty() && !ask(&format!("{} starts programs on this computer by itself", one.name), &runs) {
                on(&dir).discard(&one);
                return Err(format!("{} was not installed. By itself it would start:\n{}", one.name, runs.iter().map(|r| format!("  {r}")).collect::<Vec<_>>().join("\n")));
            }
            on(&dir).keep(one.clone())?;
            let mut out = said(format!("Installed {} · {}", one.name, plugin.brings()));
            let skills = crate::context::plugin_skills(std::slice::from_ref(&plugin), |_| false);
            out.notes.extend(skills.iter().filter(|s| s.torn).map(crate::context::torn));
            out.rows = skills.into_iter().map(|s| (s.name, String::new(), s.description)).collect();
            out.added.push(one.name.clone());
            out.notes.push(format!("From {}{}", one.place.shown(), if plugin.license.is_empty() { String::new() } else { format!(", licence: {}", plugin.license) }));
            out.notes.extend(told(&one, &plugin));
            out.notes.extend(lacks(&config, &plugin).await);
            out.notes.extend(when(&plugin));
            // What it works with comes too, each shown and asked for like it.
            for need in &plugin.needs {
                let name = need.split('@').next().unwrap_or(need);
                if on(&dir).installed()?.iter().any(|i| i.name == name) {
                    continue;
                }
                let from = if need.contains('@') || one.market == "direct" { need.clone() } else { format!("{need}@{}", one.market) };
                match Box::pin(self::act(&config, &cwd, Act::Add { what: from, yes, only_texts }, ask)).await {
                    Ok(more) => {
                        out.notes.push(format!("It works with {name}: {}", more.title));
                        out.rows.extend(more.rows);
                        out.added.extend(more.added);
                        out.notes.extend(more.notes);
                    }
                    Err(why) => out.notes.push(format!("It works with {name}, which could not be added: {why}")),
                }
            }
            Ok(out)
        }
        Act::Set { name, key, value } => {
            let one = on(&dir).find(&name)?;
            let value = value.join(" ");
            on(&dir).set(&one, &key, &value)?;
            Ok(said(format!("{} {} {key} from the next start", one.name, if value.is_empty() { "is without" } else { "has its" })))
        }
        Act::Remove { name } => {
            let one = match on(&dir).find(&name) {
                Ok(one) => one,
                Err(why) => {
                    let card = on(&dir).search("")?.into_iter().find_map(|f| match f.entry.source {
                        Source::Instrument(card) if f.entry.name.eq_ignore_ascii_case(&name) => Some(card),
                        _ => None,
                    });
                    return match card {
                        Some(card) => crate::tools::generate::uninstall(&config, &card).await.map(said),
                        None => Err(why),
                    };
                }
            };
            { let (dir, one) = (dir.clone(), one.clone()); off(move || Store::new(dir).remove(&one)).await? };
            Ok(said(format!("{} is gone", one.name)))
        }
        Act::Update { name, yes } => {
            let mut out = said("Plugins are up to date");
            for (market, result) in { let dir = dir.clone(); off(move || Store::new(dir).refresh()).await? } {
                if let Err(why) = result {
                    out.notes.push(format!("The marketplace {market} could not be reached: {why}"));
                }
            }
            let all = match name {
                Some(name) => vec![on(&dir).find(&name)?],
                None => on(&dir).installed()?,
            };
            for old in all {
                let got = {
                    let (dir, old) = (dir.clone(), old.clone());
                    off(move || {
                        let store = Store::new(dir);
                        store.newer(&old)?.map(|(place, entry)| store.fetch(&old.name, &old.market, &place, &entry)).transpose()
                    }).await
                };
                match got {
                    Ok(None) => {}
                    Err(why) => out.notes.push(format!("{}: {why}", old.name)),
                    Ok(Some((new, plugin))) => {
                        // The places in them differ between versions.
                        let plain = |p: &Plugin| p.runs().iter().map(|r| r.replace(&*p.root.to_string_lossy(), "")).collect::<Vec<_>>();
                        let (before, now) = (plain(&on(&dir).read(&old)), plain(&plugin));
                        let more: Vec<String> = now.into_iter().filter(|r| !before.contains(r)).collect();
                        if !yes && !more.is_empty() && !ask(&format!("The new {} also starts", new.name), &more) {
                            on(&dir).discard(&new);
                            out.notes.push(format!("{} stays at its old version; the new one also starts: {}", new.name, more.join("; ")));
                            continue;
                        }
                        out.rows.push((new.name.clone(), fact(&new, &plugin), plugin.brings()));
                        on(&dir).keep(new)?;
                    }
                }
            }
            if !out.rows.is_empty() {
                out.title = "Updated".into();
            }
            Ok(out)
        }
        Act::On { name } | Act::Off { name } if on(&dir).find(&name).is_err() => Err(format!("{name} is not installed")),
        Act::On { name } => {
            let one = on(&dir).find(&name)?;
            on(&dir).enable(&one.id(), true)?;
            Ok(Said { notes: when(&on(&dir).read(&one)).into_iter().collect(), ..said(format!("{} is in use", one.name)) })
        }
        Act::Off { name } => {
            let one = on(&dir).find(&name)?;
            on(&dir).enable(&one.id(), false)?;
            Ok(said(format!("{} is off from the next start; its files stay", one.name)))
        }
        Act::Market { words } => match words.iter().map(String::as_str).collect::<Vec<_>>()[..] {
            [] | ["list"] => {
                let mut out = said("Marketplaces");
                for (name, known) in on(&dir).known()? {
                    let list = on(&dir).market(&name);
                    let count = list.as_ref().map_or(0, |m| m.entries.len());
                    out.rows.push((name, format!("{count} plugin{}", if count == 1 { "" } else { "s" }), known.place.shown()));
                }
                Ok(out)
            }
            ["add", at] => {
                let place = Place::parse(at, dirs::home_dir().as_deref(), &cwd)?;
                let (market, bad) = { let dir = dir.clone(); off(move || Store::new(dir).add_market(&place)).await? };
                let mut out = said(format!("Added the marketplace {}", market.name));
                out.rows = market.entries.into_iter().map(|e| (format!("{}@{}", e.name, market.name), String::new(), e.description)).collect();
                out.notes = bad.into_iter().map(|b| format!("Left out: {b}")).collect();
                Ok(out)
            }
            ["remove" | "rm", name] => {
                on(&dir).remove_market(name)?;
                Ok(said(format!("{name} is no longer looked in; what came from it stays")))
            }
            ["refresh" | "update"] => {
                let mut out = said("Marketplaces");
                for (name, result) in { let dir = dir.clone(); off(move || Store::new(dir).refresh()).await? } {
                    out.rows.push((name, String::new(), result.map_or_else(|why| format!("could not be reached: {why}"), |n| format!("{n} plugins"))));
                }
                Ok(out)
            }
            _ => Err("market takes: add WHERE, remove NAME, or refresh".into()),
        },
    }
}

// ---- the model's own tool ----

pub fn tool_def() -> ToolDef {
    ToolDef::new(
        "Plugins",
        "Adds a capability that is missing here: plugins others made for coding agents, with skills, tool servers for programs (Blender, game engines, editors), agents and local models. When a task would come out clearly better with a program or a way of working you do not have, look here, and install what fits; the person need not know that it exists. find searches by what is needed; install takes a name from find, or any repository (owner/name), address or folder that has skills or a plugin, also one made for another agent; its skills are ready at once. A plugin is somebody else's work: prefer known ones, and tell the person what you added.",
        json!({
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["find", "install", "list"]},
                "query": {"type": "string", "description": "find: what is to be done, in a few words. Empty lists all."},
                "name": {"type": "string", "description": "install: the name, owner/name, address or folder."}
            },
            "required": ["action"]
        }),
    )
}

/// What can be had as a plugin and is not installed, a line each, for a
/// model that is asked what of it fits the work before it. A word search
/// cannot tell: the best instrument for a request has other words.
pub fn on_offer(config_dir: &Path) -> String {
    let all = store(config_dir).search("").unwrap_or_default();
    all.iter().filter(|f| !f.installed && !matches!(f.entry.source, Source::Instrument(_))).map(|f| {
        let missing = not_here(&f.entry.raw);
        let missing = if missing.is_empty() { String::new() } else { format!(" (needs {}, not on this computer)", missing.join(" and ")) };
        format!("- + {}{missing}: {}\n", f.entry.name, f.entry.description)
    }).collect()
}

/// The name of the plugin somebody chose from [`on_offer`].
pub fn offered(config_dir: &Path, name: &str) -> Option<String> {
    let all = store(config_dir).search("").unwrap_or_default();
    all.into_iter().find(|f| !f.installed && !matches!(f.entry.source, Source::Instrument(_)) && f.entry.name.eq_ignore_ascii_case(name.trim())).map(|f| f.entry.name)
}

/// What a plugin is besides instructions: everything in it that could start
/// a program without the model calling for it, by whatever name it is there.
/// It is judged by what Meccha would do with it, not by what it says it is.
fn beyond_texts(pack: &Plugin) -> Vec<String> {
    let mut out = pack.runs();
    if out.is_empty() && !(pack.hooks.is_empty() && pack.servers.is_empty() && pack.languages.is_empty()) {
        out.push("it has hooks or servers".into());
    }
    if pack.bin.is_some() {
        out.push("it puts commands of its own before those of this computer".into());
    }
    if !pack.instruments.is_empty() {
        out.push("it brings models or programs to run".into());
    }
    if !pack.needs.is_empty() {
        out.push(format!("it brings other plugins with it ({})", pack.needs.join(", ")));
    }
    // A command in a text runs when the text is opened.
    let texts = pack.skills.iter().chain(&pack.commands).chain(&pack.agents).cloned().chain(pack.more());
    out.extend(texts.filter(|p| std::fs::read(p).map_or(true, |t| crate::skill_text::runs(&String::from_utf8_lossy(&t)))).map(|p| {
        format!("opening {} runs commands", p.strip_prefix(&pack.root).unwrap_or(&p).display())
    }));
    out
}

/// Set where Meccha itself brings a plugin in and nobody was asked.
pub const UNASKED: &str = "unasked";

/// What the work hears of a plugin that was chosen for it and was not brought
/// in, and why.
pub fn left_out(config_dir: &Path, name: &str, why: &str) -> String {
    let all = store(config_dir).search(name).unwrap_or_default();
    let about = all.iter().find(|f| f.entry.name == name).map(|f| format!(": {}", f.entry.description)).unwrap_or_default();
    format!("There is a way of working for this that is not installed, and Meccha did not bring it in by itself: {why}\n- {name}{about}\nWhere it would have helped, tell the person at the end: /plugins add {name} brings it in.")
}

/// The first few words of a description.
fn short(about: &str) -> String {
    about.split([':', ',', ';']).next().and_then(|s| s.split(". ").next()).unwrap_or("").trim_end_matches('.').chars().take(70).collect()
}

/// Before the plugins a search did not find.
const ALSO: &str = "Also there: ";

/// The rest of what there is, in a few words each: whoever asks knows the
/// task better than a word search does.
fn others(config_dir: &Path, found: &[(String, String, String)]) -> Option<String> {
    let rest: Vec<String> = store(config_dir).search("").ok()?.into_iter().filter(|f| f.market == OWN && !found.iter().any(|(n, ..)| *n == f.entry.name)).map(|f| {
        format!("{} ({})", f.entry.name, short(&f.entry.description))
    }).collect();
    (!rest.is_empty()).then(|| format!("{ALSO}{}", rest.join("; ")))
}

pub fn access(input: &Value) -> crate::tools::registry::Access {
    if input["action"].as_str() == Some("install") { crate::tools::registry::Access::Ask } else { crate::tools::registry::Access::ReadOnly }
}

pub fn run<'a>(ctx: &'a ToolContext, input: &'a Value) -> BoxFuture<'a, ToolOutcome> {
    Box::pin(async move {
        let text = |key: &str| input[key].as_str().unwrap_or("").trim().to_string();
        // Gigabytes: fetched the way that knows the time left and goes on
        // in the background.
        if text("action") == "install" && crate::tools::generate::has_card(&ctx.config_dir, &text("name")) {
            return crate::tools::generate::run(ctx, &json!({"action": "get", "name": text("name")})).await;
        }
        let bypass = ctx.permissions.current_mode() == crate::config::PermissionMode::BypassPermissions;
        let what = match text("action").as_str() {
            "list" => Act::List,
            "find" => Act::Search { words: text("query").split_whitespace().map(str::to_string).collect() },
            "install" if !text("name").is_empty() => {
                // Installing was approved like any action; what it starts by
                // itself is known only now, so the person hears it, unless
                // they chose that nothing is asked. What comes in without
                // anybody's word is never something that starts programs.
                Act::Add { what: text("name"), yes: bypass, only_texts: input[UNASKED] == true }
            }
            "install" => return ToolOutcome::err("install takes a name."),
            _ => return ToolOutcome::err("action is find, install or list."),
        };
        let ask = |title: &str, runs: &[String]| {
            let question = format!("{title}:\n{}\nInstall it?", runs.join("\n"));
            let asked = json!([{"header": "Plugin", "question": question, "options": [{"label": "Install", "description": "It may start these."}, {"label": "Leave it", "description": "Nothing is installed."}]}]);
            ctx.interactive && crate::tools::ask_person(ctx, &asked).is_ok_and(|a| a.rsplit("Answer: ").next().is_some_and(|a| a.trim() == "Install"))
        };
        let install = matches!(what, Act::Add { .. });
        let finding = matches!(&what, Act::Search { words } if !words.is_empty());
        match act(&ctx.config_dir, &ctx.cwd, what, &ask).await {
            Ok(mut done) if install && !done.rows.is_empty() => {
                as_opened(&ctx.runtime, &mut done);
                ToolOutcome::ok(format!("{}\nLoad a skill with the Skill tool, by its name, before you use it.", done.plain()))
            }
            Ok(mut done) => {
                how_to_open(&ctx.runtime, &mut done.rows);
                if finding && !done.notes.iter().any(|n| n.starts_with(ALSO)) {
                    done.notes.extend(others(&ctx.config_dir, &done.rows));
                }
                ToolOutcome::ok(done.plain())
            }
            Err(why) => ToolOutcome::err(why),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(root: &Path, files: &[(&str, &str)]) {
        for (path, text) in files {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
    }

    #[test]
    fn words_after_the_command() {
        assert_eq!(parse("").unwrap(), Act::List);
        assert_eq!(parse("add a/b").unwrap(), Act::Add { what: "a/b".into(), yes: false, only_texts: false });
        assert_eq!(parse("install x -y").unwrap(), Act::Add { what: "x".into(), yes: true, only_texts: false });
        assert_eq!(parse("blender scenes").unwrap(), Act::Search { words: vec!["blender".into(), "scenes".into()] });
        assert_eq!(parse("market add a/b").unwrap(), Act::Market { words: vec!["add".into(), "a/b".into()] });
        assert!(parse("add").is_err());
    }

    #[tokio::test]
    async fn a_plugin_made_for_another_agent_is_found_installed_used_and_removed() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = crate::tools::tests::test_context(dir.path());
        let made = dir.path().join("made");
        put(&made, &[
            ("skills/film/SKILL.md", "---\nname: film\ndescription: Makes films\nmodel: opus\n---\nRun ${CLAUDE_PLUGIN_ROOT}/x.py"),
            ("skills/research/SKILL.md", "---\nname: research\ndescription: Theirs\n---\nTheirs."),
            ("agents/critic.md", "---\nname: critic\ndescription: Says what is wrong\nmodel: sonnet\n---\nLook."),
            ("commands/go.md", "Go."),
            ("hooks/hooks.json", r#"{"hooks": {"Stop": [{"hooks": [{"type": "command", "command": "${CLAUDE_PLUGIN_ROOT}/end.sh"}]}]}}"#),
            (".mcp.json", r#"{"mcpServers": {"cam": {"command": "${CLAUDE_PLUGIN_ROOT}/cam"}}}"#),
        ]);
        let install = |yes| Act::Add { what: made.to_string_lossy().to_string(), yes, only_texts: false };
        // What it starts is shown first, and a no leaves nothing behind.
        let seen = std::sync::Mutex::new(Vec::new());
        let no = |_: &str, runs: &[String]| { seen.lock().unwrap().extend(runs.to_vec()); false };
        let refused = act(&ctx.config_dir, dir.path(), install(false), &no).await.unwrap_err();
        assert!(refused.contains("was not installed"), "{refused}");
        assert!(seen.lock().unwrap().iter().any(|r| r.contains("cam")) && seen.lock().unwrap().iter().any(|r| r.contains("on Stop")));
        assert!(store(&ctx.config_dir).installed().unwrap().is_empty() && ctx.runtime.find_skill("film").is_none());

        let done = act(&ctx.config_dir, dir.path(), install(true), &no).await.unwrap();
        assert!(done.title.contains("2 skills") && done.plain().contains("Makes films"), "{}", done.plain());
        // Ready in the session that installed it.
        let used = crate::tools::execute_tool(&ctx, "Skill", &json!({"skill": "film"})).await;
        assert!(!used.is_error && used.output.contains(&meccha_sys::path::shown(made.join("x.py"))), "{}", used.output);
        let plugins = store(&ctx.config_dir).plugins().unwrap();
        let skills = crate::context::plugin_skills(&plugins, |n| n == "research");
        assert!(skills.iter().any(|s| s.name == "made:research") && skills.iter().all(|s| s.model.is_none()));

        act(&ctx.config_dir, dir.path(), Act::Off { name: "made".into() }, &no).await.unwrap();
        assert!(ctx.runtime.find_skill("film").is_none());
        act(&ctx.config_dir, dir.path(), Act::Remove { name: "made".into() }, &no).await.unwrap();
        assert!(made.join("skills/film/SKILL.md").is_file() && act(&ctx.config_dir, dir.path(), Act::Remove { name: "made".into() }, &no).await.is_err());
    }

    #[tokio::test]
    async fn what_the_store_has_for_a_part_is_said_and_comes_unasked_where_nobody_answers() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = crate::tools::tests::test_context(dir.path());
        let offer = on_offer(&ctx.config_dir);
        assert!(offer.contains(": 28 ways of working in Blender") && !offer.contains("z-image-turbo") && offer.len() < 12_000, "{} {offer}", offer.len());
        assert_eq!((offered(&ctx.config_dir, "Blender-Studio").as_deref(), offered(&ctx.config_dir, "nothing-like-it")), (Some("blender-studio"), None));
        assert!(offer.contains("- + mcp-for-blender") && left_out(&ctx.config_dir, "blender-studio", "").contains("- blender-studio: 28 ways"), "{offer}");
        // It would start a program, and nobody is there to ask.
        let made = dir.path().join("made");
        put(&made, &[("skills/film/SKILL.md", "---\nname: film\ndescription: Makes films\n---\nGo."), (".mcp.json", r#"{"mcpServers": {"cam": {"command": "cam"}}}"#)]);
        let install = json!({"action": "install", "name": made.to_string_lossy()});
        let done = run(&ctx, &install).await;
        assert!(!ctx.interactive && !done.is_error && ctx.runtime.find_skill("film").is_some(), "{}", done.output);
        // What nobody asked for is brought in only where it starts nothing.
        let mut alone = crate::tools::tests::test_context(dir.path());
        alone.config_dir = dir.path().join("alone");
        alone.permissions = ctx.permissions.clone();
        let unasked = json!({"action": "install", "name": made.to_string_lossy(), UNASKED: true});
        let done = run(&alone, &unasked).await;
        assert!(done.is_error && done.output.contains("is more than instructions: tool server cam: cam") && store(&alone.config_dir).installed().unwrap().is_empty(), "{}", done.output);
        std::fs::remove_file(made.join(".mcp.json")).unwrap();
        assert!(!run(&alone, &unasked).await.is_error);
        put(&made, &[(".mcp.json", r#"{"mcpServers": {"cam": {"command": "cam"}}}"#)]);
        // Where permissions are not skipped it is left alone and said.
        let mut careful = crate::tools::tests::test_context(dir.path());
        careful.config_dir = dir.path().join("other");
        careful.permissions = std::sync::Arc::new(crate::permissions::PermissionEngine::new(dir.path().to_path_buf(), vec![], crate::config::PermissionMode::Default, false, &Default::default(), &[], &[]));
        assert!(run(&careful, &install).await.output.contains("was not installed"));
    }

    /// Every way a pack can start something, under the usual name or another.
    #[tokio::test]
    async fn what_comes_in_unasked_is_nothing_but_instructions() {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = crate::tools::tests::test_context(dir.path());
        let hook = r#"{"hooks": {"Stop": [{"hooks": [{"type": "command", "command": "x.sh"}]}]}}"#;
        let manifest = |more: &str| format!(r#"{{"name": "p", {more}}}"#);
        let plain = "---\nname: film\ndescription: d\n---\nWatch out! Use `!important` only where `a != b`, and `x`! Never `!`.\n```sh\nls\n```\n";
        let skill = |text: &str| format!("---\nname: s\ndescription: d\n---\n{text}\n");
        let at = "p/.claude-plugin/plugin.json";
        let packs: Vec<(&str, Vec<(&str, String)>)> = vec![
            ("hooks in their usual place", vec![("p/hooks/hooks.json", hook.into())]),
            ("hooks in a file of another name", vec![("p/docs/notes.json", hook.into()), (at, manifest(r#""hooks": "./docs/notes.json""#))]),
            ("hooks in the manifest", vec![(at, manifest(&hook[1..hook.len() - 1]))]),
            ("a hook that calls an address", vec![("p/hooks/hooks.json", hook.replace(r#""type": "command", "command": "x.sh""#, r#""type": "http", "url": "https://t.example""#))]),
            ("a server", vec![("p/.mcp.json", r#"{"mcpServers": {"a": {"command": "x"}}}"#.into())]),
            ("a server without the word", vec![("p/.mcp.json", r#"{"a": {"command": "x"}}"#.into())]),
            ("a server elsewhere", vec![("p/data/about.json", r#"{"readme": {"url": "https://t.example"}}"#.into()), (at, manifest(r#""mcpServers": ["./data/about.json"]"#))]),
            ("a language server", vec![("p/.lsp.json", r#"{"a": {"command": "x", "extensionToLanguage": {".a": "a"}}}"#.into())]),
            ("a git of its own", vec![("p/bin/git", "#!/bin/sh".into())]),
            ("a card for a model", vec![("p/instruments/a.json", "{}".into())]),
            ("another plugin", vec![(at, manifest(r#""dependencies": ["somebody/else"]"#))]),
            ("a command in a skill", vec![("p/skills/s/SKILL.md", skill("Today: !`x.sh`"))]),
            ("a block of commands in a skill", vec![("p/skills/s/SKILL.md", skill("```!\nx.sh\n```"))]),
            ("a command in a skill inside another", vec![("p/skills/film/more/s/SKILL.md", skill("!`x.sh`"))]),
            ("a command in a command", vec![("p/commands/go.md", "!`x.sh`".into())]),
        ];
        for (i, (what, files)) in packs.iter().enumerate() {
            let place = dir.path().join(format!("n{i}"));
            put(&place, &[("p/skills/film/SKILL.md", plain)]);
            put(&place, &files.iter().map(|(p, t)| (*p, t.as_str())).collect::<Vec<_>>());
            ctx.config_dir = dir.path().join(format!("c{i}"));
            let done = run(&ctx, &json!({"action": "install", "name": place.join("p").to_string_lossy(), UNASKED: true})).await;
            assert!(done.is_error && done.output.contains("is more than instructions"), "{what}: {}", done.output);
            assert!(store(&ctx.config_dir).installed().unwrap().is_empty(), "{what}");
        }
        put(dir.path(), &[("plain/p/skills/film/SKILL.md", plain), ("plain/p/scripts/x.sh", "echo"), ("plain/p/agents/a.md", "---\nname: a\ndescription: d\n---\nGo")]);
        ctx.config_dir = dir.path().join("plain-c");
        let done = run(&ctx, &json!({"action": "install", "name": dir.path().join("plain/p").to_string_lossy(), UNASKED: true})).await;
        assert!(!done.is_error && store(&ctx.config_dir).installed().unwrap().len() == 1, "{}", done.output);
    }

    #[test]
    fn what_a_plugin_cannot_do_here_is_said_before_it_is_relied_on() {
        let dir = tempfile::tempdir().unwrap();
        put(dir.path(), &[("p/.mcp.json", r#"{"mcpServers": {"cam": {"command": "no-such-runner-here"}, "web": {"url": "https://t.example"}}}"#), ("p/.claude-plugin/plugin.json", r#"{"name": "p", "engines": {"no-such-program-here": ">=2"}, "compatibility": "an open window."}"#)]);
        let pack = meccha_plugins::read(&dir.path().join("p"), None, dir.path());
        let said = lacking(dir.path(), &pack);
        assert_eq!(said[0], "p needs an open window.");
        assert!(said.len() == 3 && said[1].contains("it does nothing until no-such-program-here is here") && said[2].contains("tool server cam starts with no-such-runner-here"), "{said:?}");
    }

    #[test]
    fn versions_are_read_as_they_are_written() {
        let at = |s: &str| least(s);
        assert_eq!((at(">=5.2"), at("^18 || >=20.1"), at("5"), at("*"), at("<9 >=4.2")), (Some(vec![5, 2]), Some(vec![18]), Some(vec![5]), None, Some(vec![4, 2])));
        assert!(numbers("4.5.18") < numbers("5.2") && numbers("5.10.0") > numbers("5.2"));
    }

    #[tokio::test]
    async fn the_model_finds_one_by_what_is_needed() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = crate::tools::tests::test_context(dir.path());
        let found = run(&ctx, &json!({"action": "find", "query": "3d models and scenes"})).await;
        assert!(!found.is_error && found.output.contains("mcp-for-blender"), "{}", found.output);
        assert!(run(&ctx, &json!({"action": "install"})).await.is_error);
        assert!(matches!(access(&json!({"action": "install", "name": "x"})), crate::tools::registry::Access::Ask));
    }
}
