//! Slash-command registry and rustyline completion, hints, and highlighting.

use super::*;

pub(crate) const BUILTIN_COMMANDS: &[(&str, &str, &str)] = &[
    ("Session", "/help", "Show commands, shortcuts, and usage"),
    ("Session", "/status", "Show session, model, permissions, context, and theme"),
    ("Session", "/transcript", "Open the full transcript viewer (ctrl+o)"),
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
    ("Agents & tools", "/subagents [id]", "Browse subagents and read each one's full session"),
    ("Agents & tools", "/mcp", "Show MCP server status"),
    ("Agents & tools", "/hooks", "Show configured hook events"),
    ("Agents & tools", "/todos", "Show the current todo list"),
    ("Agents & tools", "/tasks", "Show background processes and managed tasks"),
    ("Learning", "/learn <lesson>", "Save a durable lesson for future sessions"),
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

pub(crate) fn collect_project_files(cwd: &Path) -> Vec<String> {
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

pub(crate) struct MecchaHelper {
    commands: Vec<SlashEntry>,
    files: Vec<String>,
    color: bool,
}

pub(crate) fn clip_hint(text: String) -> String {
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
    pub(crate) fn new(agent: &Agent, color: bool) -> Self {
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

