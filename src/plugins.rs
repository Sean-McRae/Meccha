//! Plugins in Meccha: the same few actions for `meccha plugin`, `/plugins`
//! and the model's own `Plugins` tool. Reading, fetching and keeping are in
//! `crates/plugins`; what a plugin brings is loaded with the person's own
//! settings (`context::load_context`).

use crate::context::Skill;
use crate::provider::ToolDef;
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

/// A skill of a plugin installed after this session began.
pub fn skill(config_dir: &Path, name: &str) -> Option<Skill> {
    crate::context::plugin_skills(&store(config_dir).plugins().ok()?, |_| false).into_iter().find(|s| s.name == name)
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

fn when(plugin: &Plugin) -> Option<String> {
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
                let name = if f.market == OWN { f.entry.name } else { format!("{}@{}", f.entry.name, f.market) };
                out.rows.push((name, if here { "installed".into() } else { String::new() }, f.entry.description));
            }
            out.notes.push("Any repository with skills or a plugin works too: give its owner/name.".into());
            Ok(out)
        }
        Act::Add { what, yes } => {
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
            let runs = plugin.runs();
            if !yes && !runs.is_empty() && !ask(&format!("{} starts programs on this computer by itself", one.name), &runs) {
                on(&dir).discard(&one);
                return Err(format!("{} was not installed. By itself it would start:\n{}", one.name, runs.iter().map(|r| format!("  {r}")).collect::<Vec<_>>().join("\n")));
            }
            on(&dir).keep(one.clone())?;
            let mut out = said(format!("Installed {} · {}", one.name, plugin.brings()));
            out.rows = crate::context::plugin_skills(std::slice::from_ref(&plugin), |_| false).into_iter().map(|s| (s.name, String::new(), s.description)).collect();
            out.notes.push(format!("From {}{}", one.place.shown(), if plugin.license.is_empty() { String::new() } else { format!(", licence: {}", plugin.license) }));
            out.notes.extend(told(&one, &plugin));
            out.notes.extend(when(&plugin));
            // What it works with comes too, each shown and asked for like it.
            for need in &plugin.needs {
                let name = need.split('@').next().unwrap_or(need);
                if on(&dir).installed()?.iter().any(|i| i.name == name) {
                    continue;
                }
                let from = if need.contains('@') || one.market == "direct" { need.clone() } else { format!("{need}@{}", one.market) };
                match Box::pin(self::act(&config, &cwd, Act::Add { what: from, yes }, ask)).await {
                    Ok(more) => {
                        out.notes.push(format!("It works with {name}: {}", more.title));
                        out.rows.extend(more.rows);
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

/// Before the plugins a search did not find.
const ALSO: &str = "Also there: ";

/// The rest of what there is, in a few words each: whoever asks knows the
/// task better than a word search does.
fn others(config_dir: &Path, found: &[(String, String, String)]) -> Option<String> {
    let rest: Vec<String> = store(config_dir).search("").ok()?.into_iter().filter(|f| f.market == OWN && !found.iter().any(|(n, ..)| *n == f.entry.name)).map(|f| {
        let short: String = f.entry.description.split([':', ',', ';']).next().and_then(|s| s.split(". ").next()).unwrap_or("").trim_end_matches('.').chars().take(70).collect();
        format!("{} ({short})", f.entry.name)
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
        let what = match text("action").as_str() {
            "list" => Act::List,
            "find" => Act::Search { words: text("query").split_whitespace().map(str::to_string).collect() },
            "install" if !text("name").is_empty() => {
                // Installing was approved like any action; what it starts by
                // itself is known only now, so the person hears it, unless
                // they chose that nothing is asked.
                let yes = ctx.permissions.current_mode() == crate::config::PermissionMode::BypassPermissions;
                Act::Add { what: text("name"), yes }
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
            Ok(done) if install && !done.rows.is_empty() => ToolOutcome::ok(format!("{}\nLoad a skill with the Skill tool, by its name, before you use it.", done.plain())),
            Ok(mut done) => {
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
        assert_eq!(parse("add a/b").unwrap(), Act::Add { what: "a/b".into(), yes: false });
        assert_eq!(parse("install x -y").unwrap(), Act::Add { what: "x".into(), yes: true });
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
        let install = |yes| Act::Add { what: made.to_string_lossy().to_string(), yes };
        // What it starts is shown first, and a no leaves nothing behind.
        let seen = std::sync::Mutex::new(Vec::new());
        let no = |_: &str, runs: &[String]| { seen.lock().unwrap().extend(runs.to_vec()); false };
        let refused = act(&ctx.config_dir, dir.path(), install(false), &no).await.unwrap_err();
        assert!(refused.contains("was not installed"), "{refused}");
        assert!(seen.lock().unwrap().iter().any(|r| r.contains("cam")) && seen.lock().unwrap().iter().any(|r| r.contains("on Stop")));
        assert!(store(&ctx.config_dir).installed().unwrap().is_empty() && skill(&ctx.config_dir, "film").is_none());

        let done = act(&ctx.config_dir, dir.path(), install(true), &no).await.unwrap();
        assert!(done.title.contains("2 skills") && done.plain().contains("Makes films"), "{}", done.plain());
        // Ready in the session that installed it.
        let used = crate::tools::execute_tool(&ctx, "Skill", &json!({"skill": "film"})).await;
        assert!(!used.is_error && used.output.contains(&meccha_sys::path::shown(made.join("x.py"))), "{}", used.output);
        let plugins = store(&ctx.config_dir).plugins().unwrap();
        let skills = crate::context::plugin_skills(&plugins, |n| n == "research");
        assert!(skills.iter().any(|s| s.name == "made:research") && skills.iter().all(|s| s.model.is_none()));

        act(&ctx.config_dir, dir.path(), Act::Off { name: "made".into() }, &no).await.unwrap();
        assert!(skill(&ctx.config_dir, "film").is_none());
        act(&ctx.config_dir, dir.path(), Act::Remove { name: "made".into() }, &no).await.unwrap();
        assert!(made.join("skills/film/SKILL.md").is_file() && act(&ctx.config_dir, dir.path(), Act::Remove { name: "made".into() }, &no).await.is_err());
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
