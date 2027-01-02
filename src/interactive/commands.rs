//! Slash-command dispatch.
//!
//! Output follows one grammar (see `views.rs`): a bold heading, aligned
//! key/value rows or two-column lists, and a muted note. Confirmations use
//! `✓`, failures `✗`, and empty states a single muted line.

use super::*;

/// Most files named that a restore could not bring back.
const LOST_SHOWN: usize = 30;

/// Say which files a restore left alone and how to undo them anyway, and
/// where a copy of anything it replaced is.
fn print_kept(agent: &Agent, undone: &crate::tools::Undone, how: &str, color: bool) {
    let cwd = &agent.runtime.cwd;
    let kept = undone.kept();
    if !kept.is_empty() {
        let names: Vec<String> = kept.iter().take(3).map(|p| nice_path(p, cwd)).collect();
        let more = if kept.len() > names.len() { format!(" and {} more", kept.len() - names.len()) } else { String::new() };
        out_note(&format!("Left {}{more} alone · changed since Meccha's edit, and undoing would lose that", names.join(", ")), color);
        out_note(how, color);
    }
    // By name: what is not said here is taken to be back.
    let lost = undone.lost();
    for (path, why) in lost.iter().take(LOST_SHOWN) {
        let what = if path == cwd { why.clone() } else { format!("{} · {why}", nice_path(path, cwd)) };
        out_note(&format!("Not brought back: {what}"), color);
    }
    if lost.len() > LOST_SHOWN {
        out_note(&format!("Not brought back either: {} more", lost.len() - LOST_SHOWN), color);
    }
    match undone.copies.as_slice() {
        [] => {}
        [(path, copy)] => out_note(&format!("What {} held is kept in {}", nice_path(path, cwd), nice_path(copy, cwd)), color),
        many => out_note(&format!("What these {} files held is kept in {}", many.len(), nice_path(&undone.copies_dir(), cwd)), color),
    }
}

/// Print what a restore did and tell the model, so it does not trust stale
/// tool results about these files.
fn report_revert(agent: &mut Agent, command: &str, headline: &str, undone: &crate::tools::Undone, list: bool, tell_model: bool, color: bool) {
    let files = &undone.files();
    let cwd = agent.runtime.cwd.clone();
    out_ok(headline, color);
    if live::on() {
        let done = |removed: bool| if removed { "removed" } else { "restored" };
        if list {
            page::items(&files.iter().map(|(path, removed)| (String::new(), nice_path(path, &cwd), done(*removed).to_string())).collect::<Vec<_>>());
        }
        page::data("restored", json!({"files": files.iter().map(|(path, removed)| json!({"path": path, "state": done(*removed)})).collect::<Vec<_>>()}));
    }
    let width = out_width().saturating_sub(14);
    for (path, removed) in files.iter().filter(|_| list && !live::on()) {
        let verb = if *removed { "removed " } else { "restored" };
        write_out(&format!(
            "    {}  {}\n",
            theme::paint_hex(theme::MUTED, verb, color),
            theme::paint_hex(theme::TEXT, &theme::fit_path(&nice_path(path, &cwd), width), color)
        ));
    }
    if !tell_model || files.is_empty() {
        return;
    }
    let list: Vec<String> = files
        .iter()
        .map(|(path, removed)| {
            let shown = nice_path(path, &cwd);
            if *removed {
                format!("{shown} (deleted; it was created earlier in this session)")
            } else {
                format!("{shown} (restored to its earlier content)")
            }
        })
        .collect();
    let lost = undone.lost();
    let more = lost.len().saturating_sub(LOST_SHOWN);
    let mut lost: Vec<String> = lost.iter().take(LOST_SHOWN).map(|(path, why)| format!("{} ({why})", nice_path(path, &cwd))).collect();
    if more > 0 {
        lost.push(format!("{more} more"));
    }
    let note = format!(
        "<system-reminder>\nThe user ran {command} and reverted these files on disk: {}. Earlier tool results and edits for them are out of date; re-read a file before changing it, and do not recreate a deleted file unless asked.{}\n</system-reminder>",
        list.join("; "),
        if lost.is_empty() { String::new() } else { format!(" Not brought back: {}.", lost.join("; ")) }
    );
    let message = crate::provider::Message::from_meccha(note);
    agent.messages.push(message.clone());
    agent.persist_message(&message);
}

/// Short description of a memory file by where it lives.
pub(super) fn memory_kind(path: &Path, cwd: &Path) -> &'static str {
    let text = path.to_string_lossy();
    if text.contains(".meccha/memory/") || crate::memory::classify(path, &crate::config::config_dir()).is_some_and(|m| m.scope != crate::memory::Scope::Global) {
        "notes index · topic notes load on demand"
    } else if text.contains("/rules/") {
        "rule"
    } else if path.file_name().map(|n| n == "MECCHA.local.md").unwrap_or(false) {
        "local instructions · not committed"
    } else if path.starts_with(crate::config::config_dir()) {
        "user instructions · every project"
    } else if path.parent().map(|p| p == cwd).unwrap_or(false) {
        "project instructions"
    } else {
        "instructions"
    }
}

/// Plain text from the memory module, one wrapped line at a time:
/// `##`/`###` lines as bold headings, `>` quotes muted.
pub(super) fn out_memory_text(text: &str, color: bool) {
    if live::on() {
        return page::prose(text, true);
    }
    let width = out_width().saturating_sub(6).max(20);
    let mut blank = true;
    for line in text.lines() {
        let label = (line.ends_with(':') && !line.starts_with(['-', ' ', '>'])).then(|| line.trim_end_matches(':'));
        if let Some(title) = line.strip_prefix("### ").or_else(|| line.strip_prefix("## ")).or(label) {
            if !blank {
                write_out("\n");
            }
            out_heading(title, color);
            blank = false;
            continue;
        }
        if line.trim().is_empty() {
            if !blank {
                write_out("\n");
            }
            blank = true;
            continue;
        }
        {
            let tone = if line.starts_with('>') || line.starts_with(' ') { theme::MUTED } else { theme::TEXT };
            let (first, rest) = if line.starts_with(' ') {
                ("       ", "       ")
            } else if line.starts_with("- ") {
                ("    ", "      ")
            } else {
                ("    ", "    ")
            };
            for (i, part) in theme::wrap_plain(line.trim_start(), width).into_iter().enumerate() {
                let lead = if i == 0 { first } else { rest };
                write_out(&format!("{lead}{}\n", theme::paint_hex(tone, &part, color)));
            }
        }
        blank = false;
    }
}

/// Memory text for the terminal: store paths shown short, like elsewhere.
fn short_memory_paths(text: &str, cwd: &Path, config_dir: &Path) -> String {
    let mut out = text.replace(&format!("{}/", cwd.display()), "");
    let cfg = config_dir.display().to_string();
    out = out.replace(&cfg, &nice_path(config_dir, cwd));
    out
}

/// `/memory` subcommands (name and arguments, description): the usage line
/// and the composer's argument menu both come from here.
pub(crate) const MEMORY_SUBCOMMANDS: &[(&str, &str)] = &[
    ("index", "What loads into a new session"),
    ("open", "Questions, dead ends, decisions, and claims"),
    ("search <words>", "Search notes and registers"),
    ("consolidate", "Keep what this session taught; Meccha decides what of the helpers' proposals stays"),
    ("inbox", "What helpers propose to remember; nothing of it is kept before you say so"),
    ("accept <id|all>", "Keep a proposal of the inbox"),
    ("leave <id|all>", "Set a proposal of the inbox aside"),
    ("add <words>", "Remember something for good; begin with everywhere to have it hold in every folder"),
    ("read <id>", "Read one thing that is remembered"),
    ("change <id> <words>", "Say it anew; what it said before is kept"),
    ("reach <id> <everywhere|folder>", "Let it hold in every folder, or only in this one"),
    ("forget <id|words>", "Forget it"),
    ("link <id> <id>", "Link two things"),
    ("unlink <id> <id>", "Take that link away"),
    ("join <id> <id> <words>", "Make one of two"),
    ("tidy", "Keep what you said that goes on holding, and make one of what is there twice"),
    ("apart <id>", "Take one that was made of several apart again"),
    ("keep <id>", "Remember for good what only this chat knows"),
    ("sort", "Find what you said that is about you and not about this folder"),
    ("graph [all|chat]", "All of it with its links, for a program that draws it"),
    ("brain [<id>]", "The brains of long work"),
    ("undo", "Take the last change back"),
    ("clear [<what>] [here]", "Clear all of it, or only entries, notes, brains, skills or what chats have in mind"),
    ("credit", "How checks went with each lesson, skill and note"),
    ("adopt <skill>", "Adopt a learned-skill proposal"),
];

/// `/tasks` subcommands.
pub(crate) const TASKS_SUBCOMMANDS: &[(&str, &str)] = &[("stop <id>", "Stop a background command")];

pub(crate) const SECURITY_SUBCOMMANDS: &[(&str, &str)] = &[
    ("trust", "Trust this folder: its settings, hooks and MCP servers load next session"),
    ("settings", "What came into your settings without you, to take or leave out"),
    ("secrets", "Secrets the agent can use as stand-ins (names only)"),
    ("audit", "Recent security events and whether the log is intact"),
];

/// `/security [trust|settings|secrets|audit]`: the session's security state.
fn security_subcommand(agent: &Agent, args: &str, color: bool) {
    use crate::security;
    let config = crate::config::config_dir();
    let cwd = agent.runtime.cwd.clone();
    match args.trim() {
        "" => {
            out_heading("Security", color);
            let folder = match security::trust::state(&config, &cwd) {
                security::trust::TrustState::NotNeeded => "no Meccha files to trust".to_string(),
                security::trust::TrustState::Trusted => "trusted".to_string(),
                _ if agent.runtime.loaded.restricted.is_empty() => "trusted for this session".to_string(),
                _ => format!("restricted · its {} are ignored · /security trust", agent.runtime.loaded.restricted.join(", ")),
            };
            let sources = agent.state.security.sources();
            let session = if !agent.runtime.loaded.restricted.is_empty() && sources.is_empty() {
                "reads a folder you have not trusted".to_string()
            } else if sources.is_empty() && !agent.state.memory.tainted() {
                "has read nothing from outside".to_string()
            } else {
                let mut shown: Vec<String> = sources.iter().rev().take(3).map(|s| security::source_words(s)).collect();
                if sources.len() > 3 {
                    shown.push(format!("{} more", sources.len() - 3));
                }
                format!("has read {}", if shown.is_empty() { "this folder".to_string() } else { shown.join(", ") })
            };
            let hosts: Vec<String> = agent
                .permissions
                .session_grants()
                .into_iter()
                .filter_map(|g| match g {
                    crate::permissions::SessionGrant::Domain(host) => Some(host),
                    _ => None,
                })
                .collect();
            let secrets = security::secrets::list().into_iter().filter(|s| !s.canary).count();
            let settings = security::settings();
            let rows: Vec<(&str, String)> = vec![
                ("folder", folder),
                ("your settings", match security::agreed::left_out(&config).len() {
                    0 => "all of it is yours".to_string(),
                    n => format!("{n} left out, not set by you in Meccha · /security settings"),
                }),
                ("this session", session),
                ("sending data", if settings.egress_on() { "asks when something from the web could be behind it".to_string() } else { "does not ask".to_string() }),
                ("sites allowed", if hosts.is_empty() { "none yet".to_string() } else { hosts.join(", ") }),
                ("secrets", match (secrets, settings.redact_on()) {
                    (_, false) => "shown to the model as they are".to_string(),
                    (0, true) => "none found".to_string(),
                    (n, true) => format!("{n} hidden from the model · /security secrets"),
                }),
                ("/rewind", if settings.rewind_bash_on() { "undoes edits and what commands changed".to_string() } else { "undoes edits only".to_string() }),
            ];
            out_kv(&rows, color);
            write_out("\n");
            if live::on() {
                page::note("/security secrets lists what is hidden from the model, /security audit what the safeguards did.");
                let mut actions = vec![page::action("Hidden secrets", "/security secrets"), page::action("What the safeguards did", "/security audit")];
                if !agent.runtime.loaded.restricted.is_empty() {
                    actions.insert(0, page::action("Trust this folder", "/security trust"));
                }
                if !security::agreed::left_out(&config).is_empty() {
                    actions.insert(0, page::action("What is new in your settings", "/security settings"));
                }
                let facts: Vec<Value> = rows.iter().map(|(name, value)| json!({"name": name, "value": value})).collect();
                page::data("security", json!({"facts": facts, "sources": sources, "hosts": hosts, "secrets": secrets, "restricted": agent.runtime.loaded.restricted, "actions": actions}));
                return;
            }
            out_note(&crate::cli_out::as_typed("Audit log: meccha audit · settings under security in your settings.json"), color);
        }
        "settings" | "settings take" | "settings leave" => {
            let parts = security::agreed::left_out(&config);
            if parts.is_empty() {
                return out_note("Everything in your settings is yours; nothing is left out", color);
            }
            let yes = match args.trim() {
                "settings take" => Some(true),
                "settings leave" => Some(false),
                _ => security::agreed::ask(&config, &parts, color),
            };
            let Some(yes) = yes else {
                out_heading("Left out of your settings", color);
                let rows: Vec<(String, String, String)> = parts.iter().map(|p| (theme::paint_hex(theme::MUTED, theme::glyph::BULLET, color), format!("{} {}", p.does.verb, theme::reveal_controls(&p.does.what)), theme::reveal_controls(&p.does.note))).collect();
                out_list(&rows, color);
                return out_note("/security settings take puts it into force, /security settings leave keeps it out", color);
            };
            match security::agreed::answer(&config, &parts, yes) {
                Ok(()) if yes => out_note("Taken · it counts from the next session", color),
                Ok(()) => out_note("Left out · it stays in the file and does nothing", color),
                Err(err) => out_err(&err, color),
            }
        }
        "trust" => {
            use security::trust::{ask, state, trust, TrustState};
            if let Err(why) = security::daemon_guard::refuse_from_agent("trust a folder") {
                return out_err(&why, color);
            }
            let trusted = match state(&config, &cwd) {
                TrustState::NotNeeded => return out_note("This folder has no Meccha files of its own, so there is nothing to trust", color),
                TrustState::Trusted => return out_note("This folder is trusted already", color),
                state => match ask(&config, &cwd, &state, color) {
                    Some(answer) => Ok(answer),
                    None => trust(&config, &cwd).map(|()| true),
                },
            };
            match trusted {
                Ok(true) => out_note("Trusted this folder · its own setup loads from the next session, its skills and commands now with /reload", color),
                Ok(false) => out_note("Not trusted · its own setup stays off", color),
                Err(err) => out_err(&format!("Cannot trust this folder: {err}"), color),
            }
        }
        "secrets" => {
            let secrets: Vec<_> = security::secrets::list().into_iter().filter(|s| !s.canary).collect();
            if secrets.is_empty() {
                out_note("No secrets registered · values from the environment, .env files and known token formats appear here", color);
                return;
            }
            out_heading("Secrets", color);
            let rows: Vec<(String, String, String)> = secrets
                .iter()
                .map(|s| {
                    let hosts = if s.hosts.is_empty() { "asks for any host".to_string() } else { s.hosts.join(", ") };
                    (theme::paint_hex(theme::MUTED, theme::glyph::BULLET, color), s.name.clone(), format!("{} · {hosts}", s.source))
                })
                .collect();
            out_list(&rows, color);
            write_out("\n");
            out_note("The model sees stand-ins; tools that act get the real value", color);
            // Names only: a value is never told.
            page::data("secrets", json!({"secrets": secrets.iter().map(|s| json!({"name": s.name, "source": s.source, "hosts": s.hosts})).collect::<Vec<_>>()}));
        }
        "audit" => {
            let dir = config.join("audit");
            let events = security::audit::recent(&dir, 10);
            if events.is_empty() {
                out_note("No security events yet", color);
                return;
            }
            out_heading("Security events", color);
            let events: Vec<(String, String)> = events.iter().map(security::audit::line).collect();
            if live::on() {
                page::table(&["When", "What"], &events.iter().map(|(when, what)| vec![when.clone(), what.clone()]).collect::<Vec<_>>());
                page::data("audit", json!({"events": events.iter().map(|(when, what)| json!({"when": when, "what": what})).collect::<Vec<_>>(), "intact": security::audit::verify(&dir).is_ok()}));
            }
            for (when, line) in events.iter().filter(|_| !live::on()) {
                let row = format!("{}  {line}", theme::paint_hex(theme::MUTED, when, color));
                write_out(&format!("  {}\n", theme::truncate_visible(&row, out_width().saturating_sub(4))));
            }
            write_out("\n");
            match security::audit::verify(&dir) {
                Ok(n) => out_note(&format!("{n} events · chain intact"), color),
                Err(err) => out_err(&format!("Audit log altered · {err}"), color),
            }
        }
        _ => out_usage(&subcommand_usage("/security", SECURITY_SUBCOMMANDS), color),
    }
}

