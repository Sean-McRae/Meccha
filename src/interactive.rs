//! Interactive terminal session: line editing, streaming output, permission and
//! question prompts, and slash commands.

use crate::agent::{estimate_tokens, Agent, AgentEvent};
use crate::config::{load_app_config, save_app_config, PermissionMode, VERSION};
use crate::evolve;
use crate::permissions::permission_target;
use crate::render::{format_inline, render_events, OutputFormat, RenderOptions};
use crate::sessions::{export_markdown, list_sessions, SessionStore};
use crate::theme;
use crate::tools::{list_background_tasks, list_checkpoints, rewind_checkpoints, undo_last_checkpoint, SubagentRecord};
use crate::ui::{PermissionChoice, Prompter};
use anyhow::{anyhow, Result};
use rustyline::completion::{Completer, Pair};
use rustyline::error::ReadlineError;
use rustyline::highlight::Highlighter;
use rustyline::hint::Hinter;
use rustyline::history::DefaultHistory;
use rustyline::validate::Validator;
use rustyline::config::Configurer;
use rustyline::{CompletionType, Context, Editor, Helper};
use serde_json::{json, Value};
use std::borrow::Cow;
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use tokio::sync::mpsc::unbounded_channel;
use walkdir::WalkDir;

pub fn term_color_enabled(no_color: bool) -> bool {
    !no_color && std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none()
}

fn paint(code: &str, text: &str, color: bool) -> String {
    if color {
        format!("\x1b[{code}m{text}\x1b[0m")
    } else {
        text.to_string()
    }
}

fn write_out(text: &str) {
    crate::input::write_stdout(text);
}

fn prompt_hint(color: bool, hint: &str) -> String {
    format!("  {}\n", theme::paint_dim(hint, color))
}

#[derive(Clone, Debug, Default)]
pub struct InteractivePrompter {
    pub color: bool,
}

impl InteractivePrompter {
    pub fn new(color: bool) -> Self {
        Self { color }
    }
}

impl Prompter for InteractivePrompter {
    fn ask_permission(&self, tool: &str, input: &Value, reason: &str) -> PermissionChoice {
        let color = self.color;
        // Show the full command/URL (wrapped), not the 100-char inline label,
        // so approval decisions are based on what will actually run.
        let detail = match tool {
            "Bash" => input.get("command").and_then(|v| v.as_str()).unwrap_or("").to_string(),
            "WebFetch" => input.get("url").and_then(|v| v.as_str()).unwrap_or("").to_string(),
            "WebSearch" => input.get("query").and_then(|v| v.as_str()).unwrap_or("").to_string(),
            "Agent" => {
                let kind = input.get("subagent_type").and_then(|v| v.as_str()).unwrap_or("general-purpose");
                let desc = input.get("description").and_then(|v| v.as_str()).unwrap_or("");
                if desc.is_empty() { kind.to_string() } else { format!("{kind} · {desc}") }
            }
            _ => permission_target(tool, input),
        };
        let detail = detail.trim_end();
        let width = theme::terminal_width().min(84).max(48);
        let inner = width.saturating_sub(6);
        let mut lines = vec![String::new()];
        lines.push(format!(
            "  {} {}",
            theme::paint_dim("tool", color),
            theme::paint_bold(theme::TEXT, tool, color)
        ));
        if !detail.is_empty() {
            let detail_limit = 2000usize;
            let clipped: String = if detail.chars().count() > detail_limit {
                format!("{}…", detail.chars().take(detail_limit).collect::<String>())
            } else {
                detail.to_string()
            };
            let parts = theme::wrap_plain(&clipped, inner.saturating_sub(4));
            let max_lines = 14usize;
            for (index, part) in parts.iter().take(max_lines).enumerate() {
                let marker = if tool == "Bash" {
                    if index == 0 {
                        format!("{} ", theme::paint_hex(theme::AMBER, "$", color))
                    } else {
                        "  ".to_string()
                    }
                } else {
                    String::new()
                };
                lines.push(format!(
                    "    {marker}{}",
                    theme::paint_hex(theme::BRAND_BRIGHT, part, color)
                ));
            }
            if parts.len() > max_lines {
                lines.push(format!(
                    "    {}",
                    theme::paint_dim(&format!("… +{} more lines", parts.len() - max_lines), color)
                ));
            }
        }
        for part in theme::wrap_plain(reason, inner) {
            lines.push(format!("  {}", theme::paint_dim(&part, color)));
        }
        lines.push(String::new());
        lines.push(format!(
            "  {}",
            theme::paint_hex(theme::TEXT, "Do you want to proceed?", color)
        ));
        lines.push(format!(
            "  {} {}",
            theme::paint_bold(theme::BRAND_BRIGHT, "❯", color),
            theme::paint_hex(theme::TEXT, "1. Yes", color)
        ));
        lines.push(format!(
            "    {}",
            theme::paint_dim("2. Yes, and don't ask again this session", color)
        ));
        lines.push(format!(
            "    {}",
            theme::paint_dim("3. No (default)", color)
        ));
        lines.push(String::new());
        let dialog = theme::rounded_box(
            "Permission required",
            &lines,
            theme::LAVENDER,
            theme::LAVENDER,
            color,
            width,
        );
        write_out(&format!("\n{dialog}"));
        write_out(&format!(
            "  {} ",
            theme::paint_hex(
                theme::LAVENDER,
                                "Choose [1-3, y/a/n] (default: 3) · Esc cancels › ",
                color
            )
        ));
        let answer = match crate::input::read_line_prompt() {
            crate::input::LineOutcome::Line(line) => line.to_ascii_lowercase(),
            crate::input::LineOutcome::Cancelled => {
                write_out(&prompt_hint(color, "Permission cancelled (Esc)."));
                return PermissionChoice::Deny;
            }
            crate::input::LineOutcome::Interrupted => {
                return PermissionChoice::Deny;
            }
        };
        match answer.as_str() {
            "1" | "y" | "yes" | "allow" | "allow once" => PermissionChoice::Allow,
            "2" | "a" | "always" | "allow always" => PermissionChoice::AllowAlways,
            _ => PermissionChoice::Deny,
        }
    }

    fn ask_question(&self, questions: &Value) -> Result<String, String> {
        let Some(items) = questions.as_array() else {
            return Err("questions must be an array".to_string());
        };
        let mut answers = Vec::new();
        for item in items {
            let header = item.get("header").and_then(|v| v.as_str()).unwrap_or("Question");
            let question = item.get("question").and_then(|v| v.as_str()).unwrap_or("");
            let options: Vec<(String, String)> = item
                .get("options")
                .and_then(|v| v.as_array())
                .map(|opts| {
                    opts.iter()
                        .map(|o| {
                            (
                                o.get("label").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                                o.get("description").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                            )
                        })
                        .collect()
                })
                .unwrap_or_default();
            let multi = item.get("multiSelect").and_then(|v| v.as_bool()).unwrap_or(false);
            let color = self.color;
            let width = theme::terminal_width().min(84).max(48);
            let inner = width.saturating_sub(6);
            let mut lines = Vec::new();
            for part in theme::wrap_plain(question, inner) {
                lines.push(format!("  {}", theme::paint_hex(theme::TEXT, &part, color)));
            }
            lines.push(String::new());
            for (i, (label, description)) in options.iter().enumerate() {
                let num = i + 1;
                let pointer = if i == 0 {
                    theme::paint_bold(theme::BRAND_BRIGHT, "❯", color)
                } else {
                    " ".to_string()
                };
                let label_lines = theme::wrap_plain(label, inner.saturating_sub(10));
                for (line_index, part) in label_lines.iter().enumerate() {
                    if line_index == 0 {
                        lines.push(format!(
                            "  {pointer} {} {}",
                            theme::paint_hex(theme::TEXT, &format!("{num}."), color),
                            theme::paint_hex(theme::TEXT, part, color)
                        ));
                    } else {
                        lines.push(format!(
                            "      {} {}",
                            " ".repeat(num.to_string().len()),
                            theme::paint_hex(theme::TEXT, part, color)
                        ));
                    }
                }
                for part in theme::wrap_plain(description, inner.saturating_sub(6)) {
                    lines.push(format!("      {}", theme::paint_dim(&part, color)));
                }
            }
            let dialog = theme::rounded_box(
                header,
                &lines,
                theme::LAVENDER,
                theme::LAVENDER,
                color,
                width,
            );
            write_out(&format!("\n{dialog}"));
            let hint = if multi {
                "Choose numbers (comma separated) or type an answer · Esc cancels › "
            } else {
                "Choose a number or type an answer · Esc cancels › "
            };
            write_out(&format!("  {} ", theme::paint_hex(theme::LAVENDER, hint, color)));
            let raw = match crate::input::read_line_prompt() {
                crate::input::LineOutcome::Line(line) => line,
                crate::input::LineOutcome::Cancelled => {
                    write_out(&prompt_hint(color, "Question cancelled (Esc)."));
                    return Err("User cancelled the question.".to_string());
                }
                crate::input::LineOutcome::Interrupted => {
                    return Err("Interrupted by user.".to_string());
                }
            };
            if raw.is_empty() {
                answers.push(format!("{header}: (no answer)"));
                continue;
            }
            let mut selected = Vec::new();
            let mut all_numbers = true;
            for part in raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                match part.parse::<usize>() {
                    Ok(n) if n >= 1 && n <= options.len() => selected.push(options[n - 1].0.clone()),
                    _ => {
                        all_numbers = false;
                        break;
                    }
                }
            }
            let answer = if all_numbers && !selected.is_empty() {
                selected.join(", ")
            } else {
                raw
            };
            answers.push(format!("{header}: {answer}"));
        }
        Ok(answers.join("\n"))
    }
}

const BUILTIN_COMMANDS: &[(&str, &str, &str)] = &[
    ("Session", "/help", "Show commands, shortcuts, and usage"),
    ("Session", "/status", "Show session, model, permissions, context, and theme"),
    ("Session", "/theme [name|bg #hex]", "Switch appearance or set a custom background color"),
    ("Session", "/clear", "Start a fresh session"),
    ("Session", "/rename <name>", "Rename the current session"),
    ("Session", "/exit", "Quit Meccha"),
    ("Model & permissions", "/model [id]", "List available models or switch model"),
    ("Model & permissions", "/provider", "Show resolved provider endpoint (secrets hidden)"),
    ("Model & permissions", "/permissions [mode]", "Show or change permission mode"),
    ("Model & permissions", "/plan [task]", "Enter plan mode or ask for a plan"),
    ("Model & permissions", "/doctor", "Check provider, model, tools, and context health"),
    ("Context & memory", "/context", "Show context usage and loaded configuration"),
    ("Context & memory", "/compact", "Summarize history to free context"),
    ("Context & memory", "/memory", "List loaded memory files"),
    ("Context & memory", "/cost", "Show session token usage"),
    ("Code & review", "/review [focus]", "Review the current diff with an isolated reviewer"),
    ("Code & review", "/diff [path]", "Show the working-tree diff with colored lines"),
    ("Code & review", "/ux [focus]", "Audit the interface with an isolated ux-reviewer"),
    ("Code & review", "/init", "Analyze the repo and create or update MECCHA.md"),
    ("Code & review", "/undo", "Restore the file changed by the last edit/write"),
    ("Code & review", "/rewind [n]", "Restore the last n file mutations (default 1)"),
    ("Code & review", "/checkpoints", "List file checkpoints available to rewind"),
    ("Code & review", "/sessions", "List recent sessions in this directory"),
    ("Code & review", "/resume [id]", "Resume a saved session by id or latest"),
    ("Code & review", "/export [path]", "Export this session as Markdown"),
    ("Workflow", "/workflow", "Show optional workflow stations and when to use them"),
    ("Workflow", "/goal [goal|status|clear]", "Persist a mission, keep working, and audit before finishing"),
    ("Workflow", "/spec [task]", "Write a concise spec with acceptance criteria and non-goals"),
    ("Workflow", "/research <question>", "Investigate sources with web search and fetch, then report with citations"),
    ("Workflow", "/verify [focus]", "Run focused checks and report evidence, gaps, and residual risk"),
    ("Workflow", "/ship [message]", "Verify, review, and create a clean local commit (add 'push' to push)"),
    ("Agents & tools", "/agents", "List available subagent types"),
    ("Agents & tools", "/subagents [id]", "Inspect spawned subagents, thinking, and reports"),
    ("Agents & tools", "/mcp", "Show MCP server status"),
    ("Agents & tools", "/hooks", "Show configured hook events"),
    ("Agents & tools", "/todos", "Show the current todo list"),
    ("Agents & tools", "/tasks", "Show background processes and managed tasks"),
    ("Learning", "/learn <lesson>", "Save a durable lesson for future sessions"),
    ("Learning", "/evolve [name]", "Turn this session into a reusable skill"),
];

#[derive(Clone)]
struct SlashEntry {
    name: String,
    description: String,
    group: String,
}

impl SlashEntry {
    fn command(&self) -> &str {
        self.name.split_whitespace().next().unwrap_or("")
    }

    fn command_plain(&self) -> &str {
        self.command().trim_start_matches('/')
    }
}

