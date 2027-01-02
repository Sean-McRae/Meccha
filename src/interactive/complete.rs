//! What the prompt offers: the slash-command registry, the command and file
//! menus, and the rows under the prompt that say what its keys do. The
//! prompt itself is [`crate::composer`].

use super::*;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

/// Group, usage, and what it does. The groups are in the order a person
/// meets them; within one, what is used most comes first.
pub(crate) const BUILTIN_COMMANDS: &[(&str, &str, &str)] = &[
    ("Start", "/init", "Teach Meccha this project: writes or updates MECCHA.md"),
    ("Start", "/model [id]", "Choose the model"),
    ("Start", "/provider", "Connect an API key or a local server"),
    ("Start", "/config [word]", "Every setting: see it, change it, and where it comes from"),
    ("Start", "/help [command|key|all]", "Where to start, or what one command or key does"),
    ("Work", "/plan [task]", "Agree on a plan before anything is edited"),
    ("Work", "/diff [mission|since <ref>|<path>]", "See what changed, here or in a mission"),
    ("Work", "/review [focus]", "Get a second opinion on the changes"),
    ("Work", "/undo [force]", "Take back the last file change"),
    ("Work", "/rewind [n]", "Go back to an earlier prompt: conversation, code, or both"),
    ("Work", "/ship [message]", "Check, review and commit (add 'push' to push)"),
    ("Work", "/research <question>", "Research the web and report with sources"),
    ("Work", "/verify [focus]", "Run focused checks and report the evidence"),
    ("Work", "/spec <task>", "Write a spec with acceptance criteria"),
    ("Work", "/ux [focus]", "Audit the interface with an isolated reviewer"),
    ("Work", "/checkpoints", "List file changes by prompt"),
    ("Work", "/workflow", "The optional steps from idea to commit"),
    ("Session", "/status", "Where things stand: model, permissions, context, tokens"),
    ("Session", "/resume [id]", "Open an earlier session"),
    ("Session", "/clear", "Start a new session"),
    ("Session", "/compact", "Summarize the conversation to free context"),
    ("Session", "/rename <name>", "Name this session"),
    ("Session", "/copy [n|all]", "Copy the last answer or one of its code blocks"),
    ("Session", "/export [path]", "Save this session as Markdown"),
    ("Session", "/talk [key]", "Talk with Meccha and hear it answer, with everything it can do; again to end"),
    ("Session", "/voice [settings|off]", "Speak instead of typing; recognized on this machine"),
    ("Session", "/exit", "Leave Meccha"),
    ("Session", "/transcript", "Read the whole session, full screen (ctrl+o)"),
    ("Session", "/sessions", "List the recent sessions of this folder"),
    ("Session", "/context", "What fills the context window"),
    ("Session", "/cost", "Tokens used in this session"),
    ("Long runs", "/mission [goal]", "Keep working until it is done; see it, steer it, stop it"),
    ("Long runs", "/inbox [reply|approve|deny|post|who]", "What needs you: questions and held actions"),
    ("Long runs", "/catchup [since]", "What changed while you were away"),
    ("Long runs", "/tasks [stop <id>]", "Commands running in the background"),
    ("Long runs", "/subagents [id]", "Watch the agents at work and read what each one did"),
    ("Long runs", "/todos", "The steps Meccha is working through"),
    ("Long runs", "/rules [remove <number>]", "What you want kept to, in your words; strike what no longer holds"),
    ("Long runs", "/quick <request>", "A side request, answered at once; the work goes on after it"),
    ("Long runs", "/answer [Q1 answer]", "Answer the questions a mission is waiting on"),
    ("Long runs", "/digest [all]", "What background missions did since you last read it"),
    ("Long runs", "/org [start|journal]", "The team behind a big mission: board, agents, cycle"),
    ("Long runs", "/pause all", "Pause every mission, here and in the background"),
    ("Long runs", "/resume all", "Resume every paused mission"),
    ("Setup", "/memory [index|open|search|consolidate|inbox|credit|adopt]", "What Meccha remembers: read it, change it, forget it"),
    ("Setup", "/permissions [mode]", "What Meccha may do without asking"),
    ("Setup", "/appearance [name|light|dark|auto|motion …]", "Theme, light or dark, background and motion, with a live preview"),
    ("Setup", "/polish [on|preview|off|plain]", "Turn what you type into a clear prompt"),
    ("Setup", "/browser [private|keep|forget]", "The logins the browser keeps: none for now, or delete them"),
    ("Setup", "/skills [edit|remove|keep|back]", "What Meccha knows how to do, and what it made for itself"),
    ("Setup", "/reload", "Read skills, commands, plugins and helpers anew, without a new session"),
    ("Setup", "/agents", "The kinds of agents it can call on"),
    ("Setup", "/plugins [search|add|remove|update|market]", "Add what Meccha cannot do yet: find and install plugins"),
    ("Setup", "/mcp", "Connected tool servers"),
    ("Setup", "/doctor", "Check that everything works"),
    ("Setup", "/security [trust|secrets|audit]", "Folder trust, untrusted content, granted hosts, secrets"),
    ("Setup", "/notify [test]", "How Meccha tells you that something needs you"),
    ("Setup", "/tidy", "Delete old copies for undoing that no session needs, after asking you"),
    ("Setup", "/swarm [N|auto|bench]", "How many agents work at once"),
    ("Setup", "/hooks", "Commands of yours that run at set moments"),
    ("Setup", "/learn <lesson>", "Remember one thing, like # does"),
    ("Setup", "/evolve [name]", "Turn this session into a reusable skill"),
];

/// Commands left out of the list a bare `/` opens: another one covers them
/// or leads to them. Typing or searching finds them, and `/help all`.
const QUIET: &[&str] = &[
    "/verify", "/spec", "/ux", "/checkpoints", "/workflow", "/transcript", "/sessions", "/context", "/cost", "/rules", "/quick", "/answer", "/digest", "/org",
    "/pause all", "/resume all", "/security", "/notify", "/tidy", "/swarm", "/browser", "/hooks", "/learn", "/evolve",
];

pub(crate) type Subcommands = &'static [(&'static str, &'static str)];

#[derive(Clone)]
pub(crate) struct SlashEntry {
    pub(crate) name: String,
    pub(crate) description: String,
    pub(crate) group: String,
    /// Subcommands its dispatcher knows (name and arguments, description).
    pub(crate) subcommands: Subcommands,
}

/// What a built-in command (`/undo`) does, in a line.
pub(crate) fn about(command: &str) -> Option<&'static str> {
    BUILTIN_COMMANDS.iter().find(|(_, usage, _)| usage.split_whitespace().next() == Some(command)).map(|(_, _, about)| *about)
}

/// The names of all built-in commands, without the slash.
#[cfg(test)]
pub(crate) fn command_names() -> impl Iterator<Item = &'static str> {
    BUILTIN_COMMANDS.iter().filter_map(|(_, usage, _)| usage.split_whitespace().next()).map(|name| name.trim_start_matches('/')).collect::<std::collections::BTreeSet<_>>().into_iter()
}

/// A top-level command with this name is built in (`/inbox`).
pub(crate) fn command_exists(name: &str) -> bool {
    BUILTIN_COMMANDS.iter().any(|(_, usage, _)| usage.split_whitespace().next() == Some(name))
}

const DIFF_SUBCOMMANDS: Subcommands = &[("mission", "The current or last mission's changes since its base commit"), ("since <ref>", "Changes since a commit, grouped by directory")];
const SKILLS_SUBCOMMANDS: Subcommands = &[
    ("edit <name>", "Open one of your skills in your editor"),
    ("remove <name>", "Take a skill, or a tool server Meccha made here, away; its files are kept"),
    ("keep <name>", "Confirm a skill Meccha wrote with the web in view"),
    ("back <name>", "Have a skill say again what it said before it was changed"),
];
const PAUSE_SUBCOMMANDS: Subcommands = &[("all", "Every mission, here and in the daemon")];

/// Other names for built-in commands. The menu, `/help` and the dispatcher
/// all read this table.
const ALIASES: &[(&str, &str)] = &[
    ("commands", "help"),
    ("shortcuts", "help"),
    ("h", "help"),
    ("quit", "exit"),
    ("q", "exit"),
    ("new", "clear"),
    ("reset", "clear"),
    ("login", "provider"),
    ("settings", "config"),
    ("plugin", "plugins"),
    ("marketplace", "plugins"),
    ("reload-skills", "reload"),
    ("reload-plugins", "reload"),
    ("refresh", "reload"),
    ("permission", "permissions"),
    ("perms", "permissions"),
    ("stations", "workflow"),
    ("btw", "quick"),
    ("parallel", "swarm"),
    ("theme", "appearance"),
    ("background", "appearance"),
    ("bg", "appearance"),
    ("goal", "mission"),
    ("commit", "ship"),
    ("notifications", "notify"),
    ("usage", "cost"),
    ("subagent", "subagents"),
    ("todo", "todos"),
    ("bashes", "tasks"),
];

/// The command a name stands for: itself unless it is an alias. Lowercase,
/// without the slash.
pub(crate) fn canonical_command(name: &str) -> String {
    let name = name.to_ascii_lowercase();
    ALIASES.iter().find(|(alias, _)| *alias == name).map(|(_, command)| command.to_string()).unwrap_or(name)
}