/// `/memory [index|open|search <words>|consolidate|inbox|credit|adopt <skill>]`.
async fn memory_subcommand(agent: &mut Agent, line: &str, args: &str, verbose: bool, color: bool) {
    use crate::memory;
    let (sub, rest) = args.split_once(char::is_whitespace).map(|(a, b)| (a, b.trim())).unwrap_or((args, ""));
    let cwd = agent.runtime.cwd.clone();
    let config_dir = agent.tool_context().config_dir;
    let root = memory::project_root(&cwd);
    let _remembers = memory::clear::begins(&config_dir);
    match sub.to_ascii_lowercase().as_str() {
        "clear" => memory_entries::clear(agent, rest, color),
        "" => memory_page::memory_command(agent, color),
        "graph" => memory_entries::show(agent, rest, color),
        "brain" => memory_entries::brain_act(agent, rest, color),
        "sort" => memory_entries::sort(agent, color).await,
        "tidy" => memory_entries::tidy(agent, color).await,
        act @ ("add" | "read" | "forget" | "reach" | "move" | "change" | "link" | "unlink" | "join" | "apart" | "keep" | "undo") => memory_entries::act(agent, act, rest, color),
        "index" | "view" => {
            let limits = agent.runtime.loaded.settings.memory.limits();
            let now = chrono::Utc::now();
            let views = memory::view::layered(&config_dir, &cwd, &limits, now);
            if views.is_empty() {
                out_note("No memory index yet · what Meccha notes about this folder shows here", color);
            } else {
                out_memory_text(&short_memory_paths(&views.join("\n\n"), &cwd, &config_dir), color);
                write_out("\n");
                out_note("This is what loads into a new session · /memory open lists every register", color);
                page::data("memory_index", json!({"parts": views.iter().map(|view| short_memory_paths(view, &cwd, &config_dir)).collect::<Vec<_>>()}));
            }
        }
        "open" | "registers" => {
            let text = memory::tool::list(&root);
            if text.starts_with("No questions") {
                out_note("No questions, dead ends, decisions or claims yet · the Memory tool records them", color);
            } else {
                out_memory_text(&text, color);
                page::data("memory_open", registers_facts(&root));
            }
        }
        "search" => {
            if rest.is_empty() {
                out_usage("/memory search <words>", color);
                return;
            }
            let corpus = memory::search::Corpus::for_project(&cwd, &config_dir);
            let found = memory::search::search(&corpus, rest, None, 10);
            if found.starts_with("No memory matches") {
                // The tool's wording is for the model; the REPL's empty
                // state is one muted line.
                out_note(&format!("No memory matches \"{rest}\" · try other words, or /memory index for what is kept"), color);
            } else {
                out_memory_text(&found, color);
                let options = memory::search::Options { kinds: None, limit: 10, window: Default::default() };
                let hits: Vec<Value> = memory::search::rank_corpus(&corpus, rest, &options).0.iter().map(|hit| json!({"id": hit.doc.id, "what": hit.doc.kind.replace('_', " "), "text": hit.snippet, "at": hit.doc.ts, "about": hit.doc.flags, "trusted": hit.doc.trust == memory::Trust::Trusted})).collect();
                page::data("memory_search", json!({"words": rest, "found": hits}));
            }
        }
        "consolidate" => {
            let model = agent.model.clone();
            let ctx = agent.tool_context();
            agent.state.review.pause().await;
            let Some(outcome) = with_live_row("Consolidating memory", memory::consolidate::run(&ctx, &model)).await else {
                out_note("Consolidation cancelled · memory unchanged", color);
                return;
            };
            match outcome {
                Ok(report) if report.skipped.is_some() => {
                    out_note("Nothing new to consolidate · learnings come only from corrections and fixed failures", color);
                }
                Ok(report) => {
                    out_ok(&format!("Memory consolidated · {}", report.summary()), color);
                    out_small(&report.learnings, color);
                }
                Err(err) => out_err(&format!("Could not consolidate memory: {err:#}"), color),
            }
            if !memory::registers::pending(&root).is_empty() {
                let prompt = "Helpers proposed things for project memory. Call Memory with action=merge_inbox to see them, and judge each: is it true (check it where that is quick), does its evidence hold, and will it still matter in a later session? Take those with ids, turn the others down with leave and why, and let wait what you cannot judge now. Then say in a few lines what you kept, what not and why.";
                run_command_turn(agent, line, prompt, verbose, color).await;
            }
        }
        "inbox" => memory_inbox(&root, color),
        "accept" | "leave" | "merge" => {
            let all = rest.eq_ignore_ascii_case("all") || sub.eq_ignore_ascii_case("merge");
            if rest.is_empty() && !all {
                return out_usage(&format!("/memory {sub} <id|all> · /memory inbox lists them"), color);
            }
            let chosen: Vec<PathBuf> = memory::registers::pending(&root).into_iter().map(|(path, _)| path).filter(|path| all || memory::registers::proposal_id(path) == rest).collect();
            if chosen.is_empty() {
                return out_err(&if all { "The inbox is empty".to_string() } else { format!("No proposal {rest} · /memory inbox lists them") }, color);
            }
            if sub.eq_ignore_ascii_case("leave") {
                let left = chosen.iter().try_for_each(|path| memory::registers::leave(&root, path));
                return match left {
                    Ok(()) => out_ok(&format!("Left out {}", pluralize(chosen.len(), "proposal")), color),
                    Err(err) => out_err(&format!("Could not set it aside: {err:#}"), color),
                };
            }
            out_memory_text(&memory::tool::accept(&agent.tool_context(), &|path| chosen.iter().any(|c| c == path)), color);
        }
        "credit" => match memory::credit::report(&cwd, &memory::credit::skills(&agent.runtime.config_dir, &cwd)) {
            Some(text) => {
                out_memory_text(&text, color);
                write_out("\n");
                out_note(memory::credit::COARSE, color);
                let entries = memory::credit::entries(&cwd, &memory::credit::skills(&agent.runtime.config_dir, &cwd));
                let facts: Vec<Value> = entries.iter().map(|e| json!({"id": e.id, "text": e.name, "from": e.source, "path": e.path, "record": e.tally.line(), "everywhere": e.everywhere, "remove": e.suggests_removal()})).collect();
                page::data("memory_credit", json!({"entries": facts}));
            }
            None => out_note("No lessons, skills or notes in this project yet · # <lesson> remembers one thing", color),
        },
        "adopt" => {
            if rest.is_empty() {
                let pending = memory::skills::pending_lines(&cwd);
                if pending.is_empty() {
                    out_note("No learned-skill proposals · /evolve proposes one after a fixed failure", color);
                } else {
                    out_memory_text(&format!("Learned-skill proposals:\n{}", pending.join("\n")), color);
                }
                return;
            }
            match adopt_skill(agent, rest) {
                Ok(path) => out_ok(&format!("Adopted {} · in use from now on", nice_path(&path, &cwd)), color),
                Err(err) => out_err(&format!("Could not adopt it: {err:#}"), color),
            }
        }
        _ => out_usage(&subcommand_usage("/memory", MEMORY_SUBCOMMANDS), color),
    }
}

/// Every hook with what it runs and the settings file, or the plugin, it
/// comes from.
fn hook_facts(agent: &Agent) -> Vec<Value> {
    let loaded = &agent.runtime.loaded;
    let mut from: Vec<(Value, String)> = loaded.setting_files.iter().map(|file| (config_page::read_json(Path::new(file)).get("hooks").cloned().unwrap_or_default(), file.clone())).collect();
    from.extend(loaded.plugins.iter().flat_map(|p| p.pack.hooks.iter().map(|hooks| (serde_json::from_str(&p.pack.fill(&hooks.to_string())).unwrap_or_default(), format!("plugin {}", p.name)))));
    let project = meccha_sys::path::shown(&agent.runtime.cwd).to_string();
    let runs = |action: &Value| meccha_plugins::formats::fill(["command", "url", "prompt"].iter().find_map(|k| action[*k].as_str()).unwrap_or(""), "PROJECT_DIR", &project);
    let does = |matcher: &Value| (matcher["matcher"].clone(), matcher["hooks"].as_array().into_iter().flatten().map(runs).collect::<Vec<_>>());
    let mut events: Vec<&String> = agent.runtime.hooks.hooks.keys().collect();
    events.sort();
    let mut out = Vec::new();
    for event in events {
        for matcher in &agent.runtime.hooks.hooks[event] {
            let own = serde_json::to_value(matcher).unwrap_or_default();
            let source = from.iter().find(|(hooks, _)| hooks[event.as_str()].as_array().is_some_and(|all| all.iter().any(|m| does(m) == does(&own)))).map(|(_, file)| file.clone());
            for action in own["hooks"].as_array().into_iter().flatten() {
                out.push(json!({"event": event, "matcher": matcher.matcher.as_deref().unwrap_or("*"), "runs": theme::reveal_controls(&runs(action)), "from": source}));
            }
        }
    }
    out
}

/// `/memory inbox`: what waits for the person's word, each to be kept or
/// left out. Looking changes nothing.
fn memory_inbox(root: &Path, color: bool) {
    use crate::memory::registers::proposal_id;
    let pending = crate::memory::registers::pending(root);
    if pending.is_empty() {
        return out_note("The inbox is empty · what helpers propose to remember lands here", color);
    }
    let about = |p: &crate::memory::registers::Proposal| match p.trust {
        crate::memory::Trust::Trusted => format!("{} · {}", p.by, p.action.replace('_', " ")),
        _ => format!("{} · {} · from something not trusted", p.by, p.action.replace('_', " ")),
    };
    let rows: Vec<Vec<String>> = pending.iter().map(|(path, p)| vec![theme::reveal_controls(&crate::memory::registers::proposed(p)), about(p), proposal_id(path)]).collect();
    if live::on() {
        page::heading("Proposed to remember", &pluralize(pending.len(), "proposal"));
        page::table(&["What", "From", "Id"], &rows);
        page::note("/memory accept <id> keeps one, /memory leave <id> sets it aside; `all` stands for every one.");
        let facts: Vec<Value> = pending
            .iter()
            .map(|(path, p)| {
                let id = proposal_id(path);
                let actions = [page::action("Keep it", format!("/memory accept {id}")), page::action("Leave it out", format!("/memory leave {id}"))];
                json!({"id": id, "what": p.action, "text": crate::memory::registers::proposed(p), "by": p.by, "at": p.ts, "trusted": p.trust == crate::memory::Trust::Trusted, "facts": p.input, "actions": actions})
            })
            .collect();
        return page::data("memory_inbox", json!({"proposals": facts}));
    }
    out_heading("Proposed to remember", color);
    let rows: Vec<(String, String, String)> = rows.into_iter().map(|row| (theme::paint_hex(theme::MUTED, &row[2], color), row[0].clone(), row[1].clone())).collect();
    out_list(&rows, color);
    write_out("\n");
    out_note("/memory accept <id|all> keeps it · /memory leave <id|all> sets it aside", color);
}

/// The registers of `/memory open`.
fn registers_facts(root: &Path) -> Value {
    use crate::memory::registers as r;
    let questions: Vec<Value> = r::questions(root).iter().map(|q| json!({"id": q.id, "text": q.text, "state": q.state, "open": q.is_open(), "evidence": q.evidence, "by": q.by})).collect();
    let dead_ends: Vec<Value> = r::dead_ends(root).iter().map(|d| json!({"id": d.id, "tried": d.tried, "why": d.why})).collect();
    let decisions: Vec<Value> = r::decisions(root).iter().map(|d| json!({"number": d.number, "title": d.title, "status": d.status, "path": root.join(&d.rel)})).collect();
    let claims: Vec<Value> = r::claims(root).iter().map(|(key, c)| json!({"key": key, "value": c.value, "by": c.by, "at": c.ts, "sources": c.sources})).collect();
    let conflicts: Vec<Value> = r::conflicts(root)
        .iter()
        .filter(|c| c.state == "open")
        .map(|c| json!({"id": c.id, "key": c.key, "sides": c.sides.iter().map(|s| json!({"value": s.value, "by": s.by})).collect::<Vec<_>>()}))
        .collect();
    json!({"questions": questions, "dead_ends": dead_ends, "decisions": decisions, "claims": claims, "conflicts": conflicts, "proposals": r::pending(root).len(), "actions": [page::action("What helpers propose", "/memory inbox")]})
}

/// Take up a proposed skill, as the user. A folder they trusted stays so:
/// the file that changed in it is the one they just chose.
pub(super) fn adopt_skill(agent: &Agent, name: &str) -> Result<PathBuf> {
    let cwd = &agent.runtime.cwd;
    let path = crate::security::trust::keeping(&agent.runtime.config_dir, cwd, ".meccha/skills/", || crate::memory::skills::adopt(cwd, name, true))?;
    crate::abilities::take_up(&agent.runtime, &path);
    Ok(path)
}

/// Open a file in `$VISUAL` or `$EDITOR` (which may carry arguments) and
/// wait for it; without one, say where the file is.
pub(super) fn open_in_editor(path: &Path, cwd: &Path, color: bool) {
    let shown = nice_path(path, cwd);
    if live::on() {
        // The editor of a terminal has nowhere to draw.
        let when = if path.ends_with("SKILL.md") { "/reload takes changes in" } else { "changes load in the next session" };
        return out_note(&format!("{shown} · open it in your editor; {when}"), color);
    }
    let Some(editor) = crate::composer::editor_program() else {
        out_note(&format!("{shown} · set $EDITOR to open it from here"), color);
        return;
    };
    let status = crate::composer::run_editor(&editor, path);
    match status {
        Ok(status) if status.success() => {
            let when = if path.ends_with("SKILL.md") { "it counts from now on" } else { "changes load in the next session" };
            out_ok(&format!("Edited {shown} · {when}"), color)
        }
        Ok(_) => out_err(&format!("The editor exited with an error · {shown} is unchanged unless you saved it"), color),
        Err(err) => out_err(&format!("Could not start the editor: {err}"), color),
    }
}

