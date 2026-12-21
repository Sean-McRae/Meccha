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
use std::time::{Duration, Instant};

pub(crate) const BUILTIN_COMMANDS: &[(&str, &str, &str)] = &[
    ("Session", "/help", "Show commands and shortcuts"),
    ("Session", "/status", "Show model, provider, permissions, and context"),
    ("Session", "/transcript", "Open the full transcript viewer (ctrl+o)"),
    ("Session", "/clear", "Start a fresh session"),
    ("Session", "/rename <name>", "Rename the current session"),
    ("Session", "/sessions", "List recent sessions in this directory"),
    ("Session", "/resume [id]", "Pick a saved session to resume"),
    ("Session", "/export [path]", "Save this session as Markdown"),
    ("Session", "/theme [name|bg #hex]", "Pick a theme or set a background color"),
    ("Session", "/exit", "Quit Meccha"),
    ("Model & permissions", "/model [id]", "Pick a model, or switch to one by id"),
    ("Model & permissions", "/provider", "Show the provider endpoint (secrets hidden)"),
    ("Model & permissions", "/permissions [mode]", "Pick or set the permission mode"),
    ("Model & permissions", "/plan [task]", "Enter plan mode, or plan a task"),
    ("Model & permissions", "/doctor", "Check provider, model, and context health"),
    ("Context & memory", "/context", "Show context usage"),
    ("Context & memory", "/compact", "Summarize history to free context"),
    ("Context & memory", "/memory", "Show memory files and remembered lessons"),
    ("Context & memory", "/cost", "Show token usage for this session"),
    ("Code", "/diff [path]", "Show the working-tree diff"),
    ("Code", "/review [focus]", "Review the current diff with an isolated reviewer"),
    ("Code", "/ux [focus]", "Audit the interface with the ux-reviewer"),
    ("Code", "/init", "Create or update MECCHA.md for this repo"),
    ("Code", "/undo", "Revert the last file change"),
    ("Code", "/rewind [n]", "Restore files to before an earlier prompt"),
    ("Code", "/checkpoints", "List file changes by prompt"),
    ("Workflow", "/workflow", "Show the optional workflow stations"),
    ("Workflow", "/goal [goal]", "Set a long-horizon mission and keep working"),
    ("Workflow", "/spec <task>", "Write a spec with acceptance criteria"),
    ("Workflow", "/research <question>", "Research the web and report with citations"),
    ("Workflow", "/verify [focus]", "Run focused checks and report evidence"),
    ("Workflow", "/ship [message]", "Verify, review, and commit (add 'push' to push)"),
    ("Agents & tools", "/agents", "List available subagent types"),
    ("Agents & tools", "/subagents [id]", "Browse subagents and read each one's full session"),
    ("Agents & tools", "/skills", "List available skills"),
    ("Agents & tools", "/mcp", "Show MCP server status"),
    ("Agents & tools", "/hooks", "Show configured hooks"),
    ("Agents & tools", "/todos", "Show the current todo list"),
    ("Agents & tools", "/tasks", "Show background processes and tasks"),
    ("Learning", "/learn <lesson>", "Save a lesson for future sessions"),
    ("Learning", "/evolve [name]", "Turn this session into a reusable skill"),
];

#[derive(Clone)]
pub(crate) struct SlashEntry {
    pub(crate) name: String,
    pub(crate) description: String,
    pub(crate) group: String,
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

/// Indices of commands matching `query` (without the slash): prefix matches in
/// registry order first, then substring matches.
pub(crate) fn filter_commands(entries: &[SlashEntry], query: &str) -> Vec<usize> {
    let q = query.to_ascii_lowercase();
    let mut prefix = Vec::new();
    let mut contains = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        let name = entry.command_plain().to_ascii_lowercase();
        if name.starts_with(&q) {
            prefix.push(index);
        } else if q.len() >= 3 && name.contains(&q) {
            contains.push(index);
        }
    }
    prefix.extend(contains);
    prefix
}