/// `/new`, `/reset` for `clear`.
pub(crate) fn other_names(command: &str) -> Vec<String> {
    ALIASES.iter().filter(|(_, c)| *c == command).map(|(alias, _)| format!("/{alias}")).collect()
}

/// [`canonical_command`], where a command or skill of the user's own keeps
/// its name: their `/commit` is theirs.
pub(crate) fn command_named(name: &str, own: impl Fn(&str) -> bool) -> String {
    let name = name.to_ascii_lowercase();
    if own(&name) { name } else { canonical_command(&name) }
}

/// The subcommand table kept next to each command's dispatcher.
pub(crate) fn builtin_subcommands(command: &str) -> Subcommands {
    match command {
        "/diff" => DIFF_SUBCOMMANDS,
        "/pause" | "/resume" => PAUSE_SUBCOMMANDS,
        "/skills" => SKILLS_SUBCOMMANDS,
        "/mission" => super::missions::SUBCOMMANDS,
        "/org" => super::org::SUBCOMMANDS,
        "/inbox" => super::inbox::SUBCOMMANDS,
        "/polish" => super::polish_ui::SUBCOMMANDS,
        "/voice" => super::voice_ui::SUBCOMMANDS,
        "/talk" => super::talk_ui::SUBCOMMANDS,
        "/config" => super::config_page::SUBCOMMANDS,
        "/browser" => super::browser_ui::SUBCOMMANDS,
        "/memory" => super::commands::MEMORY_SUBCOMMANDS,
        "/tasks" => super::commands::TASKS_SUBCOMMANDS,
        "/security" => super::commands::SECURITY_SUBCOMMANDS,
        _ => &[],
    }
}

/// `/memory [index|open|search <words>|…]` from a subcommand table.
pub(crate) fn subcommand_usage(command: &str, subcommands: Subcommands) -> String {
    let subs: Vec<&str> = subcommands.iter().map(|(name, _)| *name).collect();
    format!("{command} [{}]", subs.join("|"))
}

impl SlashEntry {
    pub(crate) fn command(&self) -> &str {
        self.name.split_whitespace().next().unwrap_or("")
    }

    pub(crate) fn command_plain(&self) -> &str {
        self.command().trim_start_matches('/')
    }

    /// What to type for it: the command, with its argument where that is a
    /// word of its own (`/resume all`).
    pub(crate) fn called(&self) -> &str {
        let args = self.args();
        let word = !args.is_empty() && args.chars().all(|c| c.is_alphanumeric() || c == '-');
        if word { self.name.trim_end() } else { self.command() }
    }

    /// Not in the list a bare `/` opens.
    fn quiet(&self) -> bool {
        QUIET.contains(&self.called())
    }

    /// Argument signature after the command name, e.g. `[id]`.
    pub(crate) fn args(&self) -> &str {
        self.name
            .split_once(char::is_whitespace)
            .map(|(_, rest)| rest.trim())
            .unwrap_or("")
    }
}

pub(crate) fn all_slash_entries(agent: &Agent) -> Vec<SlashEntry> {
    slash_entries(&agent.runtime.now())
}

/// The built-in commands, and every command and skill there is in `now`.
fn slash_entries(now: &crate::context::LoadedContext) -> Vec<SlashEntry> {
    let mut entries: Vec<SlashEntry> = BUILTIN_COMMANDS
        .iter()
        .map(|(group, name, desc)| SlashEntry {
            name: name.to_string(),
            description: desc.to_string(),
            group: group.to_string(),
            subcommands: builtin_subcommands(name.split_whitespace().next().unwrap_or("")),
        })
        .collect();
    let mut custom: Vec<SlashEntry> = now
        .commands
        .values()
        .map(|command| SlashEntry {
            name: format!("/{}", command.name),
            description: if command.description.trim().is_empty() {
                "Custom command".to_string()
            } else {
                command.description.clone()
            },
            group: "Yours".to_string(),
            subcommands: &[],
        })
        .collect();
    custom.sort_by(|a, b| a.name.cmp(&b.name));
    entries.extend(custom);
    let mut skills: Vec<SlashEntry> = now
        .skills
        .values()
        .filter(|skill| skill.user_invocable)
        .map(|skill| SlashEntry {
            name: format!("/{}", skill.name),
            description: if skill.description.trim().is_empty() {
                "Skill".to_string()
            } else {
                skill.description.clone()
            },
            group: "Skills".to_string(),
            subcommands: &[],
        })
        .collect();
    skills.sort_by(|a, b| a.name.cmp(&b.name));
    entries.extend(skills);
    entries
}

/// Directories never worth suggesting, even when no `.gitignore` covers them.
const JUNK_DIRS: &[&str] = &[
    ".git", "target", "node_modules", "dist", "build", ".meccha", "__pycache__",
    ".venv", "venv", ".mypy_cache", ".pytest_cache", ".tox", ".next", ".cache", "coverage",
];

/// Extensions of generated or binary files that make poor `@` suggestions.
/// (Images and PDFs are fine ones: the model can look at them.)
const BINARY_EXTS: &[&str] = &[
    "pyc", "pyo", "o", "a", "so", "dylib", "dll", "exe", "class", "jar", "ico", "zip", "gz", "tgz", "xz", "bz2", "7z",
    "wasm", "rlib", "bin", "woff", "woff2", "ttf", "otf", "mp3", "mp4", "mov", "db", "sqlite", "lock",
];

/// Most files the `@` menu knows.
pub(crate) const MOST_FILES: usize = 50_000;

pub(crate) fn is_suggestable_file(path: &str) -> bool {
    let ext = path.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase());
    !matches!(ext, Some(e) if BINARY_EXTS.contains(&e.as_str()))
}

/// Project files for `@` completion and placeholder examples: honors
/// `.gitignore`, skips hidden, cache, and binary files.
pub(crate) fn collect_project_files(cwd: &Path, most: usize) -> Vec<String> {
    let mut out = Vec::new();
    // In a home folder there is no end to it: what is found in a moment.
    let until = crate::config::is_home_or_above(cwd).then(|| std::time::Instant::now() + crate::around::LONGEST);
    let walker = ignore::WalkBuilder::new(cwd)
        .hidden(true)
        .git_ignore(true)
        .require_git(false)
        .filter_entry(|entry| {
            let name = entry.file_name().to_string_lossy();
            !(entry.file_type().map(|t| t.is_dir()).unwrap_or(false) && JUNK_DIRS.contains(&name.as_ref()))
        })
        .build();
    for entry in walker.flatten() {
        if until.is_some_and(|until| std::time::Instant::now() > until) {
            break;
        }
        if !entry.file_type().map(|t| t.is_file()).unwrap_or(false) {
            continue;
        }
        if let Ok(rel) = entry.path().strip_prefix(cwd) {
            let text = rel.to_string_lossy().replace('\\', "/");
            if text.len() <= 240 && is_suggestable_file(&text) {
                out.push(text);
            }
        }
        if out.len() >= most {
            break;
        }
    }
    out.sort();
    out
}

#[cfg(test)]
mod file_tests {
    use super::*;

    #[test]
    fn skips_caches_binaries_and_ignored_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("__pycache__")).unwrap();
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("__pycache__/calc.cpython-310.pyc"), "x").unwrap();
        std::fs::write(root.join("src/app.py"), "x").unwrap();
        std::fs::write(root.join("logo.png"), "x").unwrap();
        std::fs::write(root.join("secret.log"), "x").unwrap();
        std::fs::write(root.join(".gitignore"), "*.log\n").unwrap();
        std::fs::create_dir_all(root.join("a/b/c/d/e/f/g/h")).unwrap();
        std::fs::write(root.join("a/b/c/d/e/f/g/h/deep.rs"), "x").unwrap();
        assert_eq!(collect_project_files(root, MOST_FILES), ["a/b/c/d/e/f/g/h/deep.rs", "logo.png", "src/app.py"]);
    }
}

// ── Matching ────────────────────────────────────────────────────────────────

/// How well `query` (lowercase) matches a name and its description, best
/// first: name prefix, name substring, name fuzzy (the query's letters in
/// order), then a word of the description: the whole word, then its start. Queries shorter
/// than three characters match name prefixes only: one or two letters would
/// match nearly everything anywhere else. `None` is no match.
fn match_rank(query: &str, name: &str, description: &str) -> Option<u8> {
    let name = name.to_ascii_lowercase();
    if name.starts_with(query) {
        return Some(0);
    }
    if query.chars().count() < 3 {
        return None;
    }
    if name.contains(query) {
        return Some(1);
    }
    if is_subsequence(query, &name) {
        return Some(2);
    }
    let description = description.to_ascii_lowercase();
    let mut words = description.split(|c: char| !c.is_alphanumeric());
    if words.clone().any(|word| word == query) {
        return Some(3);
    }
    words.any(|word| word.starts_with(query)).then_some(4)
}

/// The entry a typed name stands for: its own, or the one it is an alias of.
fn entry_named<'a>(entries: &'a [SlashEntry], name: &str) -> Option<&'a SlashEntry> {
    let find = |name: &str| entries.iter().find(|e| e.command_plain().eq_ignore_ascii_case(name));
    find(name).or_else(|| find(&canonical_command(name)))
}