/// `/skills`: all there are, and in one place what Meccha made here itself,
/// with what became of it. `edit`, `remove`, `keep` and `back` take a name.
fn skills_page(agent: &mut Agent, args: &str, color: bool) {
    use crate::skill_record as record;
    let (word, name) = args.trim().split_once(char::is_whitespace).unwrap_or((args.trim(), ""));
    let (word, name) = (word.to_ascii_lowercase(), name.trim());
    let rt = agent.runtime.clone();
    let now = rt.now();
    if !word.is_empty() {
        if !["edit", "remove", "keep", "back"].contains(&word.as_str()) || name.is_empty() {
            return out_err("/skills shows them all · /skills edit, remove, keep or back NAME", color);
        }
        if word == "remove" && !now.skills.contains_key(name) && crate::abilities::made(&rt.cwd).contains_key(name) {
            let done = crate::abilities::disconnect(&agent.tool_context(), name);
            return if done.is_error { out_err(&done.output, color) } else { out_ok(&done.output, color) };
        }
        let Some(skill) = now.skills.get(name) else { return out_err(&format!("There is no skill {name} · /skills shows them all"), color) };
        if skill.builtin || skill.plugin.is_some() {
            return out_err(&match &skill.plugin {
                Some(plugin) => format!("{name} is part of the plugin {} · /plugins off or remove takes it out", plugin.name),
                None => format!("{name} comes with Meccha · a skill of your own by that name takes its place"),
            }, color);
        }
        // Its folder stays trusted: what changes in it the person just chose.
        let kept = |change: &dyn Fn() -> Result<String>| crate::security::trust::keeping(&rt.config_dir, &rt.cwd, ".meccha/skills/", change);
        let done = match word.as_str() {
            "edit" => {
                let _ = kept(&|| { open_in_editor(&skill.path, &rt.cwd, color); Ok(String::new()) });
                crate::abilities::take_up(&rt, &skill.path);
                return;
            }
            "remove" => kept(&|| record::remove(skill).map(|to| format!("Took {name} away · its folder is kept in {}", nice_path(&to, &rt.cwd)))).inspect(|_| crate::abilities::let_go(&rt, name)),
            "keep" => record::confirm(skill).map(|()| format!("{name} counts as yours now")),
            _ => kept(&|| record::back(skill).map(|()| format!("{name} says again what it said before"))).inspect(|_| crate::abilities::take_up(&rt, &skill.path)),
        };
        return match done {
            Ok(text) => out_ok(&text, color),
            Err(why) => out_err(&format!("{why:#}"), color),
        };
    }
    let servers = crate::abilities::made(&rt.cwd);
    if now.skills.is_empty() && servers.is_empty() {
        return out_note("No skills · add .meccha/skills/<name>/SKILL.md or run /evolve", color);
    }
    out_heading("Skills", color);
    let mut skills: Vec<(&crate::context::Skill, Option<String>)> = now.skills.values().map(|s| (s, record::standing(&rt.cwd, s))).collect();
    // Its own first: they are what the person may want to look through.
    skills.sort_by(|(a, x), (b, y)| y.is_some().cmp(&x.is_some()).then(a.name.cmp(&b.name)));
    let statuses = rt.mcp.statuses();
    let server = |name: &str| match statuses.iter().find(|s| s.name == name) {
        Some(s) if s.error.is_none() => format!("tool server made by Meccha · runs, {} tools", s.tools),
        Some(s) => format!("tool server made by Meccha · does not run: {}", s.error.as_deref().unwrap_or("")),
        None => "tool server made by Meccha · not started".to_string(),
    };
    let mut rows: Vec<(String, String, String)> = servers.keys().map(|name| (String::new(), theme::paint_hex(theme::TEXT, name, color), server(name))).collect();
    rows.extend(skills.iter().map(|(s, standing)| (String::new(), theme::paint_hex(theme::TEXT, &s.name, color), standing.as_ref().map_or_else(|| s.description.clone(), |how| format!("{} · {how}", s.description)))));
    out_list(&rows, color);
    let act = |label: &str, word: &str, name: &str| page::action(label, format!("/skills {word} {name}"));
    let shown: Vec<Value> = skills.iter().map(|(s, standing)| {
        let mut actions: Vec<Value> = s.user_invocable.then(|| page::action("Use", format!("/{}", s.name))).into_iter().collect();
        if !s.builtin && s.plugin.is_none() {
            let (confirm, back) = record::can(s);
            actions.extend(confirm.then(|| act("It is right", "keep", &s.name)));
            actions.extend(back.then(|| act("As it was before", "back", &s.name)));
            actions.push(act("Remove", "remove", &s.name));
        }
        json!({"name": s.name, "description": s.description, "path": (!s.builtin).then_some(&s.path), "builtin": s.builtin, "arguments": s.arguments, "made": standing, "actions": actions})
    }).collect();
    let servers: Vec<Value> = servers.keys().map(|name| json!({"name": name, "made": server(name), "actions": [act("Remove", "remove", name)]})).collect();
    page::data("skills", json!({"skills": shown, "servers": servers}));
}

/// `/reload`: everything Meccha can do is read from the disk again.
async fn reload(agent: &Agent, color: bool) {
    let rt = &agent.runtime;
    let anew = crate::abilities::reload(rt).await;
    let now = rt.now();
    let yours = now.skills.values().filter(|s| !s.builtin).count();
    let count = |n: usize, one: &str| format!("{n} {one}{}", if n == 1 { "" } else { "s" });
    let there = [count(yours, "skill"), count(now.commands.len(), "command"), count(now.plugins.len(), "plugin")].join(", ");
    let same = anew.came.is_empty() && anew.changed.is_empty() && anew.gone.is_empty();
    out_ok(&format!("Read anew · {there}{}", if same { " · nothing is different" } else { "" }), color);
    for (what, names) in [("New", &anew.came), ("Changed", &anew.changed), ("Gone", &anew.gone)] {
        if !names.is_empty() {
            out_note(&format!("{what}: {}", names.join(", ")), color);
        }
    }
    if !anew.waits.is_empty() {
        out_note(&format!("This folder's own {} changed or are new, and wait for your trust · /security trust, then /reload", anew.waits.join(", ")), color);
    }
    for note in &anew.notes {
        out_note(note, color);
    }
    page::data("reload", json!({"new": anew.came, "changed": anew.changed, "gone": anew.gone, "waits": anew.waits, "notes": anew.notes, "skills": yours, "commands": now.commands.len(), "plugins": now.plugins.len()}));
}

/// What can be done about the plugins a list names.
fn say_plugins(title: &str, rows: &[(String, String, String)], installed: bool, to_install: bool) {
    let plugins = rows.iter().map(|(name, fact, about)| {
        let act = |label: &str, word: &str| page::action(label, format!("/plugins {word} {name}"));
        let actions = match (installed, to_install) {
            (true, _) => vec![if fact.ends_with(", off") { act("Switch on", "on") } else { act("Switch off", "off") }, act("Update", "update"), act("Remove", "remove")],
            (_, true) if fact != "installed" => vec![act("Install", "add")],
            _ => Vec::new(),
        };
        json!({"name": name, "fact": fact, "about": about, "actions": actions})
    });
    page::data("plugins", json!({"title": title, "plugins": plugins.collect::<Vec<_>>()}));
}

/// Text for the idle composer after a command (a rewound prompt), taken by
/// the REPL once the command returns.
static COMPOSER_DRAFT: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

pub(crate) fn set_composer_draft(text: String) {
    *COMPOSER_DRAFT.lock().unwrap() = Some(text);
}

pub(crate) fn take_composer_draft() -> Option<String> {
    COMPOSER_DRAFT.lock().unwrap().take()
}

/// A prompt `/rewind` can return to.
pub(crate) struct RewindPoint {
    /// Index of the prompt in `agent.messages`; the conversation is cut here.
    pub index: usize,
    pub prompt: String,
    /// When it was sent (from the session log), if known.
    pub time: Option<chrono::DateTime<chrono::Utc>>,
    /// File changes made since, newest last: how many checkpoints to undo
    /// and the files they touch (path, created).
    pub changes: usize,
    pub files: Vec<(PathBuf, bool)>,
}

/// Every prompt in the live conversation, oldest first, with the file
/// changes made since each one.
pub(crate) fn rewind_points(agent: &Agent) -> Vec<RewindPoint> {
    let timeline = agent
        .session
        .as_ref()
        .map(|s| crate::sessions::prompt_timeline(&s.path))
        .unwrap_or_default();
    let mut points: Vec<RewindPoint> = agent
        .messages
        .iter()
        .enumerate()
        .filter_map(|(index, m)| Some((index, m.prompt_shown()?)))
        .map(|(index, prompt)| RewindPoint {
            index,
            prompt,
            time: None,
            changes: 0,
            files: Vec::new(),
        })
        .collect();
    // Match prompts to the log newest first: the same text may have been
    // sent again after an earlier rewind.
    let mut cursor = timeline.len();
    for point in points.iter_mut().rev() {
        if let Some(found) = timeline[..cursor].iter().rposition(|(_, text)| *text == point.prompt) {
            point.time = Some(timeline[found].0);
            cursor = found;
        }
    }
    let checkpoints: Vec<(Option<chrono::DateTime<chrono::Utc>>, Option<PathBuf>, bool)> = agent
        .state
        .checkpoints
        .lock()
        .unwrap()
        .iter()
        .map(|c| {
            let time = chrono::DateTime::parse_from_rfc3339(&c.created_at).ok().map(|t| t.with_timezone(&chrono::Utc));
            // A folder a tool works in is no changed file.
            (time, Some(c.path.clone()).filter(|p| !c.aside || p.is_file()), !c.existed)
        })
        .collect();
    for point in points.iter_mut() {
        let Some(since) = point.time else { continue };
        // Checkpoints are in order: undo everything from the first one made
        // after the prompt was sent.
        let Some(first) = checkpoints.iter().position(|(t, _, _)| t.map(|t| t >= since).unwrap_or(false)) else {
            continue;
        };
        point.changes = checkpoints.len() - first;
        for (_, path, created) in &checkpoints[first..] {
            let Some(path) = path else { continue };
            match point.files.iter_mut().find(|(p, _)| p == path) {
                Some(_) => {}
                None => point.files.push((path.clone(), *created)),
            }
        }
    }
    points
}

fn say_checkpoints(agent: &Agent, groups: &[CheckpointGroup]) {
    let cwd = &agent.runtime.cwd;
    let prompt = |g: &CheckpointGroup| g.prompt.as_deref().unwrap_or("Before the first prompt").lines().next().unwrap_or("").to_string();
    page::table(&["Prompt", "Sent", "Files"], &groups.iter().rev().map(|g| vec![prompt(g), clock_time(&g.time), files_summary(&g.files, cwd, live::COLUMNS)]).collect::<Vec<_>>());
    page::note("/rewind goes back to before a prompt, /undo takes back the last change.");
    let all = agent.state.checkpoints.lock().unwrap().iter().filter(|c| !c.aside).count();
    let rows = groups.iter().rev().map(|g| {
        // `/rewind <n>` counts the newest ones.
        let since = all.saturating_sub(g.first);
        let files = g.files.iter().map(|(path, created)| json!({"path": path, "name": nice_path(path, cwd), "created": created}));
        json!({"prompt": g.prompt, "time": g.time, "files": files.collect::<Vec<_>>(), "actions": [page::action("Undo the changes from here on", format!("/rewind {since}"))]})
    });
    page::data("checkpoints", json!({"prompts": rows.collect::<Vec<_>>()}));
}

/// The name of a point in a command line.
fn point_id(point: &RewindPoint) -> String {
    format!("p{}", page::id(&[&point.index.to_string(), &point.prompt, &point.time.map(|t| t.to_rfc3339()).unwrap_or_default()]))
}

fn say_rewind(agent: &Agent, points: &[RewindPoint]) {
    let cwd = &agent.runtime.cwd;
    page::heading("Rewind", "Go back to before one of your messages: the conversation, the files, or both.");
    let first = |p: &RewindPoint| p.prompt.lines().next().unwrap_or("").to_string();
    let files = |p: &RewindPoint| match (p.files.is_empty(), p.changes) {
        (true, 0) => "none".to_string(),
        (true, _) => "changes that cannot be undone".to_string(),
        _ => files_summary(&p.files, cwd, live::COLUMNS),
    };
    page::table(
        &["Before", "Sent", "Files changed since", "Point"],
        &points.iter().rev().map(|p| vec![first(p), p.time.as_ref().map(clock_time).unwrap_or_default(), files(p), point_id(p)]).collect::<Vec<_>>(),
    );
    page::note("/rewind <point> all takes back the conversation and the files, /rewind <point> conversation or code only one of them, /rewind <point> diff shows what changed since.");
    let rows = points.iter().rev().map(|p| {
        let id = point_id(p);
        let act = |label: &str, scope: &str| page::action(label, format!("/rewind {id} {scope}"));
        let mut actions = Vec::new();
        if !p.files.is_empty() {
            actions.extend([act("Conversation and files", "all"), act("Files only", "code"), act("Show what changed", "diff")]);
        }
        actions.push(act("Conversation only", "conversation"));
        let files = p.files.iter().map(|(path, created)| json!({"path": path, "name": nice_path(path, cwd), "created": created}));
        json!({"id": id, "prompt": p.prompt, "time": p.time, "changes": p.changes, "files": files.collect::<Vec<_>>(), "actions": actions})
    });
    page::data("rewind", json!({"points": rows.collect::<Vec<_>>()}));
}

pub(crate) fn mode_name(mode: PermissionMode) -> &'static str {
    match mode {
        PermissionMode::Default => "default",
        PermissionMode::AcceptEdits => "accept edits",
        PermissionMode::Sandbox => "sandbox",
        PermissionMode::Plan => "plan",
        PermissionMode::BypassPermissions => "bypass permissions",
        PermissionMode::DontAsk => "don't ask",
    }
}

/// The session's runtime, to change a setting in it. Agents that already
/// run keep the one they started with.
pub(super) fn runtime_mut(agent: &mut Agent) -> &mut crate::runtime::Runtime {
    if Arc::get_mut(&mut agent.runtime).is_none() {
        agent.runtime = Arc::new(agent.runtime.with_cwd(agent.runtime.cwd.clone(), Vec::new()));
    }
    Arc::get_mut(&mut agent.runtime).expect("just made")
}

/// What a mode means for the person.
pub(super) fn mode_about(mode: PermissionMode) -> &'static str {
    PERMISSION_MODES.iter().find(|(m, _)| *m == mode).map(|(_, about)| *about).unwrap_or("")
}

/// True when arrow-key pickers can run (both ends are terminals).
pub(crate) fn picker_available() -> bool {
    live::on() || !crate::bottom::plain() && std::io::stdin().is_terminal()
}

fn model_details(model: &crate::provider::ModelInfo) -> String {
    match (model.context_window, model.max_output) {
        (Some(c), Some(m)) => format!(
            "{} context · {} output",
            theme::format_tokens(c as usize),
            theme::format_tokens(m as usize)
        ),
        (Some(c), None) => format!("{} context", theme::format_tokens(c as usize)),
        _ => String::new(),
    }
}

fn say_models(models: &[crate::provider::ModelInfo], current: &str) {
    page::heading("Models", &format!("{current} is in use. /model <name> takes another, also one that is not in this list."));
    let size = |n: Option<usize>| n.map(theme::format_tokens).unwrap_or_default();
    page::table(
        &["Model", "Context", "Longest answer", ""],
        &models.iter().map(|m| vec![m.id.clone(), size(m.context_window), size(m.max_output.map(|n| n as usize)), if m.id == current { "in use" } else { "" }.to_string()]).collect::<Vec<_>>(),
    );
    let rows = models.iter().map(|m| {
        let mut row = serde_json::to_value(m).unwrap_or_default();
        row["current"] = json!(m.id == current);
        row["actions"] = json!([page::action("Use", format!("/model {}", m.id))]);
        row
    });
    page::data("models", json!({"models": rows.collect::<Vec<_>>(), "current": current}));
}

async fn switch_model(agent: &mut Agent, id: &str, color: bool) {
    use_model(agent, id).await;
    out_ok(&format!("Switched to {}", agent.model), color);
}

/// Use the model `id` from the next call on.
pub(crate) async fn use_model(agent: &mut Agent, id: &str) {
    agent.model = id.to_string();
    // Its window is its own.
    agent.runtime.provider.refresh_window(id).await;
    if let Some(session) = &mut agent.session {
        session.meta.model = agent.model.clone();
    }
}

/// Picker rows for `/resume`. Sessions are titled by their first prompt, so
/// titles often repeat; those rows add their latest prompt and the exact
/// time.
fn resume_rows(cwd: &Path, sessions: &[crate::sessions::SessionInfo]) -> Vec<(String, String)> {
    let width = out_width().saturating_sub(16);
    sessions
        .iter()
        .map(|info| {
            let repeated = sessions.iter().filter(|other| other.title == info.title).count() > 1;
            let mut when = relative_time(&info.updated_at);
            let mut lead = String::new();
            if repeated {
                let latest = SessionStore::open(cwd, &info.id)
                    .ok()
                    .and_then(|(_, messages)| last_prompt(&messages))
                    .filter(|prompt| !info.title.starts_with(prompt.trim_end_matches('…')));
                if let Some(prompt) = latest {
                    lead = format!("last: {} · ", shorten(&prompt, 48));
                }
                // Exact times tell same-titled sessions apart where "2m
                // ago" would not.
                if let Ok(time) = chrono::DateTime::parse_from_rfc3339(&info.updated_at) {
                    when = clock_time(&time.with_timezone(&chrono::Utc));
                }
            }
            (
                shorten(&info.title, width),
                format!(
                    "{lead}{when} · {} · {}",
                    pluralize(info.message_count, "message"),
                    info.id.chars().take(8).collect::<String>()
                ),
            )
        })
        .collect()
}