/// Files matching an `@` query, best first: file-name prefix, path prefix,
/// file-name substring, path substring.
pub(crate) fn filter_files(files: &[String], query: &str, limit: usize) -> Vec<String> {
    let q = query.to_ascii_lowercase();
    let mut scored: Vec<(usize, usize, &String)> = Vec::new();
    for path in files {
        let lower = path.to_ascii_lowercase();
        let name = lower.rsplit('/').next().unwrap_or(&lower);
        let score = if q.is_empty() {
            Some(lower.matches('/').count())
        } else if name.starts_with(&q) {
            Some(0)
        } else if lower.starts_with(&q) {
            Some(1)
        } else if name.contains(&q) {
            Some(2)
        } else if lower.contains(&q) {
            Some(3)
        } else {
            None
        };
        if let Some(score) = score {
            scored.push((score, path.len(), path));
        }
    }
    scored.sort();
    scored.into_iter().take(limit).map(|(_, _, p)| p.clone()).collect()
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
    match mode {
        PermissionMode::Default => PermissionMode::AcceptEdits,
        PermissionMode::AcceptEdits => PermissionMode::Plan,
        PermissionMode::Plan if bypass_allowed => PermissionMode::BypassPermissions,
        _ => PermissionMode::Default,
    }
}

/// Rows a string occupies when written from column 0 of a `cols`-wide
/// terminal. Mirrors rustyline's own layout (ANSI SGR is zero width; a line
/// that exactly fills the width does not add a row until more text follows).
pub(crate) fn layout_end_row(text: &str, cols: usize) -> usize {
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
        let w = theme::char_width(ch);
        col += w;
        if col > cols {
            row += 1;
            col = w;
        }
    }
    if col == cols {
        row += 1;
    }
    row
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
    /// Redraw the composer with `saved_input` (used for `\`+Enter newlines,
    /// which rustyline cannot express as a single command).
    Reenter,
}

pub(crate) struct ComposerState {
    pub(crate) mode: PermissionMode,
    pub(crate) bypass_allowed: bool,
    pub(crate) width: usize,
    pub(crate) placeholder: String,
    /// Right-side context warning: (text, color).
    pub(crate) context_note: Option<(String, &'static str)>,
    pub(crate) menu_key: String,
    pub(crate) menu_index: usize,
    pub(crate) menu_dismissed: Option<String>,
    pub(crate) show_shortcuts: bool,
    pub(crate) exit_armed: Option<Instant>,
    pub(crate) action: Option<ComposerAction>,
    pub(crate) saved_input: Option<(String, usize)>,
    pub(crate) accept_override: Option<String>,
    pub(crate) last_line: String,
    pub(crate) last_hint: String,
    /// Set when Up/Down fell through to history; the next rendered line is
    /// a recalled entry, and arrows keep browsing history while it is shown.
    pub(crate) pending_history: bool,
    pub(crate) history_line: Option<String>,
}

impl Default for ComposerState {
    fn default() -> Self {
        Self {
            mode: PermissionMode::Default,
            bypass_allowed: false,
            width: 80,
            placeholder: String::new(),
            context_note: None,
            menu_key: String::new(),
            menu_index: 0,
            menu_dismissed: None,
            show_shortcuts: false,
            exit_armed: None,
            action: None,
            saved_input: None,
            accept_override: None,
            last_line: String::new(),
            last_hint: String::new(),
            pending_history: false,
            history_line: None,
        }
    }
}

const EXIT_WINDOW: Duration = Duration::from_millis(2000);
const MENU_ROWS: usize = 8;

impl ComposerState {
    pub(crate) fn exit_armed(&self) -> bool {
        self.exit_armed
            .map(|at| at.elapsed() < EXIT_WINDOW)
            .unwrap_or(false)
    }
}

pub(crate) struct Shared {
    pub(crate) state: Mutex<ComposerState>,
    pub(crate) commands: Vec<SlashEntry>,
    pub(crate) files: Mutex<Vec<String>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum MenuKind {
    Slash,
    File,
}

#[derive(Clone, Debug)]
pub(crate) struct MenuItem {
    pub(crate) label: String,
    pub(crate) description: String,
    /// Text that replaces the token when the item is chosen.
    pub(crate) replacement: String,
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
        if line.starts_with('/') && !line.chars().any(char::is_whitespace) {
            let query = &line[1..];
            let items: Vec<MenuItem> = filter_commands(&self.commands, query)
                .into_iter()
                .map(|i| {
                    let entry = &self.commands[i];
                    MenuItem {
                        label: entry.command().to_string(),
                        description: entry.description.clone(),
                        replacement: entry.command().to_string(),
                    }
                })
                .collect();
            return Some(Menu {
                kind: MenuKind::Slash,
                key: line.to_string(),
                items,
            });
        }
        if let Some((at, query)) = at_token(before) {
            let files = self.files.lock().unwrap();
            if files.iter().any(|path| path == query) {
                return None;
            }
            let items: Vec<MenuItem> = filter_files(&files, query, 40)
                .into_iter()
                .map(|path| MenuItem {
                    label: path.clone(),
                    description: String::new(),
                    replacement: format!("@{path} "),
                })
                .collect();
            if items.is_empty() {
                return None;
            }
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
        let menu = self.menu(line, pos)?;
        let state = self.state.lock().unwrap();
        if state.menu_dismissed.as_deref() == Some(menu.key.as_str()) || menu.items.is_empty() {
            return None;
        }
        Some(menu)
    }