fn all_slash_entries(agent: &Agent) -> Vec<SlashEntry> {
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

fn collect_project_files(cwd: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let walker = WalkDir::new(cwd).max_depth(6).into_iter().filter_entry(|entry| {
        if entry.depth() == 0 {
            return true;
        }
        let name = entry.file_name().to_string_lossy();
        if entry.file_type().is_dir() {
            !matches!(
                name.as_ref(),
                ".git" | "target" | "node_modules" | "dist" | "build" | ".meccha"
            ) && !name.starts_with('.')
        } else {
            true
        }
    });
    for entry in walker.flatten() {
        if !entry.file_type().is_file() {
            continue;
        }
        if let Ok(rel) = entry.path().strip_prefix(cwd) {
            let text = rel.to_string_lossy().replace('\\', "/");
            if text.len() <= 120 {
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

struct MecchaHelper {
    commands: Vec<SlashEntry>,
    files: Vec<String>,
    color: bool,
}

fn clip_hint(text: String) -> String {
    let max = theme::terminal_width().saturating_sub(4);
    if text.chars().count() > max {
        let mut clipped: String = text.chars().take(max.saturating_sub(1)).collect();
        clipped.push('…');
        clipped
    } else {
        text
    }
}

impl MecchaHelper {
    fn new(agent: &Agent, color: bool) -> Self {
        Self {
            commands: all_slash_entries(agent),
            files: collect_project_files(&agent.runtime.cwd),
            color,
        }
    }
}

impl Completer for MecchaHelper {
    type Candidate = Pair;

    fn complete(
        &self,
        line: &str,
        pos: usize,
        _ctx: &Context<'_>,
    ) -> rustyline::Result<(usize, Vec<Pair>)> {
        let pos = pos.min(line.len());
        if !line.is_char_boundary(pos) {
            return Ok((pos, Vec::new()));
        }
        let before = &line[..pos];
        if before.starts_with('/') && !before.chars().any(char::is_whitespace) {
            let prefix = &before[1..];
            let mut out = Vec::new();
            let lower_prefix = prefix.to_ascii_lowercase();
            for entry in &self.commands {
                if entry
                    .command_plain()
                    .to_ascii_lowercase()
                    .starts_with(&lower_prefix)
                {
                    out.push(Pair {
                        display: format!("{:<20} {}", entry.name, entry.description),
                        replacement: entry.command().to_string(),
                    });
                }
            }
            return Ok((0, out));
        }
        if let Some(at) = before.rfind('@') {
            let boundary = at == 0
                || before[..at]
                    .chars()
                    .last()
                    .map(char::is_whitespace)
                    .unwrap_or(true);
            if boundary {
                let prefix = &before[at + 1..];
                if !prefix.chars().any(char::is_whitespace) {
                    let mut out = Vec::new();
                    for path in &self.files {
                        let matched = path.starts_with(prefix)
                            || path
                                .rsplit('/')
                                .next()
                                .map(|name| name.starts_with(prefix))
                                .unwrap_or(false);
                        if matched {
                            out.push(Pair {
                                display: path.clone(),
                                replacement: format!("@{path}"),
                            });
                            if out.len() >= 60 {
                                break;
                            }
                        }
                    }
                    return Ok((at, out));
                }
            }
        }
        Ok((pos, Vec::new()))
    }
}

impl Hinter for MecchaHelper {
    type Hint = String;

    fn hint(&self, line: &str, pos: usize, _ctx: &Context<'_>) -> Option<String> {
        let pos = pos.min(line.len());
        if !line.is_char_boundary(pos) {
            return None;
        }
        let before = &line[..pos];
        if line.is_empty() && pos == 0 {
            let width = theme::terminal_width();
            let text = if width >= 100 {
                "Ask Meccha to build, fix, review, or explain…  (/ commands · @ files · ! shell · # remember)"
            } else if width >= 76 {
                "Ask Meccha to build, fix, review…  (/ commands · @ files · ! shell)"
            } else {
                "Ask Meccha…  (/ commands · @ files)"
            };
            return Some(clip_hint(text.to_string()));
        }
        if before.starts_with('/') && !before.chars().any(char::is_whitespace) {
            let name = &before[1..];
            if name.is_empty() {
                let width = theme::terminal_width();
                let text = if width >= 100 {
                    "  /help · /status · /model · /permissions · /subagents …  Enter opens palette · Tab completes"
                } else {
                    "  /help · /status · /model · /subagents …  Enter opens palette · Tab completes"
                };
                return Some(clip_hint(text.to_string()));
            }
            let lower_name = name.to_ascii_lowercase();
            let matches: Vec<&SlashEntry> = self
                .commands
                .iter()
                .filter(|entry| {
                    entry
                        .command_plain()
                        .to_ascii_lowercase()
                        .starts_with(&lower_name)
                })
                .collect();
            if matches.len() == 1 {
                return Some(clip_hint(format!("  ·  {}", matches[0].description)));
            }
            if !matches.is_empty() {
                let shown: Vec<&str> = matches
                    .iter()
                    .take(4)
                    .map(|entry| entry.command())
                    .collect();
                let more = if matches.len() > shown.len() { " …" } else { "" };
                return Some(clip_hint(format!(
                    "  {}  ·  Tab completes{}",
                    shown.join(" · "),
                    more
                )));
            }
            return Some(clip_hint("  ·  no matching command · Enter opens palette".to_string()));
        }
        if before == "?" {
            return Some(clip_hint("  show commands and shortcuts".to_string()));
        }
        if before.trim() == "!" {
            return Some(clip_hint("  run a shell command directly".to_string()));
        }
        if let Some(at) = before.rfind('@') {
            let boundary = at == 0
                || before[..at]
                    .chars()
                    .last()
                    .map(char::is_whitespace)
                    .unwrap_or(true);
            if boundary && !before[at + 1..].chars().any(char::is_whitespace) {
                let prefix = &before[at + 1..];
                if self.files.iter().any(|path| path == prefix) {
                    return None;
                }
                return Some(clip_hint("  mention a file · Tab completes paths".to_string()));
            }
        }
        None
    }
}

impl Highlighter for MecchaHelper {
    fn highlight<'l>(&self, line: &'l str, _pos: usize) -> Cow<'l, str> {
        if !self.color {
            return Cow::Borrowed(line);
        }
        let rendered = if let Some(command) = line.strip_prefix('!') {
            format!(
                "{}{}",
                theme::paint_hex(theme::AMBER, "!", true),
                theme::paint_hex(theme::AMBER, command, true)
            )
        } else if line.starts_with('/') {
            if let Some((head, tail)) = line.split_once(' ') {
                format!(
                    "{}{}",
                    theme::paint_bold(theme::BRAND_BRIGHT, head, true),
                    theme::paint_hex(theme::TEXT, &format!(" {tail}"), true)
                )
            } else {
                theme::paint_bold(theme::BRAND_BRIGHT, line, true)
            }
        } else {
            line.to_string()
        };
        Cow::Owned(theme::paint_prompt_canvas(rendered, true))
    }

    fn highlight_hint<'h>(&self, hint: &'h str) -> Cow<'h, str> {
        if self.color {
            let styled = theme::paint_dim(hint, true);
            Cow::Owned(theme::paint_prompt_canvas(styled, true))
        } else {
            Cow::Borrowed(hint)
        }
    }

    fn highlight_candidate<'c>(
        &self,
        candidate: &'c str,
        _completion: CompletionType,
    ) -> Cow<'c, str> {
        if !self.color {
            return Cow::Borrowed(candidate);
        }
        let rendered = if let Some(entry) = self.commands.iter().find(|entry| {
            format!("{:<20} {}", entry.name, entry.description) == candidate
        }) {
            format!(
                "{} {}",
                theme::paint_bold(theme::BRAND_BRIGHT, &format!("{:<20}", entry.name), true),
                theme::paint_dim(&entry.description, true)
            )
        } else {
            candidate.to_string()
        };
        Cow::Owned(theme::paint_prompt_canvas(rendered, true))
    }

    fn highlight_char(&self, _line: &str, _pos: usize, _forced: bool) -> bool {
        self.color
    }
}

impl Validator for MecchaHelper {}
impl Helper for MecchaHelper {}

fn shorten(text: &str, max: usize) -> String {
    let flat = text.replace(['\n', '\r', '\t'], " ");
    if flat.chars().count() > max {
        format!("{}…", flat.chars().take(max).collect::<String>())
    } else {
        flat
    }
}

fn mode_label(mode: PermissionMode) -> &'static str {
    match mode {
        PermissionMode::Default => "default",
        PermissionMode::AcceptEdits => "accept edits",
        PermissionMode::Plan => "plan",
        PermissionMode::BypassPermissions => "bypass",
        PermissionMode::DontAsk => "don't ask",
    }
}

fn mode_color(mode: PermissionMode) -> &'static str {
    match mode {
        PermissionMode::Default => theme::SUBTLE,
        PermissionMode::AcceptEdits => theme::BRAND,
        PermissionMode::Plan => theme::LAVENDER,
        PermissionMode::BypassPermissions => theme::MAGENTA,
        PermissionMode::DontAsk => theme::MUTED,
    }
}

fn subagent_short(id: &str) -> String {
    let tail = id
        .rsplit(['-', '_'])
        .find(|part| !part.is_empty())
        .unwrap_or(id);
    tail.chars().take(6).collect()
}

fn pick_subagent(records: &[SubagentRecord], raw: &str) -> Option<SubagentRecord> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(index) = trimmed.parse::<usize>() {
        if index >= 1 && index <= records.len() {
            return Some(records[index - 1].clone());
        }
    }
    records
        .iter()
        .find(|record| {
            record.id == trimmed
                || record.id.starts_with(trimmed)
                || subagent_short(&record.id).eq_ignore_ascii_case(trimmed)
                || record.agent_type.eq_ignore_ascii_case(trimmed)
        })
        .cloned()
}

fn git_branch(cwd: &Path) -> Option<String> {
    let mut dir: Option<&Path> = Some(cwd);
    while let Some(current) = dir {
        let git = current.join(".git");
        if git.is_dir() {
            let head = std::fs::read_to_string(git.join("HEAD")).ok()?;
            let head = head.trim();
            if let Some(rest) = head.strip_prefix("ref: refs/heads/") {
                return Some(rest.to_string());
            }
            if !head.is_empty() {
                return Some(head.chars().take(7).collect());
            }
        } else if git.is_file() {
            let text = std::fs::read_to_string(&git).ok()?;
            let gitdir = text.strip_prefix("gitdir:")?.trim();
            let gitdir_path = if Path::new(gitdir).is_absolute() {
                PathBuf::from(gitdir)
            } else {
                current.join(gitdir)
            };
            let head = std::fs::read_to_string(gitdir_path.join("HEAD")).ok()?;
            let head = head.trim();
            if let Some(rest) = head.strip_prefix("ref: refs/heads/") {
                return Some(rest.to_string());
            }
        }
        dir = current.parent();
    }
    None
}

fn print_banner(agent: &Agent, color: bool) {
    let width = theme::terminal_width().min(100).max(64);
    let inner = width.saturating_sub(4);
    let left_w = 18usize;
    let right_max = inner.saturating_sub(left_w + 2).max(20);
    let mascot = [
        ("      ╱╲   ╱╲", theme::BRAND_BRIGHT),
        ("     ╱  ╲ ╱  ╲", theme::BRAND),
        ("    (  ●   ●  )", theme::BRAND_BRIGHT),
        ("     ╲   ▄   ╱", theme::BRAND),
        ("      ╲_____╱", theme::AMBER),
    ];
    let protocol = agent.runtime.provider.config.protocol.to_string();
    let base = agent
        .runtime
        .provider
        .config
        .base_url
        .trim_start_matches("http://")
        .trim_start_matches("https://")
        .trim_end_matches('/');
    let auth = if agent.runtime.provider.config.resolved_api_key().is_some() {
        "auth configured"
    } else {
        "keyless"
    };
    let cwd = match git_branch(&agent.runtime.cwd) {
        Some(branch) => format!("{} · git {branch}", theme::short_path(&agent.runtime.cwd)),
        None => theme::short_path(&agent.runtime.cwd),
    };
    let mode = agent.permissions.current_mode();
    let access = format!(
        "{} · auto-review {}",
        mode,
        if agent.runtime.auto_verify { "on" } else { "off" }
    );
    let session_short: String = agent.session_id.chars().take(8).collect();
    let rows: Vec<(&str, String)> = vec![
        ("", "Welcome back · local-first coding agent".to_string()),
        ("model", agent.model.clone()),
        (
            "provider",
            format!("{protocol} · {base} · {auth}"),
        ),
        ("directory", cwd),
        ("access", access),
        ("theme", theme::theme_display()),
        ("session", session_short),
    ];
    let count = mascot.len().max(rows.len());
    let mut lines = Vec::new();
    for i in 0..count {
        let left = if i < mascot.len() {
            let (text, hex) = mascot[i];
            theme::pad_visible(&theme::paint_hex(hex, text, color), left_w)
        } else {
            " ".repeat(left_w)
        };
        let right = if i < rows.len() {
            let (label, value) = &rows[i];
            let shown = shorten(value, right_max);
            if label.is_empty() {
                theme::paint_bold(theme::TEXT, &shown, color)
            } else {
                format!(
                    "{} {}",
                    theme::paint_hex(theme::MUTED, &format!("{:<9}", label), color),
                    theme::paint_hex(theme::TEXT, &shown, color)
                )
            }
        } else {
            String::new()
        };
        lines.push(format!("{left}  {right}"));
    }
    lines.push(String::new());
    let tips = if width >= 90 {
        "/ commands · Tab complete · @ files · ! shell · # remember · ? shortcuts"
    } else {
        "/ commands · Tab complete · @ files · ! shell · # remember"
    };
    for (index, part) in theme::wrap_plain(tips, inner.saturating_sub(5).max(20)).iter().enumerate() {
        if index == 0 {
            lines.push(format!(
                "{} {}",
                theme::paint_bold(theme::BRAND_BRIGHT, "Tips", color),
                theme::paint_dim(part, color)
            ));
        } else {
            lines.push(format!("     {}", theme::paint_dim(part, color)));
        }
    }
    lines.push(format!(
        "     {}",
                    theme::paint_dim("Esc cancels input · Ctrl+C interrupts turns · type while working to steer · Ctrl+D exits", color)
    ));
    let banner = theme::rounded_box(
        &format!("Meccha v{VERSION}"),
        &lines,
        theme::BRAND,
        theme::BRAND_BRIGHT,
        color,
        width,
    );
    write_out(&format!("\n{banner}"));
}