/// First line of the newest typed prompt in a conversation.
fn last_prompt(messages: &[crate::provider::Message]) -> Option<String> {
    messages.iter().rev().filter(|m| m.role == "user").find_map(|m| {
        let shown = if m.is_steer() { m.person_said() } else { m.prompt_shown() }?;
        shown.lines().next().map(|line| line.trim().to_string())
    })
}

/// `11.2k tokens this session (8.1k in · 3.1k out) · pricing not configured`.
/// The last line a background command printed (its progress), cleaned of
/// control sequences. Reads only the end of the log.
fn last_log_line(path: &Path) -> Option<String> {
    use std::io::{Read as _, Seek as _, SeekFrom};
    let mut file = std::fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    file.seek(SeekFrom::Start(len.saturating_sub(4096))).ok()?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    text.lines()
        .rev()
        .map(crate::render::sanitize)
        .map(|l| l.trim().to_string())
        .find(|l| !l.is_empty())
}

/// What a background command is for: its description, else the command.
fn task_label(task: &crate::tools::BackgroundTask, cwd: &std::path::Path) -> String {
    // The command as the user would type it here, without `cd <cwd> &&`.
    let command = crate::shell::strip_cd_cwd(task.command.trim(), cwd);
    let text = if task.description.is_empty() { command } else { task.description.as_str() };
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `running · 12s`, or how it ended.
fn task_state(task: &crate::tools::BackgroundTask) -> String {
    let status = task.status.lock().unwrap().clone();
    if status != "running" {
        return status;
    }
    let started = chrono::DateTime::parse_from_rfc3339(&task.started_at).map(|start| start.with_timezone(&chrono::Utc));
    let secs = started.map(|start| (chrono::Utc::now() - start).num_seconds().max(0) as u64).unwrap_or(0);
    format!("running · {}", crate::render::short_elapsed(secs))
}

fn say_tasks(background: &[crate::tools::BackgroundTask], tasks: &[Value], cwd: &Path) {
    let runs = |task: &crate::tools::BackgroundTask| task.status.lock().unwrap().as_str() == "running";
    if !background.is_empty() {
        page::heading("Background tasks", "");
        page::table(
            &["Id", "Task", "State", "Last line"],
            &background.iter().map(|t| vec![t.id.clone(), task_label(t, cwd), task_state(t), last_log_line(&t.output_path).unwrap_or_default()]).collect::<Vec<_>>(),
        );
        if background.iter().any(runs) {
            page::note("/tasks stop <id> stops one.");
        }
    }
    if !tasks.is_empty() {
        page::heading("Tasks", "");
        say_steps(tasks, "subject");
    }
    let rows: Vec<Value> = background
        .iter()
        .map(|t| {
            let actions: Vec<Value> = runs(t).then(|| page::action("Stop", format!("/tasks stop {}", t.id))).into_iter().collect();
            json!({"id": t.id, "command": t.command, "description": t.description, "status": t.status.lock().unwrap().clone(), "started_at": t.started_at, "output": t.output_path, "last_line": last_log_line(&t.output_path), "actions": actions})
        })
        .collect();
    page::data("tasks", json!({"background": rows, "tasks": tasks}));
}

/// Steps with a box each, ticked when done.
fn say_steps(steps: &[Value], text: &str) {
    let rows = steps.iter().map(|step| {
        let what = page::line(step[text].as_str().unwrap_or(""));
        match step["status"].as_str().unwrap_or("pending") {
            "completed" => format!("- [x] {what}\n"),
            "in_progress" | "running" => format!("- [ ] **{what}** · now\n"),
            "stopped" => format!("- [ ] {what} · stopped\n"),
            _ => format!("- [ ] {what}\n"),
        }
    });
    page::say(&rows.collect::<String>());
}

/// `/tasks`: background commands (status, age, last output line) and the
/// managed task list.
fn print_tasks(agent: &Agent, color: bool) {
    let mut background: Vec<crate::tools::BackgroundTask> = agent.state.background.lock().unwrap().values().cloned().collect();
    background.sort_by_key(|t| t.id.trim_start_matches("bg_").parse::<u64>().unwrap_or(u64::MAX));
    let tasks = agent.state.tasks.lock().unwrap().clone();
    if background.is_empty() && tasks.is_empty() {
        out_note("No background tasks · Meccha starts one when a command should keep running while it works", color);
        return;
    }
    if live::on() {
        return say_tasks(&background, &tasks, &agent.runtime.cwd);
    }
    let width = out_width().saturating_sub(6);
    if !background.is_empty() {
        out_heading("Background tasks", color);
        let id_w = background.iter().map(|t| t.id.len()).max().unwrap_or(4);
        for task in &background {
            let status = task.status.lock().unwrap().clone();
            let (glyph, hex) = match status.as_str() {
                "running" => (theme::glyph::BULLET, theme::BRAND),
                "exited 0" => (theme::glyph::CHECK, theme::SUCCESS),
                "stopped" => (theme::glyph::BULLET, theme::MUTED),
                _ => (theme::glyph::CROSS, theme::ERROR),
            };
            let state = task_state(task);
            let lead = 2 + id_w + 2;
            let room = width.saturating_sub(lead + theme::str_width(&state) + 3).max(12);
            write_out(&format!(
                "    {} {}  {} {}\n",
                theme::paint_hex(hex, glyph, color),
                theme::paint_hex(theme::MUTED, &format!("{:<id_w$}", task.id), color),
                theme::truncate_visible(&task_label(task, &agent.runtime.cwd), room),
                theme::paint_hex(theme::MUTED, &format!("· {state}"), color)
            ));
            if let Some(line) = last_log_line(&task.output_path) {
                write_out(&format!(
                    "    {}{}\n",
                    " ".repeat(lead),
                    theme::paint_hex(theme::MUTED, &theme::truncate_visible(&line, width.saturating_sub(lead)), color)
                ));
            }
        }
    }
    if !tasks.is_empty() {
        if !background.is_empty() {
            write_out("\n");
        }
        out_heading("Tasks", color);
        for task in tasks {
            let status = task.get("status").and_then(|v| v.as_str()).unwrap_or("pending");
            let (mark, hex) = match status {
                "completed" => (theme::glyph::TODO_DONE, theme::SUCCESS),
                "in_progress" | "running" => (theme::glyph::TODO_ACTIVE, theme::BRAND),
                "stopped" => (theme::glyph::CROSS, theme::ERROR),
                _ => (theme::glyph::TODO_OPEN, theme::MUTED),
            };
            let subject = task.get("subject").and_then(|v| v.as_str()).unwrap_or("");
            let id = task.get("id").and_then(|v| v.as_str()).unwrap_or("?");
            write_out(&format!(
                "    {} {} {}\n",
                theme::paint_hex(hex, mark, color),
                theme::truncate_visible(subject, width.saturating_sub(id.len() + 3)),
                theme::paint_hex(theme::MUTED, &format!("#{id}"), color)
            ));
        }
    }
    let running: Vec<&crate::tools::BackgroundTask> =
        background.iter().filter(|t| t.status.lock().unwrap().as_str() == "running").collect();
    match running.as_slice() {
        [] => {}
        [one] => {
            write_out("\n");
            out_note(&format!("/tasks stop {} stops it", one.id), color);
        }
        _ => {
            write_out("\n");
            out_note("/tasks stop <id> stops one", color);
        }
    }
}

/// `/tasks stop [id]`: stop a background command (the only running one when
/// no id is given) and everything it started.
async fn stop_background_task(agent: &Agent, id: Option<&str>, color: bool) {
    let running = crate::interactive::views::running_background(agent);
    let id = match (id, running.as_slice()) {
        (Some(id), _) => id.to_string(),
        (None, [one]) => one.id.clone(),
        (None, []) => {
            out_note("No background task is running", color);
            return;
        }
        (None, _) => {
            out_usage("/tasks stop <id> · /tasks lists them", color);
            return;
        }
    };
    let task = agent.state.background.lock().unwrap().get(&id).cloned();
    let Some(task) = task else {
        out_note(&format!("No background task {id} · /tasks lists them"), color);
        return;
    };
    let status = task.status.lock().unwrap().clone();
    if status != "running" {
        out_note(&format!("{id} is not running ({status})"), color);
        return;
    }
    let outcome = crate::tools::execute_tool(&agent.tool_context(), "TaskStop", &json!({"task_id": id})).await;
    if outcome.is_error {
        out_err(&outcome.output, color);
    } else {
        out_ok(&format!("Stopped {id} · {}", task_label(&task, &agent.runtime.cwd)), color);
    }
}

/// `$12.34`, `$0.67`, and four decimals only below a cent (`$0.0042`).
pub(super) fn format_cost(usd: f64) -> String {
    if usd >= 0.01 || usd == 0.0 {
        format!("${usd:.2}")
    } else {
        format!("${usd:.4}")
    }
}

/// `/compact` with a live `● Compacting conversation… (12s)` row; Esc
/// cancels and leaves the history untouched.
/// Run a slow command step under a live `● Label… (12s · esc to cancel)`
/// row that is erased when it ends (never left in scrollback). `None` when
/// Esc cancelled it.
pub(super) async fn with_live_row<T>(label: &str, work: impl std::future::Future<Output = T>) -> Option<T> {
    while_working(work, Working::new(label, "esc to cancel"), |_| {}).await
}

async fn compact_with_spinner(agent: &mut Agent, color: bool) {
    let before = agent.messages.len();
    if before <= 2 {
        out_note("Conversation is too short to compact", color);
        return;
    }
    let outcome = with_live_row("Compacting the conversation", agent.compact_now(&None)).await;
    match outcome {
        None => out_note("Compaction cancelled · history unchanged", color),
        Some(Ok(message)) if message.contains("too short") => out_note(message.trim().trim_end_matches('.'), color),
        Some(Ok(message)) => {
            // "Compacted conversation into a N-character summary."
            let chars = message
                .split_whitespace()
                .find_map(|word| word.strip_suffix("-character"))
                .and_then(|n| n.parse::<usize>().ok());
            let summarized = crate::agent::compacted_count(&message).unwrap_or(before);
            let mut line = format!("Compacted {}", pluralize(summarized, "earlier message"));
            if let Some(chars) = chars {
                line.push_str(&format!(" · summary {} chars", theme::format_tokens(chars)));
            }
            out_ok_hint(&line, if live::on() { "" } else { "ctrl+o shows the summary" }, color);
            page::data("compact", json!({"messages": summarized, "summary_chars": chars, "used": agent.estimate_request_tokens(), "window": agent.window()}));
        }
        Some(Err(err)) => out_err(&format!("{err:#}"), color),
    }
}

/// `/swarm`: slots in use, the limit, and the measured throughput table.
/// `/swarm bench` re-measures; `/swarm N` or `/swarm auto` sets the limit.
async fn swarm_command(agent: &mut Agent, args: &str, color: bool) -> Result<()> {
    use crate::swarm::{self, Limit};
    let config = agent.runtime.provider.config.clone();
    swarm::prepare(&config, &agent.model);
    let arg = args.trim().to_ascii_lowercase();
    match arg.as_str() {
        "" | "status" | "show" => {
            let snap = swarm::snapshot();
            let stats = snap.stats;
            let mut slots = format!("{} of {} in use", stats.in_use, stats.capacity);
            if stats.queued > 0 {
                slots.push_str(&format!(" · {} queued", stats.queued));
            }
            let limit = match (snap.limit, &snap.measured) {
                (Limit::Fixed(n), _) => format!("{n} (fixed)"),
                (Limit::Auto, _) if snap.remote => format!("auto · {} now, more or fewer as the service answers", stats.capacity),
                (Limit::Auto, Some(m)) => {
                    let when = chrono::DateTime::parse_from_rfc3339(&m.measured_at)
                        .map(|t| t.with_timezone(&chrono::Local).format("%b %-d %H:%M").to_string())
                        .unwrap_or_default();
                    format!("auto · measured {} on {when}", m.k)
                }
                (Limit::Auto, None) => "auto · not measured yet".to_string(),
            };
            let mut rows: Vec<(&str, String)> = vec![("Slots", slots), ("Limit", limit)];
            if let Some(m) = &snap.measured {
                let table = m
                    .samples
                    .iter()
                    .map(|(k, t)| format!("{k}→{}", t.round() as u64))
                    .collect::<Vec<_>>()
                    .join(" · ");
                rows.push(("Throughput", format!("{table} tok/s")));
            }
            rows.push(("Model", format!("{} · {}", agent.model, config.base_url)));
            out_heading("Swarm", color);
            out_kv(&rows, color);
            write_out("\n");
            out_note("/swarm bench re-measures · /swarm <N|auto> sets how many agents work at once", color);
            let fixed = match snap.limit {
                Limit::Fixed(n) => Some(n),
                Limit::Auto => None,
            };
            page::data("swarm", json!({
                "in_use": stats.in_use, "slots": stats.capacity, "queued": stats.queued, "fixed": fixed, "model": agent.model,
                "actions": [page::action("Measure again", "/swarm bench"), page::action("Set it by measurement", "/swarm auto")],
            }));
        }
        "bench" | "measure" | "probe" => {
            let step = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let step_for_probe = step.clone();
            let model = agent.model.clone();
            let probe = swarm::bench(&config, &model, move |k| step_for_probe.store(k, std::sync::atomic::Ordering::SeqCst));
            let outcome = while_working(probe, Working::new("Measuring model throughput", "esc to cancel"), |working| {
                let k = step.load(std::sync::atomic::Ordering::SeqCst);
                let at = if k == 0 { "warming up".to_string() } else { format!("k={k}") };
                working.facts = vec![at];
            })
            .await;
            match outcome {
                None => out_note("Measurement cancelled · limit unchanged", color),
                Some(line) if line.contains("no answer") => out_err(&line, color),
                Some(line) => {
                    out_ok(&line, color);
                    if let Limit::Fixed(n) = swarm::limit() {
                        out_note(&format!("The limit is fixed at {n} · /swarm auto uses the measurement"), color);
                    }
                }
            }
        }
        other => {
            let Some(limit) = Limit::parse(other) else {
                out_err(&format!("Unknown /swarm argument {other} · use a number, auto, or bench"), color);
                return Ok(());
            };
            swarm::set_limit(limit);
            swarm::prepare(&config, &agent.model);
            crate::config::update_app_config(|app| {
                app.max_parallel_agents = match limit {
                    Limit::Auto => None,
                    Limit::Fixed(_) => Some(limit.to_value()),
                };
            })?;
            let snap = swarm::snapshot();
            match limit {
                Limit::Fixed(n) => out_ok(
                    &format!("Up to {n} agent{} work at once · saved", if n == 1 { "" } else { "s" }),
                    color,
                ),
                Limit::Auto if snap.measured.is_some() || snap.remote => out_ok(
                    &format!("Parallel agents: auto ({} now) · saved", snap.stats.capacity),
                    color,
                ),
                Limit::Auto => out_ok(
                    "Parallel agents: auto · measured on the first fan-out (/swarm bench measures now) · saved",
                    color,
                ),
            }
        }
    }
    Ok(())
}

/// `/rules`: what the person wants kept to, and striking from it.
async fn rules_command(agent: &mut Agent, args: &str, color: bool) {
    agent.open_rules();
    let register = &agent.state.rules;
    if let Some(number) = args.trim().strip_prefix("remove") {
        match number.trim().parse().ok().and_then(|n| register.strike(n)) {
            Some(gone) => out_note(&format!("No longer held to: {}", gone.text), color),
            None => out_usage("/rules remove <number> · the numbers are in /rules", color),
        }
        return;
    }
    let read = register.bring_up_to_date(&agent.runtime, &agent.state, &agent.model).await;
    let rules = register.all();
    if live::on() {
        page::say(&rules.iter().enumerate().map(|(i, rule)| format!("{}. {}\n", i + 1, page::line(&rule.text))).collect::<String>());
        let rows = rules.iter().enumerate().map(|(i, rule)| json!({"number": i + 1, "text": rule.text, "actions": [page::action("Strike", format!("/rules remove {}", i + 1))]}));
        page::data("rules", json!({"rules": rows.collect::<Vec<_>>()}));
    }
    for (i, rule) in rules.iter().enumerate().filter(|_| !live::on()) {
        out_note(&format!("{}. {}", i + 1, rule.text), color);
    }
    out_note(match (rules.is_empty(), read) {
        (_, false) => "Your last messages could not be read for new ones just now",
        (true, _) => "Nothing you wrote so far goes on holding for later work",
        _ => "In your words, for every helper and after every shortening · /rules remove <number> strikes one",
    }, color);
}

pub(crate) async fn handle_slash(
    agent: &mut Agent,
    line: &str,
    color: bool,
    verbose: bool,
) -> Result<bool> {
    let raw = line.trim().trim_start_matches('/');
    crate::abilities::look_again(&agent.runtime);
    let now = agent.runtime.now();
    let own = |name: &str| now.commands.contains_key(name) || now.skills.contains_key(name);
    let (cmd, args) = match raw.split_once(char::is_whitespace) {
        Some((c, rest)) => (command_named(c, own), rest.trim()),
        None => (command_named(raw, own), ""),
    };
    // Commands that print directly get a blank line under the user echo;
    // commands that run a model turn leave spacing to the renderer.
    let runs_turn = match cmd.as_str() {
        "review" | "init" | "verify" | "ship" | "ux" => true,
        "plan" | "research" | "spec" => !args.is_empty(),
        "exit" | "clear" | "transcript" => true,
        other => {
            own(other)
        }
    };
    if !runs_turn {
        write_out("\n");
    }
    match cmd.as_str() {
        "exit" => return Ok(true),
        "" | "help" | "?" => {
            let entries = all_slash_entries(agent);
            let width = out_width();
            match args {
                about if live::on() => {
                    if !say_help(&entries, about) {
                        out_note(&format!("No command named {about} · /help all lists them"), color);
                    }
                }
                "" => print_lines(&help_lines(width, color)),
                "all" => print_lines(&help_all_lines(&entries, width, color)),
                about => match help_about(&entries, about, width, color) {
                    Some(lines) => print_lines(&lines),
                    None => out_note(&format!("No command or key named {about} · / searches all of them"), color),
                },
            }
        }
        "clear" => {
            let mode = agent.permissions.current_mode().to_string();
            let old_id = agent.session_id.clone();
            let old_saved = agent.session.is_some() && !agent.messages.is_empty();
            let end = agent
                .runtime
                .hooks
                .run("SessionEnd", &old_id, &mode, &json!({"reason": "clear"}), None)
                .await;
            agent.start_fresh_session()?;
            let start = agent
                .runtime
                .hooks
                .run("SessionStart", &agent.session_id, &mode, &json!({"source": "clear"}), None)
                .await;
            if !start.additional_context.is_empty() {
                agent.system_prompt.push_str(&format!(
                    "\n\n# Session context (from SessionStart hook)\n{}",
                    start.additional_context.join("\n\n")
                ));
            }
            if color && theme::active_canvas().is_some() {
                theme::clear_screen(color);
            } else if std::io::stdout().is_terminal() {
                write_out("\x1b[2J\x1b[3J\x1b[H");
            }
            if !live::on() {
                print_banner_compact(agent, color);
            }
            *agent.state.usage.lock().unwrap() = Default::default();
            set_resumed(false);
            let short: String = old_id.chars().take(8).collect();
            if old_saved {
                out_ok_hint("New session", &if live::on() { format!("the one before is kept · /resume {short}") } else { crate::cli_out::as_typed(&format!("previous saved as {short} · meccha -r {short}")) }, color);
            } else {
                out_ok("New session", color);
            }
            for message in end.system_messages.iter().chain(start.system_messages.iter()) {
                out_note(message, color);
            }
            if verbose {
                for warning in end.warnings.iter().chain(start.warnings.iter()) {
                    out_warn(&format!("Hook: {warning}"), color);
                }
            }
        }
        "status" => status::print_status(agent, color),
        "model" => {
            if args.is_empty() {
                match agent.runtime.provider.list_models().await {
                    Ok(list) if live::on() && !list.models.is_empty() => say_models(&list.models, &agent.model),
                    // One model: nothing to pick, say how to use another.
                    Ok(list) if list.models.len() == 1 => {
                        let only = &list.models[0];
                        let details = model_details(only);
                        let current = if details.is_empty() {
                            format!("Using {}", only.id)
                        } else {
                            format!("Using {} · {details}", only.id)
                        };
                        out_note(&current, color);
                        out_note("The provider lists no other models · /model <id> to use another", color);
                    }
                    Ok(list) if !list.models.is_empty() && picker_available() => {
                        let rows: Vec<(String, String)> = list
                            .models
                            .iter()
                            .map(|model| (model.id.clone(), model_details(model)))
                            .collect();
                        let current = list.models.iter().position(|m| m.id == agent.model);
                        match pick("Select model", &rows, current, color) {
                            Picked::Chosen(index) => switch_model(agent, &list.models[index].id, color).await,
                            // Esc leaves everything as it was; nothing to report.
                            _ => {}
                        }
                    }
                    Ok(list) if !list.models.is_empty() => {
                        out_heading("Models", color);
                        let rows: Vec<(String, String, String)> = list
                            .models
                            .iter()
                            .map(|model| {
                                let active = model.id == agent.model;
                                let marker = if active {
                                    theme::paint_hex(theme::BRAND, theme::glyph::BULLET, color)
                                } else {
                                    String::new()
                                };
                                let name = if active {
                                    theme::paint_bold(theme::TEXT, &model.id, color)
                                } else {
                                    theme::paint_hex(theme::TEXT, &model.id, color)
                                };
                                (marker, name, model_details(model))
                            })
                            .collect();
                        out_list(&rows, color);
                        write_out("\n");
                        out_note("/model <id> to switch", color);
                    }
                    Ok(_) => out_note(&format!("Using {} · the provider lists no models", agent.model), color),
                    Err(err) => {
                        let raw = format!("{err:#}");
                        match crate::setup::provider_problem(&agent.runtime.provider.config, &agent.runtime.provider_source) {
                            Some(problem) => out_err_hint(&problem.summary(), &problem.repl_step(), color),
                            None => out_err_hint(
                                &format!("Could not list models · {}", crate::render::friendly_error(&raw)),
                                &format!("{} · /model <id> uses one by name", crate::setup::repl_provider_hint(&raw)),
                                color,
                            ),
                        }
                    }
                }
            } else {
                let id = args.trim();
                // Servers do not always list every name they serve, so one
                // that is not listed may be used, but not by a typo.
                let listed: Vec<String> = agent.runtime.provider.list_models().await.map(|l| l.models.into_iter().map(|m| m.id).collect()).unwrap_or_default();
                if listed.is_empty() || listed.iter().any(|m| m == id) {
                    switch_model(agent, id, color).await;
                } else if picker_available() {
                    let mut rows: Vec<(String, String)> = near_names(id, &listed).into_iter().map(|m| (m, String::new())).collect();
                    let names = rows.len();
                    rows.push((format!("Use {id} all the same"), "it may be served without being listed".to_string()));
                    rows.push((format!("Stay with {}", agent.model), String::new()));
                    match pick_with("Select model", Some(&format!("The server does not list {id}. Which one is meant?")), &rows, None, color) {
                        Picked::Chosen(at) if at < names => switch_model(agent, &rows[at].0.clone(), color).await,
                        Picked::Chosen(at) if at == names => switch_model(agent, id, color).await,
                        _ => out_note(&format!("Still using {}", agent.model), color),
                    }
                } else {
                    switch_model(agent, id, color).await;
                    let near = near_names(id, &listed).join(", ");
                    out_note(&format!("The provider does not list {id} · {}", if near.is_empty() { "/model shows what it does".to_string() } else { format!("near it: {near}") }), color);
                }
            }
        }
        "provider" if args.is_empty() && picker_available() => {
            connect_provider(agent, None, color).await;
        }
        "config" => config_page::config_command(agent, args.trim(), color).await?,
        "provider" => {
            let summary = agent.runtime.provider.config.public_summary();
            out_heading("Provider", color);
            let mut rows: Vec<(&str, String)> = Vec::new();
            for (label, key) in [
                ("protocol", "protocol"),
                ("endpoint", "endpoint"),
                ("model", "model"),
                ("small model", "small_model"),
                ("max tokens", "max_tokens"),
                ("context", "context_window"),
                ("auth", "auth"),
            ] {
                let value = match summary.get(key) {
                    Some(serde_json::Value::String(s)) if !s.is_empty() => s.clone(),
                    Some(serde_json::Value::Number(n)) => n
                        .as_u64()
                        .map(|v| theme::format_number(v as usize))
                        .unwrap_or_else(|| n.to_string()),
                    Some(serde_json::Value::Bool(b)) => b.to_string(),
                    _ => continue,
                };
                rows.push((label, value));
            }
            out_kv(&rows, color);
            write_out("\n");
            out_note(&format!("From {} · secrets are never shown · /provider to change it", agent.runtime.provider_source), color);
            let mut facts = summary;
            facts["from"] = json!(agent.runtime.provider_source);
            facts["actions"] = json!([page::action("Change it", "/provider")]);
            page::data("provider", facts);
        }
        "permissions" => {
            let args = args.trim();
            if args.is_empty() {
                permissions_menu(agent, color);
            } else if let Some(rule) = args.strip_prefix("remove ").map(str::trim) {
                match permission_entries(agent).into_iter().find(|e| e.rule == rule) {
                    Some(entry) => remove_permission_entry(agent, &entry, color),
                    None => out_note(&format!("No rule or session grant named {rule} · /permissions lists them"), color),
                }
            } else if let Some(rule) = args.strip_prefix("allow ").map(str::trim).filter(|rule| !rule.is_empty()) {
                allow_rule(agent, rule, color);
            } else {
                let mode: PermissionMode = args.parse()?;
                if mode == PermissionMode::Sandbox && !agent.permissions.sandbox_available() {
                    out_err("There is no sandbox on this system; the mode is unchanged", color);
                    return Ok(false);
                }
                agent.permissions.set_users_mode(mode);
                out_ok(&format!("Permission mode set to {}", mode_name(mode)), color);
            }
        }
        "plan" => {
            if args.is_empty() {
                agent.permissions.enter_plan();
                out_ok("Plan mode on · edits are blocked until you approve a plan", color);
            } else {
                let prompt = format!(
                    "Enter plan mode with EnterPlanMode, investigate the codebase, and produce a concrete implementation plan for this request. Do not edit files.\n\nRequest: {args}"
                );
                run_command_turn(agent, line, &prompt, verbose, color).await;
            }
        }
        "review" => {
            let focus = if args.is_empty() {
                String::new()
            } else {
                format!("\nFocus especially on: {args}")
            };
            let prompt = format!(
                "Review the current uncommitted changes in this repository. Run `git status` and `git diff` first (or inspect recent files if this is not a git repository). You may use the code-reviewer Agent for an isolated review. Report severity-ranked, actionable findings with file and line or symbol, failure scenario, and fix. Do not modify files.{focus}"
            );
            run_command_turn(agent, line, &prompt, verbose, color).await;
        }
        "init" => {
            let prompt = "Analyze this repository and create or update MECCHA.md at the project root. Include: project purpose, architecture and key directories, build/test/lint commands, important conventions, and gotchas. Read existing MECCHA.md/AGENTS.md first if present and preserve accurate content. Keep it concise and factual. Do not include secrets. What the files say is enough: nothing is run or installed for this.";
            // It reads and writes one file. With a shell it would try the
            // tests out and install what they need, asking each time.
            let tools = ["Read", "Glob", "Grep", "Write", "Edit"].map(String::from).to_vec();
            run_one_interactive_turn_with(agent, line, prompt, Some(tools), None, verbose, color).await;
        }
        "research" => {
            if args.trim().is_empty() {
                out_usage("/research <question>", color);
            } else {
                let prompt = research_command_prompt(now.skills.get("research"), args.trim());
                run_command_turn(agent, line, &prompt, verbose, color).await;
            }
        }
        "workflow" => print_workflow_overview(color),
        "spec" => {
            if args.trim().is_empty() {
                out_usage("/spec <task>", color);
            } else {
                let prompt = format!(
                    "Create a concise, implementation-ready specification for the request below.\n\nRequest: {}\n\nInspect the relevant repository files first so the spec is grounded in the actual codebase. Save it to `.meccha/specs/<short-slug>.md` (create the directory if needed), then summarize it briefly in your reply. Only ask the user a question if a missing decision truly blocks the spec; otherwise choose the smallest reasonable assumption and state it explicitly.\n\nInclude only what the task needs from:\n- Goal and user-visible outcome\n- Constraints and non-goals\n- Acceptance criteria (observable checks)\n- Affected components or files\n- Test and verification plan\n- Risks, edge cases, and open questions\n\nDo not implement code in this turn. Keep it minimal for small tasks and expand only when the work needs it.",
                    args.trim()
                );
                run_command_turn(agent, line, &prompt, verbose, color).await;
            }
        }
        "verify" => {
            let focus = if args.trim().is_empty() {
                "the current working-tree changes".to_string()
            } else {
                format!("the current changes, focusing on: {}", args.trim())
            };
            let prompt = format!(
                "Verify {focus} in this repository.\n\n1. Inspect the working tree and recent changes to choose the smallest checks that prove behavior.\n2. Run the relevant build, tests, lint, and runtime checks; for UI/UX changes, exercise the actual interface and capture evidence.\n3. If a check fails because of the current changes, fix the cause and rerun that same check. Do not weaken tests, skip assertions, or hide errors to make a check pass.\n4. Use the test-runner or ux-reviewer Agent when isolation helps.\n5. Report exact commands run, what passed or failed, evidence paths or observed behavior, and what remains unverified or risky. Never claim a check passed unless you saw it pass."
            );
            run_command_turn(agent, line, &prompt, verbose, color).await;
        }
        "ship" => {
            let wants_push = args
                .split_whitespace()
                .any(|word| word.eq_ignore_ascii_case("push"));
            let message = if args.trim().is_empty() {
                "Choose a concise factual commit message from the actual diff.".to_string()
            } else {
                args.trim().to_string()
            };
            let prompt = format!(
                "Prepare and ship the current working changes.\n\nUser message (may include the desired commit message or focus): {message}\n\nSteps:\n1. Inspect `git status` and `git diff`; understand every changed file before committing.\n2. Run the smallest relevant build, tests, lint, and runtime checks. Fix failures caused by the changes and rerun the same checks.\n3. Review for secrets, debug output, unrelated edits, and missing docs or tests; remove accidental files.\n4. Stage only the files of this change and create one clean local commit with a factual 1-2 sentence message that explains why. Do not add co-authors or AI attribution. Do not create an empty commit.\n5. {}\n6. Report the commit hash, files changed, checks run, and anything not verified.\n\nIf there are no changes, say so and do not commit.",
                if wants_push {
                    "The user explicitly asked to push: push the current branch now."
                } else {
                    "Do not push; leave the commit local until the user asks."
                }
            );
            run_command_turn(agent, line, &prompt, verbose, color).await;
        }
        "goal" | "mission" => mission_command(agent, args, verbose, color).await?,
        "org" => org::org_command(agent, args, color)?,
        "answer" => answer_command(agent, args, verbose, color).await?,
        "inbox" => super::inbox::inbox_command(agent, args, verbose, color).await?,
        "quick" => {
            if args.trim().is_empty() {
                out_usage("/quick <request> · a side request: answered at once, and the work goes on after it", color);
            } else {
                run_one_interactive_turn(agent, args.trim(), verbose, color).await;
            }
        }
        "compact" => compact_with_spinner(agent, color).await,
        "polish" => polish_command(agent, args, color).await?,
        "rules" => rules_command(agent, args, color).await,
        "voice" => voice_command(args, color).await?,
        "talk" => super::talk_ui::talk_command(args, color).await?,
        "browser" => super::browser_ui::browser_command(args, color).await?,
        "swarm" => swarm_command(agent, args, color).await?,
        "appearance" => look_command(agent, args.trim(), line.trim(), color)?,
        "diff" if args.trim() == "mission" || args.trim() == "since" || args.trim().starts_with("since ") => {
            supervise::diff_review(agent, args.trim(), color)
        }
        "diff" => print_diff(agent, args.trim(), color),
        "catchup" => supervise::catchup_command(agent, args, color),
        "notify" => supervise::notify_command(args, color),
        "pause" if args.trim() == "all" => supervise::all_missions(agent, true, verbose, color).await?,
        "pause" => out_usage("/pause all · /mission pause pauses this session's mission", color),
        "resume" if args.trim() == "all" => supervise::all_missions(agent, false, verbose, color).await?,
        "doctor" => print_doctor(agent, color).await,
        "ux" => {
            let focus = if args.is_empty() {
                String::new()
            } else {
                format!("\nFocus especially on: {args}")
            };
            let prompt = format!(
                "Audit the current interface and terminal UX of this project. Use the ux-reviewer Agent for an isolated review (or inspect directly if the project is small). Evaluate visual hierarchy, spacing, alignment, color and contrast, theme/background behavior, copy, empty/loading/error states, keyboard flow, and interaction polish. Report prioritized, concrete findings with exact files or lines and specific fixes. Do not modify files.{focus}"
            );
            run_command_turn(agent, line, &prompt, verbose, color).await;
        }
        "context" => status::print_context(agent, color),
        "cost" => status::print_usage(agent, color),
        "memory" => memory_subcommand(agent, line, args, verbose, color).await,
        "skills" => skills_page(agent, args, color),
        "reload" => reload(agent, color).await,
        "agents" => {
            out_heading("Subagent types", color);
            let mut defs: Vec<_> = now.agents.values().collect();
            defs.sort_by(|a, b| b.builtin.cmp(&a.builtin).then(a.name.cmp(&b.name)));
            let rows: Vec<(String, String, String)> = defs
                .iter()
                .map(|d| {
                    let name = if d.builtin {
                        theme::paint_hex(theme::TEXT, &d.name, color)
                    } else {
                        format!(
                            "{} {}",
                            theme::paint_hex(theme::TEXT, &d.name, color),
                            theme::paint_hex(theme::MUTED, "(custom)", color)
                        )
                    };
                    // The first sentence, as `meccha agents` shows it: a
                    // whole phrase instead of one cut off mid-word.
                    (String::new(), name, theme::first_sentence(&d.description))
                })
                .collect();
            out_list(&rows, color);
            write_out("\n");
            out_note("/subagents browses the ones spawned in this session", color);
            let rows = defs.iter().map(|d| json!({"name": d.name, "description": d.description, "builtin": d.builtin, "model": d.model, "tools": d.tools, "skills": d.skills}));
            page::data("agents", json!({"agents": rows.collect::<Vec<_>>()}));
        }
        "subagents" => {
            let records = agent.state.subagents.lock().unwrap().clone();
            let query = args.trim();
            if records.is_empty() {
                write_out("\n");
                out_note("No subagents yet · ask Meccha to delegate (\"use an Explore subagent to…\") and they will show up here", color);
            } else {
                let focus = if query.is_empty() {
                    None
                } else {
                    match pick_subagent(&records, query) {
                        Some(found) => records.iter().position(|r| r.id == found.id),
                        None => {
                            out_err(&format!("No subagent matches '{query}' · /subagents lists them"), color);
                            return Ok(false);
                        }
                    }
                };
                let cwd = agent.runtime.cwd.clone();
                let state = agent.state.clone();
                let source: crate::viewer::RecordSource = Box::new(move || state.subagents.lock().unwrap().clone());
                if !crate::viewer::open_subagents_live(records.clone(), Some(source), focus, &cwd, color) {
                    match focus {
                        Some(index) => print_subagent_detail(&records[index], &records, &cwd, color),
                        None => print_subagent_list(&records, color),
                    }
                }
            }
        }
        "digest" => supervise::digest_command(args, color),
        "tidy" => {
            use crate::daemon::janitor::copies;
            let projects = crate::sessions::sessions_root();
            let at = projects.clone();
            let found = tokio::task::spawn_blocking(move || copies::look(&at)).await?;
            // They asked for it themselves, so it need not be brought up.
            copies::say_once(&crate::daemon::state_dir());
            let open = match found.open {
                0 => String::new(),
                1 => " · one open session is left out".to_string(),
                n => format!(" · {n} open sessions are left out"),
            };
            if found.files == 0 {
                out_note(&format!("There are no old copies to delete{open}"), color);
                return Ok(false);
            }
            let yes = agent.prompter.ask_question(&found.question()).is_ok_and(|a| a.rsplit("Answer: ").next().is_some_and(|a| a.trim() == copies::YES));
            if !yes {
                out_note("The old copies stay · /tidy asks again", color);
                return Ok(false);
            }
            let gone = tokio::task::spawn_blocking(move || copies::free(&projects)).await?;
            out_ok(&format!("Deleted {} old cop{}, {} freed{open}", gone.files, if gone.files == 1 { "y" } else { "ies" }, gone.size()), color);
        }
        "transcript" => {
            let records = agent.state.subagents.lock().unwrap().clone();
            let log = agent.session.as_ref().map(|s| s.path.as_path());
            let cwd = agent.runtime.cwd.clone();
            if agent.messages.is_empty() {
                write_out("\n");
                out_note("Nothing to show yet · the transcript fills in as you chat", color);
            } else if live::on() {
                page::say(&export_markdown(&agent.messages, agent.session_meta()));
                page::data("transcript", json!({"session_id": agent.session_id, "title": agent.session_meta().and_then(|m| m.title.clone()), "messages": agent.messages.len(), "path": log, "actions": [page::action("Save it", "/export")]}));
            } else if !crate::viewer::open_transcript(&agent.messages, log, records.clone(), &cwd, color) {
                let width = theme::content_width();
                write_out("\n");
                for line in crate::viewer::transcript_lines(&agent.messages, log, &records, &cwd, width, color) {
                    write_out(&format!("{line}\n"));
                }
            }
        }
        "plugins" => {
            let act = match crate::plugins::parse(args) {
                Ok(act) => act,
                Err(why) => {
                    out_err(&why, color);
                    return Ok(false);
                }
            };
            let listing = act == crate::plugins::Act::List;
            let searching = matches!(act, crate::plugins::Act::Search { .. });
            let prompter = agent.prompter.clone();
            let ask = move |title: &str, runs: &[String]| {
                let asked = serde_json::json!([{"header": "Plugin", "question": format!("{title}:\n{}\nInstall it?", runs.join("\n")), "options": [{"label": "Install", "description": "It may start these."}, {"label": "Leave it", "description": "Nothing is installed.", "closes": true}]}]);
                prompter.ask_question(&asked).is_ok_and(|a| a.rsplit("Answer: ").next().is_some_and(|a| a.trim() == "Install"))
            };
            if !listing {
                out_note("Working…", color);
            }
            let change = crate::security::agreed::Change::of_plugins(&crate::config::config_dir());
            match crate::plugins::act(&crate::config::config_dir(), &agent.runtime.cwd.clone(), act, &ask).await {
                Ok(mut done) => {
                    change.done(&crate::config::config_dir());
                    // The model hears of it with the next message.
                    done.notes.extend(crate::abilities::settle(&agent.runtime).await);
                    crate::plugins::as_opened(&agent.runtime, &mut done);
                    if done.rows.is_empty() {
                        out_ok(&done.title, color);
                    } else {
                        out_heading(&done.title, color);
                        if live::on() {
                            say_plugins(&done.title, &done.rows, listing, searching);
                        }
                        let rows: Vec<(String, String, String)> = done.rows.into_iter().map(|(name, fact, about)| (String::new(), theme::paint_hex(theme::TEXT, &name, color), if fact.is_empty() { about } else { format!("{fact} · {about}") })).collect();
                        out_list(&rows, color);
                    }
                    for note in &done.notes {
                        out_note(note, color);
                    }
                    if listing {
                        out_note("/plugins search shows what there is · or just say what you need", color);
                    }
                }
                Err(why) => out_err(&why, color),
            }
        }
        "mcp" => {
            let statuses = agent.runtime.mcp.statuses();
            if statuses.is_empty() {
                out_note("No MCP servers · configure them in .meccha/mcp.json", color);
            } else {
                out_heading("MCP servers", color);
                let facts = json!({"servers": statuses.iter().map(|s| json!({"name": s.name, "status": s.status, "tools": s.tools, "tool_names": agent.runtime.mcp.tools_of(&s.name), "error": s.error})).collect::<Vec<_>>()});
                let rows: Vec<(String, String, String)> = statuses
                    .into_iter()
                    .map(|status| {
                        let ok = status.error.is_none();
                        // A dot's color says nothing in Markdown.
                        let glyph = match (live::on(), ok) {
                            (false, _) => theme::glyph::BULLET,
                            (true, true) => theme::glyph::CHECK,
                            (true, false) => theme::glyph::CROSS,
                        };
                        let marker = theme::paint_hex(if ok { theme::SUCCESS } else { theme::ERROR }, glyph, color);
                        let desc = match status.error {
                            Some(err) => format!("{} · {err}", status.status),
                            None => format!(
                                "{} · {} tool{}",
                                status.status,
                                status.tools,
                                if status.tools == 1 { "" } else { "s" }
                            ),
                        };
                        (marker, theme::paint_hex(theme::TEXT, &status.name, color), desc)
                    })
                    .collect();
                out_list(&rows, color);
                page::data("mcp", facts);
            }
        }
        "security" => security_subcommand(agent, args, color),
        "hooks" => {
            if agent.runtime.hooks.hooks.is_empty() {
                out_note("No hooks · add them under hooks in .meccha/settings.json", color);
            } else {
                out_heading("Hooks", color);
                let mut events: Vec<&String> = agent.runtime.hooks.hooks.keys().collect();
                events.sort();
                let rows: Vec<(&str, String)> = events
                    .iter()
                    .map(|event| {
                        let count = agent.runtime.hooks.hooks[*event].len();
                        (event.as_str(), format!("{count} matcher{}", if count == 1 { "" } else { "s" }))
                    })
                    .collect();
                out_kv(&rows, color);
                let list = hook_facts(agent);
                if live::on() {
                    let cell = |hook: &Value, key: &str| hook[key].as_str().unwrap_or("").to_string();
                    page::table(&["When", "For", "What runs", "From"], &list.iter().map(|h| vec![cell(h, "event"), cell(h, "matcher"), cell(h, "runs"), cell(h, "from")]).collect::<Vec<_>>());
                }
                page::data("hooks", json!({"hooks": agent.runtime.hooks.hooks, "list": list}));
            }
        }
        "todos" => {
            let todos = agent.state.todos.lock().unwrap().clone();
            if todos.is_empty() {
                out_note("No todos · Meccha keeps a list when it plans multi-step work", color);
            } else {
                let done = todos
                    .iter()
                    .filter(|t| t.get("status").and_then(|v| v.as_str()) == Some("completed"))
                    .count();
                out_heading_with("Todos", &format!("{done} of {} done", todos.len()), color);
                if live::on() {
                    say_steps(&todos, "content");
                    page::data("todos", json!({"todos": todos}));
                    return Ok(false);
                }
                let width = out_width().saturating_sub(8);
                for todo in todos {
                    let status = todo.get("status").and_then(|v| v.as_str()).unwrap_or("pending");
                    let text = todo.get("content").and_then(|v| v.as_str()).unwrap_or("");
                    let text = theme::truncate_visible(text, width);
                    let row = crate::render::checklist_row(status, &text, color);
                    write_out(&format!("    {row}\n"));
                }
            }
        }
        "tasks" => {
            let mut words = args.split_whitespace();
            match words.next() {
                None | Some("list") => print_tasks(agent, color),
                Some("stop" | "kill") => stop_background_task(agent, words.next(), color).await,
                Some(_) => out_usage(&subcommand_usage("/tasks", TASKS_SUBCOMMANDS), color),
            }
        }
        "undo" => {
            let ctx = agent.tool_context();
            let force = match args.trim() {
                "" => false,
                "force" | "--force" => true,
                _ => {
                    out_usage("/undo [force]", color);
                    return Ok(false);
                }
            };
            match undo_last_checkpoint(&ctx, force) {
                Ok(undone) => {
                    let files = undone.files();
                    match files.as_slice() {
                        [] if !undone.kept().is_empty() || !undone.lost().is_empty() => {}
                        [] => match undone.steps.first() {
                            Some(crate::tools::Reverted::Gone(path)) => {
                                out_note(&format!("{} is already gone · /undo again for the change before it", nice_path(path, &agent.runtime.cwd)), color)
                            }
                            _ => out_note("No file changes to undo", color),
                        },
                        [(path, removed)] => {
                            let shown = nice_path(path, &agent.runtime.cwd);
                            let headline = if *removed {
                                format!("Removed {shown} · it was new")
                            } else {
                                format!("Restored {shown}")
                            };
                            report_revert(agent, "/undo", &headline, &undone, false, true, color);
                        }
                        _ => report_revert(agent, "/undo", "Undid the last change", &undone, true, true, color),
                    }
                    print_kept(agent, &undone, "/undo force undoes it anyway and keeps a copy of the file as it is now", color);
                }
                Err(err) => out_err(&format!("Undo failed: {err:#}"), color),
            }
        }
        "rewind" => {
            if let Ok(value) = args.trim().parse::<usize>() {
                // `/rewind <n>`: the newest n file changes, conversation kept.
                let total = agent.state.checkpoints.lock().unwrap().iter().filter(|c| !c.aside).count();
                if value == 0 || total == 0 {
                    if total == 0 {
                        out_note("No file changes to rewind", color);
                        print_kept(agent, &crate::tools::rewind_entries(&agent.tool_context(), usize::MAX)?, "", color);
                    } else {
                        out_usage("/rewind [n]  (n ≥ 1)", color);
                    }
                    return Ok(false);
                }
                let count = value.min(total);
                let ctx = agent.tool_context();
                match rewind_checkpoints(&ctx, count) {
                    Ok(undone) => {
                        let files = undone.files();
                        if undone.count() > 0 {
                            let headline = format!("Rewound {} · {}", pluralize(undone.count(), "change"), pluralize(files.len(), "file"));
                            report_revert(agent, "/rewind", &headline, &undone, true, true, color);
                        }
                        print_kept(agent, &undone, "/undo force undoes the newest one anyway and keeps a copy", color);
                    }
                    Err(err) => out_err(&format!("Rewind failed: {err:#}"), color),
                }
                return Ok(false);
            }
            // `/rewind <point> [all|conversation|code|diff]`, as the list of a
            // live session names them.
            let (wanted, scope) = args.trim().split_once(char::is_whitespace).map_or((args.trim(), ""), |(id, scope)| (id, scope.trim()));
            if !matches!(scope, "" | "all" | "conversation" | "code" | "diff") {
                out_usage("/rewind [<n>|<point> [all|conversation|code|diff]]", color);
                return Ok(false);
            }
            let points = rewind_points(agent);
            let named = points.iter().position(|p| point_id(p) == wanted);
            if !wanted.is_empty() && named.is_none() {
                out_err(&format!("There is no point {wanted} to rewind to · /rewind lists them"), color);
                return Ok(false);
            }
            if points.is_empty() {
                let has_changes = !agent.state.checkpoints.lock().unwrap().is_empty();
                out_note(
                    if has_changes {
                        "No earlier prompt to rewind to · /rewind <n> restores the last n file changes"
                    } else {
                        "Nothing to rewind yet · /rewind returns to an earlier prompt"
                    },
                    color,
                );
                return Ok(false);
            }
            if live::on() && named.is_none() {
                say_rewind(agent, &points);
                return Ok(false);
            }
            if scope == "diff" {
                let point = &points[named.unwrap_or_default()];
                print_changes_since(agent, point.changes, color);
                return Ok(false);
            }
            if named.is_none() && !picker_available() {
                out_usage("/rewind <n> restores the last n file changes · /checkpoints lists them", color);
                return Ok(false);
            }
            let cwd = agent.runtime.cwd.clone();
            // Room for one row inside the picker frame after `❯ 1. `.
            let width = crate::select::body_width(theme::terminal_width()).saturating_sub(5 + points.len().to_string().len());
            let rows: Vec<(String, String)> = points
                .iter()
                .rev()
                .map(|point| {
                    let time = point.time.as_ref().map(clock_time).unwrap_or_default();
                    let lead = if time.is_empty() { String::new() } else { format!("{time} · ") };
                    let room = width.saturating_sub(theme::str_width(&lead) + 1);
                    let files = if point.files.is_empty() {
                        if point.changes > 0 { "changes since that cannot be undone" } else { "no file changes since" }.to_string()
                    } else {
                        files_summary(&point.files, &cwd, width)
                    };
                    (format!("{lead}{}", shorten(point.prompt.lines().next().unwrap_or(""), room)), files)
                })
                .collect();
            let index = match named {
                Some(index) => index,
                None => match pick("Rewind to before…", &rows, None, color) {
                    Picked::Chosen(index) => points.len() - 1 - index,
                    _ => return Ok(false),
                },
            };
            let point = &points[index];
            let first_line = point.prompt.lines().next().unwrap_or("").to_string();
            let question = format!("Rewind to before \"{}\"?", shorten(&first_line, 60));
            let mut options: Vec<(String, String, bool, bool)> = Vec::new();
            if point.files.is_empty() {
                options.push((
                    "Yes, rewind the conversation".into(),
                    "Messages from this prompt on are removed; the prompt comes back to edit".into(),
                    true,
                    false,
                ));
            } else {
                let n = pluralize(point.files.len(), "file");
                options.push(("Restore code and conversation".into(), format!("Restore {n}; the prompt comes back to edit"), true, true));
                options.push(("Restore conversation only".into(), "Files stay as they are".into(), true, false));
                options.push(("Restore code only".into(), format!("Restore {n}; the conversation stays"), false, true));
            }
            options.push(("Never mind".into(), String::new(), false, false));
            let confirm: Vec<(String, String)> = options.iter().map(|(a, b, _, _)| (a.clone(), b.clone())).collect();
            let (conversation, code) = match scope {
                "all" => (true, !point.files.is_empty()),
                "conversation" => (true, false),
                "code" => (false, true),
                _ => match pick_or_leave("Rewind", &question, &confirm, color) {
                    Picked::Chosen(choice) => (options[choice].2, options[choice].3),
                    _ => (false, false),
                },
            };
            if !conversation && !code {
                return Ok(false);
            }
            let mut undone = crate::tools::Undone::default();
            // With no file to choose about, what cannot be undone is still said.
            if code || point.files.is_empty() {
                let ctx = agent.tool_context();
                match crate::tools::rewind_entries(&ctx, point.changes) {
                    Ok(result) => undone = result,
                    Err(err) => {
                        out_err(&format!("Rewind failed: {err:#}"), color);
                        return Ok(false);
                    }
                }
            }
            if conversation {
                agent.state.review.forget(&agent.session_id);
                // The mission, todos and tasks go back to how they stood when
                // the prompt was sent (matched newest first, like the log).
                let same_later = points[index..].iter().filter(|p| p.prompt == point.prompt).count();
                let snapshot = agent
                    .prompt_states
                    .iter()
                    .enumerate()
                    .filter(|(_, (text, _))| *text == point.prompt)
                    .map(|(i, _)| i)
                    .rev()
                    .nth(same_later.saturating_sub(1));
                if let Some(pos) = snapshot {
                    let (_, state) = agent.prompt_states[pos].clone();
                    agent.prompt_states.truncate(pos);
                    agent.apply_harness_state(state);
                    let _ = agent.persist_harness_state();
                }
                agent.cut_history(point.index);
                if let Some(session) = agent.session.as_mut() {
                    let _ = session.save_snapshot(&agent.messages);
                }
                set_composer_draft(point.prompt.clone());
            }
            let files = undone.files();
            let what = match (conversation, code) {
                (true, true) => format!("conversation and {}", pluralize(files.len(), "file")),
                (true, false) => "conversation".to_string(),
                _ => pluralize(files.len(), "file"),
            };
            // `✓ Rewound to before "…" · what`, the prompt cut to fit the
            // terminal so the line never wraps.
            let fixed = theme::str_width("Rewound to before \"\" · ") + theme::str_width(&what);
            let room = out_width().saturating_sub(4 + 1 + fixed).max(8);
            let headline = format!("Rewound to before \"{}\" · {what}", shorten(&first_line, room.saturating_sub(1)));
            if code {
                // After a conversation rewind the model never saw the edits,
                // so there is nothing stale to warn it about.
                report_revert(agent, "/rewind", &headline, &undone, true, !conversation, color);
                print_kept(agent, &undone, "/undo force undoes the newest one anyway and keeps a copy", color);
            } else {
                out_ok(&headline, color);
                print_kept(agent, &undone, "", color);
            }
        }
        "checkpoints" => {
            let groups = checkpoint_groups(agent);
            if groups.is_empty() {
                let edited = agent.messages.iter().flat_map(|m| &m.content).any(|b| {
                    matches!(b, crate::provider::Block::ToolUse { name, .. } if matches!(name.as_str(), "Write" | "Edit" | "MultiEdit" | "NotebookEdit" | "ApplyPatch"))
                });
                out_note(
                    match (edited, was_resumed()) {
                        (false, _) => "No file changes in this session yet",
                        (true, false) => "No file changes left to undo",
                        (true, true) => "No file changes to undo · Meccha has no copies from before the changes above",
                    },
                    color,
                );
            } else {
                let changes = agent.state.checkpoints.lock().unwrap().iter().filter(|c| !c.aside).count();
                out_heading_with(
                    "Checkpoints",
                    &format!("{} · {}", pluralize(groups.len(), "prompt"), pluralize(changes, "file change")),
                    color,
                );
                let cwd = agent.runtime.cwd.clone();
                if live::on() {
                    say_checkpoints(agent, &groups);
                    return Ok(false);
                }
                let number_w = groups.len().to_string().len();
                let width = out_width();
                for (n, group) in groups.iter().rev().enumerate() {
                    let time = clock_time(&group.time);
                    let prompt = group.prompt.as_deref().unwrap_or("Before the first prompt");
                    let lead = 4 + number_w + 2 + theme::str_width(&time) + 2;
                    write_out(&format!(
                        "    {}  {}  {}\n",
                        theme::paint_hex(theme::MUTED, &format!("{:>number_w$}", n + 1), color),
                        theme::paint_hex(theme::MUTED, &time, color),
                        theme::paint_hex(theme::TEXT, &shorten(prompt.lines().next().unwrap_or(""), width.saturating_sub(lead + 1)), color)
                    ));
                    write_out(&format!(
                        "{}{}\n",
                        " ".repeat(lead),
                        theme::paint_hex(theme::MUTED, &files_summary(&group.files, &cwd, width.saturating_sub(lead)), color)
                    ));
                }
                write_out("\n");
                out_note("/rewind picks a prompt to restore to · /undo reverts the last change", color);
            }
        }
        "rename" => {
            let name = args.trim();
            if name.is_empty() {
                let current = agent
                    .session_meta()
                    .and_then(|meta| meta.title.clone())
                    .unwrap_or_else(|| "untitled".to_string());
                out_note(&format!("Session name: {current} · /rename <name> to change it"), color);
                page::data("name", json!({"title": agent.session_meta().and_then(|meta| meta.title.clone()), "rename": "/rename "}));
            } else if let Some(session) = agent.session.as_mut() {
                session.set_title(name)?;
                out_ok(&format!("Renamed session to {name}"), color);
                page::data("name", json!({"title": name, "rename": "/rename "}));
            } else {
                out_err("Sessions are not saved (--no-persist), so there is nothing to rename", color);
            }
        }
        "sessions" => print_sessions(&agent.runtime.cwd, &agent.session_id, color),
        "resume" => {
            // An id opens that session; other words look through the titles.
            let words = args.trim().to_lowercase();
            let by_id = (!words.is_empty()).then(|| SessionStore::open(&agent.runtime.cwd, args.trim()));
            let (found, not_an_id) = match by_id {
                Some(Ok(found)) => (Some(found), None),
                Some(Err(err)) => (None, Some(err)),
                None => (None, None),
            };
            let loaded = if found.is_some() {
                found
            } else if picker_available() {
                let current = agent.session_id.clone();
                let mut sessions: Vec<_> = list_sessions(Some(&agent.runtime.cwd))
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|info| info.id != current)
                    .filter(|info| words.split_whitespace().all(|w| info.title.to_lowercase().contains(w) || info.id.starts_with(w)))
                    .collect();
                if live::on() && !sessions.is_empty() {
                    say_sessions("Resume a session", &agent.runtime.cwd, &sessions, &current);
                    return Ok(false);
                }
                if sessions.is_empty() {
                    let none = if words.is_empty() { "No other saved sessions in this directory".to_string() } else { format!("No saved session here matches \"{}\"", args.trim()) };
                    out_note(&none, color);
                    return Ok(false);
                }
                let total = sessions.len();
                sessions.truncate(10);
                let title = if total > sessions.len() { format!("Resume session · latest {} of {total} · /resume <words> searches", sessions.len()) } else { "Resume session".to_string() };
                let rows = resume_rows(&agent.runtime.cwd, &sessions);
                match pick(&title, &rows, None, color) {
                    Picked::Chosen(index) => Some(SessionStore::open(&agent.runtime.cwd, &sessions[index].id)?),
                    _ => return Ok(false),
                }
            } else if let Some(err) = not_an_id {
                return Err(err);
            } else {
                SessionStore::latest(&agent.runtime.cwd)?
            };
            match loaded {
                Some((store, messages)) => {
                    agent.load_session(store, messages);
                    agent.permissions.start_in(agent.runtime.initial_permission_mode);
                    *agent.state.usage.lock().unwrap() = Default::default();
                    print_resumed(agent, color);
                    if let Some(text) = cut_off_mission(agent) {
                        out_note(text, color);
                    }
                }
                None => out_note("No saved session in this directory", color),
            }
        }
        "copy" => copy_answer(agent, args, color),
        "export" => {
            let meta = agent.session_meta().cloned();
            if agent.messages.is_empty() {
                out_note("Nothing to export yet", color);
                return Ok(false);
            }
            let markdown = export_markdown(&agent.messages, meta.as_ref());
            let path = if !args.is_empty() {
                crate::config::resolve_user_path(args, &agent.runtime.cwd)
            } else {
                match &meta {
                    Some(meta) => crate::sessions::default_export_path(meta),
                    None => crate::config::config_dir()
                        .join("exports")
                        .join(format!("{}.md", agent.session_id.chars().take(8).collect::<String>())),
                }
            };
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).map_err(|err| anyhow!("cannot create {}: {err}", parent.display()))?;
            }
            std::fs::write(&path, markdown).map_err(|err| anyhow!("cannot write {}: {err}", path.display()))?;
            page::data("export", json!({"path": path, "messages": agent.messages.len()}));
            let shown = nice_path(&path, &agent.runtime.cwd);
            match shown.rsplit_once('/') {
                Some((dir, name)) if args.is_empty() => out_ok_hint(&format!("Exported {name}"), &format!("in {dir}"), color),
                _ => out_ok(&format!("Exported to {shown}"), color),
            }
        }
        "learn" => {
            if args.trim().is_empty() {
                out_usage("/learn <lesson>", color);
            } else {
                memory_entries::remember(agent, args, None)?;
                out_ok("Remembered · kept for this folder · /memory shows it", color);
            }
        }
        "evolve" => {
            // A learned skill rests on verified outcomes of this session: a
            // failing command that later passed, or a verified criterion.
            let mut evidence = crate::memory::skills::session_evidence(&agent.runtime.cwd, &agent.session_id);
            if let Some(mission) = agent.state.mission.lock().unwrap().as_ref() {
                evidence.extend(mission.criteria.iter().filter(|c| c.is_met()).map(|c| format!("criterion:{}", c.id)));
            }
            if agent.messages.len() < 2 {
                out_note("Nothing to learn from yet · finish a task first", color);
            } else if evidence.is_empty() {
                out_note("Nothing verified to learn from yet · a skill needs a failing command that later passed, or a verified criterion", color);
            } else {
                out_note("Deriving a reusable skill from this session…", color);
                let name = if args.trim().is_empty() { None } else { Some(args.trim()) };
                agent.state.review.pause().await;
                match evolve::propose_skill(&agent.runtime, &agent.messages, name).await {
                    Ok((skill_name, markdown)) => {
                        let trust = agent.state.memory.trust();
                        match crate::memory::skills::propose(&agent.runtime.cwd, &skill_name, &markdown, &evidence, trust) {
                            Ok(path) => {
                                out_ok(
                                    &format!(
                                        "Proposed skill {skill_name} in {} · /memory adopt {skill_name} to use it",
                                        nice_path(&path, &agent.runtime.cwd)
                                    ),
                                    color,
                                );
                                page::data("skill_proposal", json!({"name": skill_name, "path": path, "actions": [page::action("Use it", format!("/memory adopt {skill_name}"))]}));
                            }
                            Err(err) => out_err(&format!("Could not save the skill proposal: {err:#}"), color),
                        }
                    }
                    Err(err) => out_err(&format!("Could not generate skill: {err:#}"), color),
                }
            }
        }
        other => {
            if let Some(command) = now.commands.get(other).cloned() {
                let prompt = crate::skill_text::command(&agent.tool_context(), &command, args).await;
                run_one_interactive_turn_with(
                    agent,
                    line,
                    &prompt,
                    command.allowed_tools.clone(),
                    command.model.clone(),
                    verbose,
                    color,
                )
                .await;
            } else if let Some(skill) = now.skills.get(other).cloned() {
                if !skill.user_invocable {
                    out_note(
                        &format!("Skill {} is model-only · ask Meccha to use it", skill.name),
                        color,
                    );
                } else {
                    let prompt = crate::skill_text::skill(&agent.tool_context(), &skill, args).await;
                    run_one_interactive_turn_with(
                        agent,
                        line,
                        &prompt,
                        skill.allowed_tools.clone(),
                        skill.model.clone(),
                        verbose,
                        color,
                    )
                    .await;
                }
            } else if other == "transcript" {
                out_note("The transcript viewer is not available in this build", color);
            } else {
                let entries = all_slash_entries(agent);
                let next = match suggest_command(other, &entries) {
                    // It may be one of the folder's own.
                    _ if agent.runtime.loaded.restricted.iter().any(|r| r.contains("command") || r.contains("skill")) => {
                        "This folder's own commands are ignored until you trust it · /security trust".to_string()
                    }
                    Some(guess) => format!("Did you mean {guess}?"),
                    None => "/help lists commands".to_string(),
                };
                out_err_hint(&format!("Unknown command /{other}"), &next, color);
            }
        }
    }
    Ok(false)
}