/// Indices of commands matching `query` (without the slash), best first:
/// the one it names (`/usage` names `/cost`), then the start of a name,
/// then the start of another name for it, then the looser matches of
/// [`match_rank`]. The last two only while no name begins with what is
/// typed: another letter then never makes the list longer. Within a rank the
/// everyday commands come first, in registry order.
pub(crate) fn filter_commands(entries: &[SlashEntry], query: &str) -> Vec<usize> {
    let query = query.to_ascii_lowercase();
    let named = entry_named(entries, &query).map(|e| e.command_plain().to_string());
    let mut hits: Vec<(u8, bool, usize)> = entries
        .iter()
        .enumerate()
        .filter_map(|(index, entry)| {
            let name = entry.command_plain();
            let alias = || query.chars().count() >= 3 && ALIASES.iter().any(|(alias, command)| *command == name && alias.starts_with(&query));
            let rank = match match_rank(&query, name, &entry.description) {
                _ if named.as_deref() == Some(name) => 0,
                Some(0) => 1,
                _ if alias() => 2,
                Some(rank) => rank + 2,
                None => return None,
            };
            Some((rank, entry.quiet(), index))
        })
        .collect();
    hits.sort();
    if hits.first().is_some_and(|(rank, ..)| *rank <= 1) {
        hits.retain(|(rank, ..)| *rank <= 1);
    }
    hits.into_iter().map(|(_, _, index)| index).collect()
}

/// Indices of subcommands matching `query`, ranked like commands.
pub(crate) fn filter_subcommands(subcommands: Subcommands, query: &str) -> Vec<usize> {
    let query = query.to_ascii_lowercase();
    let word = |name: &'static str| name.split_whitespace().next().unwrap_or("");
    let mut hits: Vec<(u8, usize)> = subcommands.iter().enumerate().filter_map(|(at, (name, what))| Some((match_rank(&query, word(name), what)?, at))).collect();
    hits.sort();
    if hits.first().is_some_and(|(rank, _)| *rank == 0) {
        hits.retain(|(rank, _)| *rank == 0);
    }
    hits.into_iter().map(|(_, index)| index).collect()
}

/// The command menu for a composer line: `/que` lists matching commands;
/// `/mission pa` lists matching subcommands of a command that has them.
/// `None` once the line is no longer a command being named (it has a
/// newline, a second word, or a complete subcommand).
pub(crate) fn slash_menu(entries: &[SlashEntry], line: &str) -> Option<Menu> {
    let rest = line.strip_prefix('/')?;
    if line.contains('\n') {
        return None;
    }
    let Some((name, arg)) = rest.split_once(char::is_whitespace) else {
        let items = filter_commands(entries, rest)
            .into_iter()
            .filter(|i| !rest.is_empty() || !entries[*i].quiet())
            .map(|i| {
                let entry = &entries[i];
                MenuItem {
                    label: entry.called().to_string(),
                    description: entry.description.clone(),
                    replacement: entry.called().to_string(),
                    group: entry.group.clone(),
                    // A command that needs an argument completes instead of
                    // running bare (it would only print its usage).
                    runs: !entry.args().starts_with('<'),
                }
            })
            .collect();
        return Some(Menu { kind: MenuKind::Slash, key: line.to_string(), items });
    };
    if arg.chars().any(char::is_whitespace) {
        return None;
    }
    let entry = entry_named(entries, name)?;
    if entry.subcommands.is_empty() {
        return None;
    }
    let word = |sub: &str| sub.split_whitespace().next().unwrap_or("").to_string();
    if entry.subcommands.iter().any(|(sub, _)| word(sub).eq_ignore_ascii_case(arg)) {
        return None;
    }
    let items = filter_subcommands(entry.subcommands, arg)
        .into_iter()
        .map(|i| {
            let (sub, description) = entry.subcommands[i];
            MenuItem {
                label: sub.to_string(),
                description: description.to_string(),
                replacement: format!("{} {}", entry.command(), word(sub)),
                ..MenuItem::default()
            }
        })
        .collect::<Vec<_>>();
    // Nothing to suggest: the word is free text (`/mission deploy`) or an
    // `@` mention, which gets the file menu.
    (!items.is_empty()).then(|| Menu { kind: MenuKind::Argument, key: line.to_string(), items })
}

/// Which item of a live menu is selected, and which menu Esc dismissed:
/// the same rules for the idle composer and the one live during a turn.
#[derive(Clone, Debug, Default)]
pub(crate) struct MenuNav {
    pub(crate) key: String,
    pub(crate) index: usize,
    pub(crate) dismissed: Option<String>,
}

impl MenuNav {
    pub(crate) fn selected(&self, menu: &Menu) -> usize {
        if self.key == menu.key {
            self.index.min(menu.items.len().saturating_sub(1))
        } else {
            0
        }
    }

    pub(crate) fn is_dismissed(&self, menu: &Menu) -> bool {
        self.dismissed.as_deref() == Some(menu.key.as_str())
    }

    /// `menu` if it is on screen: it has items and Esc did not dismiss it.
    pub(crate) fn visible(&self, menu: Option<Menu>) -> Option<Menu> {
        menu.filter(|menu| !menu.items.is_empty() && !self.is_dismissed(menu))
    }

    pub(crate) fn dismiss(&mut self, menu: &Menu) {
        self.dismissed = Some(menu.key.clone());
    }

    /// ↑/↓, wrapping around.
    pub(crate) fn step(&mut self, menu: &Menu, up: bool) {
        let count = menu.items.len().max(1);
        let selected = self.selected(menu);
        self.index = if up { (selected + count - 1) % count } else { (selected + 1) % count };
        self.key = menu.key.clone();
    }

    /// Follow the line after an edit: a different menu starts at its first
    /// item, and a dismissal lasts only while the line still holds it.
    pub(crate) fn follow(&mut self, line: &str, menu: Option<&Menu>) {
        if let Some(menu) = menu {
            if self.key != menu.key {
                self.key = menu.key.clone();
                self.index = 0;
            }
        }
        if let Some(dismissed) = &self.dismissed {
            if !line.starts_with(dismissed.as_str()) && !line.contains(dismissed.as_str()) {
                self.dismissed = None;
            }
        }
    }
}

/// The commands the prompt offers.
static COMMANDS: Mutex<Vec<SlashEntry>> = Mutex::new(Vec::new());
/// Where they came from, and how much had changed there by then: a skill that
/// is made while Meccha works is offered at once, not after the turn.
static MADE_OF: Mutex<Option<(std::sync::Arc<crate::abilities::Abilities>, u64)>> = Mutex::new(None);

/// Offer what this agent's session has, now and whenever that changes.
pub(crate) fn offer_commands(agent: &Agent) {
    let abilities = agent.runtime.abilities.clone();
    let changes = abilities.changes();
    publish_commands(&all_slash_entries(agent));
    *MADE_OF.lock().unwrap() = Some((abilities, changes));
}

fn commands_now() -> std::sync::MutexGuard<'static, Vec<SlashEntry>> {
    if let Some((abilities, seen)) = MADE_OF.lock().unwrap().as_mut() {
        let changes = abilities.changes();
        if *seen != changes {
            if let Some(now) = abilities.known() {
                publish_commands(&slash_entries(&now));
                *seen = changes;
            }
        }
    }
    COMMANDS.lock().unwrap()
}

pub(crate) fn publish_commands(entries: &[SlashEntry]) {
    *COMMANDS.lock().unwrap() = entries.to_vec();
}

/// The files `@` offers, and how often they were gathered anew.
static FILES: Mutex<Files> = Mutex::new(Files { paths: Vec::new() });
static FILES_SEEN: AtomicU64 = AtomicU64::new(0);

/// Paths to search: files and the directories that hold them.
/// The commands the prompt offers now.
pub(crate) fn published() -> Vec<SlashEntry> {
    commands_now().clone()
}

struct Files {
    paths: Vec<FilePath>,
}

struct FilePath {
    path: String,
    lower: String,
}

pub(crate) fn publish_files(files: &[String]) {
    let paths = files.iter().cloned().chain(file_dirs(files)).map(|path| FilePath { lower: path.to_lowercase(), path }).collect();
    *FILES.lock().unwrap() = Files { paths };
    FILES_SEEN.fetch_add(1, Ordering::SeqCst);
}

/// A home folder, whose files are looked for once `@` asks for them.
static WHEN_ASKED: Mutex<Option<PathBuf>> = Mutex::new(None);

pub(crate) fn files_when_asked(cwd: &Path) {
    *WHEN_ASKED.lock().unwrap() = Some(cwd.to_path_buf());
}

fn asked_for_files() {
    let Some(cwd) = WHEN_ASKED.lock().unwrap().take() else { return };
    std::thread::spawn(move || {
        publish_files(&collect_project_files(&cwd, MOST_FILES));
        crate::composer::redraw();
    });
}

pub(crate) fn files_seen() -> u64 {
    FILES_SEEN.load(Ordering::SeqCst)
}

