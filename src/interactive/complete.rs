//! The composer: slash-command registry, live command and file menus, the
//! footer, hotkeys, and the rustyline glue that renders them.
//!
//! rustyline draws `prompt + line + hint`. The prompt carries the top rule and
//! the chevron; the hint carries the placeholder, the bottom rule, and the
//! footer (or a live menu). Both are recomputed on every refresh, so the frame
//! is visible while typing and reacts to the input mode immediately.

use super::*;
use rustyline::hint::Hint;
use rustyline::{
    Cmd, ConditionalEventHandler, Event, EventContext, EventHandler, KeyCode, KeyEvent,
    Modifiers, Movement, RepeatCount,
};
use std::sync::Mutex;

pub(crate) const BUILTIN_COMMANDS: &[(&str, &str, &str)] = &[
    ("Session", "/help", "Show commands and shortcuts"),
    ("Session", "/status", "Show model, provider, permissions, and context"),
    ("Session", "/transcript", "Open the full transcript viewer (ctrl+o)"),
    ("Session", "/clear", "Start a fresh session"),
    ("Session", "/rename <name>", "Rename the current session"),
    ("Session", "/sessions", "List recent sessions in this directory"),
    ("Session", "/resume [id]", "Pick a saved session to resume"),
    ("Session", "/voice [settings|off]", "Speak instead of typing; recognized on this machine"),
    ("Session", "/copy [n|all]", "Copy the last answer or one of its code blocks"),
    ("Session", "/export [path]", "Save this session as Markdown"),
    ("Session", "/theme [name|bg #hex]", "Pick a theme or set a background color"),
    ("Session", "/notify [test]", "How Meccha tells you something needs you"),
    ("Session", "/exit", "Quit Meccha"),
    ("Model & permissions", "/model [id]", "Pick a model, or switch to one by id"),
    ("Model & permissions", "/provider", "Connect a provider: API key or local server"),
    ("Model & permissions", "/config", "Open settings: provider, model, permissions, theme"),
    ("Model & permissions", "/permissions [mode]", "Permission mode, rules, and session grants"),
    ("Model & permissions", "/plan [task]", "Enter plan mode, or plan a task"),
    ("Model & permissions", "/polish [on|preview|off|plain]", "Translate what you type into a clear prompt"),
    ("Model & permissions", "/security [trust|secrets|audit]", "Folder trust, untrusted content, granted hosts, secrets"),
    ("Model & permissions", "/doctor", "Check provider, model, and context health"),
    ("Context & memory", "/context", "Show context usage"),
    ("Context & memory", "/compact", "Summarize history to free context"),
    ("Context & memory", "/memory [index|open|search|consolidate|inbox|credit|adopt]", "Memory files, index, registers, and search"),
    ("Context & memory", "/cost", "Show token usage for this session"),
    ("Code", "/diff [mission|since <ref>|<path>]", "Show the working-tree diff, or a mission's changes"),
    ("Code", "/review [focus]", "Review the current diff with an isolated reviewer"),
    ("Code", "/ux [focus]", "Audit the interface with the ux-reviewer"),
    ("Code", "/init", "Create or update MECCHA.md for this repo"),
    ("Code", "/undo [force]", "Revert the last file change, unless the file changed since"),
    ("Code", "/rewind [n]", "Go back to an earlier prompt (conversation, code, or both)"),
    ("Code", "/checkpoints", "List file changes by prompt"),
    ("Workflow", "/workflow", "Show the optional workflow stations"),
    ("Workflow", "/mission [goal]", "Run or steer a mission: status, edit, pause, tighten, stop, decisions, held"),
    ("Workflow", "/goal [goal]", "Alias of /mission"),
    ("Workflow", "/org [start|journal]", "The organization running a big mission: board, specialists, cycle, lines"),
    ("Workflow", "/inbox [reply|approve|deny|post|who]", "Questions, decisions, held actions and agents' asks, in one place (alias /talk)"),
    ("Workflow", "/answer [Q1 answer]", "Answer the questions a mission is waiting on"),
    ("Workflow", "/quick <request>", "A side request; a running mission resumes after it (alias /btw)"),
    ("Workflow", "/digest [all]", "What the daemon's missions did since you last read it"),
    ("Workflow", "/catchup [since]", "What changed while you were away, from the records"),
    ("Workflow", "/pause all", "Pause every mission, here and in the daemon"),
    ("Workflow", "/resume all", "Resume every paused mission"),
    ("Workflow", "/spec <task>", "Write a spec with acceptance criteria"),
    ("Workflow", "/research <question>", "Research the web and report with citations"),
    ("Workflow", "/verify [focus]", "Run focused checks and report evidence"),
    ("Workflow", "/ship [message]", "Verify, review, and commit (add 'push' to push)"),
    ("Agents & tools", "/agents", "List available subagent types"),
    ("Agents & tools", "/subagents [id]", "Browse subagents and read each one's full session"),
    ("Agents & tools", "/swarm [N|auto|bench]", "Show or set how many agents work at once"),
    ("Agents & tools", "/skills", "List available skills"),
    ("Agents & tools", "/mcp", "Show MCP server status"),
    ("Agents & tools", "/hooks", "Show configured hooks"),
    ("Agents & tools", "/todos", "Show the current todo list"),
    ("Agents & tools", "/tasks [stop <id>]", "Show background commands and their output, or stop one"),
    ("Learning", "/learn <lesson>", "Save a lesson for future sessions"),
    ("Learning", "/evolve [name]", "Turn this session into a reusable skill"),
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

/// A top-level command with this name is built in (`/inbox`).
pub(crate) fn command_exists(name: &str) -> bool {
    BUILTIN_COMMANDS.iter().any(|(_, usage, _)| usage.split_whitespace().next() == Some(name))
}

const DIFF_SUBCOMMANDS: Subcommands = &[("mission", "The current or last mission's changes since its base commit"), ("since <ref>", "Changes since a commit, grouped by directory")];
const PAUSE_SUBCOMMANDS: Subcommands = &[("all", "Every mission, here and in the daemon")];

/// The subcommand table kept next to each command's dispatcher.
pub(crate) fn builtin_subcommands(command: &str) -> Subcommands {
    match command {
        "/diff" => DIFF_SUBCOMMANDS,
        "/pause" | "/resume" => PAUSE_SUBCOMMANDS,
        "/mission" | "/goal" => super::missions::SUBCOMMANDS,
        "/org" => super::org::SUBCOMMANDS,
        "/inbox" | "/talk" => super::inbox::SUBCOMMANDS,
        "/polish" => super::polish_ui::SUBCOMMANDS,
        "/voice" => super::voice_ui::SUBCOMMANDS,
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

    /// Argument signature after the command name, e.g. `[id]`.
    pub(crate) fn args(&self) -> &str {
        self.name
            .split_once(char::is_whitespace)
            .map(|(_, rest)| rest.trim())
            .unwrap_or("")
    }
}

pub(crate) fn all_slash_entries(agent: &Agent) -> Vec<SlashEntry> {
    let mut entries: Vec<SlashEntry> = BUILTIN_COMMANDS
        .iter()
        .map(|(group, name, desc)| SlashEntry {
            name: name.to_string(),
            description: desc.to_string(),
            group: group.to_string(),
            subcommands: builtin_subcommands(name.split_whitespace().next().unwrap_or("")),
        })
        .collect();
    let mut custom: Vec<SlashEntry> = agent
        .runtime
        .loaded
        .commands
        .values()
        .map(|command| SlashEntry {
            name: format!("/{}", command.name),
            description: if command.description.trim().is_empty() {
                "Custom command".to_string()
            } else {
                command.description.clone()
            },
            group: "Custom commands".to_string(),
            subcommands: &[],
        })
        .collect();
    custom.sort_by(|a, b| a.name.cmp(&b.name));
    entries.extend(custom);
    let mut skills: Vec<SlashEntry> = agent
        .runtime
        .loaded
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
const BINARY_EXTS: &[&str] = &[
    "pyc", "pyo", "o", "a", "so", "dylib", "dll", "exe", "class", "jar", "png", "jpg", "jpeg",
    "gif", "webp", "ico", "pdf", "zip", "gz", "tgz", "xz", "bz2", "7z", "wasm", "rlib", "bin",
    "woff", "woff2", "ttf", "otf", "mp3", "mp4", "mov", "db", "sqlite", "lock",
];

pub(crate) fn is_suggestable_file(path: &str) -> bool {
    let ext = path.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase());
    !matches!(ext, Some(e) if BINARY_EXTS.contains(&e.as_str()))
}

/// Project files for `@` completion and placeholder examples: honors
/// `.gitignore`, skips hidden, cache, and binary files.
pub(crate) fn collect_project_files(cwd: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let walker = ignore::WalkBuilder::new(cwd)
        .max_depth(Some(6))
        .hidden(true)
        .git_ignore(true)
        .require_git(false)
        .filter_entry(|entry| {
            let name = entry.file_name().to_string_lossy();
            !(entry.file_type().map(|t| t.is_dir()).unwrap_or(false) && JUNK_DIRS.contains(&name.as_ref()))
        })
        .build();
    for entry in walker.flatten() {
        if !entry.file_type().map(|t| t.is_file()).unwrap_or(false) {
            continue;
        }
        if let Ok(rel) = entry.path().strip_prefix(cwd) {
            let text = rel.to_string_lossy().replace('\\', "/");
            if text.len() <= 120 && is_suggestable_file(&text) {
                out.push(text);
            }
        }
        if out.len() >= 1200 {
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
        assert_eq!(collect_project_files(root), vec!["src/app.py".to_string()]);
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

/// Indices of `names` matching `query`, best rank first, keeping list order
/// within a rank.
fn rank_matches<'a>(query: &str, names: impl Iterator<Item = (&'a str, &'a str)>) -> Vec<usize> {
    let q = query.to_ascii_lowercase();
    let mut hits: Vec<(u8, usize)> = names
        .enumerate()
        .filter_map(|(index, (name, description))| match_rank(&q, name, description).map(|rank| (rank, index)))
        .collect();
    hits.sort();
    hits.into_iter().map(|(_, index)| index).collect()
}

/// Indices of commands matching `query` (without the slash), best first:
/// prefix matches in registry order, then substring and fuzzy matches on the
/// name, then matches in the description.
pub(crate) fn filter_commands(entries: &[SlashEntry], query: &str) -> Vec<usize> {
    rank_matches(query, entries.iter().map(|e| (e.command_plain(), e.description.as_str())))
}

/// Indices of subcommands matching `query`, ranked like commands.
pub(crate) fn filter_subcommands(subcommands: Subcommands, query: &str) -> Vec<usize> {
    rank_matches(
        query,
        subcommands.iter().map(|(name, description)| (name.split_whitespace().next().unwrap_or(""), *description)),
    )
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
            .map(|i| {
                let entry = &entries[i];
                MenuItem {
                    label: entry.command().to_string(),
                    description: entry.description.clone(),
                    replacement: entry.command().to_string(),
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
    let entry = entries.iter().find(|e| e.command_plain().eq_ignore_ascii_case(name))?;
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
                runs: false,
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

/// The commands the composer offers, for the composer that stays live
/// during a turn (it has no agent to ask). Set with the idle composer's.
static COMMANDS: Mutex<Vec<SlashEntry>> = Mutex::new(Vec::new());

pub(crate) fn publish_commands(entries: &[SlashEntry]) {
    *COMMANDS.lock().unwrap() = entries.to_vec();
}

/// The live-turn composer's menu for `line`, after following the edit:
/// (menu, selected index), or `None` when none is on screen.
pub(crate) fn turn_menu(line: &str, nav: &mut MenuNav) -> Option<(Menu, usize)> {
    let menu = slash_menu(&COMMANDS.lock().unwrap(), line);
    nav.follow(line, menu.as_ref());
    let menu = nav.visible(menu)?;
    let selected = nav.selected(&menu);
    Some((menu, selected))
}

/// What Enter does on an open command menu: `Some(text)` submits `text`,
/// `None` completes the selection into the composer instead. An exact
/// command (or `/mission ` with no subcommand typed yet) submits as typed;
/// a partial one runs the selected command, unless it needs an argument.
pub(crate) fn menu_enter(line: &str, menu: &Menu, selected: usize) -> Option<String> {
    let item = menu.items.get(selected)?;
    let typed = line.trim_end();
    if item.replacement.eq_ignore_ascii_case(typed) || (menu.kind == MenuKind::Argument && line.ends_with(char::is_whitespace)) {
        return Some(typed.to_string());
    }
    item.runs.then(|| item.replacement.clone())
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

/// Files and directories (`dir/`) matching an `@` query, best first:
/// name prefix, path prefix, name substring, path substring, then fuzzy
/// (the query's letters in order). Shallower and shorter paths win ties.
/// Typing `dir/` lists what is inside it.
pub(crate) fn filter_files(files: &[String], query: &str) -> Vec<String> {
    let q = query.to_ascii_lowercase();
    let dirs = file_dirs(files);
    let mut scored: Vec<(usize, usize, usize, &String)> = Vec::new();
    for path in files.iter().chain(dirs.iter()) {
        let lower = path.to_ascii_lowercase();
        if lower == q {
            continue;
        }
        let trimmed = lower.trim_end_matches('/');
        let name = trimmed.rsplit('/').next().unwrap_or(trimmed);
        let depth = trimmed.matches('/').count();
        let score = if q.is_empty() {
            Some(0)
        } else if name.starts_with(&q) {
            Some(0)
        } else if lower.starts_with(&q) {
            Some(1)
        } else if name.contains(&q) {
            Some(2)
        } else if lower.contains(&q) {
            Some(3)
        } else if is_subsequence(&q, &lower) {
            Some(4)
        } else {
            None
        };
        if let Some(score) = score {
            // Browsing (no query) reads alphabetically; searching prefers
            // shorter paths.
            let len = if q.is_empty() { 0 } else { path.len() };
            scored.push((score, depth, len, path));
        }
    }
    scored.sort();
    scored.into_iter().map(|(_, _, _, p)| p.clone()).collect()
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

/// Next permission mode for Shift+Tab.
pub(crate) fn next_mode(mode: PermissionMode, bypass_allowed: bool) -> PermissionMode {
    mode.next(bypass_allowed)
}

pub(crate) const TAB_STOP: usize = 8;

/// Where `text` leaves the cursor when written from column 0 of a
/// `cols`-wide terminal, mirroring rustyline's own layout: ANSI escapes are
/// zero width, a wide char that does not fit wraps whole, tabs jump to stops.
/// The column may equal `cols` when the last row is filled to the edge.
fn layout_raw(text: &str, cols: usize) -> (usize, usize) {
    let cols = cols.max(1);
    let plain = strip_ansi(text);
    let mut row = 0usize;
    let mut col = 0usize;
    for ch in plain.chars() {
        if ch == '\n' {
            row += 1;
            col = 0;
            continue;
        }
        let w = if ch == '\t' { TAB_STOP - (col % TAB_STOP) } else { theme::char_width(ch) };
        col += w;
        if col > cols {
            row += 1;
            col = w;
        }
    }
    (row, col)
}

/// Row the cursor ends on after writing `text` from column 0. Like rustyline,
/// a row filled exactly to the edge counts as moving to the next row.
pub(crate) fn layout_end_row(text: &str, cols: usize) -> usize {
    let (row, col) = layout_raw(text, cols);
    if col >= cols.max(1) {
        row + 1
    } else {
        row
    }
}

/// Rows `text` takes when the terminal wraps it at `cols`; a text that ends
/// exactly at the edge does not take the next one.
pub(crate) fn layout_rows(text: &str, cols: usize) -> usize {
    layout_raw(text, cols).0 + 1
}

/// True when `text` ends exactly at the right edge. The terminal then sits in
/// its pending-wrap state while rustyline already counts the next row, so a
/// following `\n` would be one row short of rustyline's layout.
pub(crate) fn ends_at_edge(text: &str, cols: usize) -> bool {
    let (_, col) = layout_raw(text, cols);
    col > 0 && col >= cols.max(1)
}

/// Terminal columns straight from the kernel (no minimum, no cache), so the
/// composer matches rustyline's idea of the width right after a resize.
pub(crate) fn real_cols() -> usize {
    for fd in [libc::STDOUT_FILENO, libc::STDIN_FILENO, libc::STDERR_FILENO] {
        let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
        if unsafe { libc::ioctl(fd, libc::TIOCGWINSZ, &mut ws) } == 0 && ws.ws_col > 0 {
            return ws.ws_col as usize;
        }
    }
    theme::terminal_width()
}

/// Width of the composer rules and footer.
/// Width of the composer frame, idle or mid-turn (the live composer uses the
/// same width, so the frame never changes size when a turn starts or ends).
/// One column short of the edge: a row that fills the last column is joined
/// with the next one when the terminal reflows it after a resize, which
/// strands blank rows and stale frames.
pub(crate) fn composer_width() -> usize {
    real_cols().saturating_sub(1).clamp(1, theme::MAX_CONTENT_WIDTH)
}

pub(crate) fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for c in chars.by_ref() {
                    if c.is_ascii_alphabetic() {
                        break;
                    }
                }
            } else {
                chars.next();
            }
            continue;
        }
        out.push(ch);
    }
    out
}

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

// ── Composer state ──────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ComposerAction {
    ClearScreen,
    Transcript,
    /// ↓ on an empty composer while agents run in the background.
    Agents,
    /// Redraw the composer with `saved_input` (used for `\`+Enter newlines,
    /// which rustyline cannot express as a single command). Returned with
    /// `Cmd::AcceptLine`, never `Interrupt`: rustyline drops the keys it has
    /// read ahead on an interrupt, and a fast typist loses letters.
    Reenter,
    /// Esc twice: the draft in `saved_input` goes to history (so ↑ brings it
    /// back) and the composer comes back empty.
    ClearDraft,
    /// Ctrl+Z: stop until `fg`, then bring the draft back.
    Suspend,
    /// Ctrl+T: speak into the prompt.
    Voice,
    /// Ctrl+G: open the oldest thing that needs the user.
    Attention,
    /// The user came back and things changed: print the catch-up above the
    /// composer, then bring the draft back.
    CatchUp,
}

pub(crate) struct ComposerState {
    pub(crate) mode: PermissionMode,
    pub(crate) bypass_allowed: bool,
    pub(crate) width: usize,
    pub(crate) placeholder: String,
    /// Used instead of `placeholder` when that does not fit.
    pub(crate) placeholder_short: Option<String>,
    /// Right-side context warning: (text, color).
    pub(crate) context_note: Option<(String, &'static str)>,
    pub(crate) nav: MenuNav,
    pub(crate) show_shortcuts: bool,
    /// Ctrl+C on an empty line: the footer says `Press ctrl+c again to
    /// exit` until another key is pressed or [`ARMED_FOR`] passes.
    pub(crate) exit_armed: bool,
    /// First Esc on a non-empty draft: a second one clears it (same rule).
    pub(crate) esc_armed: bool,
    /// Ctrl+G with nothing pending: `Nothing needs you` for [`ARMED_FOR`].
    pub(crate) nothing_needs_you: bool,
    /// The footer row last drawn under an empty composer (empty when a
    /// menu, usage line or text is there), for in-place attention updates.
    pub(crate) footer_row: String,
    /// Bumped on every arming, so a stale expiry timer does nothing.
    pub(crate) armed_gen: u64,
    /// rustyline is reading the composer (the footer is on screen).
    pub(crate) reading: bool,
    /// Cursor byte offset at the last hint refresh.
    pub(crate) last_pos: usize,
    pub(crate) action: Option<ComposerAction>,
    pub(crate) saved_input: Option<(String, usize)>,
    pub(crate) accept_override: Option<String>,
    pub(crate) last_line: String,
    pub(crate) last_hint: String,
    /// Set when Up/Down fell through to history; the next rendered line is
    /// a recalled entry, and arrows keep browsing history while it is shown.
    pub(crate) pending_history: bool,
    pub(crate) history_line: Option<String>,
    /// Number of history entries (Ctrl+R does nothing on an empty history).
    pub(crate) history_len: usize,
    /// Ctrl+R reverse search is active.
    pub(crate) searching: bool,
    /// Text of a bracketed paste being received key by key.
    pub(crate) paste: Option<String>,
    /// When rustyline last gave up on an escape sequence it does not know,
    /// and the parameter bytes of it seen since: its parser
    /// stops early on some (`ESC [ 27 ; 2 ; 13 ~`), and the rest arrives
    /// in the same burst as ordinary keys.
    pub(crate) seq_tail: Option<(std::time::Instant, String)>,
    /// Width of the top rule last painted (0 before the first paint).
    pub(crate) rule_drawn: usize,
    /// Most rows the composer has ever drawn below the prompt row (input
    /// wrap plus hint, footer, and menus). The welcome fox uses it to know
    /// how far the screen can have scrolled.
    pub(crate) drawn_below: usize,
    /// Spoken words of the draft the engine was unsure of.
    pub(crate) doubts: crate::dictate::words::Doubts,
}

impl Default for ComposerState {
    fn default() -> Self {
        Self {
            mode: PermissionMode::Default,
            bypass_allowed: false,
            width: 80,
            placeholder: String::new(),
            placeholder_short: None,
            context_note: None,
            nav: MenuNav::default(),
            show_shortcuts: false,
            exit_armed: false,
            esc_armed: false,
            nothing_needs_you: false,
            footer_row: String::new(),
            armed_gen: 0,
            reading: false,
            last_pos: 0,
            action: None,
            saved_input: None,
            accept_override: None,
            last_line: String::new(),
            last_hint: String::new(),
            pending_history: false,
            history_line: None,
            history_len: 0,
            searching: false,
            paste: None,
            seq_tail: None,
            rule_drawn: 0,
            drawn_below: 0,
            doubts: Default::default(),
        }
    }
}

const MENU_ROWS: usize = 8;

/// Paste chips live in `input.rs`, shared with the composer that stays
/// live during a turn.
pub(crate) use crate::input::expand_pastes;

/// Marker for an escape sequence rustyline cut short inside a paste (it
/// decodes pasted bytes as keys; `ESC [ 0 m` ends after `0`, leaving `m`).
const SEQ_MARK: char = '\u{e000}';

/// Turn what rustyline decoded from a bracketed paste back into clean text:
/// the tail of a cut-short escape sequence is dropped with it, so colored
/// output pasted from a log never leaves `[0m`-style junk.
pub(crate) fn clean_paste(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(at) = rest.find(SEQ_MARK) {
        out.push_str(&rest[..at]);
        rest = &rest[at + SEQ_MARK.len_utf8()..];
        // `[0-9;:]*m` (a color), or parameters then any final byte.
        let params = rest.find(|c: char| !(c.is_ascii_digit() || c == ';' || c == ':' || c == '?')).unwrap_or(rest.len());
        match rest[params..].chars().next() {
            Some('m') => rest = &rest[params + 1..],
            Some(c) if params > 0 && ('@'..='~').contains(&c) => rest = &rest[params + c.len_utf8()..],
            _ => {}
        }
    }
    out.push_str(rest);
    crate::input::strip_terminal_sequences(&out)
}

pub(crate) struct Shared {
    pub(crate) state: Mutex<ComposerState>,
    pub(crate) commands: Vec<SlashEntry>,
    pub(crate) files: Mutex<Vec<String>>,
    pub(crate) color: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum MenuKind {
    Slash,
    /// Subcommands of a typed command (`/mission pa`).
    Argument,
    File,
}

#[derive(Clone, Debug)]
pub(crate) struct MenuItem {
    pub(crate) label: String,
    pub(crate) description: String,
    /// Text that replaces the token when the item is chosen.
    pub(crate) replacement: String,
    /// Enter runs it (a command that needs no argument).
    pub(crate) runs: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct Menu {
    pub(crate) kind: MenuKind,
    pub(crate) key: String,
    pub(crate) items: Vec<MenuItem>,
}

impl Shared {
    /// The live menu for this input, if one should be shown.
    pub(crate) fn menu(&self, line: &str, pos: usize) -> Option<Menu> {
        let pos = pos.min(line.len());
        if !line.is_char_boundary(pos) {
            return None;
        }
        let before = &line[..pos];
        if let Some(menu) = slash_menu(&self.commands, line) {
            return Some(menu);
        }
        if let Some((at, query)) = at_token(before) {
            let files = self.files.lock().unwrap();
            if files.iter().any(|path| path == query) {
                return None;
            }
            // A directory continues completing inside it; a file ends the
            // mention with a space.
            let items: Vec<MenuItem> = filter_files(&files, query)
                .into_iter()
                .map(|path| MenuItem {
                    replacement: if path.ends_with('/') { format!("@{path}") } else { format!("@{path} ") },
                    label: path,
                    description: String::new(),
                    runs: false,
                })
                .collect();
            return Some(Menu {
                kind: MenuKind::File,
                key: before[at..].to_string(),
                items,
            });
        }
        None
    }

    /// The menu only if it is visible (not dismissed with Esc, has items).
    fn open_menu(&self, line: &str, pos: usize) -> Option<Menu> {
        if self.state.lock().unwrap().history_line.as_deref() == Some(line) {
            return None;
        }
        let menu = self.menu(line, pos);
        self.state.lock().unwrap().nav.visible(menu)
    }

    /// An `@query` that matches nothing (and was not dismissed with Esc).
    fn no_matching_files(&self, line: &str, pos: usize) -> bool {
        if self.state.lock().unwrap().history_line.as_deref() == Some(line) {
            return false;
        }
        match self.menu(line, pos) {
            Some(menu) if menu.kind == MenuKind::File && menu.items.is_empty() => {
                !self.state.lock().unwrap().nav.is_dismissed(&menu)
            }
            _ => false,
        }
    }

    fn selected_index(&self, menu: &Menu) -> usize {
        self.state.lock().unwrap().nav.selected(menu)
    }
}

// ── Rendering ───────────────────────────────────────────────────────────────

pub(crate) fn rule(width: usize, hex: &str, color: bool) -> String {
    theme::paint_hex(hex, &"─".repeat(width), color)
}

fn input_tint(line: &str) -> Option<&'static str> {
    if line.starts_with('!') {
        Some(theme::MODE_SHELL)
    } else if line.starts_with('#') {
        Some(theme::MODE_MEMORY)
    } else {
        None
    }
}

/// The prompt rustyline lays out: just the chevron. The top rule lives on
/// the row above and is repainted by [`composer_prompt`] with cursor moves, so
/// the prompt's geometry never depends on the terminal width (resizes and
/// Ctrl+R's own prompt keep the frame intact).
pub(crate) const RAW_PROMPT: &str = "❯ ";

/// Redraw the top rule on the row above the prompt, then return to the prompt
/// row. After the terminal narrows, it re-wraps the previous wider rule into
/// several rows: the `fragments` rows above the last one are deleted (not
/// blanked), pulling the prompt up with them, so resizes never leave a
/// growing gap above the composer. The cursor ends on the prompt row.
fn top_rule(width: usize, hex: &str, color: bool, fragments: usize) -> String {
    let mut out = String::new();
    if fragments > 0 {
        out.push_str(&format!("\x1b[{}A\r\x1b[{fragments}M", fragments + 1));
    } else {
        out.push_str("\x1b[A");
    }
    out.push_str(&format!("\r\x1b[2K{}\x1b[B\r", rule(width, hex, color)));
    out
}

/// Rows a rule of `drawn` columns spills into above the last one at `cols`.
pub(crate) fn rule_fragments(drawn: usize, cols: usize) -> usize {
    drawn.div_ceil(cols.max(1)).saturating_sub(1)
}

/// The prompt as drawn: top rule (on the row above) and chevron.
pub(crate) fn composer_prompt(width: usize, line: &str, color: bool, fragments: usize) -> String {
    let tint = input_tint(line);
    let text = format!(
        "{}{} ",
        top_rule(width, tint.unwrap_or(theme::SUBTLE), color, fragments),
        theme::paint_bold(tint.unwrap_or(theme::BRAND), glyph_pointer(), color)
    );
    theme::paint_prompt_canvas(text, color)
}

/// rustyline's reverse-search prompt (`(reverse-i-search)`q': `) restyled in
/// exactly the same number of columns, under the composer's top rule.
pub(crate) fn search_prompt(raw: &str, width: usize, color: bool, fragments: usize) -> Option<String> {
    let (failed, rest) = if let Some(rest) = raw.strip_prefix("(failed reverse-i-search)`") {
        (true, rest)
    } else if let Some(rest) = raw.strip_prefix("(failed i-search)`") {
        (true, rest)
    } else if let Some(rest) = raw.strip_prefix("(reverse-i-search)`") {
        (false, rest)
    } else if let Some(rest) = raw.strip_prefix("(i-search)`") {
        (false, rest)
    } else {
        return None;
    };
    let query = rest.strip_suffix("': ")?;
    let total = theme::str_width(raw);
    let qw = theme::str_width(query);
    let labels: &[&str] = if failed {
        &["no matching prompt: ", "no match: ", ""]
    } else {
        &["search history: ", "search: ", ""]
    };
    let label = labels
        .iter()
        .find(|label| 2 + theme::str_width(label) + qw + 2 <= total)
        .copied()
        .unwrap_or("");
    let used = 2 + theme::str_width(label) + qw;
    let pad = total.saturating_sub(used);
    let mut text = top_rule(width, theme::SUBTLE, color, fragments);
    text.push_str(&theme::paint_bold(theme::BRAND, glyph_pointer(), color));
    text.push(' ');
    text.push_str(&theme::paint_hex(theme::MUTED, label, color));
    text.push_str(&theme::paint_bold(if failed { theme::ERROR } else { theme::TEXT }, query, color));
    if pad >= 2 {
        text.push_str(&" ".repeat(pad - 2));
        text.push_str(&theme::paint_hex(theme::SUBTLE, "› ", color));
    } else {
        text.push_str(&" ".repeat(pad));
    }
    Some(theme::paint_prompt_canvas(text, color))
}

fn glyph_pointer() -> &'static str {
    theme::glyph::POINTER
}

pub(crate) fn mode_indicator(mode: PermissionMode, compact: bool) -> Option<(String, &'static str)> {
    let suffix = if compact { "" } else { " (shift+tab to cycle)" };
    match mode {
        PermissionMode::Default => None,
        PermissionMode::AcceptEdits => {
            Some((format!("⏵⏵ accept edits on{suffix}"), theme::MODE_ACCEPT))
        }
        PermissionMode::Plan => Some((format!("⏸ plan mode on{suffix}"), theme::MODE_PLAN)),
        PermissionMode::BypassPermissions => {
            Some((format!("⏵⏵ bypass permissions on{suffix}"), theme::MODE_BYPASS))
        }
        PermissionMode::DontAsk => Some((format!("⏵⏵ don't ask on{suffix}"), theme::MUTED)),
    }
}

pub(crate) fn footer(state: &ComposerState, line: &str, color: bool) -> String {
    let width = state.width;
    let left = if state.exit_armed {
        theme::paint_hex(theme::MUTED, "Press ctrl+c again to exit", color)
    } else if state.esc_armed && !line.is_empty() {
        theme::paint_hex(theme::MUTED, "Press esc again to clear", color)
    } else if state.searching {
        theme::key_hints(&[("enter", "to run"), ("tab", "to edit"), ("esc", "to cancel")], color)
    } else if line.starts_with('!') {
        // A state, not an instruction: the user is already in shell mode.
        format!(
            "{}{}",
            theme::paint_hex(theme::MODE_SHELL, "shell mode", color),
            theme::paint_hex(theme::MUTED, " · enter to run", color)
        )
    } else if line.starts_with('#') {
        format!(
            "{}{}",
            theme::paint_hex(theme::MODE_MEMORY, "memory mode", color),
            theme::paint_hex(theme::MUTED, " · enter to remember", color)
        )
    } else if state.nothing_needs_you && line.is_empty() {
        theme::paint_hex(theme::MUTED, "Nothing needs you", color)
    } else if let Some(text) = line.is_empty().then(attention_footer).flatten() {
        // `1 needs you · ctrl+g to go · 2 running · ↓ to view`, the count
        // in LAVENDER.
        let (count, rest) = text.split_once(" · ").unwrap_or((&text, ""));
        format!("{}{}", theme::paint_hex(theme::LAVENDER, count, color), theme::paint_hex(theme::MUTED, &format!(" · {rest}"), color))
    } else if line.is_empty() {
        match crate::panel::running_agents() {
            0 => theme::paint_hex(theme::MUTED, "? for shortcuts", color),
            1 => theme::paint_hex(theme::MUTED, "1 agent running · ↓ to view", color),
            n => theme::paint_hex(theme::MUTED, &format!("{n} agents running · ↓ to view"), color),
        }
    } else if line.contains('\n') {
        theme::paint_hex(theme::MUTED, "enter to send · \\⏎ for newline", color)
    } else {
        String::new()
    };
    let left = format!("  {left}");
    let build_right = |compact: bool| {
        let mut parts: Vec<String> = Vec::new();
        if let Some((text, hex)) = mode_indicator(state.mode, compact) {
            parts.push(theme::paint_hex(hex, &text, color));
        }
        if let Some((text, hex)) = &state.context_note {
            parts.push(theme::paint_hex(hex, text, color));
        }
        let sep = theme::paint_hex(theme::SUBTLE, " · ", color);
        parts.join(&sep)
    };
    let right = build_right(false);
    let lw = theme::visible_width(&left);
    let rw = theme::visible_width(&right);
    if rw > 0 && lw + rw + 2 > width {
        let compact = build_right(true);
        if lw + theme::visible_width(&compact) + 2 <= width {
            return footer_layout(&left, &compact, width);
        }
        if theme::visible_width(&right) + 2 <= width {
            return footer_layout(&left, &right, width);
        }
        return footer_layout(&left, &compact, width);
    }
    footer_layout(&left, &right, width)
}

pub(crate) fn shortcuts_panel(width: usize, color: bool) -> Vec<String> {
    let mut left = vec![
        ("/", "for commands"),
        ("@", "for file paths"),
        ("!", "for shell mode"),
        ("#", "to remember"),
        ("\\⏎ or ctrl+j", "for newline"),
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
        ("/copy", "to copy an answer"),
        ("↓", "for running agents"),
    ];
    if crate::dictate::settings().on {
        left.push(("ctrl+t", "to talk"));
        right.push(("/voice settings", "for voice"));
    }
    let cell = |(key, action): &(&str, &str)| {
        format!(
            "{} {}",
            theme::paint_hex(theme::TEXT, key, color),
            theme::paint_hex(theme::MUTED, action, color)
        )
    };
    let col_w = 26usize;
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

pub(crate) fn render_menu(menu: &Menu, selected: usize, width: usize, color: bool) -> Vec<String> {
    let mut out = Vec::new();
    let total = menu.items.len();
    let start = if selected >= MENU_ROWS { selected + 1 - MENU_ROWS } else { 0 };
    let end = (start + MENU_ROWS).min(total);
    let name_w = menu.items[start..end]
        .iter()
        .map(|item| theme::str_width(&item.label))
        .max()
        .unwrap_or(0)
        .clamp(8, 22);
    for (index, item) in menu.items[start..end].iter().enumerate() {
        let is_sel = start + index == selected;
        // `›`, not the prompt's `❯`, so the selection never reads as a
        // second prompt right under `❯ /`.
        let pointer = if is_sel {
            theme::paint_bold(theme::BRAND, "›", color)
        } else {
            " ".to_string()
        };
        let label = theme::truncate_visible(&item.label, name_w.max(width / 2));
        let name = if is_sel {
            theme::paint_bold(theme::BRAND, &label, color)
        } else {
            theme::paint_hex(theme::TEXT, &label, color)
        };
        let mut row = format!("{pointer} {}", theme::pad_visible(&name, name_w));
        if !item.description.is_empty() {
            let used = 2 + name_w + 2;
            if width > used + 8 {
                let desc = theme::truncate_visible(&item.description, width - used);
                row.push_str("  ");
                row.push_str(&theme::paint_hex(
                    if is_sel { theme::TEXT } else { theme::MUTED },
                    &desc,
                    color,
                ));
            }
        }
        out.push(row);
    }
    let position = (total > end - start).then(|| format!("{} of {}", selected + 1, total));
    out.push(menu_footer(&menu.kind, position.as_deref(), width, color));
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

/// The text rendered after the input: placeholder, bottom rule, and the
/// footer, menu, or shortcuts panel below it.
pub(crate) fn compose_hint(shared: &Shared, line: &str, pos: usize, color: bool) -> String {
    {
        let mut state = shared.state.lock().unwrap();
        if state.pending_history {
            state.pending_history = false;
            state.history_line = Some(line.to_string());
        } else if state.history_line.as_deref() != Some(line) {
            state.history_line = None;
        }
    }
    let menu = shared.open_menu(line, pos);
    let selected = menu.as_ref().map(|m| shared.selected_index(m)).unwrap_or(0);
    let no_files = menu.is_none() && shared.no_matching_files(line, pos);
    let mut state = shared.state.lock().unwrap();
    if !line.is_empty() {
        state.show_shortcuts = false;
        state.exit_armed = false;
    }
    state.nav.follow(line, menu.as_ref());
    state.doubts.follow(line);
    if state.last_line != line {
        state.esc_armed = false;
    }
    state.last_line = line.to_string();
    state.last_pos = pos;
    // Follow resizes: rustyline repaints on SIGWINCH and asks for a new hint.
    state.width = composer_width();
    let width = state.width;
    let mut out = String::new();
    // A line that ends exactly at the right edge leaves the terminal in its
    // pending-wrap state while rustyline already counts the next row. One
    // space moves both to the same place before the `\n` below.
    if ends_at_edge(&format!("{RAW_PROMPT}{line}"), real_cols()) {
        out.push(' ');
    }
    if line.is_empty() && !state.show_shortcuts && !state.searching && !state.placeholder.is_empty() {
        let room = width.saturating_sub(3);
        let text = match &state.placeholder_short {
            Some(short) if theme::str_width(&state.placeholder) > room => short,
            _ => &state.placeholder,
        };
        out.push_str(&theme::paint_hex(theme::MUTED, &theme::truncate_visible(text, room), color));
    }
    let tint = input_tint(line).unwrap_or(theme::SUBTLE);
    out.push('\n');
    out.push_str(&rule(width, tint, color));
    let below: Vec<String> = if let Some(menu) = &menu {
        render_menu(menu, selected, width, color)
    } else if no_files {
        vec![format!("  {}", theme::paint_hex(theme::MUTED, "No matching files", color))]
    } else if state.show_shortcuts {
        shortcuts_panel(width, color)
    } else if let Some(usage) = slash_usage(&shared.commands, line, width, color) {
        vec![usage]
    } else if let Some(guess) = unknown_command(&shared.commands, line) {
        vec![no_command_row(guess.as_deref(), width, color)]
    } else if let Some(rows) = after_voice(&state, line, color) {
        rows
    } else {
        vec![footer(&state, line, color)]
    };
    state.footer_row = match below.as_slice() {
        [row] if line.is_empty() && menu.is_none() && !state.show_shortcuts && *row == footer(&state, line, color) => row.clone(),
        _ => String::new(),
    };
    for row in below {
        out.push('\n');
        out.push_str(&theme::truncate_visible(&row, width));
    }
    // Nothing belongs below the footer: wipe what a resize re-wrapped there.
    out.push_str("\x1b[J");
    let below = layout_end_row(&format!("{RAW_PROMPT}{line}"), real_cols()) + out.matches('\n').count();
    state.drawn_below = state.drawn_below.max(below);
    let out = theme::paint_prompt_canvas(out, color);
    state.last_hint = out.clone();
    out
}

/// What a dictation left to say, in place of the footer.
fn after_voice(state: &ComposerState, line: &str, color: bool) -> Option<Vec<String>> {
    if state.exit_armed || state.esc_armed || state.searching {
        return None;
    }
    let mode = mode_indicator(state.mode, false).map(|(text, hex)| theme::paint_hex(hex, &text, color));
    crate::dictate::status::after_rows(line, &state.doubts, mode.as_deref(), state.width, color)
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

/// [`unknown_command`] for the live-turn composer. Nothing is unknown
/// before the commands are published.
pub(crate) fn turn_unknown_command(line: &str) -> Option<Option<String>> {
    let commands = COMMANDS.lock().unwrap();
    if commands.is_empty() {
        return None;
    }
    unknown_command(&commands, line)
}

/// For `/xyz` that matches no command at all: `Some(suggestion)`.
fn unknown_command(entries: &[SlashEntry], line: &str) -> Option<Option<String>> {
    let query = line.strip_prefix('/')?;
    if query.is_empty() || line.chars().any(char::is_whitespace) || !filter_commands(entries, query).is_empty() {
        return None;
    }
    Some(suggest_command(query, entries))
}

/// `/model [id]  List models or switch model` once a known command is followed
/// by a space.
fn slash_usage(entries: &[SlashEntry], line: &str, width: usize, color: bool) -> Option<String> {
    let rest = line.strip_prefix('/')?;
    let (name, args) = rest.split_once(char::is_whitespace)?;
    let entry = entries
        .iter()
        .find(|entry| entry.command_plain().eq_ignore_ascii_case(name))?;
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

// ── rustyline helper ────────────────────────────────────────────────────────

/// Hint whose text is never inserted by Right/End (rustyline's CompleteHint).
pub(crate) struct ComposerHint(String);

impl Hint for ComposerHint {
    fn display(&self) -> &str {
        &self.0
    }
    fn completion(&self) -> Option<&str> {
        None
    }
}

pub(crate) struct MecchaHelper {
    pub(crate) shared: Arc<Shared>,
    color: bool,
}

impl MecchaHelper {
    pub(crate) fn new(agent: &Agent, color: bool) -> Self {
        Self {
            shared: Arc::new(Shared {
                state: Mutex::new(ComposerState::default()),
                commands: {
                    let entries = all_slash_entries(agent);
                    publish_commands(&entries);
                    entries
                },
                files: Mutex::new(collect_project_files(&agent.runtime.cwd)),
                color,
            }),
            color,
        }
    }
}

impl Completer for MecchaHelper {
    type Candidate = Pair;
}

impl Hinter for MecchaHelper {
    type Hint = ComposerHint;

    fn hint(&self, line: &str, pos: usize, _ctx: &Context<'_>) -> Option<ComposerHint> {
        Some(ComposerHint(compose_hint(&self.shared, line, pos, self.color)))
    }
}

impl Highlighter for MecchaHelper {
    fn highlight<'l>(&self, line: &'l str, _pos: usize) -> Cow<'l, str> {
        // Words to check are marked in any theme, and without colour.
        let marks = {
            let mut state = self.shared.state.lock().unwrap();
            state.doubts.follow(line);
            crate::dictate::words::marks(&state.doubts)
        };
        if !marks.is_empty() {
            let plain = |text: &str| if self.color { highlight_chips(&highlight_mentions(text)) } else { text.to_string() };
            return Cow::Owned(theme::paint_prompt_canvas(crate::dictate::words::paint(line, 0, &marks, self.color, &plain), self.color));
        }
        if !self.color {
            return Cow::Borrowed(line);
        }
        let rendered = if line.starts_with('!') {
            theme::paint_hex(theme::MODE_SHELL, line, true)
        } else if line.starts_with('#') {
            theme::paint_hex(theme::MODE_MEMORY, line, true)
        } else if line.starts_with('/') {
            match line.split_once(' ') {
                Some((head, tail)) => format!(
                    "{} {}",
                    theme::paint_bold(theme::BRAND, head, true),
                    highlight_mentions(tail)
                ),
                None => theme::paint_bold(theme::BRAND, line, true),
            }
        } else {
            highlight_chips(&highlight_mentions(line))
        };
        Cow::Owned(theme::paint_prompt_canvas(rendered, true))
    }

    fn highlight_prompt<'b, 's: 'b, 'p: 'b>(
        &'s self,
        prompt: &'p str,
        default: bool,
    ) -> Cow<'b, str> {
        let mut state = self.shared.state.lock().unwrap();
        let fragments = rule_fragments(state.rule_drawn, real_cols());
        let text = if default && prompt == RAW_PROMPT {
            composer_prompt(state.width, &state.last_line, self.color, fragments)
        } else {
            match search_prompt(prompt, state.width, self.color, fragments) {
                Some(text) => text,
                None => return Cow::Borrowed(prompt),
            }
        };
        state.rule_drawn = state.width;
        Cow::Owned(text)
    }

    fn highlight_hint<'h>(&self, hint: &'h str) -> Cow<'h, str> {
        Cow::Borrowed(hint)
    }

    fn highlight_char(&self, _line: &str, _pos: usize, _forced: bool) -> bool {
        // A full refresh on every cursor move would redraw without the hint
        // (rustyline passes no hint there), hiding the footer.
        false
    }
}

/// Mute `[Pasted text #N …]` chips so they read as placeholders.
fn highlight_chips(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("[Pasted text #") {
        let Some(len) = rest[start..].find(']') else {
            break;
        };
        out.push_str(&rest[..start]);
        out.push_str(&theme::paint_hex(theme::MUTED, &rest[start..start + len + 1], true));
        rest = &rest[start + len + 1..];
    }
    out.push_str(rest);
    out
}

/// Tint `@path` mentions.
pub(crate) fn highlight_mentions(text: &str) -> String {
    if !text.contains('@') {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len() + 16);
    let mut word = String::new();
    let flush = |word: &mut String, out: &mut String| {
        if word.starts_with('@') && word.len() > 1 {
            out.push_str(&theme::paint_hex(theme::LAVENDER, word, true));
        } else {
            out.push_str(word);
        }
        word.clear();
    };
    for ch in text.chars() {
        if ch.is_whitespace() {
            flush(&mut word, &mut out);
            out.push(ch);
        } else {
            word.push(ch);
        }
    }
    flush(&mut word, &mut out);
    out
}

impl Validator for MecchaHelper {}
impl Helper for MecchaHelper {}

// ── Key handlers ────────────────────────────────────────────────────────────

#[derive(Clone, Copy)]
enum Key {
    ShiftTab,
    CtrlC,
    Esc,
    Up,
    Down,
    Tab,
    Enter,
    Question,
    CtrlL,
    CtrlO,
    CtrlR,
    CtrlZ,
    CtrlG,
    CtrlT,
    CtrlY,
    Backspace,
    PasteStart,
    PasteEnd,
    /// Every key without its own binding: collects bracketed-paste text and
    /// notices when Ctrl+R search ends.
    Other,
}

struct KeyHandler {
    key: Key,
    shared: Arc<Shared>,
}

/// A key while Tab rests on a doubtful word: text replaces the word,
/// Backspace removes it, anything else leaves it alone.
fn replace_doubt(shared: &Shared, evt: &Event, line: &str, pos: usize) -> Option<Cmd> {
    let mut state = shared.state.lock().unwrap();
    let range = state.doubts.picked()?;
    let typed = match evt.get(0)? {
        KeyEvent(KeyCode::Char(c), Modifiers::NONE | Modifiers::SHIFT) => c.to_string(),
        KeyEvent(KeyCode::Backspace, _) | KeyEvent(KeyCode::Delete, _) => String::new(),
        KeyEvent(KeyCode::Tab, _) => return None,
        _ => {
            state.doubts.unpick();
            return None;
        }
    };
    state.doubts.unpick();
    if range.end != pos || range.end > line.len() {
        return None;
    }
    let at = range.start + typed.len();
    state.saved_input = Some((format!("{}{typed}{}", &line[..range.start], &line[range.end..]), at));
    state.action = Some(ComposerAction::Reenter);
    Some(Cmd::AcceptLine)
}

/// The text a key stands for inside a bracketed paste. Escape sequences
/// in the pasted text come back as they began (`ESC x`, or a marker for
/// one rustyline cut short), so [`clean_paste`] can remove them whole.
fn paste_text(evt: &Event) -> Option<String> {
    let KeyEvent(code, mods) = evt.get(0)?.clone();
    match code {
        KeyCode::Char(c) if mods == Modifiers::NONE || mods == Modifiers::SHIFT => Some(c.to_string()),
        KeyCode::Char(c) if mods == Modifiers::ALT => Some(format!("\x1b{c}")),
        KeyCode::Char('G') if mods == Modifiers::CTRL => Some("\x07".to_string()),
        KeyCode::Char('J') | KeyCode::Char('M') if mods == Modifiers::CTRL => Some("\n".to_string()),
        KeyCode::Enter => Some("\n".to_string()),
        KeyCode::Tab => Some("\t".to_string()),
        KeyCode::UnknownEscSeq => Some(SEQ_MARK.to_string()),
        _ => None,
    }
}

impl ConditionalEventHandler for KeyHandler {
    fn handle(
        &self,
        evt: &Event,
        _n: RepeatCount,
        _positive: bool,
        ctx: &EventContext,
    ) -> Option<Cmd> {
        let line = ctx.line();
        let pos = ctx.pos();
        let shared = &self.shared;
        // Coming back (focus regained, or the first key after a long idle
        // stretch) while long-running work changed: the catch-up.
        let returning = crate::presence::idle() >= crate::presence::away_after();
        let focus_in = matches!(evt.get(0), Some(KeyEvent(KeyCode::UnknownEscSeq, _))) && FOCUS_RETURNED.swap(false, std::sync::atomic::Ordering::SeqCst);
        if !matches!(evt.get(0), None | Some(KeyEvent(KeyCode::UnknownEscSeq, _))) {
            crate::presence::note_key();
        }
        if (focus_in || (returning && matches!(self.key, Key::Other))) && shared.state.lock().unwrap().paste.is_none() && crate::catchup::due_now() {
            // Came back with a key: the block would cut into what they
            // type (keys read ahead would be lost, a ctrl+d eaten), so one
            // line above the composer says what changed and the key goes
            // on. Focus-in is no key at all: the block.
            if !focus_in {
                if let Some((rows, away)) = crate::catchup::take_ready() {
                    paint_line_above_composer(shared, &crate::catchup::one_line(&rows, away));
                }
            } else {
                shared.state.lock().unwrap().saved_input = Some((line.to_string(), pos));
                shared.state.lock().unwrap().action = Some(ComposerAction::CatchUp);
                return Some(Cmd::Interrupt);
            }
        }
        // Inside a bracketed paste every key is text: collect it, show nothing
        // until the paste ends (a huge paste never floods the screen).
        {
            let mut state = shared.state.lock().unwrap();
            if let Some(paste) = state.paste.as_mut() {
                if matches!(self.key, Key::PasteEnd) {
                    let text = state.paste.take().unwrap_or_default();
                    return Some(finish_paste(text));
                }
                if let Some(text) = paste_text(evt) {
                    paste.push_str(&text);
                }
                return Some(Cmd::Noop);
            }
            if state.searching {
                match self.key {
                    // Typing, deleting, and Ctrl+R itself keep searching.
                    Key::Other => {
                        let keeps = matches!(
                            evt.get(0),
                            Some(KeyEvent(KeyCode::Char(_), Modifiers::NONE))
                                | Some(KeyEvent(KeyCode::Char(_), Modifiers::SHIFT))
                                | Some(KeyEvent(KeyCode::Backspace, _))
                        ) || evt.get(0) == Some(&KeyEvent::ctrl('S'));
                        if !keeps {
                            state.searching = false;
                        }
                        return None;
                    }
                    Key::Backspace | Key::Question | Key::CtrlR => {}
                    Key::Esc | Key::CtrlC | Key::CtrlG => {
                        state.searching = false;
                        return Some(Cmd::Abort);
                    }
                    Key::Enter => {
                        state.searching = false;
                        return Some(Cmd::AcceptLine);
                    }
                    Key::Tab => {
                        state.searching = false;
                        return Some(Cmd::Move(Movement::EndOfLine));
                    }
                    _ => {
                        state.searching = false;
                        return Some(Cmd::Move(Movement::EndOfLine));
                    }
                }
            }
        }
        if let Some(cmd) = swallow_sequence_tail(shared, evt) {
            return Some(cmd);
        }
        if let Some(cmd) = replace_doubt(shared, evt, line, pos) {
            return Some(cmd);
        }
        match self.key {
            Key::Other => {
                // Something newer to paste back than a dictation's words.
                if matches!(evt.get(0), Some(KeyEvent(KeyCode::Char('W' | 'U' | 'K'), Modifiers::CTRL))) {
                    crate::dictate::forget_cut();
                }
                None
            }
            Key::CtrlY => crate::dictate::cut_words(&line[..pos], &line[pos..]).map(|text| Cmd::Insert(1, text)),
            Key::CtrlT => {
                if !crate::dictate::settings().on {
                    return None;
                }
                if !crate::dictate::may_start(std::time::Instant::now()) {
                    return Some(Cmd::Noop);
                }
                let mut state = shared.state.lock().unwrap();
                state.action = Some(ComposerAction::Voice);
                state.saved_input = Some((line.to_string(), pos));
                Some(Cmd::Interrupt)
            }
            Key::PasteStart => {
                shared.state.lock().unwrap().paste = Some(String::new());
                Some(Cmd::Noop)
            }
            Key::PasteEnd => Some(Cmd::Noop),
            Key::ShiftTab => {
                let mut state = shared.state.lock().unwrap();
                state.mode = next_mode(state.mode, state.bypass_allowed);
                state.exit_armed = false;
                Some(Cmd::Repaint)
            }
            Key::CtrlC => {
                let mut state = shared.state.lock().unwrap();
                state.esc_armed = false;
                if !line.is_empty() {
                    state.exit_armed = false;
                    crate::dictate::forget_cut();
                    return Some(Cmd::Kill(Movement::WholeBuffer));
                }
                if state.exit_armed {
                    return Some(Cmd::EndOfFile);
                }
                state.exit_armed = true;
                state.show_shortcuts = false;
                arm_expiry(shared, &mut state);
                Some(Cmd::Repaint)
            }
            Key::Esc => {
                if let Some(menu) = shared.open_menu(line, pos) {
                    shared.state.lock().unwrap().nav.dismiss(&menu);
                    return Some(Cmd::Repaint);
                }
                let mut state = shared.state.lock().unwrap();
                if state.show_shortcuts || state.exit_armed {
                    state.show_shortcuts = false;
                    state.exit_armed = false;
                    return Some(Cmd::Repaint);
                }
                if line.is_empty() {
                    return Some(Cmd::Noop);
                }
                if state.esc_armed {
                    // Second Esc: clear, but keep the draft one ↑ away.
                    state.esc_armed = false;
                    state.saved_input = Some((line.to_string(), 0));
                    state.action = Some(ComposerAction::ClearDraft);
                    return Some(Cmd::Interrupt);
                }
                state.esc_armed = true;
                arm_expiry(shared, &mut state);
                Some(Cmd::Repaint)
            }
            Key::Up | Key::Down => {
                // ↓ on an empty composer opens the agents still running in
                // the background (the footer says so).
                if matches!(self.key, Key::Down) && line.is_empty() && (crate::panel::running_agents() > 0 || crate::attention::summary_now(&[]).asleep > 0) {
                    let mut state = shared.state.lock().unwrap();
                    state.action = Some(ComposerAction::Agents);
                    state.saved_input = Some((String::new(), 0));
                    return Some(Cmd::Interrupt);
                }
                let Some(menu) = shared.open_menu(line, pos) else {
                    shared.state.lock().unwrap().pending_history = true;
                    return None;
                };
                shared.state.lock().unwrap().nav.step(&menu, matches!(self.key, Key::Up));
                Some(Cmd::Repaint)
            }
            Key::Tab => {
                let Some(menu) = shared.open_menu(line, pos) else {
                    // `/hepl` + Tab takes the suggestion.
                    if let Some(Some(guess)) = unknown_command(&shared.commands, line) {
                        let text = format!("{guess} ");
                        let mut state = shared.state.lock().unwrap();
                        state.saved_input = Some((text.clone(), text.len()));
                        state.action = Some(ComposerAction::Reenter);
                        return Some(Cmd::AcceptLine);
                    }
                    let mut state = shared.state.lock().unwrap();
                    if let Some(at) = state.doubts.pick_next(line, pos) {
                        state.saved_input = Some((line.to_string(), at));
                        state.action = Some(ComposerAction::Reenter);
                        return Some(Cmd::AcceptLine);
                    }
                    return Some(Cmd::Noop);
                };
                Some(complete_cmd(shared, line, pos, &menu, shared.selected_index(&menu)))
            }
            Key::Enter => {
                if pos > 0 && line[..pos].ends_with('\\') {
                    let mut state = shared.state.lock().unwrap();
                    state.saved_input = Some((
                        format!("{}\n{}", &line[..pos - 1], &line[pos..]),
                        pos,
                    ));
                    state.action = Some(ComposerAction::Reenter);
                    return Some(Cmd::AcceptLine);
                }
                // An unknown `/command` stays in the composer (the footer
                // already says so) instead of vanishing into an error.
                if unknown_command(&shared.commands, line).is_some() {
                    return Some(Cmd::Noop);
                }
                let menu = shared.open_menu(line, pos)?;
                let selected = shared.selected_index(&menu);
                if menu.kind == MenuKind::File {
                    return Some(complete_cmd(shared, line, pos, &menu, selected));
                }
                match menu_enter(line, &menu, selected) {
                    Some(text) => {
                        if text != line {
                            shared.state.lock().unwrap().accept_override = Some(text);
                        }
                        Some(Cmd::AcceptLine)
                    }
                    None => Some(complete_cmd(shared, line, pos, &menu, selected)),
                }
            }
            Key::Backspace => {
                // One Backspace removes a whole paste chip. (A counted Kill
                // would be reset to one char by rustyline's repeat logic.)
                let len = crate::input::chip_before(line, pos)?;
                let start = pos - len;
                let mut state = shared.state.lock().unwrap();
                state.saved_input = Some((format!("{}{}", &line[..start], &line[pos..]), start));
                state.action = Some(ComposerAction::Reenter);
                Some(Cmd::AcceptLine)
            }
            Key::Question => {
                if !line.is_empty() {
                    return None;
                }
                let mut state = shared.state.lock().unwrap();
                state.show_shortcuts = !state.show_shortcuts;
                state.exit_armed = false;
                Some(Cmd::Repaint)
            }
            Key::CtrlR => {
                let mut state = shared.state.lock().unwrap();
                if state.history_len == 0 {
                    return Some(Cmd::Noop);
                }
                state.searching = true;
                state.show_shortcuts = false;
                state.exit_armed = false;
                state.esc_armed = false;
                Some(Cmd::ReverseSearchHistory)
            }
            Key::CtrlG => {
                let mut state = shared.state.lock().unwrap();
                state.exit_armed = false;
                state.esc_armed = false;
                state.show_shortcuts = false;
                if crate::attention::oldest().is_none() && crate::attention::waiting_decisions().is_empty() {
                    state.nothing_needs_you = true;
                    arm_expiry(shared, &mut state);
                    return Some(Cmd::Repaint);
                }
                state.action = Some(ComposerAction::Attention);
                state.saved_input = Some((line.to_string(), pos));
                Some(Cmd::Interrupt)
            }
            Key::CtrlL | Key::CtrlO | Key::CtrlZ => {
                let mut state = shared.state.lock().unwrap();
                state.action = Some(match self.key {
                    Key::CtrlL => ComposerAction::ClearScreen,
                    Key::CtrlO => ComposerAction::Transcript,
                    _ => ComposerAction::Suspend,
                });
                state.saved_input = Some((line.to_string(), pos));
                Some(Cmd::Interrupt)
            }
        }
    }
}

/// The last escape sequence rustyline could not parse, after `ESC [`.
static UNKNOWN_SEQ: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// rustyline turns an escape sequence it does not know into a bare
/// `UnknownEscSeq` key, naming the bytes only in its debug log. Shift+Enter
/// reported as `CSI 13;2u` is such a sequence, so the composer listens to
/// that log (and only to it) to tell what was pressed.
struct UnknownSeqLog;

impl log::Log for UnknownSeqLog {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        metadata.target() == "rustyline" && metadata.level() <= log::Level::Debug
    }

    fn log(&self, record: &log::Record) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let text = record.args().to_string();
        if let Some(seq) = text.strip_prefix("unsupported esc sequence: \\E[") {
            // Focus reports (`CSI I` / `CSI O`) while the idle composer reads.
            if let Some(focused) = focus_from_log(seq) {
                crate::presence::set_focused(focused);
                if focused {
                    FOCUS_RETURNED.store(true, std::sync::atomic::Ordering::SeqCst);
                }
                return;
            }
            *UNKNOWN_SEQ.lock().unwrap_or_else(|p| p.into_inner()) = Some(seq.to_string());
        }
    }

    fn flush(&self) {}
}

/// A focus-in report arrived; the key handler sees it next (as the
/// `UnknownEscSeq` key rustyline makes of it).
static FOCUS_RETURNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// rustyline names a focus report `'I'` or `'O'` (a debug-printed char).
fn focus_from_log(seq: &str) -> Option<bool> {
    match seq.trim_matches('\'') {
        "I" => Some(true),
        "O" => Some(false),
        _ => None,
    }
}

/// The idle footer's attention text, when something needs the user.
fn attention_footer() -> Option<String> {
    let items = crate::attention::items();
    crate::attention::footer_text(&crate::attention::summary_now(&items))
}

/// Listen for the sequences rustyline gives up on (see [`UnknownSeqLog`]).
/// Nothing else in Meccha logs through `log`, so this is the only logger.
fn listen_for_unknown_sequences() {
    static LOGGER: UnknownSeqLog = UnknownSeqLog;
    if log::set_logger(&LOGGER).is_ok() {
        log::set_max_level(log::LevelFilter::Debug);
    }
}

/// Swallow what is left of an escape sequence rustyline could not parse,
/// so it never lands in the draft as text (`13~`, `9u`). The leftover is
/// parameter bytes then one final byte, arriving within milliseconds of the
/// sequence's start; nobody types that fast.
fn swallow_sequence_tail(shared: &Shared, evt: &Event) -> Option<Cmd> {
    const BURST: std::time::Duration = std::time::Duration::from_millis(15);
    let key = evt.get(0)?;
    let mut state = shared.state.lock().unwrap();
    if *key == KeyEvent(KeyCode::UnknownEscSeq, Modifiers::NONE) {
        // A sequence rustyline read whole (`CSI 13;2u`, Shift+Enter under
        // the kitty keyboard protocol): a newline, as mid-turn.
        // One it stopped reading early (`CSI 27;2;` of `CSI 27;2;13~`)
        // continues as ordinary keys: start the tail with what it read.
        let read = UNKNOWN_SEQ.lock().unwrap_or_else(|p| p.into_inner()).take().unwrap_or_default();
        if let Some(last) = read.bytes().last().filter(|b| (b'@'..=b'~').contains(b)) {
            let key = crate::input::coded_csi_key(&read[..read.len() - 1], last);
            return Some(if key == crate::input::Key::AltEnter { Cmd::Newline } else { Cmd::Noop });
        }
        let read = if read.bytes().all(|b| b.is_ascii_digit() || b == b';' || b == b':') { read } else { String::new() };
        state.seq_tail = Some((std::time::Instant::now(), read));
        return Some(Cmd::Noop);
    }
    let (since, mut params) = state.seq_tail.take()?;
    if since.elapsed() > BURST {
        return None;
    }
    match key {
        KeyEvent(KeyCode::Char(c), Modifiers::NONE) if c.is_ascii_digit() || matches!(c, ';' | ':') => {
            params.push(*c);
            state.seq_tail = Some((std::time::Instant::now(), params));
            Some(Cmd::Noop)
        }
        KeyEvent(KeyCode::Char(c), Modifiers::NONE | Modifiers::SHIFT) if !params.is_empty() && ('@'..='~').contains(c) => {
            // Shift/Ctrl+Enter under the kitty keyboard protocol or
            // modifyOtherKeys insert a newline, as they do mid-turn.
            match crate::input::coded_csi_key(&params, *c as u8) {
                crate::input::Key::AltEnter => Some(Cmd::Newline),
                _ => Some(Cmd::Noop),
            }
        }
        _ => None,
    }
}

/// How long `Press ctrl+c again to exit` and `Press esc again to clear`
/// stay on the footer.
pub(crate) const ARMED_FOR: std::time::Duration = std::time::Duration::from_millis(1500);

/// Schedule the expiry of the press-again hint that was just armed.
fn arm_expiry(shared: &Arc<Shared>, state: &mut ComposerState) {
    state.armed_gen += 1;
    let generation = state.armed_gen;
    let shared = shared.clone();
    std::thread::spawn(move || {
        std::thread::sleep(ARMED_FOR);
        expire_armed(&shared, generation);
    });
}

/// Disarm and, when the hint is still on screen, repaint the footer row in
/// place. rustyline only redraws on input, so the footer is written directly
/// (one `write()`, cursor saved and restored, like the welcome fox); the
/// row count does not change, so rustyline's layout stays valid.
fn expire_armed(shared: &Shared, generation: u64) {
    let mut state = shared.state.lock().unwrap();
    if state.armed_gen != generation || !(state.exit_armed || state.esc_armed || state.nothing_needs_you) {
        return;
    }
    let nothing = std::mem::take(&mut state.nothing_needs_you);
    state.exit_armed = false;
    state.esc_armed = false;
    if !state.reading || state.searching || state.paste.is_some() {
        return;
    }
    // Only when the footer (not a menu or usage line) shows the hint.
    let shown = strip_ansi(&state.last_hint);
    if !(shown.contains(" again to ") || (nothing && shown.contains("Nothing needs you"))) {
        return;
    }
    let line = state.last_line.clone();
    let row = footer(&state, &line, shared.color);
    let bytes = footer_repaint(&row, &line, state.last_pos, real_cols(), state.width, shared.color);
    write_tty(bytes.as_bytes());
}

/// Bytes that repaint the footer row under a composer showing `line` with
/// the cursor at byte `pos`: the footer is two rows below the input's last
/// row (bottom rule, then footer).
pub(crate) fn footer_repaint(row: &str, line: &str, pos: usize, cols: usize, width: usize, color: bool) -> String {
    let pos = pos.min(line.len());
    let pos = if line.is_char_boundary(pos) { pos } else { line.len() };
    let cursor_row = layout_end_row(&format!("{RAW_PROMPT}{}", &line[..pos]), cols);
    let end_row = layout_end_row(&format!("{RAW_PROMPT}{line}"), cols);
    let down = end_row.saturating_sub(cursor_row) + 2;
    let text = theme::paint_prompt_canvas(theme::truncate_visible(row, width), color);
    format!("\x1b7\x1b[{down}B\r\x1b[2K{text}\x1b[0m\x1b8")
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

/// Watches the background commands that were running when the composer
/// opened. When one ends, its line is written into the blank row above the
/// composer's top rule, in place: the draft, the cursor and rustyline's
/// layout stay as they are, and the line stays in scrollback.
pub(crate) struct BackgroundWatch {
    stop: Arc<std::sync::atomic::AtomicBool>,
    shown: Arc<Mutex<Vec<String>>>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl BackgroundWatch {
    pub(crate) fn start(state: Arc<crate::tools::AppState>, watched: Vec<String>, shared: Arc<Shared>) -> Self {
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let shown = Arc::new(Mutex::new(Vec::new()));
        let handle = (!watched.is_empty() && std::io::stdout().is_terminal()).then(|| {
            let (stop, shown) = (stop.clone(), shown.clone());
            std::thread::spawn(move || {
                let mut ended: Vec<(String, String)> = Vec::new();
                while !stop.load(std::sync::atomic::Ordering::SeqCst) {
                    std::thread::sleep(std::time::Duration::from_millis(200));
                    let fresh: Vec<(String, String)> = {
                        let tasks = state.background.lock().unwrap_or_else(|p| p.into_inner());
                        watched
                            .iter()
                            .filter(|id| !ended.iter().any(|(e, _)| e == *id))
                            .filter_map(|id| tasks.get(id).map(|t| (id.clone(), t.status.lock().unwrap().clone())))
                            .filter(|(_, status)| status != "running")
                            .collect()
                    };
                    if fresh.is_empty() {
                        continue;
                    }
                    ended.extend(fresh);
                    if paint_above_composer(&shared, &ended) {
                        *shown.lock().unwrap() = ended.iter().map(|(id, _)| id.clone()).collect();
                    }
                }
            })
        });
        Self { stop, shown, handle }
    }

    /// Stop watching; returns the ids whose end is already on screen.
    pub(crate) fn finish(mut self) -> Vec<String> {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
        std::mem::take(&mut *self.shown.lock().unwrap())
    }
}

/// Write the line for `ended` into the spacer row above the top rule.
/// False when the composer is busy (a paste, a search) or the row is off
/// screen; the line is printed when the composer next opens instead.
fn paint_above_composer(shared: &Shared, ended: &[(String, String)]) -> bool {
    let state = shared.state.lock().unwrap();
    if !state.reading || state.searching || state.paste.is_some() {
        return false;
    }
    let Some(row) = background_finished_line(ended, state.width, shared.color) else { return true };
    // Away from the terminal: a done-class notification too.
    crate::alerts::background_finished(&crate::viewer::lines::strip_ansi(&row).trim().to_string());
    let cols = real_cols();
    let line = &state.last_line;
    let pos = state.last_pos.min(line.len());
    let pos = if line.is_char_boundary(pos) { pos } else { line.len() };
    // From the cursor's row up past the prompt rows above it and the rule.
    let up = layout_end_row(&format!("{RAW_PROMPT}{}", &line[..pos]), cols) + 2;
    if up >= crate::input::terminal_height() {
        return false;
    }
    let text = theme::paint_canvas(&row, shared.color);
    write_tty(format!("\x1b7\x1b[{up}A\r\x1b[2K{text}\x1b[0m\x1b8").as_bytes());
    true
}

/// The attention footer changed while the idle composer waits (a daemon
/// item came or went): repaint the footer row in place, as `expire_armed`
/// does. Nothing happens while text, a menu or a search is on screen.
pub(crate) fn refresh_footer(shared: &Shared) {
    let mut state = shared.state.lock().unwrap();
    if !state.reading || state.searching || state.paste.is_some() || !state.last_line.is_empty() || state.footer_row.is_empty() {
        return;
    }
    let row = footer(&state, "", shared.color);
    if row == state.footer_row {
        return;
    }
    let bytes = footer_repaint(&row, "", 0, real_cols(), state.width, shared.color);
    state.footer_row = row;
    write_tty(bytes.as_bytes());
}

/// Write one styled line into the spacer row above the idle composer's top
/// rule (a daemon item that appeared). False when the composer is not
/// reading or the row is off screen.
pub(crate) fn paint_line_above_composer(shared: &Shared, row: &str) -> bool {
    let state = shared.state.lock().unwrap();
    if !state.reading || state.searching || state.paste.is_some() {
        return false;
    }
    let cols = real_cols();
    let line = &state.last_line;
    let pos = state.last_pos.min(line.len());
    let pos = if line.is_char_boundary(pos) { pos } else { line.len() };
    let up = layout_end_row(&format!("{RAW_PROMPT}{}", &line[..pos]), cols) + 2;
    if up >= crate::input::terminal_height() {
        return false;
    }
    let text = theme::paint_canvas(&theme::paint_hex(theme::MUTED, &theme::truncate_visible(row, state.width.saturating_sub(2)), shared.color), shared.color);
    write_tty(format!("\x1b7\x1b[{up}A\r\x1b[2K  {text}\x1b[0m\x1b8").as_bytes());
    true
}

/// One `write()` to the terminal, so it never interleaves with other writers.
fn write_tty(bytes: &[u8]) {
    let mut done = 0;
    while done < bytes.len() {
        let n = unsafe { libc::write(libc::STDOUT_FILENO, bytes[done..].as_ptr().cast(), bytes.len() - done) };
        if n < 0 {
            if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return;
        }
        done += n as usize;
    }
}

/// End of a bracketed paste: small pastes are inserted as typed, large ones
/// become a `[Pasted text #N +M lines]` chip that expands on submit, and
/// files dropped onto the terminal become `@`-mentions.
fn finish_paste(text: String) -> Cmd {
    let text = clean_paste(&text);
    if text.is_empty() {
        return Cmd::Noop;
    }
    let cwd = std::env::current_dir().unwrap_or_default();
    Cmd::Insert(1, crate::input::paste_insert(&text, &cwd))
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

/// Apply a completion by re-entering the composer with the new input;
/// rustyline's own replace leaves the cursor before inserted text.
fn complete_cmd(shared: &Shared, line: &str, pos: usize, menu: &Menu, selected: usize) -> Cmd {
    let mut state = shared.state.lock().unwrap();
    state.saved_input = Some(apply_completion(line, pos, menu, selected));
    state.action = Some(ComposerAction::Reenter);
    Cmd::AcceptLine
}

/// Install the composer key bindings on the editor.
pub(crate) fn bind_composer_keys(
    editor: &mut Editor<MecchaHelper, DefaultHistory>,
    shared: &Arc<Shared>,
) {
    let mut bind = |event: KeyEvent, key: Key| {
        editor.bind_sequence(
            event,
            EventHandler::Conditional(Box::new(KeyHandler {
                key,
                shared: shared.clone(),
            })),
        );
    };
    listen_for_unknown_sequences();
    bind(KeyEvent(KeyCode::BackTab, Modifiers::NONE), Key::ShiftTab);
    bind(KeyEvent::ctrl('C'), Key::CtrlC);
    bind(KeyEvent(KeyCode::Esc, Modifiers::NONE), Key::Esc);
    bind(KeyEvent(KeyCode::Up, Modifiers::NONE), Key::Up);
    bind(KeyEvent(KeyCode::Down, Modifiers::NONE), Key::Down);
    bind(KeyEvent(KeyCode::Tab, Modifiers::NONE), Key::Tab);
    bind(KeyEvent(KeyCode::Enter, Modifiers::NONE), Key::Enter);
    bind(KeyEvent::new('?', Modifiers::NONE), Key::Question);
    bind(KeyEvent::ctrl('L'), Key::CtrlL);
    bind(KeyEvent::ctrl('O'), Key::CtrlO);
    bind(KeyEvent::ctrl('R'), Key::CtrlR);
    bind(KeyEvent::ctrl('Z'), Key::CtrlZ);
    bind(KeyEvent::ctrl('G'), Key::CtrlG);
    bind(KeyEvent::ctrl('T'), Key::CtrlT);
    bind(KeyEvent::ctrl('Y'), Key::CtrlY);
    bind(KeyEvent(KeyCode::Backspace, Modifiers::NONE), Key::Backspace);
    bind(KeyEvent(KeyCode::BracketedPasteStart, Modifiers::NONE), Key::PasteStart);
    bind(KeyEvent(KeyCode::BracketedPasteEnd, Modifiers::NONE), Key::PasteEnd);
    editor.bind_sequence(
        Event::Any,
        EventHandler::Conditional(Box::new(KeyHandler { key: Key::Other, shared: shared.clone() })),
    );
    // Alt+Enter and Ctrl+J insert a newline (Ctrl+J is what many terminals
    // send for Shift+Enter).
    editor.bind_sequence(KeyEvent(KeyCode::Enter, Modifiers::ALT), EventHandler::Simple(Cmd::Newline));
    editor.bind_sequence(KeyEvent::ctrl('J'), EventHandler::Simple(Cmd::Newline));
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

    #[test]
    fn shift_enter_sequences_rustyline_reads_whole_are_recognized() {
        use log::Log as _;
        let record = |text: &str| {
            UnknownSeqLog.log(
                &log::Record::builder()
                    .target("rustyline")
                    .level(log::Level::Debug)
                    .args(format_args!("{}", text))
                    .build(),
            );
            UNKNOWN_SEQ.lock().unwrap().take()
        };
        let seq = record("unsupported esc sequence: \\E[13;2u").unwrap();
        assert_eq!(seq, "13;2u");
        let (params, last) = seq.split_at(seq.len() - 1);
        assert_eq!(crate::input::coded_csi_key(params, last.as_bytes()[0]), crate::input::Key::AltEnter);
        assert_eq!(crate::input::coded_csi_key("13", b'u'), crate::input::Key::Enter);
        assert_eq!(crate::input::coded_csi_key("27;5;13", b'~'), crate::input::Key::AltEnter);
        assert_eq!(record("key: Char('a')"), None);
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
        // Prefix matches keep registry order and come first.
        assert_eq!(names("re")[..3], ["/rename", "/resume", "/review"]);
        // One or two letters match name prefixes only.
        assert!(names("mi").iter().all(|n| n.starts_with("/mi")), "{:?}", names("mi"));
        // Substring, then fuzzy on the name, then the description.
        let hits = names("view");
        assert_eq!(hits[0], "/review");
        assert_eq!(names("chkp")[0], "/checkpoints");
        let save = names("save");
        assert_eq!(save[..2], ["/export", "/learn"], "a whole word before a word start");
        assert!(save.contains(&"/resume"), "{save:?}");
        let commit = names("commit");
        assert_eq!(commit, ["/ship"]);
        // Nothing anywhere.
        assert!(names("xyz").is_empty());
        assert!(names("qqqqqq").is_empty());
    }

    #[test]
    fn slash_menu_lists_commands_then_subcommands() {
        let e = entries();
        let all = slash_menu(&e, "/").unwrap();
        assert_eq!(all.kind, MenuKind::Slash);
        assert_eq!(all.items.len(), e.len());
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
        assert_eq!(labels(&slash_menu(&e, "/memory s").unwrap()), ["search <words>"]);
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
            "/memory [index|open|search <words>|consolidate|inbox|credit|adopt <skill>]"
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
            let rows = render_menu(&menu, 0, width, true);
            assert_eq!(rows.len(), MENU_ROWS + 1, "bounded height");
            for row in &rows {
                assert!(theme::visible_width(row) <= width, "{width}: {row}");
            }
            assert!(rows[0].contains("status"));
        }
        assert_eq!(menu_footer(&MenuKind::Argument, None, 80, false), "  ↑↓ to navigate · tab to complete");
        let narrow = render_menu(&slash_menu(&e, "/mi").unwrap(), 0, 30, false);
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

    #[test]
    fn files_rank_name_prefix_first() {
        let files = vec!["docs/main_notes.md".to_string(), "src/main.rs".to_string(), "a/xmain.rs".to_string()];
        let hits = filter_files(&files, "main");
        assert_eq!(hits[0], "src/main.rs");
        assert_eq!(hits.last().unwrap(), "a/xmain.rs");
    }

    #[test]
    fn files_include_directories_and_fuzzy_matches() {
        let files: Vec<String> = (0..60)
            .map(|i| format!("notes/n{i:02}.md"))
            .chain(["src/interactive/views.rs".to_string(), "docs/DESIGN.md".to_string()])
            .collect();
        // Every match counts, not a capped first page.
        assert_eq!(filter_files(&files, "").len(), files.len() + 4);
        let hits = filter_files(&files, "doc");
        assert_eq!(hits[0], "docs/");
        assert!(hits.contains(&"docs/DESIGN.md".to_string()));
        // Typing a directory lists what is inside, not the directory itself.
        let inside = filter_files(&files, "src/");
        assert_eq!(inside[0], "src/interactive/");
        assert!(!inside.contains(&"src/".to_string()));
        // Letters in order match too, after closer matches.
        assert_eq!(filter_files(&files, "sivw"), vec!["src/interactive/views.rs".to_string()]);
        assert!(filter_files(&files, "zzz").is_empty());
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
        assert_eq!(next_mode(Default, false), AcceptEdits);
        assert_eq!(next_mode(AcceptEdits, false), Plan);
        assert_eq!(next_mode(Plan, false), Default);
        assert_eq!(next_mode(Plan, true), BypassPermissions);
        assert_eq!(next_mode(BypassPermissions, true), Default);
    }

    #[test]
    fn layout_rows_match_terminal_wrapping() {
        assert_eq!(layout_end_row("abc", 10), 0);
        assert_eq!(layout_end_row("──────────\n❯ hi", 10), 1);
        assert_eq!(layout_end_row("\x1b[31mabcdefghij\x1b[0m", 10), 1);
        assert_eq!(layout_end_row("abcdefghijk", 10), 1);
        assert_eq!(layout_end_row("a\nb\nc", 10), 2);
        assert_eq!(layout_end_row("日本語日本", 9), 1);
    }

    #[test]
    fn layout_matches_rustyline_for_wrapped_prompts() {
        // `❯ ` + n chars at 80 columns: 1–6 rows, including exact multiples.
        for (n, rows) in [(10, 0), (78, 1), (79, 1), (158, 2), (159, 2), (318, 4), (398, 5), (420, 5), (478, 6)] {
            let text = format!("❯ {}", "x".repeat(n));
            assert_eq!(layout_end_row(&text, 80), rows, "n={n}");
        }
        assert!(ends_at_edge(&format!("❯ {}", "x".repeat(78)), 80));
        assert!(ends_at_edge(&format!("❯ {}", "x".repeat(158)), 80));
        assert!(!ends_at_edge(&format!("❯ {}", "x".repeat(79)), 80));
        assert!(!ends_at_edge("", 80));
        assert!(!ends_at_edge("abc\n", 3));
        // A wide char that does not fit wraps whole and leaves a gap.
        assert_eq!(layout_end_row("abcdefghi日", 10), 1);
        assert!(!ends_at_edge("abcdefghi日", 10));
        assert!(ends_at_edge("abcdefgh日", 10));
        // Explicit newlines and tab stops.
        assert_eq!(layout_end_row("❯ a\nb\nc", 80), 2);
        assert_eq!(layout_end_row("\tx", 8), 1);
        assert_eq!(layout_end_row("\x1b[1;31m❯\x1b[0m hi", 4), 1);
    }

    #[test]
    fn search_prompt_keeps_rustyline_geometry() {
        for raw in ["(reverse-i-search)`': ", "(reverse-i-search)`foo': ", "(failed reverse-i-search)`zzq': ", "(i-search)`ab': "] {
            let text = search_prompt(raw, 80, false, 0).unwrap();
            // Strip the top-rule repaint (it returns to the prompt row).
            let row = strip_ansi(text.rsplit('\r').next().unwrap());
            assert_eq!(theme::str_width(&row), theme::str_width(raw), "{raw}");
            assert!(row.starts_with("❯ "));
        }
        assert!(search_prompt("(arg: 2) ", 80, false, 0).is_none());
    }

    #[test]
    fn rule_fragments_after_narrowing() {
        assert_eq!(rule_fragments(0, 80), 0);
        assert_eq!(rule_fragments(80, 80), 0);
        assert_eq!(rule_fragments(110, 60), 1);
        assert_eq!(rule_fragments(120, 40), 2);
    }

    #[test]
    fn large_pastes_become_chips_and_expand() {
        use crate::input::{is_large_paste, paste_chip};
        let big: String = (1..=150).map(|i| format!("line {i}\n")).collect();
        assert!(is_large_paste(&big));
        assert!(!is_large_paste("a\nb\nc"));
        assert!(is_large_paste(&"x".repeat(801)));
        assert_eq!(paste_chip(1, &big), "[Pasted text #1 +150 lines]");
        assert_eq!(paste_chip(2, &"x".repeat(900)), "[Pasted text #2]");
    }

    #[test]
    fn pasted_escape_sequences_leave_no_junk() {
        let m = SEQ_MARK;
        // `ESC [ 0 m` cut short after `0`; `ESC [ 31 m` consumed whole.
        assert_eq!(clean_paste(&format!("red {m}RED{m}m done")), "red RED done");
        assert_eq!(clean_paste(&format!("{m}1;32mok")), "ok");
        // An OSC title (ESC ] … BEL) and a stray bell.
        assert_eq!(clean_paste("a \x1b]0;title\x07b\x07"), "a b");
        assert_eq!(clean_paste("    indented\n\tcode"), "    indented\n\tcode");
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
            items: vec![MenuItem { label: "src/main.rs".into(), description: String::new(), replacement: "@src/main.rs ".into(), runs: false }],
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
                })
                .collect(),
        };
        for width in [40usize, 60, 110] {
            let rows = render_menu(&menu, 10, width, false);
            assert_eq!(rows.len(), MENU_ROWS + 1);
            for row in &rows[..MENU_ROWS] {
                assert!(theme::visible_width(row) <= width, "{row}");
            }
            assert!(rows.iter().any(|r| r.contains("› /")));
        }
    }

    #[test]
    fn expired_hint_repaints_the_footer_row_in_place() {
        // Empty line: footer is two rows under the prompt row.
        let bytes = footer_repaint("  ? for shortcuts", "", 0, 80, 80, false);
        assert_eq!(bytes, "\x1b7\x1b[2B\r\x1b[2K  ? for shortcuts\x1b[0m\x1b8");
        // A wrapped draft with the cursor on its first row: two more rows.
        let line = "x".repeat(100);
        let bytes = footer_repaint("  ? for shortcuts", &line, 3, 40, 40, false);
        assert!(bytes.starts_with("\x1b7\x1b[4B"), "{bytes:?}");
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