/// `/status`'s model line: the profile's server and window basis, the
/// prompt tier, effort, and prompt-cache health.
pub(super) fn model_adaptivity_line(agent: &crate::agent::Agent) -> String {
    let models = &agent.runtime.provider.models;
    let resolved = models.resolve(&agent.model);
    let p = &resolved.profile;
    let plan = &agent.runtime.plan;
    let mut parts = vec![p.server.clone().unwrap_or_else(|| "server not recognized".to_string())];
    parts.push(format!("window {}", p.limits.window_basis()));
    if !plan.tier.name().is_empty() {
        parts.push(format!("tier {}", plan.tier.name()));
    }
    if let Some(effort) = plan.effort {
        parts.push(format!("effort {}", effort.as_str()));
    }
    if let Some(cache) = models.cache_status(&agent.model).filter(|c| c.reports_cache && c.last_expected > 0) {
        let share = (cache.last_reported as f64 / cache.last_expected as f64 * 100.0).round().min(100.0);
        parts.push(format!("cache {share}% of expected"));
    }
    let rejected = models.rejected();
    if !rejected.is_empty() {
        parts.push(format!("refused {}", rejected.join(", ")));
    }
    parts.push(crate::cli_out::as_typed("meccha doctor --model for details"));
    parts.join(" · ")
}