/// The live menu for a draft with the cursor at byte `cursor`, if there is
/// one: commands for the whole line, files for the `@word` it is in.
pub(crate) fn menu_at(line: &str, cursor: usize) -> Option<Menu> {
    if line.starts_with('/') {
        if let Some(menu) = slash_menu(&commands_now(), line) {
            return Some(menu);
        }
    }
    let (at, query) = at_token(&line[..cursor])?;
    asked_for_files();
    let files = FILES.lock().unwrap();
    // A directory continues completing inside it; a file ends the mention
    // with a space. One with spaces in its name is quoted.
    let items = files.find(query)?.into_iter().map(|path| MenuItem {
        replacement: match path {
            path if path.contains(char::is_whitespace) => format!("\"{path}\" "),
            path if path.ends_with('/') => format!("@{path}"),
            path => format!("@{path} "),
        },
        label: path.to_string(),
        ..MenuItem::default()
    });
    Some(Menu { kind: MenuKind::File, key: line[at..cursor].to_string(), items: items.collect() })
}

/// What Enter does on an open command menu: `Some(text)` submits `text`,
/// `None` completes the selection into the composer instead. An exact
/// command (or `/mission ` with no subcommand typed yet) submits as typed;
/// the start of a name runs the selected command, unless it needs an
/// argument. A looser match (letters inside the name, a word of the
/// description) is a guess: unless the user moved to it, it is only filled
/// in, so Enter never runs a command nobody named.
pub(crate) fn menu_enter(line: &str, menu: &Menu, selected: usize) -> Option<String> {
    let item = menu.items.get(selected)?;
    let typed = line.trim_end();
    // (`/resume` is a command although `/resume all` is one too.)
    let named = item.replacement.split_whitespace().next().is_some_and(|name| name.eq_ignore_ascii_case(typed));
    if item.replacement.eq_ignore_ascii_case(typed) || (named && menu.kind == MenuKind::Slash) || (menu.kind == MenuKind::Argument && line.ends_with(char::is_whitespace)) {
        return Some(typed.to_string());
    }
    let word = |text: &str| text.split_whitespace().last().unwrap_or("").trim_start_matches('/').to_ascii_lowercase();
    let (typed, offered) = (word(typed), word(&item.replacement));
    let named = selected > 0 || offered.starts_with(&typed) || canonical_command(&typed) == offered;
    (item.runs && named).then(|| item.replacement.clone())
}

/// Directories that hold the given files, each with a trailing `/`.
pub(crate) fn file_dirs(files: &[String]) -> Vec<String> {
    let mut dirs = std::collections::BTreeSet::new();
    for path in files {
        let mut end = 0;
        while let Some(slash) = path[end..].find('/') {
            end += slash + 1;
            dirs.insert(path[..end].to_string());
        }
    }
    dirs.into_iter().collect()
}

/// True when every char of `query` appears in `text` in order.
fn is_subsequence(query: &str, text: &str) -> bool {
    let mut chars = text.chars();
    query.chars().all(|q| chars.any(|c| c == q))
}

impl Files {
    /// Files and directories (`dir/`) matching an `@` query, best first:
    /// name prefix, path prefix, name substring, path substring, then fuzzy
    /// (the query's letters in order). Shallower and shorter paths win ties.
    /// Typing `dir/` lists what is inside it. `None`: the query names a file
    /// already.
    fn find(&self, query: &str) -> Option<Vec<&str>> {
        /// Nobody goes through more.
        const MOST: usize = 500;
        let q = query.to_lowercase();
        if !query.ends_with('/') && self.paths.iter().any(|p| p.path == query) {
            return None;
        }
        let mut scored: Vec<(usize, usize, usize, &str)> = Vec::new();
        for FilePath { path, lower } in &self.paths {
            if *lower == q {
                continue;
            }
            let trimmed = lower.trim_end_matches('/');
            let name = trimmed.rsplit('/').next().unwrap_or(trimmed);
            let score = if name.starts_with(&q) {
                0
            } else if lower.starts_with(&q) {
                1
            } else if name.contains(&q) {
                2
            } else if lower.contains(&q) {
                3
            } else if is_subsequence(&q, lower) {
                4
            } else {
                continue;
            };
            // Browsing (no query) reads alphabetically; searching prefers
            // shorter paths.
            let len = if q.is_empty() { 0 } else { path.len() };
            scored.push((score, trimmed.matches('/').count(), len, path));
        }
        if scored.len() > MOST {
            scored.select_nth_unstable(MOST);
            scored.truncate(MOST);
        }
        scored.sort_unstable();
        Some(scored.into_iter().map(|(_, _, _, p)| p).collect())
    }
}

/// The `@token` under the cursor: (byte start of `@`, query after it).
pub(crate) fn at_token(before: &str) -> Option<(usize, &str)> {
    let at = before.rfind('@')?;
    let boundary = at == 0
        || before[..at]
            .chars()
            .last()
            .map(char::is_whitespace)
            .unwrap_or(true);
    let query = &before[at + 1..];
    if boundary && !query.chars().any(char::is_whitespace) {
        Some((at, query))
    } else {
        None
    }
}

/// Terminal columns straight from the kernel.
pub(crate) fn real_cols() -> usize {
    crate::bottom::screen_cols()
}

/// Width of the composer frame, idle or mid-turn (the live composer uses the
/// same width, so the frame never changes size when a turn starts or ends).
/// One column short of the edge: a row that fills the last column is joined
/// with the next one when the terminal reflows it after a resize, which
/// strands blank rows and stale frames.
pub(crate) fn composer_width() -> usize {
    if crate::live::on() {
        return crate::live::COLUMNS;
    }
    real_cols().saturating_sub(1).clamp(1, theme::MAX_CONTENT_WIDTH)
}

pub(crate) use meccha_stage::clean::strip as strip_ansi;

/// `left` and `right` on one line of `width` columns. Drops `left` when both
/// do not fit, then truncates.
pub(crate) fn footer_layout(left: &str, right: &str, width: usize) -> String {
    let lw = theme::visible_width(left);
    let rw = theme::visible_width(right);
    if rw == 0 {
        return theme::truncate_visible(left, width);
    }
    if lw + rw + 2 <= width {
        return format!("{left}{}{right}", " ".repeat(width - lw - rw));
    }
    if rw + 2 <= width {
        return format!("  {right}");
    }
    theme::truncate_visible(&format!("  {right}"), width)
}