fn print_command_palette(agent: &Agent, color: bool) {
    let entries = all_slash_entries(agent);
    let width = theme::terminal_width().min(112).max(48);
    let cmd_width = 4usize;
    let desc_indent = 4 + 22 + 2;
    let desc_width = width.saturating_sub(desc_indent + 2).max(24);
    write_out(&format!(
        "\n  {}\n",
        theme::paint_bold(theme::BRAND_BRIGHT, "Meccha commands", color)
    ));
    let mut last_group = "";
    for entry in &entries {
        if entry.group != last_group {
            write_out(&format!(
                "\n  {}\n",
                theme::paint_bold(theme::LAVENDER, &entry.group, color)
            ));
            last_group = &entry.group;
        }
        let parts = theme::wrap_plain(&entry.description, desc_width);
        for (index, part) in parts.iter().enumerate() {
            if index == 0 {
                write_out(&format!(
                    "{}{}  {}\n",
                    " ".repeat(cmd_width),
                    theme::paint_bold(
                        theme::BRAND_BRIGHT,
                        &format!("{:<22}", entry.name),
                        color
                    ),
                    theme::paint_dim(part, color)
                ));
            } else {
                write_out(&format!(
                    "{}{}\n",
                    " ".repeat(desc_indent),
                    theme::paint_dim(part, color)
                ));
            }
        }
    }
    let hint = "Tab completes · / palette · @ files · ! shell · # remembers a lesson · Esc cancels input · Ctrl+C interrupts turns · type while working to steer · Ctrl+D exits";
    write_out("\n");
    for part in theme::wrap_plain(hint, width.saturating_sub(4).max(24)) {
        write_out(&format!(
            "  {}\n",
            theme::paint_dim(&part, color)
        ));
    }
    write_out("\n");
}

fn print_workflow_overview(color: bool) {
    let width = theme::terminal_width().min(112).max(48);
    let name_width = 20usize;
    let indent = 4 + name_width + 2;
    let desc_width = width.saturating_sub(indent + 2).max(24);
    write_out(&format!(
        "\n  {}\n",
        theme::paint_bold(theme::BRAND_BRIGHT, "Workflow toolkit", color)
    ));
    for part in theme::wrap_plain(
        "Optional, composable stations. Use only what the task needs; normal prompts stay free-form.",
        width.saturating_sub(4).max(24),
    ) {
        write_out(&format!("  {}\n", theme::paint_dim(&part, color)));
    }
    write_out("\n");
    let rows = [
        ("/goal <mission>", "Persist a long-horizon mission with criteria, facts, and next steps; auto-continue and audit before finishing"),
        ("/spec <task>", "Capture goal, constraints, non-goals, acceptance criteria, and test plan in .meccha/specs/"),
        ("/plan [task]", "Enter plan mode, or ask for an implementation plan before editing"),
        ("/research <question>", "Gather sources, cross-check claims, and report with citations"),
        ("/review [focus]", "Independent code-reviewer pass over the current diff"),
        ("/ux [focus]", "Interface UX audit with the ux-reviewer subagent"),
        ("/verify [focus]", "Run focused checks and report evidence, gaps, and residual risk"),
        ("/ship [message]", "Verify, review, and create a clean local commit (add 'push' to push)"),
        ("/learn <lesson>", "Save a durable lesson for future sessions"),
        ("/evolve [name]", "Turn a session into a reusable skill"),
    ];
    for (name, desc) in rows {
        let parts = theme::wrap_plain(desc, desc_width);
        for (index, part) in parts.iter().enumerate() {
            if index == 0 {
                write_out(&format!(
                    "    {}  {}\n",
                    theme::paint_bold(theme::BRAND_BRIGHT, &format!("{name:<name_width$}"), color),
                    theme::paint_dim(part, color)
                ));
            } else {
                write_out(&format!(
                    "{}{}\n",
                    " ".repeat(indent),
                    theme::paint_dim(part, color)
                ));
            }
        }
    }
    let footer = "No mandatory pipeline: reorder, skip, or mix stations freely. Subagents: Explore · Plan · researcher · code-reviewer · test-runner · ux-reviewer · file-picker · general-purpose.";
    write_out("\n");
    for part in theme::wrap_plain(footer, width.saturating_sub(4).max(24)) {
        write_out(&format!("  {}\n", theme::paint_dim(&part, color)));
    }
}

fn print_workflow_strip(agent: &Agent, color: bool) {
    let width = theme::terminal_width().min(100).max(48);
    let todos = agent.state.todos.lock().unwrap().clone();
    let mission = agent.state.mission.lock().unwrap().clone();
    let sub_count = agent.state.subagents.lock().unwrap().len();
    if todos.is_empty() && sub_count == 0 && mission.is_none() {
        return;
    }
    let mut parts: Vec<String> = Vec::new();
    if let Some(mission) = &mission {
        let (icon, col) = match mission.status.as_str() {
            "blocked" => ("✗", theme::ERROR),
            "done" => ("☒", theme::SUCCESS),
            _ => ("◎", theme::AMBER),
        };
        let total = mission.criteria.len();
        let done = mission.done_criteria();
        let label = if total > 0 {
            format!("goal {done}/{total} ({})", mission.status)
        } else {
            format!("goal ({})", mission.status)
        };
        parts.push(format!(
            "{} {} · /goal",
            theme::paint_hex(col, icon, color),
            theme::paint_hex(col, &label, color)
        ));
    }
    if !todos.is_empty() {
        let mut done = 0usize;
        let mut active = 0usize;
        let mut pending = 0usize;
        let mut active_text = String::new();
        for todo in &todos {
            let status = todo.get("status").and_then(|v| v.as_str()).unwrap_or("pending");
            match status {
                "completed" => done += 1,
                "in_progress" => {
                    active += 1;
                    active_text = todo
                        .get("content")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                }
                _ => pending += 1,
            }
        }
        parts.push(format!(
            "{} {}",
            theme::paint_hex(theme::SUCCESS, "☒", color),
            theme::paint_dim(&format!("{done} done"), color)
        ));
        if active > 0 {
            parts.push(format!(
                "{} {}",
                theme::paint_hex(theme::AMBER, "◐", color),
                theme::paint_hex(theme::TEXT, &format!("{active} active"), color)
            ));
            if !active_text.trim().is_empty() {
                parts.push(theme::paint_dim(&shorten(&active_text, width / 3), color));
            }
        }
        if pending > 0 {
            parts.push(format!(
                "{} {}",
                theme::paint_hex(theme::MUTED, "☐", color),
                theme::paint_dim(&format!("{pending} pending"), color)
            ));
        }
        parts.push(theme::paint_dim("/todos", color));
    }
    if sub_count > 0 {
        parts.push(format!(
            "{} {}",
            theme::paint_hex(theme::LAVENDER, "◆", color),
            theme::paint_dim(
                &format!(
                    "{sub_count} subagent{} · /subagents",
                    if sub_count == 1 { "" } else { "s" }
                ),
                color
            )
        ));
    }
    write_out(&format!("  {}\n", parts.join("  ·  ")));
}

fn print_mission(agent: &Agent, color: bool) {
    let state = agent.harness_state();
    let width = theme::terminal_width().min(110).max(48);
    let body_width = width.saturating_sub(6).max(28);
    let Some(mission) = &state.mission else {
        write_out("\n");
        for part in theme::wrap_plain(
            "No active long-horizon mission. Use /goal <goal> to persist a mission. Meccha will keep working through open criteria, survive compaction and resume, and run an independent read-only audit before treating it as complete.",
            body_width,
        ) {
            write_out(&format!("  {}\n", theme::paint_dim(&part, color)));
        }
        let open = state.open_work_lines();
        if !open.is_empty() {
            write_out(&format!(
                "\n  {} {}\n",
                theme::paint_dim("Session ledger:", color),
                theme::paint_dim(&format!("{} open item(s) in todos/tasks", open.len()), color)
            ));
        }
        write_out(&format!(
            "  {}\n",
            theme::paint_dim("Examples: /goal map the target's external attack surface · /goal status · /goal clear", color)
        ));
        return;
    };
    let (status_icon, status_col) = match mission.status.as_str() {
        "blocked" => ("✗", theme::ERROR),
        "done" => ("☒", theme::SUCCESS),
        _ => ("◐", theme::AMBER),
    };
    write_out(&format!(
        "\n  {} {} {}\n",
        theme::paint_bold(theme::BRAND_BRIGHT, "Long-horizon mission", color),
        theme::paint_hex(status_col, status_icon, color),
        theme::paint_hex(status_col, &mission.status, color)
    ));
    for (index, part) in theme::wrap_plain(mission.goal.trim(), body_width).iter().enumerate() {
        if index == 0 {
            write_out(&format!(
                "  {} {}\n",
                theme::paint_hex(theme::MUTED, &format!("{:<11}", "goal"), color),
                theme::paint_hex(theme::TEXT, part, color)
            ));
        } else {
            write_out(&format!("  {} {}\n", " ".repeat(11), theme::paint_hex(theme::TEXT, part, color)));
        }
    }
    let total = mission.criteria.len();
    let done = mission.done_criteria();
    let when = mission
        .updated_at
        .get(..16)
        .unwrap_or(&mission.updated_at)
        .replace('T', " ");
    let progress = format!(
        "{when} UTC · {done}/{total} criteria done · {} fact{} · {} artifact{}",
        mission.facts.len(),
        if mission.facts.len() == 1 { "" } else { "s" },
        mission.artifacts.len(),
        if mission.artifacts.len() == 1 { "" } else { "s" }
    );
    for (index, part) in theme::wrap_plain(&progress, width.saturating_sub(16).max(24)).iter().enumerate() {
        if index == 0 {
            write_out(&format!(
                "  {} {}\n",
                theme::paint_hex(theme::MUTED, &format!("{:<11}", "progress"), color),
                theme::paint_dim(part, color)
            ));
        } else {
            write_out(&format!("  {} {}\n", " ".repeat(11), theme::paint_dim(part, color)));
        }
    }
    let write_items = |label: &str, items: &[String], color: bool| {
        if items.is_empty() {
            return;
        }
        write_out(&format!(
            "  {}\n",
            theme::paint_hex(theme::LAVENDER, &format!("{label}:"), color)
        ));
        for item in items.iter().take(12) {
            for (index, part) in theme::wrap_plain(item, body_width.saturating_sub(4)).iter().enumerate() {
                if index == 0 {
                    write_out(&format!(
                        "    {} {}\n",
                        theme::paint_dim("·", color),
                        theme::paint_hex(theme::TEXT, part, color)
                    ));
                } else {
                    write_out(&format!("      {}\n", theme::paint_hex(theme::TEXT, part, color)));
                }
            }
        }
        if items.len() > 12 {
            write_out(&format!(
                "    {}\n",
                theme::paint_dim(&format!("… +{} more", items.len() - 12), color)
            ));
        }
    };
    if !mission.criteria.is_empty() {
        write_out(&format!(
            "  {}\n",
            theme::paint_hex(theme::LAVENDER, "Criteria:", color)
        ));
        for criterion in mission.criteria.iter().take(16) {
            let (mark, col) = match criterion.status.as_str() {
                "done" => ("✓", theme::SUCCESS),
                "in_progress" => ("◐", theme::AMBER),
                "blocked" => ("✗", theme::ERROR),
                _ => ("☐", theme::MUTED),
            };
            let text = if criterion.evidence.trim().is_empty() {
                criterion.text.clone()
            } else {
                format!("{} — {}", criterion.text, criterion.evidence)
            };
            for (index, part) in theme::wrap_plain(&text, body_width.saturating_sub(4)).iter().enumerate() {
                if index == 0 {
                    write_out(&format!(
                        "    {} {}\n",
                        theme::paint_hex(col, mark, color),
                        theme::paint_hex(if criterion.status == "done" { theme::MUTED } else { theme::TEXT }, part, color)
                    ));
                } else {
                    write_out(&format!("      {}\n", theme::paint_dim(part, color)));
                }
            }
        }
        if mission.criteria.len() > 16 {
            write_out(&format!(
                "    {}\n",
                theme::paint_dim(&format!("… +{} more criteria", mission.criteria.len() - 16), color)
            ));
        }
    }
    write_items("Next steps", &mission.next_steps, color);
    write_items("Blockers", &mission.blockers, color);
    write_items("Facts and evidence", &mission.facts, color);
    write_items("Artifacts", &mission.artifacts, color);
    let open_todos: Vec<String> = state
        .todos
        .iter()
        .filter(|todo| todo.get("status").and_then(|v| v.as_str()) != Some("completed"))
        .map(|todo| {
            format!(
                "[{}] {}",
                todo.get("status").and_then(|v| v.as_str()).unwrap_or("pending"),
                todo.get("content").and_then(|v| v.as_str()).unwrap_or("")
            )
        })
        .filter(|line| !line.ends_with("[] "))
        .collect();
    let open_tasks: Vec<String> = state
        .tasks
        .iter()
        .filter(|task| {
            let status = task.get("status").and_then(|v| v.as_str()).unwrap_or("pending");
            status != "completed" && status != "stopped"
        })
        .map(|task| {
            format!(
                "{} [{}] {}",
                task.get("id").and_then(|v| v.as_str()).unwrap_or("?"),
                task.get("status").and_then(|v| v.as_str()).unwrap_or("pending"),
                task.get("subject").and_then(|v| v.as_str()).unwrap_or("")
            )
        })
        .collect();
    if !open_todos.is_empty() || !open_tasks.is_empty() {
        write_out(&format!(
            "  {}\n",
            theme::paint_hex(theme::LAVENDER, "Session ledger:", color)
        ));
        for line in open_todos.iter().chain(open_tasks.iter()).take(10) {
            for (index, part) in theme::wrap_plain(line, body_width.saturating_sub(4)).iter().enumerate() {
                if index == 0 {
                    write_out(&format!("    {} {}\n", theme::paint_dim("·", color), theme::paint_hex(theme::TEXT, part, color)));
                } else {
                    write_out(&format!("      {}\n", theme::paint_hex(theme::TEXT, part, color)));
                }
            }
        }
    }
    write_out("\n");
    let footer = "Saved in this session's state.json · update with GoalUpdate · /goal clear removes this mission";
    for part in theme::wrap_plain(footer, width.saturating_sub(4).max(24)) {
        write_out(&format!("  {}\n", theme::paint_dim(&part, color)));
    }
}