    fn selected_index(&self, menu: &Menu) -> usize {
        let state = self.state.lock().unwrap();
        if state.menu_key == menu.key {
            state.menu_index.min(menu.items.len().saturating_sub(1))
        } else {
            0
        }
    }
}

// ── Rendering ───────────────────────────────────────────────────────────────

fn rule(width: usize, hex: &str, color: bool) -> String {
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

/// The prompt: top rule and chevron.
pub(crate) fn composer_prompt(width: usize, line: &str, color: bool) -> String {
    let tint = input_tint(line);
    let text = format!(
        "{}\n{} ",
        rule(width, tint.unwrap_or(theme::SUBTLE), color),
        theme::paint_bold(tint.unwrap_or(theme::BRAND), glyph_pointer(), color)
    );
    theme::paint_prompt_canvas(text, color)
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

fn footer(state: &ComposerState, line: &str, color: bool) -> String {
    let width = state.width;
    let left = if state.exit_armed() {
        theme::paint_hex(theme::MUTED, "Press Ctrl+C again to exit", color)
    } else if line.starts_with('!') {
        theme::paint_hex(theme::MODE_SHELL, "! for shell mode", color)
    } else if line.starts_with('#') {
        theme::paint_hex(theme::MODE_MEMORY, "# to remember", color)
    } else if line.is_empty() {
        theme::paint_hex(theme::MUTED, "? for shortcuts", color)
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
    let left: &[(&str, &str)] = &[
        ("/", "for commands"),
        ("@", "for file paths"),
        ("!", "for shell mode"),
        ("#", "to remember"),
        ("\\⏎", "for newline"),
        ("↑↓", "for history"),
    ];
    let right: &[(&str, &str)] = &[
        ("shift+tab", "to cycle modes"),
        ("ctrl+o", "for transcript"),
        ("ctrl+r", "to search history"),
        ("ctrl+l", "to clear screen"),
        ("esc", "to clear input"),
        ("ctrl+c ×2", "to exit"),
    ];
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
        let pointer = if is_sel {
            theme::paint_hex(theme::BRAND, glyph_pointer(), color)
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
    let action = match menu.kind {
        MenuKind::Slash => "tab to complete",
        MenuKind::File => "tab to insert",
    };
    let more = if total > end - start {
        format!("{} of {} · ", selected + 1, total)
    } else {
        String::new()
    };
    out.push(format!(
        "  {}",
        theme::paint_hex(theme::SUBTLE, &format!("{more}↑↓ to navigate · {action}"), color)
    ));
    out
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
    let mut state = shared.state.lock().unwrap();
    if !line.is_empty() {
        state.show_shortcuts = false;
        state.exit_armed = None;
    }
    if let Some(menu) = &menu {
        if state.menu_key != menu.key {
            state.menu_key = menu.key.clone();
            state.menu_index = 0;
        }
    }
    if let Some(dismissed) = &state.menu_dismissed {
        if !line.starts_with(dismissed.as_str()) && !line.contains(dismissed.as_str()) {
            state.menu_dismissed = None;
        }
    }
    state.last_line = line.to_string();
    let width = state.width;
    let mut out = String::new();
    if line.is_empty() && !state.show_shortcuts && !state.placeholder.is_empty() {
        out.push_str(&theme::paint_hex(
            theme::MUTED,
            &theme::truncate_visible(&state.placeholder, width.saturating_sub(3)),
            color,
        ));
    }
    let tint = input_tint(line).unwrap_or(theme::SUBTLE);
    out.push('\n');
    out.push_str(&rule(width, tint, color));
    let below: Vec<String> = if let Some(menu) = &menu {
        render_menu(menu, selected, width, color)
    } else if state.show_shortcuts {
        shortcuts_panel(width, color)
    } else if let Some(usage) = slash_usage(&shared.commands, line, width, color) {
        vec![usage]
    } else if line.starts_with('/') && !line.chars().any(char::is_whitespace) && line.len() > 1 {
        let query = &line[1..];
        let mut text = format!("  {}", theme::paint_hex(theme::MUTED, "No matching commands", color));
        if let Some(guess) = suggest_command(query, &shared.commands) {
            text.push_str(&theme::paint_hex(theme::MUTED, " · did you mean ", color));
            text.push_str(&theme::paint_bold(theme::BRAND, &guess, color));
            text.push_str(&theme::paint_hex(theme::MUTED, "?", color));
        }
        vec![text]
    } else {
        vec![footer(&state, line, color)]
    };
    for row in below {
        out.push('\n');
        out.push_str(&theme::truncate_visible(&row, width));
    }
    let out = theme::paint_prompt_canvas(out, color);
    state.last_hint = out.clone();
    out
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
                commands: all_slash_entries(agent),
                files: Mutex::new(collect_project_files(&agent.runtime.cwd)),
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
            highlight_mentions(line)
        };
        Cow::Owned(theme::paint_prompt_canvas(rendered, true))
    }

    fn highlight_prompt<'b, 's: 'b, 'p: 'b>(
        &'s self,
        prompt: &'p str,
        _default: bool,
    ) -> Cow<'b, str> {
        if !self.color || !prompt.contains('\n') {
            return Cow::Borrowed(prompt);
        }
        let state = self.shared.state.lock().unwrap();
        Cow::Owned(composer_prompt(state.width, &state.last_line, true))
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

/// Tint `@path` mentions.
fn highlight_mentions(text: &str) -> String {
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
}

struct KeyHandler {
    key: Key,
    shared: Arc<Shared>,
}

impl ConditionalEventHandler for KeyHandler {
    fn handle(
        &self,
        _evt: &Event,
        _n: RepeatCount,
        _positive: bool,
        ctx: &EventContext,
    ) -> Option<Cmd> {
        let line = ctx.line();
        let pos = ctx.pos();
        let shared = &self.shared;
        match self.key {
            Key::ShiftTab => {
                let mut state = shared.state.lock().unwrap();
                state.mode = next_mode(state.mode, state.bypass_allowed);
                state.exit_armed = None;
                Some(Cmd::Repaint)
            }
            Key::CtrlC => {
                let mut state = shared.state.lock().unwrap();
                if !line.is_empty() {
                    state.exit_armed = None;
                    return Some(Cmd::Kill(Movement::WholeBuffer));
                }
                if state.exit_armed() {
                    return Some(Cmd::EndOfFile);
                }
                state.exit_armed = Some(Instant::now());
                state.show_shortcuts = false;
                Some(Cmd::Repaint)
            }
            Key::Esc => {
                if let Some(menu) = shared.open_menu(line, pos) {
                    shared.state.lock().unwrap().menu_dismissed = Some(menu.key);
                    return Some(Cmd::Repaint);
                }
                let mut state = shared.state.lock().unwrap();
                if state.show_shortcuts || state.exit_armed.is_some() {
                    state.show_shortcuts = false;
                    state.exit_armed = None;
                    return Some(Cmd::Repaint);
                }
                if !line.is_empty() {
                    return Some(Cmd::Kill(Movement::WholeBuffer));
                }
                Some(Cmd::Noop)
            }
            Key::Up | Key::Down => {
                let Some(menu) = shared.open_menu(line, pos) else {
                    shared.state.lock().unwrap().pending_history = true;
                    return None;
                };
                let selected = shared.selected_index(&menu);
                let count = menu.items.len();
                let next = if matches!(self.key, Key::Up) {
                    (selected + count - 1) % count
                } else {
                    (selected + 1) % count
                };
                let mut state = shared.state.lock().unwrap();
                state.menu_key = menu.key.clone();
                state.menu_index = next;
                Some(Cmd::Repaint)
            }
            Key::Tab => {
                let Some(menu) = shared.open_menu(line, pos) else {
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
                    return Some(Cmd::Interrupt);
                }
                let menu = shared.open_menu(line, pos)?;
                let selected = shared.selected_index(&menu);
                match menu.kind {
                    MenuKind::File => Some(complete_cmd(shared, line, pos, &menu, selected)),
                    MenuKind::Slash => {
                        let item = &menu.items[selected];
                        if !item.replacement.eq_ignore_ascii_case(line) {
                            shared.state.lock().unwrap().accept_override =
                                Some(item.replacement.clone());
                        }
                        Some(Cmd::AcceptLine)
                    }
                }
            }
            Key::Question => {
                if !line.is_empty() {
                    return None;
                }
                let mut state = shared.state.lock().unwrap();
                state.show_shortcuts = !state.show_shortcuts;
                state.exit_armed = None;
                Some(Cmd::Repaint)
            }
            Key::CtrlL | Key::CtrlO => {
                let mut state = shared.state.lock().unwrap();
                state.action = Some(if matches!(self.key, Key::CtrlL) {
                    ComposerAction::ClearScreen
                } else {
                    ComposerAction::Transcript
                });
                state.saved_input = Some((line.to_string(), pos));
                Some(Cmd::Interrupt)
            }
        }
    }
}

/// The input after choosing `selected`: (new line, new cursor byte offset).
pub(crate) fn apply_completion(line: &str, pos: usize, menu: &Menu, selected: usize) -> (String, usize) {
    let item = &menu.items[selected];
    let text = match menu.kind {
        MenuKind::Slash => format!("{} ", item.replacement),
        MenuKind::File => item.replacement.clone(),
    };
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
    Cmd::Interrupt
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
    editor.bind_sequence(KeyEvent(KeyCode::Enter, Modifiers::ALT), EventHandler::Simple(Cmd::Newline));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entries() -> Vec<SlashEntry> {
        BUILTIN_COMMANDS
            .iter()
            .map(|(g, n, d)| SlashEntry {
                name: n.to_string(),
                description: d.to_string(),
                group: g.to_string(),
            })
            .collect()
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
        let hits = filter_files(&files, "main", 10);
        assert_eq!(hits[0], "src/main.rs");
        assert_eq!(hits.last().unwrap(), "a/xmain.rs");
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
            items: vec![MenuItem { label: "src/main.rs".into(), description: String::new(), replacement: "@src/main.rs ".into() }],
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
                })
                .collect(),
        };
        for width in [40usize, 60, 110] {
            let rows = render_menu(&menu, 10, width, false);
            assert_eq!(rows.len(), MENU_ROWS + 1);
            for row in &rows[..MENU_ROWS] {
                assert!(theme::visible_width(row) <= width, "{row}");
            }
            assert!(rows.iter().any(|r| r.contains("❯ /")));
        }
    }
}