/// The turn `/research <question>` runs: the research playbook (built in,
/// or a `research` skill file that replaces it) applied to the question.
pub(crate) fn research_command_prompt(skill: Option<&crate::context::Skill>, question: &str) -> String {
    let playbook = skill.map(|s| format!("{}\n\n", skill_invocation_prompt(s, question))).unwrap_or_default();
    format!(
        "{playbook}Research this question and return a concise, evidence-based report:\n{question}\n\nUse as much of the research playbook as the question needs: a factual lookup takes a few searches, an open or novel question gets the literature map and, where it can be tested here, an experiment. Split broad questions into 2-4 sub-questions (researcher subagents in the background for independent parts). Prefer primary sources, read the best ones directly with WebFetch, and cross-check key claims. Never invent sources, titles, dates, numbers, or quotes.\n\nReturn: a short answer, key findings grouped by theme (each as claim — \"short verbatim quote\" — URL, from pages you fetched), where prior work left off and the most promising next steps, caveats and open questions, and a numbered Sources list. Record durable domain knowledge with FieldNotes."
    )
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slash_research_runs_the_built_in_playbook_on_the_question() {
        let skills = crate::context::builtin_skills(std::path::Path::new("/cfg"));
        let prompt = research_command_prompt(skills.iter().find(|s| s.name == "research"), "How do V8 JIT bugs get found?");
        assert!(prompt.starts_with("<skill_content name=\"research\">"), "{prompt}");
        assert!(prompt.contains("## 4. Replicate, then extend") && prompt.contains("/cfg/skills/<name>/SKILL.md"));
        assert!(!prompt.contains("Base directory"), "a built-in skill has no directory on disk");
        assert!(prompt.contains("How do V8 JIT bugs get found?") && prompt.contains("where prior work left off"));
        // Without the skill (replaced and then removed) the question still runs.
        assert!(research_command_prompt(None, "q").starts_with("Research this question"));
    }
}