fn print_subagent_list(records: &[SubagentRecord], color: bool) {
    write_out(&format!(
        "\n  {}\n",
        theme::paint_bold(theme::BRAND_BRIGHT, "Subagents in this session", color)
    ));
    write_out(&format!(
        "  {}  {}  {}  {}  {}  {}  {}\n",
        theme::paint_dim("#", color),
        theme::paint_dim(&format!("{:<12}", "TYPE"), color),
        theme::paint_dim(&format!("{:<8}", "STATUS"), color),
        theme::paint_dim(&format!("{:>5}", "TURNS"), color),
        theme::paint_dim(&format!("{:>5}", "TOOLS"), color),
        theme::paint_dim(&format!("{:>7}", "TIME"), color),
        theme::paint_dim("DESCRIPTION", color)
    ));
    let width = theme::terminal_width().min(112).max(48);
    let desc_width = width.saturating_sub(52).max(16);
    for (index, record) in records.iter().enumerate() {
        let status_hex = match record.status.as_str() {
            "running" => theme::AMBER,
            "done" => theme::SUCCESS,
            _ => theme::ERROR,
        };
        write_out(&format!(
            "  {}  {}  {}  {}  {}  {}  {}\n",
            theme::paint_hex(theme::BRAND, &format!("{}", index + 1), color),
            theme::paint_hex(theme::TEXT, &format!("{:<12}", shorten(&record.agent_type, 12)), color),
            theme::paint_hex(status_hex, &format!("{:<8}", record.status), color),
            theme::paint_dim(&format!("{:>5}", record.turns), color),
            theme::paint_dim(&format!("{:>5}", record.tool_calls), color),
            theme::paint_dim(&format!("{:>6.1}s", record.duration_ms as f64 / 1000.0), color),
            theme::paint_dim(&shorten(&record.description, desc_width), color)
        ));
    }
    let hint = "Use /subagents <number|id> to inspect cascading thinking, activity, and the final report.";
    write_out("\n");
    for part in theme::wrap_plain(hint, width.saturating_sub(4).max(24)) {
        write_out(&format!("  {}\n", theme::paint_dim(&part, color)));
    }
}

fn print_subagent_detail(record: &SubagentRecord, color: bool) {
    let width = theme::terminal_width().min(96).max(60);
    let status_hex = match record.status.as_str() {
        "running" => theme::AMBER,
        "done" => theme::SUCCESS,
        _ => theme::ERROR,
    };
    write_out(&format!(
        "\n  {} {} {}\n",
        theme::paint_hex(theme::LAVENDER, "◆", color),
        theme::paint_bold(theme::LAVENDER, &record.agent_type, color),
        theme::paint_dim(&format!("· {} · {}", record.description, subagent_short(&record.id)), color)
    ));
    write_out(&format!(
        "  {} {}  {} {}\n",
        theme::paint_hex(theme::MUTED, &format!("{:<9}", "status"), color),
        theme::paint_hex(status_hex, &record.status, color),
        theme::paint_hex(theme::MUTED, &format!("{:<9}", "model"), color),
        theme::paint_hex(theme::TEXT, &record.model, color)
    ));
    write_out(&format!(
        "  {} {} turns · {} tools · {:.1}s\n",
        theme::paint_hex(theme::MUTED, &format!("{:<9}", "stats"), color),
        record.turns,
        record.tool_calls,
        record.duration_ms as f64 / 1000.0
    ));
    write_out(&format!(
        "  {} {}\n",
        theme::paint_hex(theme::MUTED, &format!("{:<9}", "id"), color),
        theme::paint_dim(&record.id, color)
    ));
    write_out(&format!(
        "  {} {}\n",
        theme::paint_hex(theme::MUTED, &format!("{:<9}", "started"), color),
        theme::paint_dim(&record.started_at, color)
    ));

    write_out(&format!(
        "\n  {}\n",
        theme::paint_bold(theme::BRAND_BRIGHT, "Cascading thinking", color)
    ));
    let thinking_lines: Vec<&str> = record
        .thinking
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    if thinking_lines.is_empty() {
        write_out(&format!("  {}\n", theme::paint_dim("(no thinking recorded)", color)));
    } else {
        for line in thinking_lines {
            let trimmed = line.trim_end();
            let leading = trimmed.chars().take_while(|c| c.is_whitespace()).count();
            let mut content = trimmed.trim_start();
            let mut is_item = false;
            for marker in ["- ", "* ", "+ ", "• "] {
                if let Some(rest) = content.strip_prefix(marker) {
                    content = rest;
                    is_item = true;
                    break;
                }
            }
            let depth = (leading / 2 + if is_item { 1 } else { 0 }).min(4);
            let avail = width.saturating_sub(12 + depth * 2).max(24);
            for (idx, part) in theme::wrap_plain(content, avail).iter().enumerate() {
                let mut row = format!("  {} ", theme::paint_hex(theme::SUBTLE, "│", color));
                row.push_str(&"  ".repeat(depth));
                if is_item && idx == 0 {
                    row.push_str(&theme::paint_hex(theme::BRAND, "◆ ", color));
                } else if idx > 0 {
                    row.push_str("  ");
                }
                row.push_str(&theme::style_hex(
                    Some(theme::INACTIVE),
                    None,
                    "3",
                    part,
                    color,
                ));
                row.push('\n');
                write_out(&row);
            }
        }
    }

    write_out(&format!(
        "\n  {}\n",
        theme::paint_bold(theme::BRAND_BRIGHT, "Activity", color)
    ));
    if record.entries.is_empty() {
        write_out(&format!("  {}\n", theme::paint_dim("(no activity recorded)", color)));
    }
    for entry in &record.entries {
        match entry.kind.as_str() {
            "tool" => {
                let name = entry.name.as_deref().unwrap_or("Tool");
                write_out(&format!(
                    "  {} {} {}{}\n",
                    theme::paint_hex(theme::BRAND_BRIGHT, "⏺", color),
                    theme::paint_bold(theme::TEXT, name, color),
                    if entry.text.is_empty() { "".to_string() } else { format!("({})", shorten(&entry.text, width.saturating_sub(20))) },
                    ""
                ));
            }
            "tool_result" => {
                let lines: Vec<&str> = entry.text.lines().filter(|l| !l.trim().is_empty()).collect();
                let max = 4usize;
                for (i, line) in lines.iter().take(max).enumerate() {
                    let prefix = if i == 0 {
                        format!("    {}  ", theme::paint_hex(theme::SUBTLE, "⎿", color))
                    } else {
                        "       ".to_string()
                    };
                    let shown = shorten(line, width.saturating_sub(12));
                    let styled = if entry.is_error {
                        theme::paint_hex(theme::ERROR, &shown, color)
                    } else {
                        theme::paint_dim(&shown, color)
                    };
                    write_out(&format!("{prefix}{styled}\n"));
                }
                if lines.len() > max {
                    write_out(&format!(
                        "       {}\n",
                        theme::paint_dim(&format!("… +{} lines", lines.len() - max), color)
                    ));
                }
            }
            "text" => {
                let mut first_part = true;
                for line in entry.text.lines() {
                    if line.trim().is_empty() {
                        continue;
                    }
                    for part in theme::wrap_plain(line, width.saturating_sub(8)) {
                        let prefix = if first_part {
                            format!("  {} ", theme::paint_hex(theme::BRAND_BRIGHT, "⏺", color))
                        } else {
                            "    ".to_string()
                        };
                        first_part = false;
                        write_out(&format!(
                            "{prefix}{}\n",
                            theme::paint_hex(theme::TEXT, &part, color)
                        ));
                    }
                }
            }
            "notice" => {
                write_out(&format!(
                    "  {} {}\n",
                    theme::paint_hex(theme::SUBTLE, "·", color),
                    theme::paint_dim(&shorten(&entry.text, width.saturating_sub(6)), color)
                ));
            }
            _ => {}
        }
    }

    write_out(&format!(
        "\n  {}\n",
        theme::paint_bold(theme::BRAND_BRIGHT, "Final report", color)
    ));
    if record.report.trim().is_empty() {
        write_out(&format!("  {}\n", theme::paint_dim("(no report yet)", color)));
    } else {
        let mut in_code = false;
        for line in record.report.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with("```") {
                in_code = !in_code;
                continue;
            }
            if trimmed.is_empty() {
                write_out("\n");
                continue;
            }
            if in_code {
                for part in theme::wrap_plain(line, width.saturating_sub(8)) {
                    write_out(&format!(
                        "  {} {}\n",
                        theme::paint_hex(theme::SUBTLE, "│", color),
                        theme::style_hex(Some("e5e7eb"), None, "", &part, color)
                    ));
                }
                continue;
            }
            let leading = line.chars().take_while(|c| c.is_whitespace()).count();
            let depth = (leading / 2).min(3);
            let indent = "  ".repeat(depth);
            if let Some(rest) = trimmed.strip_prefix('#') {
                write_out(&format!(
                    "  {}{}\n",
                    indent,
                    theme::paint_bold(
                        theme::BRAND_BRIGHT,
                        rest.trim_start_matches('#').trim(),
                        color
                    )
                ));
            } else if let Some(rest) = trimmed
                .strip_prefix("- ")
                .or_else(|| trimmed.strip_prefix("* "))
                .or_else(|| trimmed.strip_prefix("+ "))
            {
                let avail = width.saturating_sub(10 + depth * 2).max(24);
                let parts = theme::wrap_plain(rest, avail);
                for (idx, part) in parts.iter().enumerate() {
                    if idx == 0 {
                        write_out(&format!(
                            "  {}{} {}\n",
                            indent,
                            theme::paint_hex(theme::AMBER, "•", color),
                            format_inline(part, color)
                        ));
                    } else {
                        write_out(&format!(
                            "  {}  {}\n",
                            indent,
                            format_inline(part, color)
                        ));
                    }
                }
            } else if let Some(rest) = trimmed.strip_prefix("> ") {
                let avail = width.saturating_sub(8 + depth * 2).max(24);
                for part in theme::wrap_plain(rest, avail) {
                    write_out(&format!(
                        "  {}{} {}\n",
                        indent,
                        theme::paint_dim("│", color),
                        theme::style_hex(Some(theme::INACTIVE), None, "3", &part, color)
                    ));
                }
            } else {
                let avail = width.saturating_sub(8 + depth * 2).max(24);
                for part in theme::wrap_plain(trimmed, avail) {
                    write_out(&format!("  {}{}\n", indent, format_inline(&part, color)));
                }
            }
        }
    }
    write_out("\n");
}