/// Middle-ellipsis for paths: keeps the head and the tail.
pub(crate) fn middle_ellipsis(text: &str, max: usize) -> String {
    let width = theme::str_width(text);
    if width <= max || max < 5 {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    let keep = max - 1;
    let head = keep / 3;
    let tail = keep - head;
    let head_s: String = chars.iter().take(head).collect();
    let tail_s: String = chars[chars.len().saturating_sub(tail)..].iter().collect();
    format!("{head_s}…{tail_s}")
}

// ── Menus ───────────────────────────────────────────────────────────────────

pub(crate) const MENU_ROWS: usize = 8;
/// For the list a bare `/` opens, which is read rather than searched.
const LIST_ROWS: usize = 12;

/// Most rows the menu for this draft may take.
pub(crate) fn menu_rows(draft: &str) -> usize {
    if draft == "/" { LIST_ROWS } else { MENU_ROWS }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum MenuKind {
    Slash,
    /// Subcommands of a typed command (`/mission pa`).
    Argument,
    File,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct MenuItem {
    pub(crate) label: String,
    pub(crate) description: String,
    /// Text that replaces the token when the item is chosen.
    pub(crate) replacement: String,
    /// Enter runs it (a command that needs no argument).
    pub(crate) runs: bool,
    /// What it belongs to, where there is room to say so.
    pub(crate) group: String,
}

#[derive(Clone, Debug)]
pub(crate) struct Menu {
    pub(crate) kind: MenuKind,
    pub(crate) key: String,
    pub(crate) items: Vec<MenuItem>,
}

/// What the line above the prompt calls a mode; nothing for the default.
pub(crate) fn mode_label(mode: PermissionMode) -> Option<(String, &'static str)> {
    let (text, hex) = match mode {
        PermissionMode::Default => return None,
        PermissionMode::AcceptEdits => ("accept edits", theme::MODE_ACCEPT),
        PermissionMode::Sandbox => ("free in this folder · sandbox", theme::MODE_ACCEPT),
        PermissionMode::Plan => ("plan", theme::MODE_PLAN),
        PermissionMode::BypassPermissions => ("bypass permissions", theme::MODE_BYPASS),
        PermissionMode::DontAsk => ("don't ask", theme::MUTED),
    };
    Some((text.to_string(), hex))
}

pub(crate) fn mode_indicator(mode: PermissionMode, compact: bool) -> Option<(String, &'static str)> {
    let suffix = if compact { "" } else { " (shift+tab to cycle)" };
    match mode {
        PermissionMode::Default => None,
        PermissionMode::AcceptEdits => {
            Some((format!("⏵⏵ accept edits on{suffix}"), theme::MODE_ACCEPT))
        }
        PermissionMode::Sandbox => Some((format!("⏵⏵ free in this folder{suffix}"), theme::MODE_ACCEPT)),
        PermissionMode::Plan => Some((format!("⏸ plan mode on{suffix}"), theme::MODE_PLAN)),
        PermissionMode::BypassPermissions => {
            Some((format!("⏵⏵ bypass permissions on{suffix}"), theme::MODE_BYPASS))
        }
        PermissionMode::DontAsk => Some((format!("⏵⏵ don't ask on{suffix}"), theme::MUTED)),
    }
}

/// Agents work in the background, or sleep there: ↓ shows them.
pub(crate) fn agents_to_view() -> bool {
    crate::panel::running_agents() > 0 || crate::attention::summary_now(&[]).asleep > 0
}

/// The row under an empty prompt that waits for the person.
pub(crate) fn idle_footer(color: bool) -> String {
    let muted = |text: &str| theme::paint_hex(theme::MUTED, text, color);
    let items = crate::attention::items();
    if let Some(text) = crate::attention::footer_text(&crate::attention::summary_now(&items)) {
        // `1 needs you · ctrl+g to go · 2 running · ↓ to view`, the count
        // in the colour of what waits for the person.
        let (count, rest) = text.split_once(" · ").unwrap_or((&text, ""));
        return format!("{}{}", theme::paint_hex(theme::WARNING, count, color), muted(&format!(" · {rest}")));
    }
    match crate::panel::running_agents() {
        0 => muted("? for shortcuts · shift+tab for modes"),
        1 => muted("1 agent running · ↓ to view"),
        n => muted(&format!("{n} agents running · ↓ to view")),
    }
}

/// Every key and what it is for, in two columns.
pub(crate) fn shortcuts() -> [Vec<(&'static str, &'static str)>; 2] {
    let mut left = vec![
        ("/", "for commands"),
        ("@", "for file paths"),
        ("!", "for shell mode"),
        ("#", "to remember"),
        ("ctrl+j or \\⏎", "for a new line"),
        ("ctrl+x ctrl+e", "for your editor"),
        ("↑↓", "for history"),
        ("ctrl+z", "to suspend"),
        ("ctrl+g", "for what needs you"),
    ];
    let mut right = vec![
        ("shift+tab", "to cycle modes"),
        ("ctrl+o", "for transcript"),
        ("ctrl+r", "to search history"),
        ("ctrl+l", "to clear screen"),
        ("esc twice", "to clear input"),
        ("ctrl+c twice", "to exit"),
        ("ctrl+_", "to undo"),
        ("/copy", "to copy an answer"),
        ("↓", "for running agents"),
    ];
    if crate::dictate::settings().on {
        left.push(("ctrl+t", "to talk"));
        right.push(("/voice settings", "for voice"));
    }
    [left, right]
}

pub(crate) fn shortcuts_panel(width: usize, color: bool) -> Vec<String> {
    let [left, right] = shortcuts();
    let cell = |(key, action): &(&str, &str)| {
        format!(
            "{} {}",
            theme::paint_hex(theme::TEXT, key, color),
            theme::paint_hex(theme::MUTED, action, color)
        )
    };
    let col_w = 32usize;
    let mut out = Vec::new();
    if width >= 2 + col_w + 30 {
        for (l, r) in left.iter().zip(right.iter()) {
            out.push(format!("  {}{}", theme::pad_visible(&cell(l), col_w), cell(r)));
        }
    } else {
        for item in left.iter().chain(right.iter()) {
            out.push(format!("  {}", cell(item)));
        }
    }
    out
}

/// `label` with the letters of `query` in it marked, as the match found
/// them: in one piece, or one after another.
fn mark_match(label: &str, query: &str, hex: &str, color: bool) -> String {
    if !color || query.is_empty() {
        return theme::paint_hex(hex, label, color);
    }
    let whole = crate::composer::history::place(label, &query.to_lowercase());
    let mut wanted = query.chars().flat_map(char::to_lowercase).peekable();
    let mut out = String::new();
    let mut run = (String::new(), false);
    for (at, c) in label.char_indices() {
        let hit = match &whole {
            Some(range) => range.contains(&at),
            None => wanted.next_if(|w| c.to_lowercase().next() == Some(*w)).is_some(),
        };
        if hit != run.1 && !run.0.is_empty() {
            out.push_str(&paint_match(&std::mem::take(&mut run.0), run.1, hex));
        }
        run.1 = hit;
        run.0.push(c);
    }
    out + &paint_match(&run.0, run.1, hex)
}

fn paint_match(text: &str, hit: bool, hex: &str) -> String {
    if hit { theme::paint_bold(theme::BRAND, text, true) } else { theme::paint_hex(hex, text, true) }
}

/// The menu under the prompt: at most `most` items and a row of keys. The
/// columns are the same wherever the selection is.
pub(crate) fn render_menu(menu: &Menu, selected: usize, width: usize, most: usize, color: bool) -> Vec<String> {
    let total = menu.items.len();
    let start = (selected + 1).saturating_sub(most);
    let end = (start + most).min(total);
    let shown = &menu.items[start..end];
    let query = match menu.kind {
        MenuKind::Argument => menu.key.rsplit(char::is_whitespace).next().unwrap_or(""),
        _ => menu.key.get(1..).unwrap_or(""),
    };
    let widest = menu.items.iter().map(|item| theme::str_width(&item.label)).max().unwrap_or(0);
    let described = menu.items.iter().any(|item| !item.description.is_empty());
    let name_w = if described { widest.clamp(8, 24).min(width.saturating_sub(4)) } else { width.saturating_sub(4) };
    let group_w = shown.iter().map(|item| theme::str_width(&item.group)).max().unwrap_or(0);
    let mut out = Vec::new();
    // The whole list is read by group: its name stands before its first row.
    let listed = menu.kind == MenuKind::Slash && query.is_empty();
    let group_w = if listed { menu.items.iter().map(|item| theme::str_width(&item.group)).max().unwrap_or(0) } else { group_w };
    let lead = if listed && width >= 70 { group_w + 2 } else { 0 };
    let name_w = name_w.min(width.saturating_sub(4 + lead));
    for (index, item) in shown.iter().enumerate() {
        let chosen = start + index == selected;
        let pointer = if chosen { theme::paint_bold(theme::BRAND, "▌", color) } else { " ".to_string() };
        let label = theme::truncate_visible(&item.label, name_w);
        let name = if chosen { theme::paint_bold(theme::BRAND, &label, color) } else { mark_match(&label, query, theme::TEXT, color) };
        let begins = index == 0 || shown[index - 1].group != item.group;
        let before = if lead > 0 && begins { theme::paint_hex(theme::MUTED, &item.group, color) } else { String::new() };
        let mut row = format!("  {}{pointer} {}", theme::pad_visible(&before, lead), theme::pad_visible(&name, if described { name_w } else { 0 }));
        let mut room = width.saturating_sub(4 + lead + name_w + 2);
        let group = (group_w > 0 && width >= 90 && !listed).then_some(&item.group);
        if group.is_some() {
            room = room.saturating_sub(group_w + 2);
        }
        if !item.description.is_empty() && room > 8 {
            let description = theme::truncate_visible(&item.description, room);
            row.push_str("  ");
            row.push_str(&theme::paint_hex(if chosen { theme::TEXT } else { theme::MUTED }, &description, color));
        }
        if let Some(group) = group {
            row = format!("{}{}", theme::pad_visible(&row, width - group_w), theme::paint_hex(theme::SUBTLE, group, color));
        }
        out.push(row);
    }
    let position = match total {
        1 => "1 match".to_string(),
        _ if total > shown.len() => format!("{} of {total}", selected + 1),
        _ => format!("{total} matches"),
    };
    out.push(if listed {
        let line = theme::key_hints(&[("type", "to search"), ("↑↓", "to choose"), ("enter", "to run")], color);
        let row = format!("  {} {line}", theme::paint_hex(theme::MUTED, &format!("{position} ·"), color));
        // The way to find the rest matters more than the place in the list.
        if theme::visible_width(&row) <= width { row } else { theme::truncate_visible(&format!("  {line}"), width) }
    } else {
        menu_footer(&menu.kind, Some(&position), width, color)
    });
    out
}

/// `3 of 41 · ↑↓ to navigate · enter to run · tab to complete`, in the same
/// key-hint style as pickers and dialogs. Narrow terminals drop the
/// position, then the least essential hint.
pub(crate) fn menu_footer(kind: &MenuKind, position: Option<&str>, width: usize, color: bool) -> String {
    let mut hints: Vec<(&str, &str)> = vec![("↑↓", "to navigate")];
    match kind {
        MenuKind::Slash => {
            hints.push(("enter", "to run"));
            hints.push(("tab", "to complete"));
        }
        MenuKind::Argument => hints.push(("tab", "to complete")),
        MenuKind::File => hints.push(("tab", "to insert")),
    }
    let mut position = position;
    loop {
        let mut line = theme::key_hints(&hints, color);
        if let Some(pos) = position {
            line = format!(
                "{}{}{line}",
                theme::paint_hex(theme::MUTED, pos, color),
                theme::paint_hex(theme::SUBTLE, " · ", color)
            );
        }
        if 2 + theme::visible_width(&line) <= width || (position.is_none() && hints.len() <= 1) {
            return format!("  {line}");
        }
        if position.is_some() {
            position = None;
        } else {
            hints.pop();
        }
    }
}

/// `No matching commands · did you mean /help? tab to use it`.
pub(crate) fn no_command_row(guess: Option<&str>, width: usize, color: bool) -> String {
    let mut text = format!("  {}", theme::paint_hex(theme::MUTED, "No matching commands", color));
    if let Some(guess) = guess {
        text.push_str(&theme::paint_hex(theme::MUTED, " · did you mean ", color));
        text.push_str(&theme::paint_bold(theme::BRAND, guess, color));
        text.push_str(&theme::paint_hex(theme::MUTED, "? tab to use it", color));
    } else if width >= 50 {
        // Nothing close: say where the list is instead of a dead end.
        text.push_str(&theme::paint_hex(theme::MUTED, " · /help lists every command", color));
    }
    text
}

/// [`unknown_command`] among the published commands. Nothing is unknown
/// before they are.
pub(crate) fn turn_unknown_command(line: &str) -> Option<Option<String>> {
    if !line.starts_with('/') {
        return None;
    }
    let commands = commands_now();
    if commands.is_empty() {
        return None;
    }
    unknown_command(&commands, line)
}

/// How to use the command a line names, once a space follows it.
pub(crate) fn usage_row(line: &str, width: usize, color: bool) -> Option<String> {
    line.starts_with('/').then(|| slash_usage(&commands_now(), line, width, color)).flatten()
}

/// For `/xyz` that matches no command at all: `Some(suggestion)`.
fn unknown_command(entries: &[SlashEntry], line: &str) -> Option<Option<String>> {
    let query = line.strip_prefix('/')?;
    if query.is_empty() || !crate::input::names_command(line) || line.chars().any(char::is_whitespace) || !filter_commands(entries, query).is_empty() {
        return None;
    }
    Some(suggest_command(query, entries))
}

/// `/model [id]  List models or switch model` once a known command is followed
/// by a space.
fn slash_usage(entries: &[SlashEntry], line: &str, width: usize, color: bool) -> Option<String> {
    let rest = line.strip_prefix('/')?;
    let (name, args) = rest.split_once(char::is_whitespace)?;
    let entry = entry_named(entries, name)?;
    let mut text = format!("  {}", theme::paint_hex(theme::TEXT, entry.command(), color));
    if !entry.args().is_empty() {
        text.push(' ');
        text.push_str(&theme::paint_hex(theme::MUTED, entry.args(), color));
    }
    if args.trim().is_empty() || theme::visible_width(&text) + 4 < width {
        text.push_str(&theme::paint_hex(theme::SUBTLE, "  ·  ", color));
        text.push_str(&theme::paint_hex(theme::MUTED, &entry.description, color));
    }
    Some(text)
}

// ── Background commands that end while the composer waits ──

/// One quiet line for background commands that ended:
/// `✓ bg_2 finished · exit 0 · /tasks`, `✗ bg_3 failed · exit 1 · /tasks`.
/// `ended` holds (id, status) as the Bash tool records it; commands the user
/// stopped are not announced. None when there is nothing to say.
pub(crate) fn background_finished_line(ended: &[(String, String)], width: usize, color: bool) -> Option<String> {
    let mut ok = true;
    let parts: Vec<String> = ended
        .iter()
        .filter(|(_, status)| status != "stopped" && status != "running")
        .map(|(id, status)| match status.strip_prefix("exited ") {
            Some("0") => format!("{id} finished · exit 0"),
            Some(code) => {
                ok = false;
                format!("{id} failed · exit {code}")
            }
            None => {
                ok = false;
                format!("{id} {status}")
            }
        })
        .collect();
    if parts.is_empty() {
        return None;
    }
    let (hex, glyph) = if ok { (theme::SUCCESS, theme::glyph::CHECK) } else { (theme::ERROR, theme::glyph::CROSS) };
    let text = theme::truncate_visible(&format!("{} · /tasks", parts.join(" · ")), width.saturating_sub(4).max(10));
    Some(format!("  {} {}", theme::paint_hex(hex, glyph, color), theme::paint_hex(theme::MUTED, &text, color)))
}

/// How the review beside the prompt ended: `✓ Reviewed 3 changed files ·
/// nothing blocking`, or that it found something and what happens with it.
pub(crate) fn review_line(note: &crate::agent::side_review::ReviewNote, width: usize, color: bool) -> String {
    use crate::agent::side_review::ReviewNote;
    let (hex, glyph, text) = match note {
        ReviewNote::Clean { files } => (theme::SUCCESS, theme::glyph::CHECK, format!("Reviewed {files} changed files · nothing blocking")),
        ReviewNote::Findings { files } => {
            let next = format!("{} your next message hands them over", theme::glyph::ARROW);
            let full = format!("Review of {files} changed files found problems {next} · /subagents");
            // Narrow: what happens next matters more than the count.
            let fits = full.chars().count() + 4 <= width;
            (theme::WARNING, theme::glyph::WARN, if fits { full } else { format!("Review: problems {next}") })
        }
        ReviewNote::Failed(why) => (theme::MUTED, theme::glyph::DOT, format!("Review not finished: {}", why.lines().next().unwrap_or(""))),
    };
    let text = theme::truncate_visible(&text, width.saturating_sub(4).max(10));
    format!("  {} {}", theme::paint_hex(hex, glyph, color), theme::paint_hex(theme::MUTED, &text, color))
}

/// Watches the background commands that were running when the prompt opened,
/// and the review beside it, and says in one line above it when one ends.
pub(crate) struct BackgroundWatch {
    stop: std::sync::mpsc::Sender<()>,
    handle: Option<std::thread::JoinHandle<Vec<String>>>,
}

impl BackgroundWatch {
    pub(crate) fn start(state: Arc<crate::tools::AppState>, watched: Vec<String>, color: bool) -> Self {
        let (stop, stopped) = std::sync::mpsc::channel();
        let handle = ((!watched.is_empty() || state.review.is_running()) && (crate::live::on() || std::io::stdout().is_terminal())).then(|| {
            std::thread::spawn(move || {
                let mut told: Vec<String> = Vec::new();
                while let Err(std::sync::mpsc::RecvTimeoutError::Timeout) = stopped.recv_timeout(std::time::Duration::from_millis(200)) {
                    if let Some(note) = state.review.note() {
                        if crate::composer::say(&review_line(&note, composer_width(), color)) {
                            state.review.take_note();
                        }
                    }
                    let ended: Vec<(String, String)> = {
                        let tasks = state.background.lock().unwrap_or_else(|p| p.into_inner());
                        let fresh = watched.iter().filter(|id| !told.contains(id));
                        fresh.filter_map(|id| tasks.get(id).map(|t| (id.clone(), t.status.lock().unwrap().clone()))).filter(|(_, status)| status != "running").collect()
                    };
                    let said = match background_finished_line(&ended, composer_width(), color) {
                        Some(line) => {
                            let said = crate::composer::say(&line);
                            if said {
                                // Away from the terminal: a done-class
                                // notification too.
                                crate::alerts::background_finished(strip_ansi(&line).trim());
                            }
                            said
                        }
                        None => true,
                    };
                    if said {
                        told.extend(ended.into_iter().map(|(id, _)| id));
                    }
                }
                told
            })
        });
        Self { stop, handle }
    }

    /// Stop watching; returns the ids whose end has been told.
    pub(crate) fn finish(mut self) -> Vec<String> {
        let _ = self.stop.send(());
        self.handle.take().and_then(|handle| handle.join().ok()).unwrap_or_default()
    }
}

/// The input after choosing `selected`: (new line, new cursor byte offset).
pub(crate) fn apply_completion(line: &str, pos: usize, menu: &Menu, selected: usize) -> (String, usize) {
    let item = &menu.items[selected];
    if menu.kind != MenuKind::File {
        // A command menu is about the whole line (`/mission pa`).
        let text = format!("{} ", item.replacement);
        let end = text.len();
        return (text, end);
    }
    let text = item.replacement.clone();
    let pos = pos.min(line.len());
    let start = pos.saturating_sub(menu.key.len());
    let start = if line.is_char_boundary(start) { start } else { pos };
    let new_line = format!("{}{}{}", &line[..start], text, &line[pos..]);
    (new_line, start + text.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn background_ends_read_as_one_quiet_line() {
        let line = |ended: &[(&str, &str)]| {
            let ended: Vec<(String, String)> = ended.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
            background_finished_line(&ended, 80, false)
        };
        assert_eq!(line(&[("bg_2", "exited 0")]).unwrap(), "  ✓ bg_2 finished · exit 0 · /tasks");
        assert_eq!(line(&[("bg_3", "exited 1")]).unwrap(), "  ✗ bg_3 failed · exit 1 · /tasks");
        assert_eq!(line(&[("bg_4", "killed by SIGKILL")]).unwrap(), "  ✗ bg_4 killed by SIGKILL · /tasks");
        assert_eq!(
            line(&[("bg_2", "exited 0"), ("bg_5", "exited 2")]).unwrap(),
            "  ✗ bg_2 finished · exit 0 · bg_5 failed · exit 2 · /tasks"
        );
        // Stopped by the user, or still running: nothing to say.
        assert_eq!(line(&[("bg_6", "stopped"), ("bg_7", "running")]), None);
    }

    fn entries() -> Vec<SlashEntry> {
        BUILTIN_COMMANDS
            .iter()
            .map(|(g, n, d)| SlashEntry {
                name: n.to_string(),
                description: d.to_string(),
                group: g.to_string(),
                subcommands: builtin_subcommands(n.split_whitespace().next().unwrap()),
            })
            .collect()
    }

    fn labels(menu: &Menu) -> Vec<&str> {
        menu.items.iter().map(|item| item.label.as_str()).collect()
    }

    #[test]
    fn commands_rank_prefix_then_name_then_description() {
        let e = entries();
        let names = |q: &str| filter_commands(&e, q).into_iter().map(|i| e[i].command()).collect::<Vec<_>>();
        // Prefix matches come first, in registry order.
        assert_eq!(names("re")[..3], ["/review", "/rewind", "/research"]);
        // What it names, by any of its names, then everyday commands.
        assert_eq!(names("usage")[0], "/cost");
        assert_eq!(names("sett")[..1], ["/config"]);
        assert_eq!(names("co")[..3], ["/config", "/compact", "/copy"]);
        assert_eq!(names("co").last(), Some(&"/cost"));
        // One or two letters match name prefixes only.
        assert!(names("mi").iter().all(|n| n.starts_with("/mi")), "{:?}", names("mi"));
        // Substring, then fuzzy on the name, then the description.
        let hits = names("view");
        assert_eq!(hits[0], "/review");
        assert_eq!(names("chkp")[0], "/checkpoints");
        let save = names("save");
        assert_eq!(save, ["/export"]);
        assert_eq!(names("commit")[0], "/ship");
        // A letter more never makes the list longer, for any name.
        for entry in &e {
            let name = entry.command_plain();
            for end in 1..name.len() {
                let (short, long) = (names(&name[..end]), names(&name[..end + 1]));
                assert!(long.iter().all(|n| short.contains(n)), "{name} {end}: {short:?} then {long:?}");
            }
        }
        // Nothing anywhere.
        assert!(names("xyz").is_empty());
        assert!(names("qqqqqq").is_empty());
    }

    #[test]
    fn slash_menu_lists_commands_then_subcommands() {
        let e = entries();
        let all = slash_menu(&e, "/").unwrap();
        assert_eq!(all.kind, MenuKind::Slash);
        // The everyday ones, group by group; the rest is found by typing.
        assert_eq!(all.items.len(), e.len() - QUIET.len());
        let mut groups: Vec<&str> = all.items.iter().map(|i| i.group.as_str()).collect();
        groups.dedup();
        assert_eq!(groups, ["Start", "Work", "Session", "Long runs", "Setup"]);
        for quiet in QUIET {
            assert!(e.iter().any(|e| e.called() == *quiet), "{quiet}");
            assert!(labels(&slash_menu(&e, quiet.split(' ').next().unwrap()).unwrap()).contains(quiet), "{quiet}");
        }
        let mi = slash_menu(&e, "/mi").unwrap();
        assert_eq!(labels(&mi), ["/mission"]);
        // An empty item list: the footer says nothing matches instead.
        assert!(slash_menu(&e, "/xyz").unwrap().items.is_empty());
        // `/mission ` lists every subcommand from the dispatcher's table.
        let subs = slash_menu(&e, "/mission ").unwrap();
        assert_eq!(subs.kind, MenuKind::Argument);
        assert_eq!(subs.items.len(), super::super::missions::SUBCOMMANDS.len());
        let pa = slash_menu(&e, "/mission pa").unwrap();
        assert_eq!(labels(&pa), ["pause"]);
        assert_eq!(pa.items[0].replacement, "/mission pause");
        assert_eq!(labels(&slash_menu(&e, "/goal st").unwrap())[..2], ["status", "stop"]);
        assert_eq!(labels(&slash_menu(&e, "/memory s").unwrap()), ["search <words>", "sort"]);
        // A complete subcommand, free text, a second word, a command without
        // subcommands, or a newline: no menu.
        for line in ["/mission pause", "/mission deploy", "/mission edit goal", "/model x", "/mi\nx", "/review @ap"] {
            assert!(slash_menu(&e, line).is_none(), "{line}");
        }
        assert!(slash_menu(&e, "hello /mi").is_none());
    }

    #[test]
    fn enter_runs_completes_or_submits() {
        let e = entries();
        let he = slash_menu(&e, "/he").unwrap();
        assert_eq!(menu_enter("/he", &he, 0).as_deref(), Some("/help"));
        let exact = slash_menu(&e, "/rename").unwrap();
        assert_eq!(menu_enter("/rename", &exact, 0).as_deref(), Some("/rename"));
        // `/rename <name>` would only print its usage: complete instead.
        let ren = slash_menu(&e, "/ren").unwrap();
        assert_eq!(menu_enter("/ren", &ren, 0), None);
        assert_eq!(apply_completion("/ren", 4, &ren, 0), ("/rename ".to_string(), 8));
        // `/mission ` + Enter is plain `/mission`; a partial subcommand completes.
        let subs = slash_menu(&e, "/mission ").unwrap();
        assert_eq!(menu_enter("/mission ", &subs, 3).as_deref(), Some("/mission"));
        let st = slash_menu(&e, "/mission st").unwrap();
        assert_eq!(menu_enter("/mission st", &st, 1), None);
        assert_eq!(apply_completion("/mission st", 11, &st, 1).0, "/mission stop ");
    }

    #[test]
    fn menu_nav_wraps_resets_and_forgets_dismissals() {
        let e = entries();
        let mut nav = MenuNav::default();
        let re = slash_menu(&e, "/re").unwrap();
        nav.follow("/re", Some(&re));
        assert_eq!(nav.selected(&re), 0);
        nav.step(&re, true);
        assert_eq!(nav.selected(&re), re.items.len() - 1, "↑ from the top wraps");
        nav.step(&re, false);
        nav.step(&re, false);
        assert_eq!(nav.selected(&re), 1);
        // Typing more starts the new menu at its first item.
        let rev = slash_menu(&e, "/rev").unwrap();
        nav.follow("/rev", Some(&rev));
        assert_eq!(nav.selected(&rev), 0);
        // Esc hides this menu while the line still holds it.
        nav.dismiss(&rev);
        assert!(nav.visible(Some(rev.clone())).is_none());
        nav.follow("/revi", slash_menu(&e, "/revi").as_ref());
        assert!(nav.dismissed.is_some());
        nav.follow("", None);
        assert!(nav.dismissed.is_none());
        assert!(nav.visible(Some(rev)).is_some());
        assert!(nav.visible(slash_menu(&e, "/xyz")).is_none(), "an empty menu is never shown");
    }

    #[test]
    fn subcommand_tables_match_usage_and_signatures() {
        assert_eq!(
            subcommand_usage("/memory", super::super::commands::MEMORY_SUBCOMMANDS),
            "/memory [index|open|search <words>|consolidate|inbox|accept <id|all>|leave <id|all>|add <words>|read <id>|change <id> <words>|reach <id> <everywhere|folder>|forget <id|words>|link <id> <id>|unlink <id> <id>|join <id> <id> <words>|tidy|apart <id>|keep <id>|sort|graph [all|chat]|brain [<id>]|undo|clear [<what>] [here]|credit|adopt <skill>]"
        );
        // Every literal in a registry signature's `a|b|c` list has a row in
        // the dispatcher's table, so the two cannot drift apart.
        for entry in entries().iter().filter(|e| !e.subcommands.is_empty()) {
            let words: Vec<&str> = entry.subcommands.iter().map(|(n, _)| n.split_whitespace().next().unwrap()).collect();
            let args = entry.args().trim_matches(|c| c == '[' || c == ']');
            if args.contains('|') {
                // `<path>` is a placeholder, not a literal.
                for alt in args.split('|').filter(|a| !a.trim_start().starts_with('<')) {
                    let alt = alt.split_whitespace().next().unwrap();
                    assert!(words.contains(&alt), "{} lacks {alt}", entry.command());
                }
            }
        }
    }

    #[test]
    fn subcommand_menus_render_within_width() {
        let e = entries();
        let menu = slash_menu(&e, "/mission ").unwrap();
        for width in [40usize, 60, 120] {
            let rows = render_menu(&menu, 0, width, MENU_ROWS, true);
            assert_eq!(rows.len(), MENU_ROWS + 1, "bounded height");
            for row in &rows {
                assert!(theme::visible_width(row) <= width, "{width}: {row}");
            }
            assert!(rows[0].contains("status"));
        }
        assert_eq!(menu_footer(&MenuKind::Argument, None, 80, false), "  ↑↓ to navigate · tab to complete");
        let narrow = render_menu(&slash_menu(&e, "/mi").unwrap(), 0, 30, MENU_ROWS, false);
        assert!(narrow.iter().all(|r| theme::visible_width(r) <= 30), "{narrow:#?}");
    }

    #[test]
    fn commands_filter_prefix_then_substring() {
        let e = entries();
        let hits = filter_commands(&e, "st");
        assert_eq!(e[hits[0]].command(), "/status");
        assert!(!hits.iter().any(|&i| e[i].command() == "/cost"));
        let hits = filter_commands(&e, "view");
        assert!(hits.iter().any(|&i| e[i].command() == "/review"));
        assert_eq!(filter_commands(&e, "").len(), e.len());
    }

    fn find(files: &[String], query: &str) -> Vec<String> {
        let paths = files.iter().cloned().chain(file_dirs(files)).map(|path| FilePath { lower: path.to_lowercase(), path }).collect();
        Files { paths }.find(query).unwrap_or_default().into_iter().map(str::to_string).collect()
    }

    #[test]
    fn files_rank_name_prefix_first() {
        let files = vec!["docs/main_notes.md".to_string(), "src/main.rs".to_string(), "a/xmain.rs".to_string()];
        let hits = find(&files, "main");
        assert_eq!(hits[0], "src/main.rs");
        assert_eq!(hits.last().unwrap(), "a/xmain.rs");
    }

    #[test]
    fn files_include_directories_and_fuzzy_matches() {
        let files: Vec<String> = (0..60)
            .map(|i| format!("notes/n{i:02}.md"))
            .chain(["src/interactive/views.rs".to_string(), "docs/testing.md".to_string()])
            .collect();
        // Every match counts, not a capped first page.
        assert_eq!(find(&files, "").len(), files.len() + 4);
        let hits = find(&files, "doc");
        assert_eq!(hits[0], "docs/");
        assert!(hits.contains(&"docs/testing.md".to_string()));
        // Typing a directory lists what is inside, not the directory itself.
        let inside = find(&files, "src/");
        assert_eq!(inside[0], "src/interactive/");
        assert!(!inside.contains(&"src/".to_string()));
        // Letters in order match too, after closer matches.
        assert_eq!(find(&files, "sivw"), vec!["src/interactive/views.rs".to_string()]);
        assert!(find(&files, "zzz").is_empty());
    }

    #[test]
    fn at_token_requires_boundary() {
        assert_eq!(at_token("look at @src/ma"), Some((8, "src/ma")));
        assert_eq!(at_token("mail me@host"), None);
        assert_eq!(at_token("@"), Some((0, "")));
        assert_eq!(at_token("@a b"), None);
    }

    #[test]
    fn modes_cycle_and_skip_bypass_unless_allowed() {
        use PermissionMode::*;
        assert_eq!(Default.next(false, || false), AcceptEdits);
        assert_eq!(AcceptEdits.next(false, || false), Plan);
        assert_eq!(Plan.next(false, || false), Default);
        assert_eq!(Plan.next(true, || false), BypassPermissions);
        assert_eq!(BypassPermissions.next(true, || false), Default);
        // Where the system can hold commands to the folder, that is a step.
        assert_eq!((AcceptEdits.next(false, || true), Sandbox.next(false, || true)), (Sandbox, Plan));
    }

    #[test]
    fn a_match_shows_what_matched_and_columns_stay() {
        let e = entries();
        let bold = |text: &str| theme::paint_bold(theme::BRAND, text, true);
        assert_eq!(theme::visible_width(&mark_match("/resume", "su", theme::TEXT, true)), 7);
        assert!(mark_match("/resume", "SU", theme::TEXT, true).contains(&bold("su")));
        assert!(mark_match("/checkpoints", "chkp", theme::TEXT, true).contains(&bold("ch")));
        // Two commands that share a name are told apart, and each runs as
        // it reads; the bare name stays the bare command.
        let menu = slash_menu(&e, "/res").unwrap();
        let all = labels(&menu).iter().position(|l| *l == "/resume all").unwrap();
        assert!(labels(&menu).contains(&"/resume"));
        assert_eq!(menu_enter("/res", &menu, all).as_deref(), Some("/resume all"));
        assert_eq!(menu_enter("/resume", &slash_menu(&e, "/resume").unwrap(), 0).as_deref(), Some("/resume"));
        // Whatever is selected, descriptions start in the same column.
        let all = slash_menu(&e, "/").unwrap();
        let column = |selected: usize| {
            let rows = render_menu(&all, selected, 100, MENU_ROWS, false);
            let item = &all.items[selected];
            let row = rows.iter().find(|r| r.contains('▌')).unwrap();
            theme::str_width(&row[..row.find(&item.description[..8]).unwrap()])
        };
        assert_eq!(column(0), column(20));
    }

    #[test]
    fn enter_runs_only_what_was_named_and_aliases_are_known() {
        let e: Vec<SlashEntry> = BUILTIN_COMMANDS
            .iter()
            .map(|(group, usage, description)| SlashEntry { name: usage.to_string(), description: description.to_string(), group: group.to_string(), subcommands: &[] })
            .collect();
        let enter = |line: &str| slash_menu(&e, line).and_then(|menu| menu_enter(line, &menu, 0));
        // Words that only occur in a description, or inside another name.
        for guess in ["/history", "/push", "/update"] {
            assert_eq!(enter(guess), None, "{guess}");
        }
        assert_eq!(enter("/hel").as_deref(), Some("/help"));
        for (alias, command) in ALIASES {
            // `/quick <request>` waits for its argument.
            let needs_argument = BUILTIN_COMMANDS.iter().any(|(_, usage, _)| usage.starts_with(&format!("/{command} <")));
            let runs = (!needs_argument).then(|| format!("/{command}"));
            assert_eq!(enter(&format!("/{alias}")), runs, "/{alias}");
            assert!(command_exists(&format!("/{command}")), "/{command}");
        }
        // Moving to a loose match is naming it.
        let menu = slash_menu(&e, "/history").unwrap();
        if menu.items.len() > 1 && menu.items[1].runs {
            assert!(menu_enter("/history", &menu, 1).is_some());
        }
    }

    #[test]
    fn a_command_of_the_users_own_keeps_its_name() {
        assert_eq!(command_named("Commit", |_| false), "ship");
        assert_eq!(command_named("commit", |name| name == "commit"), "commit");
        let mut e = entries();
        e.push(SlashEntry { name: "/commit".into(), description: "Ours".into(), group: "Yours".into(), subcommands: &[] });
        let menu = slash_menu(&e, "/commit").unwrap();
        assert_eq!(menu.items[0].description, "Ours");
        assert_eq!(menu_enter("/commit", &menu, 0).as_deref(), Some("/commit"));
    }

    #[test]
    fn unknown_commands_are_detected_with_suggestion() {
        let e = entries();
        assert_eq!(unknown_command(&e, "/hepl"), Some(Some("/help".to_string())));
        assert_eq!(unknown_command(&e, "/mo"), None);
        assert_eq!(unknown_command(&e, "/qqqqqq"), Some(None));
        assert_eq!(unknown_command(&e, "/hepl me"), None);
        assert_eq!(unknown_command(&e, "hello"), None);
    }

    #[test]
    fn footer_drops_left_when_tight() {
        let out = footer_layout("  ? for shortcuts", "plan", 30);
        assert_eq!(theme::visible_width(&out), 30);
        let out = footer_layout("  ? for shortcuts", "a long mode indicator text", 30);
        assert_eq!(out, "  a long mode indicator text");
    }

    #[test]
    fn middle_ellipsis_keeps_both_ends() {
        let s = middle_ellipsis("/very/long/path/to/some/project", 16);
        assert_eq!(theme::str_width(&s), 16);
        assert!(s.starts_with("/very"));
        assert!(s.ends_with("project"));
    }

    #[test]
    fn completion_replaces_token_and_moves_cursor() {
        let menu = Menu {
            kind: MenuKind::File,
            key: "@ma".into(),
            items: vec![MenuItem { label: "src/main.rs".into(), description: String::new(), replacement: "@src/main.rs ".into(), ..MenuItem::default() }],
        };
        let (line, pos) = apply_completion("see @ma now", 7, &menu, 0);
        assert_eq!(line, "see @src/main.rs  now");
        assert_eq!(&line[..pos], "see @src/main.rs ");
    }

    #[test]
    fn menu_rows_fit_width() {
        let menu = Menu {
            kind: MenuKind::Slash,
            key: "/".into(),
            items: entries()
                .iter()
                .map(|e| MenuItem {
                    label: e.command().into(),
                    description: e.description.clone(),
                    replacement: e.command().into(),
                    runs: true,
                    group: e.group.clone(),
                })
                .collect(),
        };
        for width in [40usize, 60, 110] {
            let rows = render_menu(&menu, 10, width, MENU_ROWS, false);
            assert_eq!(rows.len(), MENU_ROWS + 1);
            for row in &rows {
                assert!(theme::visible_width(row) <= width, "{row}");
            }
            assert!(rows.iter().any(|r| r.contains("▌ /")));
        }
    }

    #[test]
    fn menu_footers_use_the_shared_hint_vocabulary() {
        let row = menu_footer(&MenuKind::Slash, Some("1 of 41"), 120, false);
        assert_eq!(row, "  1 of 41 · ↑↓ to navigate · enter to run · tab to complete");
        let narrow = menu_footer(&MenuKind::Slash, Some("1 of 41"), 40, false);
        assert!(theme::visible_width(&narrow) <= 40, "{narrow}");
        assert!(narrow.contains("↑↓ to navigate") && !narrow.contains("of 41"), "{narrow}");
        assert_eq!(menu_footer(&MenuKind::File, None, 80, false), "  ↑↓ to navigate · tab to insert");
    }
}