// ── /permissions ────────────────────────────────────────────────────────────

const PERMISSION_MODES: [(PermissionMode, &str); 6] = [
    (PermissionMode::Default, "Asks before it edits a file or runs a command that changes something"),
    (PermissionMode::AcceptEdits, "Edits files in this folder without asking; commands still ask"),
    (PermissionMode::Sandbox, "Edits and commands run without asking; commands can only write in this folder, temp folders and caches, and have no network"),
    (PermissionMode::Plan, "Reads and plans; nothing is changed until you approve the plan"),
    (PermissionMode::BypassPermissions, "Never asks; only your deny rules and commands that destroy the system are refused"),
    (PermissionMode::DontAsk, "Never asks; what you have not allowed is refused"),
];

/// A rule or session grant `/permissions` can show and remove.
struct PermissionEntry {
    /// `Bash(cargo test:*)`
    rule: String,
    /// What it covers, in words when it was given in a dialog: `cargo test
    /// commands`; a rule the user wrote stays as they wrote it.
    name: String,
    /// `Allowed for this session · Bash(cargo test:*)`
    detail: String,
    source: EntrySource,
}

enum EntrySource {
    Session(crate::permissions::SessionGrant),
    Configured(crate::permissions::RuleKind),
}

/// Session grants (newest first), then configured deny/ask/allow rules.
fn permission_entries(agent: &Agent) -> Vec<PermissionEntry> {
    let mut entries: Vec<PermissionEntry> = agent
        .permissions
        .session_grants()
        .into_iter()
        .rev()
        .map(|grant| {
            let rule = grant.rule_text();
            let (name, detail) = match &grant {
                crate::permissions::SessionGrant::Exact { target, .. } => (target.clone(), "Allowed for this session · exactly this".to_string()),
                _ => (grant.describe(), format!("Allowed for this session · {rule}")),
            };
            PermissionEntry { rule, name, detail, source: EntrySource::Session(grant) }
        })
        .collect();
    for (kind, raw) in agent.permissions.configured_rules() {
        entries.push(PermissionEntry {
            name: raw.clone(),
            rule: raw,
            detail: format!("{} · settings", kind.label()),
            source: EntrySource::Configured(kind),
        });
    }
    entries
}