fn edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut cur = vec![0usize; b.len() + 1];
    for i in 1..=a.len() {
        cur[0] = i;
        for j in 1..=b.len() {
            let cost = if a[i - 1] == b[j - 1] { 0 } else { 1 };
            cur[j] = (prev[j] + 1).min(cur[j - 1] + 1).min(prev[j - 1] + cost);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[b.len()]
}

fn suggest_command(name: &str, entries: &[SlashEntry]) -> Option<String> {
    let mut best: Option<(usize, String)> = None;
    for entry in entries {
        let candidate = entry.command_plain();
        let distance = edit_distance(name, candidate);
        if distance <= 2 && best.as_ref().map(|(d, _)| distance < *d).unwrap_or(true) {
            best = Some((distance, entry.command().to_string()));
        }
    }
    best.map(|(_, name)| name)
}

pub async fn run_one_interactive_turn(agent: &mut Agent, prompt: &str, verbose: bool, color: bool) {
    let (tx, rx) = unbounded_channel();
    let opts = RenderOptions {
        format: OutputFormat::Text,
        include_partial: false,
        verbose,
        interactive: true,
        color,
    };
    let mut renderer = tokio::spawn(render_events(rx, opts));
    let interrupted = {
        let input = crate::input::TurnInput::start(true);
        let maybe_tx = Some(tx);
        let mut run = Box::pin(agent.run_turn(prompt, &maybe_tx));
        let mut interrupted = false;
        if let Some(input) = input.as_ref() {
            let session = input.session();
            tokio::select! {
                _ = &mut run => {}
                _ = session.wait_interrupt() => {
                    interrupted = true;
                }
            }
        } else {
            tokio::select! {
                _ = &mut run => {}
                _ = tokio::signal::ctrl_c() => {
                    interrupted = true;
                }
            }
        }
        drop(run);
        drop(maybe_tx);
        // Restore the terminal before printing the summary or next prompt.
        drop(input);
        interrupted
    };
    if interrupted {
        agent.abort_interrupted_turn();
    }
    // Flush the renderer, but never hang if another task still holds a sender.
    match tokio::time::timeout(std::time::Duration::from_millis(600), &mut renderer).await {
        Ok(_) => {}
        Err(_) => {
            renderer.abort();
            let _ = renderer.await;
            crate::input::clear_bottom_line();
        }
    }
    if interrupted {
        write_out(&format!(
            "\n  {} {} {}\n",
            theme::paint_hex(theme::AMBER, "■", color),
            theme::paint_bold(theme::TEXT, "Interrupted.", color),
            theme::paint_dim("Session kept · your next prompt can continue.", color)
        ));
    }
}

fn context_bar(estimate: usize, window: usize, color: bool) -> String {
    let window = window.max(1);
    let ratio = (estimate as f64 / window as f64).clamp(0.0, 1.0);
    let cells = 24usize;
    let filled = ((ratio * cells as f64).round() as usize).min(cells);
    let col = if ratio >= 0.8 {
        theme::ERROR
    } else if ratio >= 0.5 {
        theme::AMBER
    } else {
        theme::BRAND
    };
    let bar = format!("{}{}", "█".repeat(filled), "░".repeat(cells - filled));
    format!("{} {:.1}%", theme::paint_hex(col, &bar, color), ratio * 100.0)
}

fn print_theme_palette(color: bool) {
    write_out(&format!(
        "\n  {}\n",
        theme::paint_bold(theme::BRAND_BRIGHT, "Appearance", color)
    ));
    write_out(&format!(
        "  {} {}  {}\n\n",
        theme::paint_hex(theme::MUTED, &format!("{:<12}", "current"), color),
        theme::paint_hex(theme::TEXT, &theme::theme_display(), color),
        theme::paint_dim("saved in config.json", color)
    ));
    let current = theme::active_theme_name();
    for (name, description, background) in theme::THEME_PRESETS {
        let active = *name == current;
        let marker = if active {
            theme::paint_hex(theme::BRAND_BRIGHT, "●", color)
        } else {
            theme::paint_hex(theme::MUTED, "○", color)
        };
        let swatch = match background {
            Some(hex) => theme::paint_bg(theme::TEXT, hex, "      ", color),
            None => theme::paint_hex(theme::MUTED, "▒▒▒▒▒▒", color),
        };
        write_out(&format!(
            "  {} {} {}  {}\n",
            marker,
            swatch,
            theme::paint_bold(if active { theme::TEXT } else { theme::INACTIVE }, &format!("{name:<10}"), color),
            theme::paint_dim(description, color)
        ));
    }
    let width = theme::terminal_width().min(110).max(48);
    let hint = "Custom: /theme bg #102a3a  ·  Default: /theme off  ·  Also try /theme midnight, graphite, forest, plum, ocean";
    write_out("\n");
    for part in theme::wrap_plain(hint, width.saturating_sub(4).max(24)) {
        write_out(&format!("  {}\n", theme::paint_dim(&part, color)));
    }
}

fn print_git_diff(cwd: &Path, path: &str, color: bool) {
    let has_head = Command::new("git")
        .current_dir(cwd)
        .args(["rev-parse", "--verify", "HEAD"])
        .output()
        .map(|out| out.status.success())
        .unwrap_or(false);
    let mut command = Command::new("git");
    command.current_dir(cwd).arg("diff").arg("--no-color");
    if has_head {
        command.arg("HEAD");
    }
    if !path.is_empty() {
        command.arg("--").arg(path);
    }
    let output = match command.output() {
        Ok(output) => output,
        Err(err) => {
            write_out(&format!(
                "  {} {}\n",
                theme::paint_hex(theme::ERROR, "✗", color),
                theme::paint_hex(theme::ERROR, &format!("Could not run git: {err}"), color)
            ));
            return;
        }
    };
    if !output.status.success() {
        let message = String::from_utf8_lossy(&output.stderr).trim().to_string();
        write_out(&format!(
            "  {} {}\n",
            theme::paint_hex(theme::ERROR, "✗", color),
            theme::paint_hex(
                theme::ERROR,
                if message.is_empty() { "git diff failed." } else { &message },
                color
            )
        ));
        return;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    if text.trim().is_empty() {
        write_out(&format!(
            "\n  {}\n",
            theme::paint_dim("No changes relative to HEAD in the working tree.", color)
        ));
        return;
    }
    let width = theme::terminal_width().min(110).max(48);
    write_out(&format!(
        "\n  {}{}\n",
        theme::paint_bold(theme::BRAND_BRIGHT, "Working tree diff", color),
        theme::paint_dim(
            &format!("  {}", path),
            color
        )
    ));
    let max_lines = 220usize;
    let mut shown = 0usize;
    let mut skipped = 0usize;
    for line in text.lines() {
        if shown >= max_lines {
            skipped += 1;
            continue;
        }
        if line.starts_with("diff --git ") {
            write_out(&format!(
                "\n  {}\n",
                theme::paint_bold(theme::LAVENDER, &shorten(line, width.saturating_sub(4)), color)
            ));
        } else if line.starts_with("index ") || line.starts_with("--- ") || line.starts_with("+++ ") {
            write_out(&format!(
                "  {}\n",
                theme::paint_dim(&shorten(line, width.saturating_sub(4)), color)
            ));
        } else if line.starts_with("@@") {
            write_out(&format!(
                "  {}\n",
                theme::paint_hex(theme::LAVENDER, &shorten(line, width.saturating_sub(4)), color)
            ));
        } else if let Some(rest) = line.strip_prefix('+') {
            let content = shorten(&format!("+ {rest}"), width.saturating_sub(4));
            write_out(&format!(
                "  {}\n",
                theme::style_hex(Some("bbf7d0"), Some(theme::DIFF_ADD_BG), "", &content, color)
            ));
        } else if let Some(rest) = line.strip_prefix('-') {
            let content = shorten(&format!("- {rest}"), width.saturating_sub(4));
            write_out(&format!(
                "  {}\n",
                theme::style_hex(Some("fecdd3"), Some(theme::DIFF_DEL_BG), "", &content, color)
            ));
        } else {
            write_out(&format!(
                "  {}\n",
                theme::paint_dim(&shorten(line, width.saturating_sub(4)), color)
            ));
        }
        shown += 1;
    }
    if skipped > 0 {
        write_out(&format!(
            "\n  {}\n",
            theme::paint_dim(&format!("… +{skipped} diff lines hidden"), color)
        ));
    }
}

async fn print_doctor(agent: &Agent, color: bool) {
    let ok_mark = |ok: bool| {
        if ok {
            theme::paint_hex(theme::SUCCESS, "✓", color)
        } else {
            theme::paint_hex(theme::ERROR, "✗", color)
        }
    };
    let protocol = agent.runtime.provider.config.protocol.to_string();
    let endpoint = agent.runtime.provider.endpoint();
    let auth = if agent.runtime.provider.config.resolved_api_key().is_some() {
        "configured"
    } else {
        "keyless"
    };
    let models = agent.runtime.provider.list_models().await;
    write_out(&format!(
        "\n  {}\n",
        theme::paint_bold(theme::BRAND_BRIGHT, "Meccha doctor", color)
    ));
    write_out(&format!(
        "  {} {}  ·  {}/{}\n",
        theme::paint_hex(theme::MUTED, &format!("{:<10}", "version"), color),
        theme::paint_hex(theme::TEXT, &format!("meccha {VERSION}"), color),
        std::env::consts::OS,
        std::env::consts::ARCH
    ));
    write_out(&format!(
        "  {} {}\n",
        theme::paint_hex(theme::MUTED, &format!("{:<10}", "provider"), color),
        theme::paint_hex(theme::TEXT, &format!("{protocol} · {endpoint} · {auth}"), color)
    ));
    write_out(&format!(
        "  {} {}\n",
        theme::paint_hex(theme::MUTED, &format!("{:<10}", "model"), color),
        theme::paint_bold(theme::TEXT, &agent.model, color)
    ));
    match &models {
        Ok(list) => {
            let count = list.models.len();
            write_out(&format!(
                "  {} {}\n",
                theme::paint_hex(theme::MUTED, &format!("{:<10}", "models"), color),
                format!(
                    "{} model list reachable ({count} {})",
                    ok_mark(true),
                    if count == 1 { "model" } else { "models" }
                )
            ));
        }
        Err(err) => write_out(&format!(
            "  {} {}\n",
            theme::paint_hex(theme::MUTED, &format!("{:<10}", "models"), color),
            format!("{} model list unreachable — {err:#}", ok_mark(false))
        )),
    }
    let estimate = estimate_tokens(&agent.effective_system_prompt(), &agent.messages);
    let window = agent.runtime.context_window.max(1);
    write_out(&format!(
        "  {} {} {}\n",
        theme::paint_hex(theme::MUTED, &format!("{:<10}", "context"), color),
        theme::paint_hex(
            theme::TEXT,
            &format!(
                "~{} / {} tokens",
                theme::format_number(estimate),
                theme::format_number(window)
            ),
            color
        ),
        context_bar(estimate, window, color)
    ));
    write_out(&format!(
        "  {} {} memory · {} skills · {} commands · {} agents · {} MCP tools\n",
        theme::paint_hex(theme::MUTED, &format!("{:<10}", "loaded"), color),
        agent.runtime.loaded.memory_files.len(),
        agent.runtime.loaded.skills.len(),
        agent.runtime.loaded.commands.len(),
        agent.runtime.loaded.agents.len(),
        agent.runtime.mcp.tool_defs().len()
    ));
    write_out(&format!(
        "  {} {} · auto-review {} · theme {}\n",
        theme::paint_hex(theme::MUTED, &format!("{:<10}", "session"), color),
        agent.permissions.current_mode(),
        if agent.runtime.auto_verify { "on" } else { "off" },
        theme::theme_display()
    ));
    if !agent.runtime.loaded.warnings.is_empty() {
        write_out(&format!(
            "\n  {}\n",
            theme::paint_bold(theme::WARNING, "Warnings", color)
        ));
        for warning in &agent.runtime.loaded.warnings {
            write_out(&format!(
                "  {} {}\n",
                theme::paint_hex(theme::WARNING, "!", color),
                theme::paint_hex(theme::WARNING, warning, color)
            ));
        }
    }
    write_out(&format!(
        "\n  {} {}\n",
        ok_mark(models.is_ok()),
        theme::paint_dim("Use /model to list models, /status for session details.", color)
    ));
}

fn print_sessions(cwd: &Path, color: bool) {
    match list_sessions(Some(cwd)) {
        Ok(infos) if infos.is_empty() => write_out(&format!(
            "\n  {} {}\n",
            theme::paint_hex(theme::SUBTLE, "·", color),
            theme::paint_dim("No saved sessions for this directory.", color)
        )),
        Ok(infos) => {
            write_out(&paint("1", "Saved sessions in this directory:\n", color));
            for info in infos.into_iter().take(20) {
                let title: String = info.title.chars().take(60).collect();
                write_out(&format!(
                    "  {}  {}  {} msgs  {}\n",
                    paint("36", &info.id, color),
                    info.updated_at,
                    info.message_count,
                    title
                ));
            }
        }
        Err(err) => write_out(&format!("Could not list sessions: {err:#}\n")),
    }
}

fn expand_command_body(body: &str, args: &str) -> String {
    let mut prompt = body.replace("$ARGUMENTS", args.trim());
    for i in 1..=9 {
        let value = args.split_whitespace().nth(i - 1).unwrap_or("");
        prompt = prompt.replace(&format!("${i}"), value);
    }
    prompt
}

fn skill_invocation_prompt(skill: &crate::context::Skill, args: &str) -> String {
    format!(
        "<skill_content name=\"{}\">\nBase directory: {}\nArguments: {}\n\n{}\n\nPaths inside this skill resolve from the base directory above.\n</skill_content>",
        skill.name,
        skill.base_dir.display(),
        args.trim(),
        skill.body
    )
}

async fn run_one_interactive_turn_with(
    agent: &mut Agent,
    prompt: &str,
    allowed_tools: Option<Vec<String>>,
    model: Option<String>,
    verbose: bool,
    color: bool,
) {
    let previous_tools = agent.allowed_tools.clone();
    let previous_model = agent.model.clone();
    if let Some(tools) = allowed_tools {
        agent.allowed_tools = Some(tools);
    }
    if let Some(model) = model {
        agent.model = agent.runtime.model_for(Some(&model));
    }
    run_one_interactive_turn(agent, prompt, verbose, color).await;
    agent.allowed_tools = previous_tools;
    agent.model = previous_model;
}

async fn handle_slash(
    agent: &mut Agent,
    line: &str,
    color: bool,
    verbose: bool,
) -> Result<bool> {
    let raw = line.trim().trim_start_matches('/');
    let (cmd, args) = match raw.split_once(char::is_whitespace) {
        Some((c, rest)) => (c.to_ascii_lowercase(), rest.trim()),
        None => (raw.to_ascii_lowercase(), ""),
    };
    match cmd.as_str() {
        "exit" | "quit" | "q" => return Ok(true),
        "" | "help" | "h" | "?" | "commands" | "shortcuts" => print_command_palette(agent, color),
        "clear" | "new" | "reset" => {
            let mode = agent.permissions.current_mode().to_string();
            let old_id = agent.session_id.clone();
            let end = agent
                .runtime
                .hooks
                .run(
                    "SessionEnd",
                    &old_id,
                    &mode,
                    &json!({"reason": "clear"}),
                    None,
                )
                .await;
            for message in &end.system_messages {
                write_out(&format!("{message}\n"));
            }
            if verbose {
                for warning in &end.warnings {
                    write_out(&format!("Hook warning: {warning}\n"));
                }
            }
            agent.start_fresh_session()?;
            let start = agent
                .runtime
                .hooks
                .run(
                    "SessionStart",
                    &agent.session_id,
                    &mode,
                    &json!({"source": "clear"}),
                    None,
                )
                .await;
            for message in &start.system_messages {
                write_out(&format!("· {message}\n"));
            }
            if verbose {
                for warning in &start.warnings {
                    write_out(&format!("Hook warning: {warning}\n"));
                }
            }
            if !start.additional_context.is_empty() {
                agent.system_prompt.push_str(&format!(
                    "\n\n# Session context (from SessionStart hook)\n{}",
                    start.additional_context.join("\n\n")
                ));
            }
            write_out(&format!(
                "Started a new session {}.\n",
                paint("36", &agent.session_id, color)
            ));
        }
        "status" => {
            let usage = agent.state.total_usage();
            let estimate = estimate_tokens(&agent.effective_system_prompt(), &agent.messages);
            let mode = agent.permissions.current_mode();
            let sub_count = agent.state.subagents.lock().unwrap().len();
            write_out(&format!(
                "\n  {}\n",
                theme::paint_bold(theme::BRAND_BRIGHT, "Session status", color)
            ));
            write_out(&format!(
                "  {} {}\n",
                theme::paint_hex(theme::MUTED, &format!("{:<13}", "session"), color),
                theme::paint_hex(theme::TEXT, &agent.session_id, color)
            ));
            write_out(&format!(
                "  {} {}\n",
                theme::paint_hex(theme::MUTED, &format!("{:<13}", "model"), color),
                theme::paint_bold(theme::TEXT, &agent.model, color)
            ));
            write_out(&format!(
                "  {} {} · {}\n",
                theme::paint_hex(theme::MUTED, &format!("{:<13}", "provider"), color),
                theme::paint_hex(theme::TEXT, &agent.runtime.provider.config.protocol.to_string(), color),
                theme::paint_dim(&agent.runtime.provider.config.base_url, color)
            ));
            write_out(&format!(
                "  {} {}\n",
                theme::paint_hex(theme::MUTED, &format!("{:<13}", "permissions"), color),
                theme::paint_hex(mode_color(mode), &mode.to_string(), color)
            ));
            if let Some(mission) = agent.state.mission.lock().unwrap().clone() {
                let status_col = match mission.status.as_str() {
                    "blocked" => theme::ERROR,
                    "done" => theme::SUCCESS,
                    _ => theme::AMBER,
                };
                let width_now = theme::terminal_width().min(112).max(48);
                let goal_width = width_now.saturating_sub(34).max(20);
                write_out(&format!(
                    "  {} {} · {}\n",
                    theme::paint_hex(theme::MUTED, &format!("{:<13}", "mission"), color),
                    theme::paint_hex(status_col, &mission.status, color),
                    theme::paint_hex(theme::TEXT, &shorten(mission.goal.trim(), goal_width), color)
                ));
            }
            let width = theme::terminal_width().min(112).max(48);
            let estimate_text = theme::format_number(estimate);
            let window_text = theme::format_number(agent.runtime.context_window);
            let value = format!(
                "~{estimate_text} / {window_text} tokens ({} messages)",
                agent.messages.len()
            );
            let bar = context_bar(estimate, agent.runtime.context_window, color);
            let label = theme::paint_hex(theme::MUTED, &format!("{:<13}", "context"), color);
            let value_plain_len = value.chars().count();
            let bar_plain_len = theme::visible_width(&bar);
            if 2 + 13 + 1 + value_plain_len + 2 + bar_plain_len <= width {
                write_out(&format!(
                    "  {label} {}  {bar}\n",
                    theme::paint_hex(theme::TEXT, &value, color)
                ));
            } else {
                write_out(&format!(
                    "  {label} {}\n",
                    theme::paint_hex(theme::TEXT, &value, color)
                ));
                write_out(&format!("  {} {}\n", " ".repeat(13), bar));
            }
            write_out(&format!(
                "  {} {} in / {} out tokens\n",
                theme::paint_hex(theme::MUTED, &format!("{:<13}", "usage"), color),
                usage.input_tokens,
                usage.output_tokens
            ));
            write_out(&format!(
                "  {} {}\n",
                theme::paint_hex(theme::MUTED, &format!("{:<13}", "working dir"), color),
                theme::paint_hex(theme::TEXT, &theme::short_path(&agent.runtime.cwd), color)
            ));
            write_out(&format!(
                "  {} {} · auto-review {}\n",
                theme::paint_hex(theme::MUTED, &format!("{:<13}", "subagents"), color),
                sub_count,
                if agent.runtime.auto_verify { "on" } else { "off" }
            ));
            write_out(&format!(
                "  {} {}\n",
                theme::paint_hex(theme::MUTED, &format!("{:<13}", "theme"), color),
                theme::paint_hex(theme::TEXT, &theme::theme_display(), color)
            ));
        }
        "model" => {
            let width = theme::terminal_width().min(110).max(48);
            if args.is_empty() {
                match agent.runtime.provider.list_models().await {
                    Ok(list) if !list.models.is_empty() => {
                        write_out(&format!(
                            "\n  {} {}\n  {} {}\n\n",
                            theme::paint_bold(theme::BRAND_BRIGHT, "Models", color),
                            theme::paint_dim(&format!("from {}", agent.runtime.provider_source), color),
                            theme::paint_hex(theme::MUTED, &format!("{:<13}", "current"), color),
                            theme::paint_bold(theme::TEXT, &agent.model, color)
                        ));
                        for model in list.models {
                            let active = model.id == agent.model;
                            let marker = if active { "●" } else { "○" };
                            let marker_col = if active { theme::BRAND_BRIGHT } else { theme::MUTED };
                            let details = match (model.context_window, model.max_output) {
                                (Some(c), Some(m)) => format!(
                                    "context {} · max output {}",
                                    theme::format_number(c as usize),
                                    theme::format_number(m as usize)
                                ),
                                _ => String::new(),
                            };
                            write_out(&format!(
                                "  {} {}  {}\n",
                                theme::paint_hex(marker_col, marker, color),
                                theme::paint_bold(if active { theme::TEXT } else { theme::INACTIVE }, &model.id, color),
                                theme::paint_dim(&details, color)
                            ));
                        }
                    }
                    Ok(_) => write_out(&format!(
                        "\n  {} {}\n",
                        theme::paint_hex(theme::MUTED, "·", color),
                        theme::paint_dim(&format!("Model {} (provider listed no models)", agent.model), color)
                    )),
                    Err(err) => {
                        write_out(&format!(
                            "\n  {} {}\n",
                            theme::paint_hex(theme::ERROR, "✗", color),
                            theme::paint_hex(theme::ERROR, &format!("Could not list models for {}", agent.model), color)
                        ));
                        for part in theme::wrap_plain(&format!("{err:#}"), width.saturating_sub(6).max(24)) {
                            write_out(&format!("    {}\n", theme::paint_dim(&part, color)));
                        }
                    }
                }
            } else {
                agent.model = args.trim().to_string();
                if let Some(session) = &mut agent.session {
                    session.meta.model = agent.model.clone();
                }
                write_out(&format!(
                    "  {} Switched model to {}.\n",
                    theme::paint_hex(theme::SUCCESS, "✓", color),
                    theme::paint_bold(theme::TEXT, &agent.model, color)
                ));
            }
        }
        "provider" => {
            let summary = agent.runtime.provider.config.public_summary();
            let width = theme::terminal_width().min(110).max(48);
            let value_width = width.saturating_sub(18).max(24);
            write_out(&format!(
                "\n  {}\n",
                theme::paint_bold(theme::BRAND_BRIGHT, "Provider settings", color)
            ));
            for (label, key) in [
                ("protocol", "protocol"),
                ("base url", "base_url"),
                ("endpoint", "endpoint"),
                ("model", "model"),
                ("small model", "small_model"),
                ("max tokens", "max_tokens"),
                ("context", "context_window"),
                ("auth", "auth"),
            ] {
                let raw = summary.get(key).cloned().unwrap_or(serde_json::Value::Null);
                let (display, dim) = match &raw {
                    serde_json::Value::String(s) if !s.is_empty() => (s.clone(), false),
                    serde_json::Value::Number(n) => {
                        let value = n.as_u64().map(|v| theme::format_number(v as usize)).unwrap_or_else(|| n.to_string());
                        (value, false)
                    }
                    serde_json::Value::Null => ("(not set)".to_string(), true),
                    other => (other.to_string(), false),
                };
                let parts = theme::wrap_plain(&display, value_width);
                for (index, part) in parts.iter().enumerate() {
                    if index == 0 {
                        write_out(&format!(
                            "  {} {}\n",
                            theme::paint_hex(theme::MUTED, &format!("{label:<14}"), color),
                            if dim { theme::paint_dim(part, color) } else { theme::paint_hex(theme::TEXT, part, color) }
                        ));
                    } else {
                        write_out(&format!(
                            "  {} {}\n",
                            " ".repeat(14),
                            theme::paint_hex(theme::TEXT, part, color)
                        ));
                    }
                }
            }
            write_out(&format!(
                "\n  {}\n",
                theme::paint_dim("Secrets are never shown. Edit with /provider or config.json.", color)
            ));
        }
        "permissions" | "permission" | "perms" => {
            if args.is_empty() {
                let current = agent.permissions.current_mode();
                let width = theme::terminal_width().min(110).max(48);
                let desc_width = width.saturating_sub(25).max(24);
                write_out(&format!(
                    "\n  {}\n\n",
                    theme::paint_bold(theme::BRAND_BRIGHT, "Permission mode", color)
                ));
                let modes = [
                    (PermissionMode::Default, "Read-only tools work. Edits and mutating shell ask first."),
                    (PermissionMode::AcceptEdits, "Edits inside the workspace are auto-approved. Shell still asks."),
                    (PermissionMode::Plan, "Explore and plan only. Edits and mutating commands are blocked."),
                    (PermissionMode::BypassPermissions, "Allow tools, except deny rules, hook denials, and dangerous commands."),
                    (PermissionMode::DontAsk, "Never prompt. Unapproved edits and commands are denied."),
                ];
                for (mode, desc) in modes {
                    let marker = if mode == current { "●" } else { "○" };
                    let parts = theme::wrap_plain(desc, desc_width);
                    for (index, part) in parts.iter().enumerate() {
                        if index == 0 {
                            write_out(&format!(
                                "  {} {}  {}\n",
                                theme::paint_hex(if mode == current { theme::BRAND_BRIGHT } else { theme::MUTED }, marker, color),
                                theme::paint_hex(if mode == current { theme::TEXT } else { theme::INACTIVE }, &format!("{:<18}", mode.to_string()), color),
                                theme::paint_dim(part, color)
                            ));
                        } else {
                            write_out(&format!(
                                "{}{}\n",
                                " ".repeat(24),
                                theme::paint_dim(part, color)
                            ));
                        }
                    }
                }
                write_out(&format!(
                    "\n  {}\n",
                    theme::paint_dim("Change with /permissions <mode>.", color)
                ));
            } else {
                let mode: PermissionMode = args.parse()?;
                agent.permissions.set_mode(mode);
                write_out(&format!(
                    "  {} Permission mode set to {}.\n",
                    theme::paint_hex(theme::SUCCESS, "✓", color),
                    theme::paint_bold(mode_color(mode), &mode.to_string(), color)
                ));
            }
        }
        "plan" => {
            if args.is_empty() {
                agent.permissions.set_mode(PermissionMode::Plan);
                write_out("Plan mode is on. Edits and mutating shell commands are blocked until you approve a plan.\n");
            } else {
                let prompt = format!(
                    "Enter plan mode with EnterPlanMode, investigate the codebase, and produce a concrete implementation plan for this request. Do not edit files.\n\nRequest: {args}"
                );
                run_one_interactive_turn(agent, &prompt, verbose, color).await;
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
            run_one_interactive_turn(agent, &prompt, verbose, color).await;
        }
        "init" => {
            let prompt = "Analyze this repository and create or update MECCHA.md at the project root. Include: project purpose, architecture and key directories, build/test/lint commands, important conventions, and gotchas. Read existing MECCHA.md/AGENTS.md first if present and preserve accurate content. Keep it concise and factual. Do not include secrets.";
            run_one_interactive_turn(agent, prompt, verbose, color).await;
        }
        "research" => {
            if args.trim().is_empty() {
                write_out(&format!(
                    "  {} Usage: /research <question or topic>\n",
                    theme::paint_hex(theme::ERROR, "✗", color)
                ));
            } else {
                let prompt = format!(
                    "Research this question thoroughly and return a concise, evidence-based report:\n{}\n\nMethod:\n- Break the question into 2-4 focused sub-questions.\n- Use WebSearch to find sources; prefer primary sources (papers, official docs, original data).\n- Use WebFetch to read the most relevant pages directly. Use the researcher Agent when isolated web research would keep context clean.\n- Cross-check key claims across independent sources when possible.\n- Cite every external claim inline with its URL. Never invent sources, titles, dates, numbers, or quotes.\n- If a search backend fails or returns weak results, retry with simpler terms or fetch known authoritative URLs (for example arXiv, Wikipedia, or official documentation).\n- Separate established evidence from inference and open questions.\n\nReturn: a short summary, key findings grouped by theme, caveats/open questions, and a numbered Sources list with URLs.",
                    args.trim()
                );
                run_one_interactive_turn(agent, &prompt, verbose, color).await;
            }
        }
        "workflow" | "stations" => print_workflow_overview(color),
        "spec" => {
            if args.trim().is_empty() {
                write_out(&format!(
                    "  {} Usage: /spec <task or feature>\n",
                    theme::paint_hex(theme::ERROR, "✗", color)
                ));
            } else {
                let prompt = format!(
                    "Create a concise, implementation-ready specification for the request below.\n\nRequest: {}\n\nInspect the relevant repository files first so the spec is grounded in the actual codebase. Save it to `.meccha/specs/<short-slug>.md` (create the directory if needed), then summarize it briefly in your reply. Only ask the user a question if a missing decision truly blocks the spec; otherwise choose the smallest reasonable assumption and state it explicitly.\n\nInclude only what the task needs from:\n- Goal and user-visible outcome\n- Constraints and non-goals\n- Acceptance criteria (observable checks)\n- Affected components or files\n- Test and verification plan\n- Risks, edge cases, and open questions\n\nDo not implement code in this turn. Keep it minimal for small tasks and expand only when the work needs it.",
                    args.trim()
                );
                run_one_interactive_turn(agent, &prompt, verbose, color).await;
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
            run_one_interactive_turn(agent, &prompt, verbose, color).await;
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
            run_one_interactive_turn(agent, &prompt, verbose, color).await;
        }
        "goal" | "mission" => {
            let trimmed = args.trim();
            let lower = trimmed.to_ascii_lowercase();
            match lower.as_str() {
                "" | "status" | "show" => print_mission(agent, color),
                "clear" | "off" | "reset" | "stop" => {
                    if agent.state.mission.lock().unwrap().is_none() {
                        write_out(&format!(
                            "  {} No active mission to clear.\n",
                            theme::paint_dim("·", color)
                        ));
                    } else {
                        agent.clear_mission()?;
                        write_out(&format!(
                            "  {} Mission cleared. Session todos and managed tasks remain.\n",
                            theme::paint_hex(theme::SUCCESS, "✓", color)
                        ));
                    }
                }
                "help" => {
                    write_out(&format!(
                        "\n  {} /goal <goal> · /goal status · /goal clear\n  {}\n\n",
                        theme::paint_bold(theme::BRAND_BRIGHT, "Mission:", color),
                        theme::paint_dim("Open-ended goals persist across compaction and resume, auto-continue while work remains, and get an independent audit before finishing.", color)
                    ));
                }
                _ => {
                    agent.set_mission_goal(trimmed)?;
                    write_out(&format!(
                        "  {} Long-horizon mission set. Meccha will keep working through open criteria, survive compaction and resume, and run an independent read-only audit before finishing.\n",
                        theme::paint_hex(theme::SUCCESS, "✓", color)
                    ));
                    print_mission(agent, color);
                }
            }
        }
        "compact" => match agent.compact_now(&None).await {
            Ok(message) => write_out(&format!("{message}\n")),
            Err(err) => write_out(&format!("Compaction failed: {err:#}\n")),
        },
        "theme" | "appearance" | "background" | "bg" => {
            let trimmed = args.trim();
            if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("list") {
                print_theme_palette(color);
            } else {
                let lower = trimmed.to_ascii_lowercase();
                let (name, background): (String, Option<String>);
                if matches!(lower.as_str(), "off" | "default" | "meccha" | "none") {
                    name = "default".to_string();
                    background = None;
                } else if let Some(rest) = trimmed.strip_prefix("bg ") {
                    match theme::normalize_hex(rest) {
                        Some(hex) => {
                            name = "custom".to_string();
                            background = Some(hex);
                        }
                        None => {
                            write_out(&format!(
                                "  {} {}\n",
                                theme::paint_hex(theme::ERROR, "✗", color),
                                theme::paint_hex(theme::ERROR, "Background must be a 6-digit hex color, for example /theme bg #102a3a.", color)
                            ));
                            return Ok(false);
                        }
                    }
                } else if trimmed.starts_with('#') || (trimmed.len() == 6 && trimmed.chars().all(|c| c.is_ascii_hexdigit())) {
                    match theme::normalize_hex(trimmed) {
                        Some(hex) => {
                            name = "custom".to_string();
                            background = Some(hex);
                        }
                        None => {
                            write_out(&format!(
                                "  {} {}\n",
                                theme::paint_hex(theme::ERROR, "✗", color),
                                theme::paint_hex(theme::ERROR, "Color must be a 6-digit hex value, for example /theme #102a3a.", color)
                            ));
                            return Ok(false);
                        }
                    }
                } else if let Some(resolved) = theme::resolve_theme(trimmed) {
                    match resolved {
                        Some(hex) => {
                            name = lower;
                            background = Some(hex.to_string());
                        }
                        None => {
                            name = "default".to_string();
                            background = None;
                        }
                    }
                } else {
                    write_out(&format!(
                        "  {} {} {}\n",
                        theme::paint_hex(theme::ERROR, "✗", color),
                        theme::paint_hex(theme::ERROR, &format!("Unknown theme '{trimmed}'."), color),
                        theme::paint_dim("Run /theme to list presets.", color)
                    ));
                    return Ok(false);
                }
                let had_background = theme::active_background().is_some();
                let mut app = load_app_config().unwrap_or_default();
                app.theme = if name == "default" { None } else { Some(name.clone()) };
                app.background = background.clone();
                save_app_config(&app)?;
                theme::set_theme(&name, background.as_deref());
                if color && (had_background || background.is_some()) {
                    theme::clear_screen(color);
                    print_banner(agent, color);
                }
                write_out(&format!(
                    "  {} Theme set to {}. Saved to config.\n",
                    theme::paint_hex(theme::SUCCESS, "✓", color),
                    theme::paint_bold(theme::TEXT, &theme::theme_display(), color)
                ));
            }
        }
        "diff" => print_git_diff(&agent.runtime.cwd, args.trim(), color),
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
            run_one_interactive_turn(agent, &prompt, verbose, color).await;
        }
        "context" => {
            let system_prompt = agent.effective_system_prompt();
            let estimate = estimate_tokens(&system_prompt, &agent.messages);
            let window = agent.runtime.context_window.max(1);
            write_out(&format!(
                "\n  {}\n",
                theme::paint_bold(theme::BRAND_BRIGHT, "Context window", color)
            ));
            write_out(&format!(
                "  {} ~{} tokens of {} · {} messages\n",
                context_bar(estimate, window, color),
                theme::format_number(estimate),
                theme::format_number(window),
                agent.messages.len()
            ));
            write_out(&format!(
                "  {} ~{} tokens ({} chars)\n",
                theme::paint_hex(theme::MUTED, &format!("{:<14}", "system prompt"), color),
                theme::format_number(system_prompt.len() / 4),
                theme::format_number(system_prompt.len())
            ));
            write_out(&format!(
                "  {} {} memory · {} skills · {} commands · {} agents · {} MCP tools\n",
                theme::paint_hex(theme::MUTED, &format!("{:<14}", "loaded"), color),
                agent.runtime.loaded.memory_files.len(),
                agent.runtime.loaded.skills.len(),
                agent.runtime.loaded.commands.len(),
                agent.runtime.loaded.agents.len(),
                agent.runtime.mcp.tool_defs().len()
            ));
            write_out(&format!(
                "  {}\n",
                theme::paint_dim("Auto-compaction runs at 80% of the context window.", color)
            ));
        }
        "cost" => {
            let usage = agent.state.total_usage();
            write_out(&format!(
                "\n  {}\n",
                theme::paint_bold(theme::BRAND_BRIGHT, "Session tokens", color)
            ));
            for (label, value) in [
                ("input", usage.input_tokens),
                ("output", usage.output_tokens),
                ("cache read", usage.cache_read_input_tokens),
                ("cache write", usage.cache_creation_input_tokens),
                ("total", usage.total()),
            ] {
                write_out(&format!(
                    "  {} {}\n",
                    theme::paint_hex(theme::MUTED, &format!("{label:<13}"), color),
                    theme::paint_hex(theme::TEXT, &theme::format_number(value as usize), color)
                ));
            }
            let width = theme::terminal_width().min(110).max(48);
            let price = if let Some(pricing) = agent.runtime.provider.config.pricing.as_ref() {
                if pricing.configured() {
                    format!("estimated ${:.4} from configured provider pricing", usage.cost_usd(pricing))
                } else {
                    "provider pricing is not configured; no cost estimate is invented".to_string()
                }
            } else {
                "provider pricing is not configured; no cost estimate is invented".to_string()
            };
            for (index, part) in theme::wrap_plain(&price, width.saturating_sub(18).max(24)).iter().enumerate() {
                if index == 0 {
                    write_out(&format!(
                        "  {} {}\n",
                        theme::paint_hex(theme::MUTED, &format!("{:<13}", "price"), color),
                        theme::paint_dim(part, color)
                    ));
                } else {
                    write_out(&format!(
                        "  {} {}\n",
                        " ".repeat(13),
                        theme::paint_dim(part, color)
                    ));
                }
            }
        }
        "memory" => {
            if agent.runtime.loaded.memory_files.is_empty() {
                write_out(&format!(
                    "\n  {} {}\n",
                    theme::paint_hex(theme::SUBTLE, "·", color),
                    theme::paint_dim("No MECCHA.md/AGENTS.md/rules memory files are loaded.", color)
                ));
            } else {
                write_out(&format!(
                    "\n  {} {}\n",
                    theme::paint_bold(theme::BRAND_BRIGHT, "Loaded memory files", color),
                    theme::paint_dim(&format!("· {}", agent.runtime.loaded.memory_files.len()), color)
                ));
                for file in &agent.runtime.loaded.memory_files {
                    write_out(&format!(
                        "  {} {}\n",
                        theme::paint_hex(theme::SUBTLE, "·", color),
                        theme::paint_hex(theme::TEXT, file, color)
                    ));
                }
            }
        }
        "skills" => {
            if agent.runtime.loaded.skills.is_empty() {
                write_out(&format!(
                    "\n  {} {}\n",
                    theme::paint_hex(theme::SUBTLE, "·", color),
                    theme::paint_dim("No skills found. Create .meccha/skills/<name>/SKILL.md or run /evolve.", color)
                ));
            } else {
                let width = theme::terminal_width().min(110).max(48);
                for skill in agent.runtime.loaded.skills.values() {
                    write_out(&format!(
                        "  {} {}\n",
                        theme::paint_hex(theme::LAVENDER, "◆", color),
                        theme::paint_bold(theme::LAVENDER, &skill.name, color)
                    ));
                    for part in theme::wrap_plain(&skill.description, width.saturating_sub(6).max(24)) {
                        write_out(&format!("    {}\n", theme::paint_dim(&part, color)));
                    }
                    write_out(&format!(
                        "    {}\n",
                        theme::paint_dim(&format!("{}", skill.path.display()), color)
                    ));
                }
            }
        }
        "agents" => {
            let width = theme::terminal_width().min(110).max(48);
            let desc_width = width.saturating_sub(6).max(24);
            let count = agent.runtime.loaded.agents.len();
            write_out(&format!(
                "\n  {} {}\n",
                theme::paint_bold(theme::BRAND_BRIGHT, "Available subagent types", color),
                theme::paint_dim(&format!("· {count}"), color)
            ));
            for agent_def in agent.runtime.loaded.agents.values() {
                let tag = if agent_def.builtin { "built-in" } else { "custom" };
                write_out(&format!(
                    "  {} {}  {}\n",
                    theme::paint_hex(theme::LAVENDER, "◆", color),
                    theme::paint_bold(theme::LAVENDER, &agent_def.name, color),
                    theme::paint_dim(&format!("[{tag}]"), color)
                ));
                for part in theme::wrap_plain(&agent_def.description, desc_width) {
                    write_out(&format!(
                        "    {}\n",
                        theme::paint_dim(&part, color)
                    ));
                }
            }
            write_out(&format!(
                "\n  {}\n",
                theme::paint_dim("Inspect runs from this session with /subagents; run /workflow for stations.", color)
            ));
        }
        "subagents" | "subagent" => {
            let records = agent.state.subagents.lock().unwrap().clone();
            if records.is_empty() {
                let width = theme::terminal_width().min(110).max(48);
                write_out("\n");
                for part in theme::wrap_plain(
                    "No subagents have been spawned in this session. Ask Meccha to delegate work with Explore, Plan, researcher, code-reviewer, test-runner, ux-reviewer, file-picker, or general-purpose.",
                    width.saturating_sub(4).max(24),
                ) {
                    write_out(&format!("  {}\n", theme::paint_dim(&part, color)));
                }
            } else {
                let selected = if args.trim().is_empty() {
                    print_subagent_list(&records, color);
                    write_out(&format!(
                        "  {} ",
                        theme::paint_hex(theme::LAVENDER, "Select [number or id] · Esc cancels ›", color)
                    ));
                    match crate::input::read_line_prompt() {
                        crate::input::LineOutcome::Line(answer) if !answer.is_empty() => {
                            pick_subagent(&records, &answer)
                        }
                        crate::input::LineOutcome::Cancelled
                        | crate::input::LineOutcome::Interrupted => {
                            write_out(&prompt_hint(color, "Selection cancelled."));
                            None
                        }
                        _ => None,
                    }
                } else {
                    pick_subagent(&records, args.trim())
                };
                match selected {
                    Some(record) => print_subagent_detail(&record, color),
                    None if !args.trim().is_empty() => write_out(&format!(
                        "  {} {}\n",
                        theme::paint_hex(theme::ERROR, "✗", color),
                        theme::paint_hex(theme::ERROR, &format!("No subagent matches '{}'.", args.trim()), color)
                    )),
                    None => {}
                }
            }
        }
        "mcp" => {
            let statuses = agent.runtime.mcp.statuses();
            if statuses.is_empty() {
                write_out(&format!(
                    "\n  {} {}\n",
                    theme::paint_hex(theme::SUBTLE, "·", color),
                    theme::paint_dim("No MCP servers connected. Configure servers in .meccha/mcp.json or .meccha/settings.json.", color)
                ));
            } else {
                for status in statuses {
                    write_out(&format!(
                        "  {} [{}] — {} tools{}\n",
                        status.name,
                        status.status,
                        status.tools,
                        status.error.map(|e| format!(" — {e}")).unwrap_or_default()
                    ));
                }
            }
        }
        "hooks" => {
            if agent.runtime.hooks.hooks.is_empty() {
                write_out(&format!(
                    "\n  {} {}\n",
                    theme::paint_hex(theme::SUBTLE, "·", color),
                    theme::paint_dim("No hooks configured. Add hooks under .meccha/settings.json.", color)
                ));
            } else {
                let mut events: Vec<&String> = agent.runtime.hooks.hooks.keys().collect();
                events.sort();
                for event in events {
                    let count = agent.runtime.hooks.hooks[event].len();
                    write_out(&format!("  {event}: {count} matcher(s)\n"));
                }
            }
        }
        "todos" | "todo" => {
            let todos = agent.state.todos.lock().unwrap().clone();
            if todos.is_empty() {
                write_out(&format!(
                    "\n  {} {}\n",
                    theme::paint_hex(theme::SUBTLE, "·", color),
                    theme::paint_dim("No todos. The task list appears when Meccha plans multi-step work.", color)
                ));
            } else {
                write_out(&format!(
                    "\n  {}\n",
                    theme::paint_bold(theme::BRAND_BRIGHT, "Task checklist", color)
                ));
                for todo in todos {
                    let status = todo.get("status").and_then(|v| v.as_str()).unwrap_or("pending");
                    let (mark, col) = match status {
                        "completed" => ("☒", theme::SUCCESS),
                        "in_progress" => ("◐", theme::AMBER),
                        _ => ("☐", theme::MUTED),
                    };
                    write_out(&format!(
                        "  {} {}\n",
                        theme::paint_hex(col, mark, color),
                        theme::paint_hex(if status == "completed" { theme::INACTIVE } else { theme::TEXT }, todo.get("content").and_then(|v| v.as_str()).unwrap_or(""), color)
                    ));
                }
            }
        }
        "tasks" => {
            let background = list_background_tasks(&agent.state);
            let tasks = agent.state.tasks.lock().unwrap().clone();
            let no_background = background.trim() == "No background tasks.";
            if no_background && tasks.is_empty() {
                write_out(&format!(
                    "\n  {} {}\n",
                    theme::paint_hex(theme::SUBTLE, "·", color),
                    theme::paint_dim("No background processes or managed tasks.", color)
                ));
            } else {
                write_out(&format!(
                    "\n  {}\n",
                    theme::paint_bold(theme::BRAND_BRIGHT, "Tasks & processes", color)
                ));
                if !no_background {
                    for line in background.lines() {
                        let trimmed = line.trim();
                        if trimmed.is_empty() || trimmed == "Background tasks:" {
                            continue;
                        }
                        write_out(&format!(
                            "  {} {}\n",
                            theme::paint_hex(theme::AMBER, "▸", color),
                            theme::paint_dim(trimmed.trim_start_matches("- "), color)
                        ));
                    }
                }
                for task in tasks {
                    let status = task.get("status").and_then(|v| v.as_str()).unwrap_or("pending");
                    let (mark, col) = match status {
                        "completed" => ("☒", theme::SUCCESS),
                        "in_progress" | "running" => ("◐", theme::AMBER),
                        "stopped" => ("✗", theme::ERROR),
                        _ => ("☐", theme::MUTED),
                    };
                    write_out(&format!(
                        "  {} {} {}\n",
                        theme::paint_hex(col, mark, color),
                        theme::paint_hex(theme::AMBER, task.get("id").and_then(|v| v.as_str()).unwrap_or("?"), color),
                        theme::paint_hex(theme::TEXT, task.get("subject").and_then(|v| v.as_str()).unwrap_or(""), color)
                    ));
                }
            }
        }
        "undo" => {
            let ctx = agent.tool_context();
            match undo_last_checkpoint(&ctx) {
                Ok(message) => write_out(&format!("{message}\n")),
                Err(err) => write_out(&format!("Undo failed: {err:#}\n")),
            }
        }
        "rewind" => {
            let ctx = agent.tool_context();
            let count = if args.trim().is_empty() {
                1
            } else {
                match args.trim().parse::<usize>() {
                    Ok(value) if value >= 1 => value,
                    _ => {
                        write_out("Usage: /rewind [positive number of checkpoints]\n");
                        return Ok(false);
                    }
                }
            };
            match rewind_checkpoints(&ctx, count) {
                Ok(message) => write_out(&format!("{message}\n")),
                Err(err) => write_out(&format!("Rewind failed: {err:#}\n")),
            }
        }
        "checkpoints" => {
            let ctx = agent.tool_context();
            write_out(&format!("{}\n", list_checkpoints(&ctx)));
        }
        "rename" => {
            let name = args.trim();
            if name.is_empty() {
                let current = agent
                    .session_meta()
                    .and_then(|meta| meta.title.clone())
                    .unwrap_or_else(|| "(untitled)".to_string());
                write_out(&format!("Current session name: {current}\nUsage: /rename <name>\n"));
            } else if let Some(session) = agent.session.as_mut() {
                session.set_title(name)?;
                write_out(&format!("Renamed session to: {name}\n"));
            } else {
                write_out("Session persistence is disabled (--no-persist); cannot rename.\n");
            }
        }
        "sessions" => print_sessions(&agent.runtime.cwd, color),
        "resume" => {
            let loaded = if args.is_empty() {
                SessionStore::latest(&agent.runtime.cwd)?
            } else {
                Some(SessionStore::open(&agent.runtime.cwd, args.trim())?)
            };
            match loaded {
                Some((store, messages)) => {
                    let id = store.id().to_string();
                    let count = messages.len();
                    agent.load_session(store, messages);
                    agent.permissions.set_mode(agent.runtime.initial_permission_mode);
                    write_out(&format!(
                        "Resumed session {} ({count} messages).\n",
                        paint("36", &id, color)
                    ));
                }
                None => write_out("No saved session found for this directory.\n"),
            }
        }
        "export" => {
            let meta = agent.session_meta().cloned();
            let markdown = export_markdown(&agent.messages, meta.as_ref());
            let path = if args.is_empty() {
                agent.runtime.cwd.join(format!("meccha-session-{}.md", &agent.session_id.chars().take(8).collect::<String>()))
            } else {
                crate::config::resolve_user_path(args, &agent.runtime.cwd)
            };
            std::fs::write(&path, markdown)?;
            write_out(&format!("Exported session to {}.\n", path.display()));
        }
        "learn" => {
            if args.trim().is_empty() {
                write_out("Usage: /learn <durable lesson>\n");
            } else {
                evolve::record_lesson(&agent.runtime.cwd, args)?;
                agent
                    .system_prompt
                    .push_str(&format!("\n- Learned lesson: {}\n", args.trim()));
                write_out("Saved lesson to .meccha/lessons.jsonl. It is active now and in future sessions.\n");
            }
        }
        "evolve" => {
            if agent.messages.len() < 2 {
                write_out("Not enough conversation to learn from yet. Complete a task first.\n");
            } else {
                write_out("Deriving a reusable skill from this session…\n");
                let name = if args.trim().is_empty() { None } else { Some(args.trim()) };
                match evolve::propose_skill(&agent.runtime, &agent.messages, name).await {
                    Ok((skill_name, markdown)) => match evolve::save_skill(&agent.runtime.cwd, &skill_name, &markdown) {
                        Ok(path) => write_out(&format!(
                            "Saved skill {} to {}. It will be loaded next session.\n",
                            paint("36", &skill_name, color),
                            path.display()
                        )),
                        Err(err) => write_out(&format!("Could not save skill: {err:#}\n")),
                    },
                    Err(err) => write_out(&format!("Could not generate skill: {err:#}\n")),
                }
            }
        }
        other => {
            if let Some(command) = agent.runtime.loaded.commands.get(other).cloned() {
                let prompt = expand_command_body(&command.body, args);
                run_one_interactive_turn_with(
                    agent,
                    &prompt,
                    command.allowed_tools.clone(),
                    command.model.clone(),
                    verbose,
                    color,
                )
                .await;
            } else if let Some(skill) = agent.runtime.loaded.skills.get(other).cloned() {
                if !skill.user_invocable {
                    write_out(&format!(
                        "Skill '{}' is not user-invocable. Ask the model to load it with the Skill tool instead.\n",
                        skill.name
                    ));
                } else {
                    let prompt = skill_invocation_prompt(&skill, args);
                    run_one_interactive_turn_with(
                        agent,
                        &prompt,
                        skill.allowed_tools.clone(),
                        skill.model.clone(),
                        verbose,
                        color,
                    )
                    .await;
                }
            } else {
                let entries = all_slash_entries(agent);
                write_out(&format!(
                    "  {} {}\n",
                    theme::paint_hex(theme::ERROR, "✗", color),
                    theme::paint_hex(theme::ERROR, &format!("Unknown command '/{other}'."), color)
                ));
                if let Some(guess) = suggest_command(other, &entries) {
                    write_out(&format!(
                        "  {} Did you mean {}?\n",
                        theme::paint_dim("·", color),
                        theme::paint_bold(theme::BRAND_BRIGHT, &guess, color)
                    ));
                }
                write_out(&format!(
                    "  {}\n",
                    theme::paint_dim("Type / for the command palette, or press Tab to complete.", color)
                ));
            }
        }
    }
    Ok(false)
}

pub async fn run_repl(mut agent: Agent, verbose: bool, color: bool) -> Result<()> {
    let history_path = agent.runtime.config_dir.join("history.txt");
    if let Some(parent) = history_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut editor: Editor<MecchaHelper, DefaultHistory> = Editor::new()?;
    editor.set_helper(Some(MecchaHelper::new(&agent, color)));
    editor.set_completion_type(CompletionType::List);
    let _ = editor.load_history(&history_path);
    // Treat a lone Esc as a key press quickly, and clear the input line on it.
    editor.set_keyseq_timeout(Some(25));
    let _ = editor.bind_sequence(
        rustyline::KeyEvent::from('\x1b'),
        rustyline::Cmd::Interrupt,
    );
    let saved = &agent.runtime.app_config;
    let mut theme_name = saved.theme.clone().unwrap_or_else(|| "default".to_string());
    if theme_name == "default" && saved.background.is_some() {
        theme_name = "custom".to_string();
    }
    let theme_bg = if theme_name == "custom" {
        saved.background.as_deref().and_then(theme::normalize_hex)
    } else if let Some(resolved) = theme::resolve_theme(&theme_name) {
        resolved.map(str::to_string)
    } else {
        saved.background.as_deref().and_then(theme::normalize_hex)
    };
    theme::set_theme(&theme_name, theme_bg.as_deref());
    if color && theme_bg.is_some() {
        theme::clear_screen(color);
    }
    print_banner(&agent, color);
    for warning in &agent.runtime.loaded.warnings {
        write_out(&format!(
            "  {} {}\n",
            theme::paint_hex(theme::WARNING, "⚠", color),
            theme::paint_hex(theme::WARNING, &format!("warning: {warning}"), color)
        ));
    }
    loop {
        let mode = agent.permissions.current_mode();
        print_workflow_strip(&agent, color);
        let width = theme::terminal_width();
        let border_hex = mode_color(mode);
        let estimate = estimate_tokens(&agent.effective_system_prompt(), &agent.messages);
        let ctx_pct = ((estimate as f64 / agent.runtime.context_window.max(1) as f64) * 100.0)
            .round() as usize;
        let header = format!(
            "╭─ {}  ·  {}  ·  {}% ctx ",
            mode_label(mode),
            shorten(&agent.model, 20),
            ctx_pct.min(100)
        );
        let header = shorten(&header, width.saturating_sub(1));
        let fill = width.saturating_sub(theme::visible_width(&header));
        write_out(&format!(
            "\n{}{}\n",
            theme::paint_hex(border_hex, &header, color),
            theme::paint_hex(theme::SUBTLE, &"─".repeat(fill), color)
        ));
        let prompt_text = if color {
            format!(
                "{} {} ",
                theme::paint_hex(theme::SUBTLE, "│", true),
                theme::paint_bold(border_hex, "❯", true)
            )
        } else {
            "│ ❯ ".to_string()
        };
        let prompt_text = theme::paint_prompt_canvas(prompt_text, color);
        let bottom_border = format!(
            "{}{}\n",
            theme::paint_hex(border_hex, "╰", color),
            theme::paint_hex(theme::SUBTLE, &"─".repeat(width.saturating_sub(1)), color)
        );
        match editor.readline(&prompt_text) {
            Ok(line) => {
                write_out(&bottom_border);
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let _ = editor.add_history_entry(trimmed);
                if trimmed == "?" {
                    print_command_palette(&agent, color);
                    continue;
                }
                if let Some(lesson) = trimmed.strip_prefix('#') {
                    let lesson = lesson.trim();
                    if lesson.is_empty() {
                        write_out(&format!(
                            "  {}\n",
                            theme::paint_dim("Usage: # <durable lesson to remember>", color)
                        ));
                        continue;
                    }
                    match evolve::record_lesson(&agent.runtime.cwd, lesson) {
                        Ok(_) => {
                            agent
                                .system_prompt
                                .push_str(&format!("\n- Learned lesson: {lesson}\n"));
                            write_out(&format!(
                                "  {} {} {}\n",
                                theme::paint_hex(theme::SUCCESS, "✓", color),
                                theme::paint_bold(theme::TEXT, "Remembered:", color),
                                theme::paint_hex(theme::TEXT, lesson, color)
                            ));
                            write_out(&format!(
                                "  {}\n",
                                theme::paint_dim(
                                    "Saved to .meccha/lessons.jsonl · active now and in future sessions.",
                                    color
                                )
                            ));
                        }
                        Err(err) => write_out(&format!(
                            "  {} {}\n",
                            theme::paint_hex(theme::ERROR, "✗", color),
                            theme::paint_hex(theme::ERROR, &format!("Could not save lesson: {err:#}"), color)
                        )),
                    }
                    continue;
                }
                if let Some(command) = trimmed.strip_prefix('!') {
                    if command.trim().is_empty() {
                        write_out("Usage: !<shell command>\n");
                        continue;
                    }
                    let ctx = agent.tool_context();
                    let input_json = json!({"command": command.trim(), "timeout": 120000});
                    let input = crate::input::TurnInput::start(false);
                    let session = input.as_ref().map(|input| input.session());
                    let mut run = Box::pin(crate::tools::shell::run_bash(&ctx, &input_json));
                    let mut outcome = None;
                    let mut interrupted = false;
                    if let Some(session) = session.as_ref() {
                        tokio::select! {
                            res = &mut run => { outcome = Some(res); }
                            _ = session.wait_interrupt() => { interrupted = true; }
                        }
                    } else {
                        tokio::select! {
                            res = &mut run => { outcome = Some(res); }
                            _ = tokio::signal::ctrl_c() => { interrupted = true; }
                        }
                    }
                    drop(run);
                    drop(input);
                    if interrupted {
                        write_out(&format!(
                            "\n  {} {}\n",
                            theme::paint_hex(theme::AMBER, "■", color),
                            theme::paint_bold(theme::TEXT, "Command interrupted.", color)
                        ));
                        continue;
                    }
                    let Some(outcome) = outcome else {
                        write_out(&format!(
                            "  {} {}\n",
                            theme::paint_hex(theme::ERROR, "✗", color),
                            theme::paint_hex(theme::ERROR, "Command did not return a result.", color)
                        ));
                        continue;
                    };
                    if !outcome.output.is_empty() {
                        let col = if outcome.is_error { theme::ERROR } else { theme::TEXT };
                        let max_lines = 60usize;
                        let lines: Vec<&str> = outcome.output.lines().collect();
                        for output_line in lines.iter().take(max_lines) {
                            write_out(&format!(
                                "  {}\n",
                                theme::paint_hex(col, output_line, color)
                            ));
                        }
                        if lines.len() > max_lines {
                            write_out(&format!(
                                "  {}\n",
                                theme::paint_dim(
                                    &format!("… +{} lines", lines.len() - max_lines),
                                    color
                                )
                            ));
                        }
                    }
                    continue;
                }
                if trimmed.starts_with('/') {
                    match handle_slash(&mut agent, trimmed, color, verbose).await {
                        Ok(true) => break,
                        Ok(false) => {}
                        Err(err) => write_out(&format!(
                            "  {} {}\n",
                            theme::paint_hex(theme::ERROR, "✗", color),
                            theme::paint_hex(theme::ERROR, &format!("Error: {err:#}"), color)
                        )),
                    }
                    continue;
                }
                run_one_interactive_turn(&mut agent, trimmed, verbose, color).await;
            }
            Err(ReadlineError::Interrupted) => {
                write_out(&bottom_border);
                write_out(&prompt_hint(color, "Input cancelled."));
                continue;
            }
            Err(ReadlineError::Eof) => {
                write_out(&bottom_border);
                break;
            }
            Err(err) => {
                return Err(anyhow!("input error: {err}"));
            }
        }
    }
    let _ = editor.save_history(&history_path);
    let end = agent
        .runtime
        .hooks
        .run(
            "SessionEnd",
            &agent.session_id,
            &agent.permissions.current_mode().to_string(),
            &json!({"reason": "prompt_input_exit"}),
            None,
        )
        .await;
    for message in &end.system_messages {
        write_out(&format!("{message}\n"));
    }
    if verbose {
        for warning in &end.warnings {
            write_out(&format!("Hook warning: {warning}\n"));
        }
    }
    theme::reset_canvas();
    Ok(())
}

#[allow(dead_code)]
fn _keep(_: AgentEvent, _: Arc<InteractivePrompter>) {}