fn remove_permission_entry(agent: &Agent, entry: &PermissionEntry, color: bool) {
    match &entry.source {
        EntrySource::Session(grant) => {
            agent.permissions.revoke_grant(grant);
            out_ok_hint(&format!("Removed {}", entry.rule), "Meccha will ask again", color);
        }
        EntrySource::Configured(kind) => {
            agent.permissions.remove_rule(*kind, &entry.rule);
            out_ok_hint(
                &format!("Removed {} rule {}", kind.label().to_ascii_lowercase(), entry.rule),
                "for this session · edit your settings file to remove it for good",
                color,
            );
        }
    }
}

/// `/permissions`: the mode, then every rule and "don't ask again" grant
/// in effect. Choosing the mode changes it; choosing a rule offers to
/// remove it.
fn permissions_menu(agent: &Agent, color: bool) {
    let current = agent.permissions.chosen_mode();
    let entries = permission_entries(agent);
    let mut rows: Vec<(String, String)> = vec![(
        format!("Mode: {}", mode_name(current)),
        if entries.is_empty() {
            "Change how Meccha asks · no rules or session grants yet".to_string()
        } else {
            "Change how Meccha asks before acting".to_string()
        },
    )];
    rows.extend(entries.iter().map(|e| (theme::reveal_controls(&e.name), theme::reveal_controls(&e.detail))));
    // What you approved most this session, not yet a rule: one key to make
    // it a project rule.
    let habits: Vec<crate::approvals::Habit> =
        crate::approvals::approved_most().into_iter().filter(|h| !entries.iter().any(|e| e.rule == h.rule)).take(5).collect();
    // What a folder may not bring along is saved for the person.
    let where_to = |rule: &str| if crate::permissions::persons_rule(rule) { ("from now on", "your own settings") } else { ("in this project", ".meccha/settings.local.json") };
    rows.extend(habits.iter().map(|h| (format!("Approved most: {}", h.rule), format!("{} · enter to allow {}", crate::approvals::describe(h), where_to(&h.rule).0))));
    if live::on() {
        return say_permissions(agent, &entries, &habits);
    }
    match pick("Permissions", &rows, None, color) {
        Picked::Chosen(0) => pick_permission_mode(agent, color),
        Picked::Chosen(index) if index > entries.len() => {
            let habit = &habits[index - 1 - entries.len()];
            let (when, file) = where_to(&habit.rule);
            let question = format!("Allow {} {when}?", habit.rule);
            let options = vec![
                (format!("Yes, allow it {when}"), format!("Saved to {file}")),
                ("No".to_string(), String::new()),
            ];
            if let Picked::Chosen(0) = pick_or_leave("Allow rule", &question, &options, color) {
                allow_rule(agent, &habit.rule, color);
            }
        }
        Picked::Chosen(index) => {
            let entry = &entries[index - 1];
            let question = format!("Remove {}?", theme::reveal_controls(&entry.name));
            let options = vec![
                ("Yes, remove it".to_string(), match entry.source {
                    EntrySource::Session(_) => "Meccha asks again next time".to_string(),
                    EntrySource::Configured(_) => "For this session; your settings file is not changed".to_string(),
                }),
                ("No, keep it".to_string(), String::new()),
            ];
            if let Picked::Chosen(0) = pick_or_leave("Remove rule", &question, &options, color) {
                remove_permission_entry(agent, entry, color);
            }
        }
        Picked::Cancelled => {}
        Picked::Unavailable => print_permissions(agent, &entries, color),
    }
}

/// `/permissions allow <rule>`: from now on in this project, without asking;
/// what only the person's own settings may say, everywhere.
fn allow_rule(agent: &Agent, rule: &str, color: bool) {
    let own = crate::config::config_dir();
    if let Err(why) = crate::security::daemon_guard::refuse_from_agent("allow a rule") {
        return out_err(&why, color);
    }
    let saved = if crate::permissions::persons_rule(rule) {
        crate::security::agreed::by_the_person(&own, &[crate::security::agreed::rule(rule)], || crate::approvals::allow_for_the_person(&own, rule))
    } else {
        crate::security::trust::keeping(&own, &agent.runtime.cwd, ".meccha/settings.local.json", || crate::approvals::allow_in_project(&agent.runtime.cwd, rule))
    };
    match saved {
        Ok(path) => {
            agent.permissions.add_rule(crate::permissions::RuleKind::Allow, rule);
            out_ok(&format!("Allowed {rule} · saved to {}", theme::display_path(&path.to_string_lossy(), &agent.runtime.cwd)), color);
        }
        Err(err) => out_err(&format!("Could not save the rule: {err:#}"), color),
    }
}

/// The page in a live session.
fn say_permissions(agent: &Agent, entries: &[PermissionEntry], habits: &[crate::approvals::Habit]) {
    let current = agent.permissions.chosen_mode();
    let modes = modes_here(&agent.permissions);
    page::heading("Permissions", &if agent.permissions.full_autonomy() {
        format!("Now: full autonomy, nothing asks. {} comes back when it is switched off, and choosing a mode that asks switches it off.", mode_name(current))
    } else {
        format!("Now: {}. {}.", mode_name(current), mode_about(current))
    });
    page::say("### Modes");
    let word = |mode: PermissionMode| if mode == current { "in use" } else { "" }.to_string();
    page::table(&["Mode", "What it means", ""], &modes.iter().map(|(mode, about)| vec![mode_name(*mode).to_string(), about.to_string(), word(*mode)]).collect::<Vec<_>>());
    page::say("### Rules");
    if entries.is_empty() {
        page::note("No rules yet, and nothing allowed for this session.");
    }
    let shown = |text: &str| theme::reveal_controls(text);
    page::table(&["Rule", "What it does"], &entries.iter().map(|e| vec![shown(&e.name), shown(&e.detail)]).collect::<Vec<_>>());
    if !habits.is_empty() {
        page::say("### Approved most often");
        page::table(&["Rule", "This session"], &habits.iter().map(|h| vec![h.rule.clone(), crate::approvals::describe(h)]).collect::<Vec<_>>());
    }
    page::note("/permissions <mode> changes the mode, /permissions allow <rule> allows something in this project, /permissions remove <rule> takes a rule away.");
    let modes: Vec<Value> = modes.iter().map(|(mode, about)| json!({"mode": mode.to_string(), "name": mode_name(*mode), "about": about, "current": *mode == current, "actions": [page::action("Use", format!("/permissions {mode}"))]})).collect();
    let rules: Vec<Value> = entries
        .iter()
        .map(|e| {
            let from = match e.source {
                EntrySource::Session(_) => "session",
                EntrySource::Configured(_) => "settings",
            };
            json!({"rule": e.rule, "name": shown(&e.name), "about": shown(&e.detail), "from": from, "actions": [page::action("Remove", format!("/permissions remove {}", e.rule))]})
        })
        .collect();
    let often: Vec<Value> = habits.iter().map(|h| json!({"rule": h.rule, "asked": h.asked, "approved": h.approved, "actions": [page::action("Allow in this project", format!("/permissions allow {}", h.rule))]})).collect();
    page::data("permissions", json!({"mode": current.to_string(), "modes": modes, "rules": rules, "approved_most": often}));
}

/// The modes this system can hold to, and what each means.
pub(crate) fn modes_here(permissions: &crate::permissions::PermissionEngine) -> Vec<(PermissionMode, &'static str)> {
    PERMISSION_MODES.into_iter().filter(|(mode, _)| *mode != PermissionMode::Sandbox || permissions.sandbox_available()).collect()
}

fn pick_permission_mode(agent: &Agent, color: bool) {
    let current = agent.permissions.chosen_mode();
    let modes = modes_here(&agent.permissions);
    let picker_rows: Vec<(String, String)> = modes
        .iter()
        .map(|(mode, desc)| (mode_name(*mode).to_string(), desc.to_string()))
        .collect();
    let current_index = modes.iter().position(|(m, _)| *m == current);
    if let Picked::Chosen(index) = pick("Permission mode", &picker_rows, current_index, color) {
        let mode = modes[index].0;
        agent.permissions.set_users_mode(mode);
        out_ok(&format!("Permission mode set to {}", mode_name(mode)), color);
    }
}

/// Static listing for terminals without the picker.
fn print_permissions(agent: &Agent, entries: &[PermissionEntry], color: bool) {
    let current = agent.permissions.chosen_mode();
    out_heading("Permission mode", color);
    if agent.permissions.full_autonomy() {
        out_note("Full autonomy is on: nothing asks. The marked mode comes back when it is switched off", color);
    }
    let rows: Vec<(String, String, String)> = modes_here(&agent.permissions)
        .iter()
        .map(|(mode, desc)| {
            let active = *mode == current;
            let marker = if active { theme::paint_hex(theme::BRAND, theme::glyph::BULLET, color) } else { String::new() };
            let name = if active {
                theme::paint_bold(theme::TEXT, &mode.to_string(), color)
            } else {
                theme::paint_hex(theme::TEXT, &mode.to_string(), color)
            };
            (marker, name, desc.to_string())
        })
        .collect();
    out_list(&rows, color);
    write_out("\n");
    out_heading("Rules", color);
    if entries.is_empty() {
        out_note("No rules or session grants yet", color);
    } else {
        let rows: Vec<(String, String, String)> = entries
            .iter()
            .map(|e| (String::new(), theme::paint_hex(theme::TEXT, &e.rule, color), e.detail.clone()))
            .collect();
        out_list(&rows, color);
    }
    write_out("\n");
    out_note("/permissions <mode> sets the mode · /permissions remove <rule> removes one", color);
}

/// The text of the last answer: the newest assistant message with text.
pub(crate) fn last_answer(agent: &Agent) -> Option<String> {
    if let Some((_, text)) = agent.last_word.as_ref().filter(|(at, text)| *at == agent.messages.len() && !text.trim().is_empty()) {
        return Some(text.trim().to_string());
    }
    agent.messages.iter().rev().filter(|m| m.role == "assistant").find_map(|message| {
        let text: Vec<&str> = message
            .content
            .iter()
            .filter_map(|block| match block {
                crate::provider::Block::Text { text } if !text.trim().is_empty() => Some(text.trim()),
                _ => None,
            })
            .collect();
        (!text.is_empty()).then(|| text.join("\n\n"))
    })
}

fn line_count(text: &str) -> String {
    match text.lines().count() {
        1 => "1 line".to_string(),
        n => format!("{n} lines"),
    }
}

/// `/copy`: put the last answer, or one of its code blocks, on the
/// clipboard. With code blocks and a terminal, a picker asks which;
/// `/copy N` takes block N directly and `/copy all` the whole answer.
fn copy_answer(agent: &Agent, args: &str, color: bool) {
    let Some(answer) = last_answer(agent) else {
        out_note("Nothing to copy yet · /copy takes the last answer", color);
        return;
    };
    let blocks = crate::clipboard::code_blocks(&answer);
    let arg = args.trim();
    let choice = if arg.eq_ignore_ascii_case("all") || blocks.is_empty() {
        Some(0)
    } else if let Ok(n) = arg.parse::<usize>() {
        if n == 0 || n > blocks.len() {
            let range = if blocks.len() == 1 { "1".to_string() } else { format!("1–{}", blocks.len()) };
            out_err(&format!("No code block {n} · the last answer has {range}"), color);
            return;
        }
        Some(n)
    } else if !arg.is_empty() {
        out_usage("/copy [n|all]", color);
        return;
    } else {
        let mut rows = vec![("Whole answer".to_string(), line_count(&answer))];
        for (index, (lang, code)) in blocks.iter().enumerate() {
            let first = code.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim();
            let lang = if lang.is_empty() { String::new() } else { format!("{lang} · ") };
            rows.push((format!("Code block {}", index + 1), format!("{lang}{} · {first}", line_count(code))));
        }
        match pick("Copy", &rows, None, color) {
            Picked::Chosen(index) => Some(index),
            Picked::Cancelled => None,
            Picked::Unavailable => Some(0),
        }
    };
    let Some(choice) = choice else {
        return;
    };
    let (what, text) = if choice == 0 {
        ("last answer".to_string(), answer.clone())
    } else {
        (format!("code block {choice}"), blocks[choice - 1].1.clone())
    };
    page::data("copy", json!({"what": what, "text": text, "blocks": blocks.iter().enumerate().map(|(at, (language, code))| json!({"language": language, "code": code, "actions": [page::action("Copy", format!("/copy {}", at + 1))]})).collect::<Vec<_>>()}));
    let routes = crate::clipboard::copy(&text);
    use crate::clipboard::Route;
    if routes.is_empty() {
        out_err("Could not reach a clipboard · no terminal and no clipboard tool", color);
    } else if routes == [Route::Terminal] {
        // Only the terminal escape went out: say so, since some terminals
        // ignore it.
        out_ok_hint(&format!("Copied {what}"), &format!("{} · via the terminal (OSC 52)", line_count(&text)), color);
    } else {
        out_ok_hint(&format!("Copied {what}"), &line_count(&text), color);
    }
}
