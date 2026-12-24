//! Slash-command dispatch.
//!
//! Output follows one grammar (see `views.rs`): a bold heading, aligned
//! key/value rows or two-column lists, and a muted note. Confirmations use
//! `✓`, failures `✗`, and empty states a single muted line.

use super::*;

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
    match undone.copies.as_slice() {
        [] => {}
        [(path, copy)] => out_note(&format!("What {} held is kept in {}", nice_path(path, cwd), nice_path(copy, cwd)), color),
        many => out_note(&format!("What these {} files held is kept in {}", many.len(), nice_path(&undone.copies_dir(), cwd)), color),
    }
}

/// Print what a restore did and tell the model, so it does not trust stale
/// tool results about these files.
fn report_revert(agent: &mut Agent, command: &str, headline: &str, files: &[(PathBuf, bool)], list: bool, tell_model: bool, color: bool) {
    let cwd = agent.runtime.cwd.clone();
    out_ok(headline, color);
    let width = out_width().saturating_sub(14);
    for (path, removed) in files.iter().filter(|_| list) {
        let verb = if *removed { "removed " } else { "restored" };
        write_out(&format!(
            "    {}  {}\n",
            theme::paint_hex(theme::MUTED, verb, color),
            theme::paint_hex(theme::TEXT, &theme::fit_path(&nice_path(path, &cwd), width), color)
        ));
    }
    if !tell_model {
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
    let note = format!(
        "<system-reminder>\nThe user ran {command} and reverted these files on disk: {}. Earlier tool results and edits for them are out of date; re-read a file before changing it, and do not recreate a deleted file unless asked.\n</system-reminder>",
        list.join("; ")
    );
    let message = crate::provider::Message::user_text(note);
    agent.messages.push(message.clone());
    agent.persist_message(&message);
}

/// What one memory entry is, for `/memory`.
enum MemoryEntry {
    File(PathBuf),
    Lesson(evolve::Lesson),
}

/// Short description of a memory file by where it lives.
fn memory_kind(path: &Path, cwd: &Path) -> &'static str {
    let text = path.to_string_lossy();
    if text.contains(".meccha/memory/") {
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

/// `/memory`: everything that loads into every session, in one list. Files
/// open in `$VISUAL`/`$EDITOR`; lessons can be removed.
fn memory_command(agent: &mut Agent, color: bool) {
    let cwd = agent.runtime.cwd.clone();
    let lessons_file = evolve::feedback_path(&cwd);
    let lessons = evolve::load_lessons(&cwd);
    // What loaded at startup, plus project files created since (by /init or
    // the model); those load from the next session.
    let mut files: Vec<PathBuf> = agent.runtime.loaded.memory_files.iter().map(PathBuf::from).collect();
    for name in ["MECCHA.md", "AGENTS.md", ".meccha/MECCHA.md", ".meccha/memory/INDEX.md", "MECCHA.local.md"] {
        let path = cwd.join(name);
        let filled = std::fs::read_to_string(&path).map(|t| !t.trim().is_empty()).unwrap_or(false);
        if filled && !files.contains(&path) {
            files.push(path);
        }
    }
    files.retain(|p| *p != lessons_file && p.is_file());
    // Skills and notes whose record is poor, though they load on demand.
    let credit = crate::memory::credit::entries(&cwd, &crate::memory::credit::project_skills(&cwd));
    let mut poor: Vec<_> = credit.iter().filter(|e| e.tally.suggests_removal() && e.path != lessons_file).collect();
    poor.dedup_by(|a, b| a.path == b.path);
    if files.is_empty() && lessons.is_empty() {
        out_note("No memory yet · /init writes MECCHA.md · # <lesson> remembers one thing", color);
        return;
    }
    let mut entries: Vec<MemoryEntry> = files.iter().cloned().map(MemoryEntry::File).collect();
    entries.extend(lessons.iter().rev().cloned().map(MemoryEntry::Lesson));
    entries.extend(poor.iter().map(|e| MemoryEntry::File(e.path.clone())));
    let width = crate::select::body_width(theme::terminal_width()).saturating_sub(5 + entries.len().to_string().len());
    let rows: Vec<(String, String)> = entries
        .iter()
        .map(|entry| match entry {
            MemoryEntry::File(path) if poor.iter().any(|e| e.path == *path) => {
                let record = poor.iter().find(|e| e.path == *path).map(|e| e.tally.line()).unwrap_or_default();
                (theme::fit_path(&nice_path(path, &cwd), width), format!("consider removing · {record}"))
            }
            MemoryEntry::File(path) => {
                let lines = std::fs::read_to_string(path).map(|t| t.lines().count()).unwrap_or(0);
                (
                    theme::fit_path(&nice_path(path, &cwd), width),
                    format!("{} · {}", memory_kind(path, &cwd), pluralize(lines, "line")),
                )
            }
            MemoryEntry::Lesson(lesson) => {
                let id = crate::memory::credit::lesson_id(&lesson.lesson);
                let record = credit.iter().find(|e| e.id == id && e.tally.cited() > 0).map(|e| {
                    format!(" · {}{}", if e.tally.suggests_removal() { "consider removing · " } else { "" }, e.tally.line())
                });
                (
                    format!("# {}", shorten(lesson.lesson.trim(), width.saturating_sub(3))),
                    format!("lesson · {}{}", relative_time(&lesson.created_at), record.unwrap_or_default()),
                )
            }
        })
        .collect();
    if !picker_available() {
        out_heading("Memory", color);
        let list: Vec<(String, String, String)> = rows
            .iter()
            .map(|(label, detail)| (String::new(), theme::paint_hex(theme::TEXT, label, color), detail.clone()))
            .collect();
        out_list(&list, color);
        write_out("\n");
        out_note("All of it loads in every session · # <lesson> remembers one thing · /memory index, open, search", color);
        return;
    }
    let question = "Loaded in every session · enter opens a file or removes a lesson";
    let index = match pick_with("Memory", Some(question), &rows, None, color) {
        Picked::Chosen(index) => index,
        _ => return,
    };
    match &entries[index] {
        MemoryEntry::File(path) => open_in_editor(path, &cwd, color),
        MemoryEntry::Lesson(lesson) => {
            let text = lesson.lesson.trim().to_string();
            let confirm = vec![
                ("Yes, forget it".to_string(), "Removed from .meccha/memory/notes/feedback.md".to_string()),
                ("No, keep it".to_string(), String::new()),
            ];
            let question = format!("Forget \"{}\"?", shorten(&text, 60));
            if !matches!(pick_with("Memory", Some(&question), &confirm, None, color), Picked::Chosen(0)) {
                return;
            }
            match evolve::remove_lesson(&cwd, lesson) {
                Ok(true) => {
                    // Take it out of this session's prompt too: lessons
                    // loaded at start are `- text` rows under "Learned
                    // lessons"; ones added since are `- Learned lesson: text`.
                    let added = format!("\n- Learned lesson: {text}\n");
                    let day = lesson.created_at.get(..10).unwrap_or("");
                    let dated = format!("\n- {text} ({day})\n");
                    let loaded = if agent.system_prompt.contains(&dated) { dated } else { format!("\n- {text}\n") };
                    agent.system_prompt = if agent.system_prompt.contains(&added) {
                        agent.system_prompt.replacen(&added, "\n", 1)
                    } else {
                        agent.system_prompt.replacen(&loaded, "\n", 1)
                    };
                    let room = out_width().saturating_sub(4 + 1 + theme::str_width("Forgot \"\"")).max(8);
                    out_ok(&format!("Forgot \"{}\"", shorten(&text, room.saturating_sub(1))), color);
                }
                Ok(false) => out_note("That lesson was already gone", color),
                Err(err) => out_err(&format!("Could not remove the lesson: {err:#}"), color),
            }
        }
    }
}

/// Plain text from the memory module, one wrapped line at a time:
/// `##`/`###` lines as bold headings, `>` quotes muted.
fn out_memory_text(text: &str, color: bool) {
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
    ("consolidate", "Merge learnings from this session"),
    ("inbox", "Memory proposals from subagents"),
    ("credit", "How checks went with each lesson, skill and note"),
    ("adopt <skill>", "Adopt a learned-skill proposal"),
];

/// `/tasks` subcommands.
pub(crate) const TASKS_SUBCOMMANDS: &[(&str, &str)] = &[("stop <id>", "Stop a background command")];

pub(crate) const SECURITY_SUBCOMMANDS: &[(&str, &str)] = &[
    ("trust", "Trust this folder: its settings, hooks and MCP servers load next session"),
    ("secrets", "Secrets the agent can use as stand-ins (names only)"),
    ("audit", "Recent security events and whether the log is intact"),
];

/// `/security [trust|secrets|audit]`: the session's security state.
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
                "counts as untrusted: the folder is not trusted".to_string()
            } else if sources.is_empty() && !agent.state.memory.tainted() {
                "no untrusted content read".to_string()
            } else {
                let mut shown: Vec<String> = sources.iter().rev().take(3).cloned().collect();
                if sources.len() > 3 {
                    shown.push(format!("{} more", sources.len() - 3));
                }
                format!("read untrusted content · {}", if shown.is_empty() { "this folder".to_string() } else { shown.join(", ") })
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
                ("session", session),
                ("egress", if settings.egress_on() { "asks before untrusted content can send data".to_string() } else { "off".to_string() }),
                ("hosts", if hosts.is_empty() { "none granted".to_string() } else { hosts.join(", ") }),
                ("secrets", format!("{secrets} as stand-ins{}", if settings.redact_on() { "" } else { " · redaction off" })),
                ("rewind", if settings.rewind_bash_on() { "covers shell commands".to_string() } else { "edits only".to_string() }),
            ];
            out_kv(&rows, color);
            write_out("\n");
            out_note("Audit log: meccha audit · settings under security in your settings.json", color);
        }
        "trust" => match security::trust::trust(&config, &cwd) {
            Ok(()) => out_note("Trusted this folder · its settings, hooks and MCP servers load from the next session", color),
            Err(err) => out_err(&format!("Cannot trust this folder: {err}"), color),
        },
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
        }
        "audit" => {
            let dir = config.join("audit");
            let events = security::audit::recent(&dir, 10);
            if events.is_empty() {
                out_note("No security events yet", color);
                return;
            }
            out_heading("Security events", color);
            for (when, line) in events.iter().map(security::audit::line) {
                let row = format!("{}  {line}", theme::paint_hex(theme::MUTED, &when, color));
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
async fn memory_subcommand(agent: &mut Agent, args: &str, color: bool) {
    use crate::memory;
    let (sub, rest) = args.split_once(char::is_whitespace).map(|(a, b)| (a, b.trim())).unwrap_or((args, ""));
    let cwd = agent.runtime.cwd.clone();
    let config_dir = agent.tool_context().config_dir;
    let root = memory::project_root(&cwd);
    match sub.to_ascii_lowercase().as_str() {
        "" => memory_command(agent, color),
        "index" | "view" => {
            let limits = agent.runtime.loaded.settings.memory.limits();
            let now = chrono::Utc::now();
            let views = memory::view::layered(&config_dir, &cwd, &limits, now);
            if views.is_empty() {
                out_note("No memory index yet · notes under .meccha/memory/ and its INDEX.md show here", color);
            } else {
                out_memory_text(&short_memory_paths(&views.join("\n\n"), &cwd, &config_dir), color);
                write_out("\n");
                out_note("This is what loads into a new session · /memory open lists every register", color);
            }
        }
        "open" | "registers" => {
            let text = memory::tool::list(&root);
            if text.starts_with("No questions") {
                out_note("No questions, dead ends, decisions or claims yet · the Memory tool records them", color);
            } else {
                out_memory_text(&text, color);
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
            }
        }
        "consolidate" => {
            let model = agent.model.clone();
            let ctx = agent.tool_context();
            let Some(outcome) = with_live_row("Consolidating memory…", memory::consolidate::run(&ctx, &model), color).await else {
                out_note("Consolidation cancelled · memory unchanged", color);
                return;
            };
            match outcome {
                Ok(report) if report.skipped.is_some() && report.merged.merged == 0 => {
                    out_note("Nothing new to consolidate · learnings come only from corrections and fixed failures", color);
                }
                Ok(report) => {
                    out_ok(&format!("Memory consolidated · {}", report.summary()), color);
                    for line in report.learnings.iter().chain(report.merged.conflicts.iter()) {
                        write_out(&format!("    {}\n", theme::paint_hex(theme::MUTED, &shorten(line, out_width().saturating_sub(6)), color)));
                    }
                }
                Err(err) => out_err(&format!("Could not consolidate memory: {err:#}"), color),
            }
        }
        "inbox" | "merge" => {
            let text = memory::tool::merge(&agent.tool_context());
            if text.starts_with("The inbox is empty") {
                out_note("The inbox is empty · subagents' memory proposals land here", color);
            } else {
                out_memory_text(&text, color);
            }
        }
        "credit" => match memory::credit::report(&cwd, &memory::credit::project_skills(&cwd)) {
            Some(text) => {
                out_memory_text(&text, color);
                write_out("\n");
                out_note(memory::credit::COARSE, color);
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
            match memory::skills::adopt(&cwd, rest, true) {
                Ok(path) => out_ok(&format!("Adopted {} · loads next session", nice_path(&path, &cwd)), color),
                Err(err) => out_err(&format!("Could not adopt it: {err:#}"), color),
            }
        }
        _ => out_usage(&subcommand_usage("/memory", MEMORY_SUBCOMMANDS), color),
    }
}

/// Open a file in `$VISUAL` or `$EDITOR` (which may carry arguments) and
/// wait for it; without one, say where the file is.
fn open_in_editor(path: &Path, cwd: &Path, color: bool) {
    let editor = ["VISUAL", "EDITOR"]
        .iter()
        .filter_map(|name| std::env::var(name).ok())
        .find(|value| !value.trim().is_empty());
    let shown = nice_path(path, cwd);
    let Some(editor) = editor else {
        out_note(&format!("{shown} · set $EDITOR to open it from here"), color);
        return;
    };
    let status = crate::input::QuietTypeahead::echoing(|| {
        std::process::Command::new("sh").arg("-c").arg(format!("{editor} \"$1\"")).arg("sh").arg(path).status()
    });
    match status {
        Ok(status) if status.success() => out_ok(&format!("Edited {shown} · changes load in the next session"), color),
        Ok(_) => out_err(&format!("The editor exited with an error · {shown} is unchanged unless you saved it"), color),
        Err(err) => out_err(&format!("Could not start the editor: {err}"), color),
    }
}

/// Text for the idle composer after a command (a rewound prompt), taken by
/// the REPL once the command returns.
static COMPOSER_DRAFT: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

fn set_composer_draft(text: String) {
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

/// True for a prompt the user typed (not a tool result, steering, or text
/// Meccha injected, which starts with a tag).
fn is_user_prompt(message: &crate::provider::Message) -> bool {
    if message.role != "user" || message.content.iter().any(|b| matches!(b, crate::provider::Block::ToolResult { .. })) {
        return false;
    }
    let text = message.text();
    let trimmed = text.trim();
    !trimmed.is_empty() && !trimmed.starts_with('<')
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
        .filter(|(_, m)| is_user_prompt(m))
        .map(|(index, m)| RewindPoint {
            index,
            prompt: m.prompt_text().trim().to_string(),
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
    let checkpoints: Vec<(Option<chrono::DateTime<chrono::Utc>>, PathBuf, bool)> = agent
        .state
        .checkpoints
        .lock()
        .unwrap()
        .iter()
        .map(|c| {
            let time = chrono::DateTime::parse_from_rfc3339(&c.created_at).ok().map(|t| t.with_timezone(&chrono::Utc));
            (time, c.path.clone(), !c.existed)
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
            match point.files.iter_mut().find(|(p, _)| p == path) {
                Some(_) => {}
                None => point.files.push((path.clone(), *created)),
            }
        }
    }
    points
}

pub(crate) fn mode_name(mode: PermissionMode) -> &'static str {
    match mode {
        PermissionMode::Default => "default",
        PermissionMode::AcceptEdits => "accept edits",
        PermissionMode::Plan => "plan",
        PermissionMode::BypassPermissions => "bypass permissions",
        PermissionMode::DontAsk => "don't ask",
    }
}

/// True when arrow-key pickers can run (both ends are terminals).
pub(crate) fn picker_available() -> bool {
    std::io::stdout().is_terminal() && std::io::stdin().is_terminal()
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

fn switch_model(agent: &mut Agent, id: &str, color: bool) {
    agent.model = id.to_string();
    if let Some(session) = &mut agent.session {
        session.meta.model = agent.model.clone();
    }
    out_ok(&format!("Switched to {}", agent.model), color);
}

/// Apply `/theme <arg>` and save it. Returns false (after printing why) when
/// the argument is not a theme.
fn apply_theme(agent: &Agent, trimmed: &str, echo: &str, color: bool) -> Result<bool> {
    let lower = trimmed.to_ascii_lowercase();
    let hex_arg = trimmed.strip_prefix("bg ").map(str::trim).or_else(|| {
        (trimmed.starts_with('#') || (trimmed.len() == 6 && trimmed.chars().all(|c| c.is_ascii_hexdigit())))
            .then_some(trimmed)
    });
    let (name, background): (String, Option<String>) =
        if matches!(lower.as_str(), "off" | "default" | "meccha" | "none") {
            ("default".to_string(), None)
        } else if let Some(raw) = hex_arg {
            match theme::normalize_hex(raw) {
                Some(hex) => ("custom".to_string(), Some(hex)),
                None => {
                    out_err("Use a 6-digit hex color, e.g. /theme bg #102a3a", color);
                    return Ok(false);
                }
            }
        } else if let Some(resolved) = theme::resolve_theme(trimmed) {
            match resolved {
                Some(hex) => (lower, Some(hex.to_string())),
                None => ("default".to_string(), None),
            }
        } else {
            out_err(&format!("Unknown theme {trimmed} · /theme lists themes"), color);
            return Ok(false);
        };
    let had_background = theme::active_background().is_some();
    crate::config::update_app_config(|app| {
        app.theme = if name == "default" { None } else { Some(name.clone()) };
        app.background = background.clone();
    })?;
    theme::set_theme(&name, background.as_deref());
    if color && (had_background || background.is_some()) {
        theme::clear_screen(color);
        print_banner_compact(agent, color);
        // Repaint the command that the clear just wiped, so the transcript
        // still reads `> /theme` then its result.
        write_out("\n");
        write_out(&user_echo(echo, theme::glyph::USER, theme::MUTED, color));
        write_out("\n");
    }
    out_ok(&format!("Theme set to {}", theme::theme_display()), color);
    Ok(true)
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
        let text = m.text();
        // Messages sent mid-turn are stored wrapped in `<steer>` tags.
        let text = text.trim();
        let text = text.strip_prefix("<steer>").and_then(|t| t.strip_suffix("</steer>")).unwrap_or(text);
        let line = text.trim().lines().next()?.trim().to_string();
        (!line.is_empty() && !line.starts_with('<')).then_some(line)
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
            let state = if status == "running" {
                let secs = chrono::DateTime::parse_from_rfc3339(&task.started_at)
                    .map(|start| (chrono::Utc::now() - start.with_timezone(&chrono::Utc)).num_seconds().max(0) as u64)
                    .unwrap_or(0);
                format!("running · {}", crate::render::short_elapsed(secs))
            } else {
                status.clone()
            };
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
fn format_cost(usd: f64) -> String {
    if usd >= 0.01 || usd == 0.0 {
        format!("${usd:.2}")
    } else {
        format!("${usd:.4}")
    }
}

fn usage_line(usage: &crate::provider::Usage, pricing: Option<&crate::config::ProviderPricing>, resumed: bool) -> String {
    let scope = if resumed { "since resume" } else { "this session" };
    let mut parts = vec![
        format!("{} in", theme::format_tokens(usage.input_tokens as usize)),
        format!("{} out", theme::format_tokens(usage.output_tokens as usize)),
    ];
    if usage.cache_read_input_tokens > 0 {
        parts.push(format!("{} cache read", theme::format_tokens(usage.cache_read_input_tokens as usize)));
    }
    if usage.cache_creation_input_tokens > 0 {
        parts.push(format!("{} cache write", theme::format_tokens(usage.cache_creation_input_tokens as usize)));
    }
    let cost = match pricing {
        Some(pricing) => format_cost(usage.cost_usd(pricing)),
        None => "pricing not configured".to_string(),
    };
    format!(
        "{} tokens {scope} ({}) · {cost}",
        theme::format_tokens(usage.total() as usize),
        parts.join(" · ")
    )
}

/// `/compact` with a live `✻ Compacting conversation… (12s)` row; Esc
/// cancels and leaves the history untouched.
/// Run a slow command step under a live `✻ Label… (12s · esc to cancel)`
/// row that is erased when it ends (never left in scrollback). `None` when
/// Esc cancelled it.
async fn with_live_row<T>(label: &str, work: impl std::future::Future<Output = T>, color: bool) -> Option<T> {
    let input = crate::input::TurnInput::start(false);
    let session = input.as_ref().map(|input| input.session());
    let started = std::time::Instant::now();
    let outcome = {
        let mut run = Box::pin(work);
        let mut tick = tokio::time::interval(std::time::Duration::from_millis(120));
        let mut frame = 0usize;
        let interrupted = async {
            match &session {
                Some(session) => session.wait_interrupt().await,
                None => std::future::pending::<()>().await,
            }
        };
        tokio::pin!(interrupted);
        loop {
            tokio::select! {
                result = &mut run => break Some(result),
                _ = &mut interrupted => break None,
                _ = tick.tick() => {
                    frame += 1;
                    let glyph = theme::glyph::SPINNER[(frame / 2) % theme::glyph::SPINNER.len()];
                    let secs = started.elapsed().as_secs();
                    let line = format!(
                        "{} {} {}",
                        theme::paint_hex(theme::BRAND, glyph, color),
                        theme::paint_hex(theme::BRAND, label, color),
                        theme::paint_hex(theme::MUTED, &format!("({secs}s · esc to cancel)"), color)
                    );
                    if crate::input::set_bottom_line(Some(line)) {
                        crate::input::draw_bottom_line();
                    }
                }
            }
        }
    };
    crate::input::clear_bottom_line();
    drop(input);
    outcome
}

async fn compact_with_spinner(agent: &mut Agent, color: bool) {
    let before = agent.messages.len();
    if before <= 2 {
        out_note("Conversation is too short to compact", color);
        return;
    }
    let outcome = with_live_row("Compacting conversation…", agent.compact_now(&None), color).await;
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
            out_ok_hint(&line, "ctrl+o shows the summary", color);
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
                (Limit::Auto, _) if snap.remote => format!("auto · {} for hosted APIs", swarm::REMOTE_DEFAULT),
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
        }
        "bench" | "measure" | "probe" => {
            let step = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let step_for_probe = step.clone();
            let model = agent.model.clone();
            let input = crate::input::TurnInput::start(false);
            let session = input.as_ref().map(|input| input.session());
            let started = std::time::Instant::now();
            let outcome = {
                let mut run = Box::pin(swarm::bench(&config, &model, move |k| {
                    step_for_probe.store(k, std::sync::atomic::Ordering::SeqCst);
                }));
                let mut tick = tokio::time::interval(std::time::Duration::from_millis(120));
                let mut frame = 0usize;
                let interrupted = async {
                    match &session {
                        Some(session) => session.wait_interrupt().await,
                        None => std::future::pending::<()>().await,
                    }
                };
                tokio::pin!(interrupted);
                loop {
                    tokio::select! {
                        line = &mut run => break Some(line),
                        _ = &mut interrupted => break None,
                        _ = tick.tick() => {
                            frame += 1;
                            let glyph = theme::glyph::SPINNER[(frame / 2) % theme::glyph::SPINNER.len()];
                            let k = step.load(std::sync::atomic::Ordering::SeqCst);
                            let detail = if k == 0 {
                                format!("(warming up · {}s · esc to cancel)", started.elapsed().as_secs())
                            } else {
                                format!("(k={k} · {}s · esc to cancel)", started.elapsed().as_secs())
                            };
                            let line = format!(
                                "{} {} {}",
                                theme::paint_hex(theme::BRAND, glyph, color),
                                theme::paint_hex(theme::BRAND, "Measuring model throughput…", color),
                                theme::paint_hex(theme::MUTED, &detail, color)
                            );
                            if crate::input::set_bottom_line(Some(line)) {
                                crate::input::draw_bottom_line();
                            }
                        }
                    }
                }
            };
            crate::input::clear_bottom_line();
            drop(input);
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

pub(crate) async fn handle_slash(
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
    // Commands that print directly get a blank line under the user echo;
    // commands that run a model turn leave spacing to the renderer.
    let runs_turn = match cmd.as_str() {
        "review" | "init" | "verify" | "ship" | "ux" => true,
        "plan" | "research" | "spec" => !args.is_empty(),
        "exit" | "quit" | "q" | "clear" | "new" | "reset" | "transcript" => true,
        other => {
            agent.runtime.loaded.commands.contains_key(other)
                || agent.runtime.loaded.skills.contains_key(other)
        }
    };
    if !runs_turn {
        write_out("\n");
    }
    match cmd.as_str() {
        "exit" | "quit" | "q" => return Ok(true),
        "" | "help" | "h" | "?" | "commands" | "shortcuts" => {
            let about = args.trim().trim_start_matches('/');
            let entry = all_slash_entries(agent).into_iter().find(|e| !about.is_empty() && e.command_plain().eq_ignore_ascii_case(about));
            if args.eq_ignore_ascii_case("all") {
                print_all_commands(agent, color);
            } else if let Some(entry) = entry {
                // `/help undo`: that command, with what it takes.
                let mut rows = vec![(entry.name.clone(), entry.description.clone())];
                rows.extend(entry.subcommands.iter().map(|(usage, what)| (format!("{} {usage}", entry.command()), what.to_string())));
                let width = rows.iter().map(|(name, _)| theme::str_width(name)).max().unwrap_or(0) + 2;
                for (name, what) in rows {
                    write_out(&format!("  {}{}\n", theme::pad_visible(&theme::paint_hex(theme::TEXT, &name, color), width), theme::paint_hex(theme::MUTED, &what, color)));
                }
            } else if !about.is_empty() {
                out_note(&format!("No command /{about} · /help all lists them"), color);
            } else {
                print_command_palette(agent, color);
            }
        }
        "clear" | "new" | "reset" => {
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
            if color && theme::active_background().is_some() {
                theme::clear_screen(color);
            } else if std::io::stdout().is_terminal() {
                write_out("\x1b[2J\x1b[3J\x1b[H");
            }
            print_banner_compact(agent, color);
            *agent.state.usage.lock().unwrap() = Default::default();
            set_resumed(false);
            let short: String = old_id.chars().take(8).collect();
            if old_saved {
                out_ok_hint("New session", &format!("previous saved as {short} · meccha -r {short}"), color);
            } else {
                out_ok("New session", color);
            }
            for message in end.system_messages.iter().chain(start.system_messages.iter()) {
                out_note(message, color);
            }
            if verbose {
                for warning in end.warnings.iter().chain(start.warnings.iter()) {
                    write_out(&theme::status_warn(&format!("Hook: {warning}"), color));
                }
            }
        }
        "status" => {
            let estimate = agent.estimate_request_tokens();
            let window = agent.runtime.window().max(1);
            let pct = (estimate as f64 / window as f64 * 100.0).round() as usize;
            let mode = agent.permissions.current_mode();
            let sub_count = agent.state.subagents.lock().unwrap().len();
            let host = agent
                .runtime
                .provider
                .config
                .base_url
                .trim_start_matches("http://")
                .trim_start_matches("https://")
                .trim_end_matches('/')
                .to_string();
            let session = match agent.session_meta().and_then(|m| m.title.clone()) {
                Some(title) => format!("{title} · {}", agent.session_id.chars().take(8).collect::<String>()),
                None => agent.session_id.chars().take(8).collect(),
            };
            out_heading("Status", color);
            let mut rows: Vec<(&str, String)> = vec![
                ("model", crate::setup::shown_model(&agent.model).unwrap_or("not set").to_string()),
                (
                    "provider",
                    match crate::setup::provider_problem(&agent.runtime.provider.config, &agent.runtime.provider_source) {
                        Some(problem) => format!(
                            "{} {}",
                            theme::paint_hex(theme::WARNING, &format!("{} {}", theme::glyph::WARN, problem.summary()), color),
                            theme::paint_hex(theme::MUTED, &format!("· {}", problem.repl_step()), color)
                        ),
                        None => format!("{} · {host}", agent.runtime.provider.config.protocol),
                    },
                ),
                (
                    "permissions",
                    match mode_indicator(mode, true) {
                        Some((_, hex)) => theme::paint_hex(hex, mode_name(mode), color),
                        None => mode_name(mode).to_string(),
                    },
                ),
                (
                    "context",
                    format!(
                        "{pct}% · {} of {} tokens · {} messages",
                        theme::format_tokens(estimate),
                        theme::format_tokens(window),
                        agent.messages.len()
                    ),
                ),
                ("directory", theme::short_path(&agent.runtime.cwd)),
                ("session", session),
            ];
            if let Some(mission) = agent.state.mission.lock().unwrap().clone() {
                rows.push(("mission", format!("{} · {}", mission.status, mission.goal.trim())));
            }
            if sub_count > 0 {
                rows.push(("subagents", format!("{sub_count} · /subagents to browse")));
            }
            rows.push(("adaptivity", model_adaptivity_line(agent)));
            if theme::active_theme_name() != "default" {
                rows.push(("theme", theme::theme_display()));
            }
            out_kv(&rows, color);
        }
        "model" => {
            if args.is_empty() {
                match agent.runtime.provider.list_models().await {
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
                            Picked::Chosen(index) => switch_model(agent, &list.models[index].id, color),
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
                switch_model(agent, id, color);
                // Allowed (servers do not always list every name they
                // serve), but a typo should not wait for the next turn.
                if let Ok(list) = agent.runtime.provider.list_models().await {
                    if !list.models.is_empty() && !list.models.iter().any(|m| m.id == id) {
                        out_note(&format!("The provider does not list {} · /model shows what it does", id), color);
                    }
                }
            }
        }
        "provider" | "login" if args.is_empty() && picker_available() => {
            connect_provider(agent, None, color).await;
        }
        "config" | "settings" => config_menu(agent, color).await?,
        "provider" | "login" => {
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
        }
        "permissions" | "permission" | "perms" => {
            let args = args.trim();
            if args.is_empty() {
                permissions_menu(agent, color);
            } else if let Some(rule) = args.strip_prefix("remove ").map(str::trim) {
                match permission_entries(agent).into_iter().find(|e| e.rule == rule) {
                    Some(entry) => remove_permission_entry(agent, &entry, color),
                    None => out_note(&format!("No rule or session grant named {rule} · /permissions lists them"), color),
                }
            } else {
                let mode: PermissionMode = args.parse()?;
                agent.permissions.set_mode(mode);
                out_ok(&format!("Permission mode set to {}", mode_name(mode)), color);
            }
        }
        "plan" => {
            if args.is_empty() {
                agent.permissions.set_mode(PermissionMode::Plan);
                out_ok("Plan mode on · edits are blocked until you approve a plan", color);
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
                out_usage("/research <question>", color);
            } else {
                let prompt = research_command_prompt(agent.runtime.loaded.skills.get("research"), args.trim());
                run_one_interactive_turn(agent, &prompt, verbose, color).await;
            }
        }
        "workflow" | "stations" => print_workflow_overview(color),
        "spec" => {
            if args.trim().is_empty() {
                out_usage("/spec <task>", color);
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
        "goal" | "mission" => mission_command(agent, args, verbose, color).await?,
        "org" => org::org_command(agent, args, color)?,
        "answer" => answer_command(agent, args, verbose, color).await?,
        "inbox" | "talk" => super::inbox::inbox_command(agent, args, verbose, color).await?,
        "quick" | "btw" => {
            if args.trim().is_empty() {
                out_usage("/quick <request> · a side request; a running mission resumes after it", color);
            } else {
                run_one_interactive_turn(agent, args.trim(), verbose, color).await;
            }
        }
        "compact" => compact_with_spinner(agent, color).await,
        "polish" => polish_command(agent, args, color).await?,
        "voice" => voice_command(args, color).await?,
        "swarm" | "parallel" => swarm_command(agent, args, color).await?,
        "theme" | "appearance" | "background" | "bg" => {
            let trimmed = args.trim();
            if trimmed.eq_ignore_ascii_case("list") || (trimmed.is_empty() && !picker_available()) {
                print_theme_palette(color);
            } else if trimmed.is_empty() {
                let current = theme::active_theme_name();
                let rows: Vec<(String, String)> = theme::THEME_PRESETS
                    .iter()
                    .map(|(name, description, bg)| (name.to_string(), theme_description(description, *bg)))
                    .collect();
                let samples: Vec<Option<String>> =
                    theme::THEME_PRESETS.iter().map(|(_, _, bg)| theme_sample(*bg, color)).collect();
                let index = theme::THEME_PRESETS.iter().position(|(name, _, _)| *name == current);
                match pick_full("Theme", None, &rows, &samples, index, color) {
                    Picked::Chosen(index) => {
                        apply_theme(agent, theme::THEME_PRESETS[index].0, line.trim(), color)?;
                    }
                    _ => {}
                }
            } else {
                apply_theme(agent, trimmed, line.trim(), color)?;
            }
        }
        "diff" if args.trim() == "mission" || args.trim() == "since" || args.trim().starts_with("since ") => {
            supervise::diff_review(agent, args.trim(), color)
        }
        "diff" => print_git_diff(&agent.runtime.cwd, args.trim(), color),
        "catchup" => supervise::catchup_command(agent, args, color),
        "notify" | "notifications" => supervise::notify_command(args, color),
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
            run_one_interactive_turn(agent, &prompt, verbose, color).await;
        }
        "context" => {
            let system_prompt = agent.effective_system_prompt();
            // What the next request holds, tool definitions included.
            let tools = agent.tool_definitions();
            let tool_tokens = serde_json::to_string(&tools).map(|s| s.len() / 4).unwrap_or(0);
            let estimate = agent.estimate_request_tokens();
            let window = agent.runtime.window().max(1);
            let pct = (estimate as f64 / window as f64 * 100.0).round() as usize;
            out_heading("Context", color);
            let mut rows: Vec<(&str, String)> = vec![
                (
                    "used",
                    format!(
                        "{}  {pct}% · {} of {} tokens",
                        context_bar(estimate, window, color),
                        theme::format_tokens(estimate),
                        theme::format_tokens(window)
                    ),
                ),
                ("messages", agent.messages.len().to_string()),
                ("system", format!("{} tokens", theme::format_tokens(system_prompt.len() / 4))),
                ("tools", format!("{} tokens · {}", theme::format_tokens(tool_tokens), pluralize(tools.len(), "tool"))),
            ];
            let memory = agent.runtime.loaded.memory_files.len();
            if memory > 0 {
                rows.push(("memory", pluralize(memory, "file")));
            }
            let mcp_tools = agent.runtime.mcp.tool_defs().len();
            if mcp_tools > 0 {
                rows.push(("MCP", pluralize(mcp_tools, "tool")));
            }
            out_kv(&rows, color);
            write_out("\n");
            out_note("Auto-compacts at 80% · /compact to do it now", color);
        }
        "cost" | "usage" => {
            let usage = agent.state.total_usage();
            let pricing = agent.runtime.provider.config.pricing.as_ref().filter(|p| p.configured());
            if usage.total() == 0 {
                out_note(
                    if was_resumed() {
                        "No tokens used since resume · usage before it was not recorded"
                    } else {
                        "No tokens used yet in this session"
                    },
                    color,
                );
            } else {
                write_out(&theme::status_note(&usage_line(&usage, pricing, was_resumed()), color));
            }
        }
        "memory" => memory_subcommand(agent, args, color).await,
        "skills" => {
            if agent.runtime.loaded.skills.is_empty() {
                out_note("No skills · add .meccha/skills/<name>/SKILL.md or run /evolve", color);
            } else {
                out_heading("Skills", color);
                let mut skills: Vec<_> = agent.runtime.loaded.skills.values().collect();
                skills.sort_by(|a, b| a.name.cmp(&b.name));
                let rows: Vec<(String, String, String)> = skills
                    .iter()
                    .map(|s| (String::new(), theme::paint_hex(theme::TEXT, &s.name, color), s.description.clone()))
                    .collect();
                out_list(&rows, color);
            }
        }
        "agents" => {
            out_heading("Subagent types", color);
            let mut defs: Vec<_> = agent.runtime.loaded.agents.values().collect();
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
        }
        "subagents" | "subagent" => {
            let records = agent.state.subagents.lock().unwrap().clone();
            let query = args.trim();
            if records.is_empty() {
                write_out(&format!(
                    "\n{}",
                    theme::status_note(
                        "No subagents yet · ask Meccha to delegate (\"use an Explore subagent to…\") and they will show up here",
                        color
                    )
                ));
            } else {
                let focus = if query.is_empty() {
                    None
                } else {
                    match pick_subagent(&records, query) {
                        Some(found) => records.iter().position(|r| r.id == found.id),
                        None => {
                            write_out(&theme::status_err(
                                &format!("No subagent matches '{query}' · /subagents lists them"),
                                color,
                            ));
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
        "transcript" => {
            let records = agent.state.subagents.lock().unwrap().clone();
            let log = agent.session.as_ref().map(|s| s.path.as_path());
            let cwd = agent.runtime.cwd.clone();
            if agent.messages.is_empty() {
                write_out(&format!(
                    "\n{}",
                    theme::status_note("Nothing to show yet · the transcript fills in as you chat", color)
                ));
            } else if !crate::viewer::open_transcript(&agent.messages, log, records.clone(), &cwd, color) {
                let width = theme::content_width();
                write_out("\n");
                for line in crate::viewer::transcript_lines(&agent.messages, log, &records, &cwd, width, color) {
                    write_out(&format!("{line}\n"));
                }
            }
        }
        "mcp" => {
            let statuses = agent.runtime.mcp.statuses();
            if statuses.is_empty() {
                out_note("No MCP servers · configure them in .meccha/mcp.json", color);
            } else {
                out_heading("MCP servers", color);
                let rows: Vec<(String, String, String)> = statuses
                    .into_iter()
                    .map(|status| {
                        let ok = status.error.is_none();
                        let marker = theme::paint_hex(
                            if ok { theme::SUCCESS } else { theme::ERROR },
                            theme::glyph::BULLET,
                            color,
                        );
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
            }
        }
        "todos" | "todo" => {
            let todos = agent.state.todos.lock().unwrap().clone();
            if todos.is_empty() {
                out_note("No todos · Meccha keeps a list when it plans multi-step work", color);
            } else {
                let done = todos
                    .iter()
                    .filter(|t| t.get("status").and_then(|v| v.as_str()) == Some("completed"))
                    .count();
                out_heading_with("Todos", &format!("{done} of {} done", todos.len()), color);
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
        "tasks" | "bashes" => {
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
                        [] if !undone.kept().is_empty() => {}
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
                            report_revert(agent, "/undo", &headline, &files, false, true, color);
                        }
                        _ => report_revert(agent, "/undo", "Undid the last change", &files, true, true, color),
                    }
                    print_kept(agent, &undone, "/undo force undoes it anyway and keeps a copy of the file as it is now", color);
                }
                Err(err) => out_err(&format!("Undo failed: {err:#}"), color),
            }
        }
        "rewind" => {
            if let Ok(value) = args.trim().parse::<usize>() {
                // `/rewind <n>`: the newest n file changes, conversation kept.
                let total = agent.state.checkpoints.lock().unwrap().len();
                if value == 0 || total == 0 {
                    if total == 0 {
                        out_note("No file changes to rewind", color);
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
                            report_revert(agent, "/rewind", &headline, &files, true, true, color);
                        }
                        print_kept(agent, &undone, "/undo force undoes the newest one anyway and keeps a copy", color);
                    }
                    Err(err) => out_err(&format!("Rewind failed: {err:#}"), color),
                }
                return Ok(false);
            }
            if !args.trim().is_empty() {
                out_usage("/rewind [n]", color);
                return Ok(false);
            }
            let points = rewind_points(agent);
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
            if !picker_available() {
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
                        "no file changes since".to_string()
                    } else {
                        files_summary(&point.files, &cwd, width)
                    };
                    (format!("{lead}{}", shorten(point.prompt.lines().next().unwrap_or(""), room)), files)
                })
                .collect();
            let index = match pick("Rewind to before…", &rows, None, color) {
                Picked::Chosen(index) => points.len() - 1 - index,
                _ => return Ok(false),
            };
            let point = &points[index];
            let first_line = point.prompt.lines().next().unwrap_or("").to_string();
            let question = format!("Rewind to before \"{}\"?", shorten(&first_line, 60));
            let mut options: Vec<(String, String, bool, bool)> = Vec::new();
            if point.files.is_empty() {
                options.push((
                    "Yes, rewind the conversation".into(),
                    "Messages from this prompt on are removed; the prompt returns to the composer".into(),
                    true,
                    false,
                ));
            } else {
                let n = pluralize(point.files.len(), "file");
                options.push(("Restore code and conversation".into(), format!("Restore {n}; the prompt returns to the composer"), true, true));
                options.push(("Restore conversation only".into(), "Files stay as they are".into(), true, false));
                options.push(("Restore code only".into(), format!("Restore {n}; the conversation stays"), false, true));
            }
            options.push(("Never mind".into(), String::new(), false, false));
            let confirm: Vec<(String, String)> = options.iter().map(|(a, b, _, _)| (a.clone(), b.clone())).collect();
            let (conversation, code) = match pick_with("Rewind", Some(&question), &confirm, None, color) {
                Picked::Chosen(choice) => (options[choice].2, options[choice].3),
                _ => (false, false),
            };
            if !conversation && !code {
                return Ok(false);
            }
            let mut undone = crate::tools::Undone::default();
            if code {
                let ctx = agent.tool_context();
                match rewind_checkpoints(&ctx, point.changes) {
                    Ok(result) => undone = result,
                    Err(err) => {
                        out_err(&format!("Rewind failed: {err:#}"), color);
                        return Ok(false);
                    }
                }
            }
            if conversation {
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
                agent.messages.truncate(point.index);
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
                report_revert(agent, "/rewind", &headline, &files, true, !conversation, color);
                print_kept(agent, &undone, "/undo force undoes the newest one anyway and keeps a copy", color);
            } else {
                out_ok(&headline, color);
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
                let changes = agent.state.checkpoints.lock().unwrap().len();
                out_heading_with(
                    "Checkpoints",
                    &format!("{} · {}", pluralize(groups.len(), "prompt"), pluralize(changes, "file change")),
                    color,
                );
                let cwd = agent.runtime.cwd.clone();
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
            } else if let Some(session) = agent.session.as_mut() {
                session.set_title(name)?;
                out_ok(&format!("Renamed session to {name}"), color);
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
                    agent.permissions.set_mode(agent.runtime.initial_permission_mode);
                    *agent.state.usage.lock().unwrap() = Default::default();
                    print_resumed(agent, color);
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
                evolve::record_lesson_in(&agent.runtime.cwd, args, &agent.session_id, &agent.state.memory)?;
                agent
                    .system_prompt
                    .push_str(&format!("\n- Learned lesson: {}\n", args.trim()));
                out_ok("Remembered · saved to .meccha/memory/notes/feedback.md", color);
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
                match evolve::propose_skill(&agent.runtime, &agent.messages, name).await {
                    Ok((skill_name, markdown)) => {
                        let trust = agent.state.memory.trust();
                        match crate::memory::skills::propose(&agent.runtime.cwd, &skill_name, &markdown, &evidence, trust) {
                            Ok(path) => out_ok(
                                &format!(
                                    "Proposed skill {skill_name} in {} · /memory adopt {skill_name} to use it",
                                    nice_path(&path, &agent.runtime.cwd)
                                ),
                                color,
                            ),
                            Err(err) => out_err(&format!("Could not save the skill proposal: {err:#}"), color),
                        }
                    }
                    Err(err) => out_err(&format!("Could not generate skill: {err:#}"), color),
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
                    out_note(
                        &format!("Skill {} is model-only · ask Meccha to use it", skill.name),
                        color,
                    );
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
fn model_adaptivity_line(agent: &crate::agent::Agent) -> String {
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
    parts.push("meccha doctor --model for details".to_string());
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

    #[test]
    fn usage_is_one_line() {
        let usage = crate::provider::Usage { input_tokens: 8_100, output_tokens: 3_100, ..Default::default() };
        let line = usage_line(&usage, None, false);
        assert!(line.starts_with("11k tokens this session (8.1k in · 3.1k out)"), "{line}");
        assert!(line.ends_with("pricing not configured"));
        assert!(usage_line(&usage, None, true).contains("since resume"));
    }
}

// ── /permissions ────────────────────────────────────────────────────────────

const PERMISSION_MODES: [(PermissionMode, &str); 5] = [
    (PermissionMode::Default, "Ask before edits and mutating commands"),
    (PermissionMode::AcceptEdits, "Auto-approve edits in the workspace; shell still asks"),
    (PermissionMode::Plan, "Read and plan only; edits are blocked"),
    (PermissionMode::BypassPermissions, "Allow everything except deny rules and dangerous commands"),
    (PermissionMode::DontAsk, "Never ask; unapproved actions are denied"),
];

/// A rule or session grant `/permissions` can show and remove.
struct PermissionEntry {
    /// `Bash(cargo test:*)`
    rule: String,
    /// `Allow · this session · cargo test commands`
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
        .map(|grant| PermissionEntry {
            rule: grant.rule_text(),
            detail: format!("Allow · this session · {}", grant.describe()),
            source: EntrySource::Session(grant),
        })
        .collect();
    for (kind, raw) in agent.permissions.configured_rules() {
        entries.push(PermissionEntry {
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
    let current = agent.permissions.current_mode();
    let entries = permission_entries(agent);
    let mut rows: Vec<(String, String)> = vec![(
        format!("Mode: {}", mode_name(current)),
        if entries.is_empty() {
            "Change how Meccha asks · no rules or session grants yet".to_string()
        } else {
            "Change how Meccha asks before acting".to_string()
        },
    )];
    rows.extend(entries.iter().map(|e| (e.rule.clone(), e.detail.clone())));
    // What you approved most this session, not yet a rule: one key to make
    // it a project rule.
    let habits: Vec<crate::approvals::Habit> =
        crate::approvals::approved_most().into_iter().filter(|h| !entries.iter().any(|e| e.rule == h.rule)).take(5).collect();
    rows.extend(habits.iter().map(|h| (format!("Approved most: {}", h.rule), format!("{} · enter to allow in this project", crate::approvals::describe(h)))));
    match pick("Permissions", &rows, None, color) {
        Picked::Chosen(0) => pick_permission_mode(agent, color),
        Picked::Chosen(index) if index > entries.len() => {
            let habit = &habits[index - 1 - entries.len()];
            let question = format!("Allow {} in this project?", habit.rule);
            let options = vec![
                ("Yes, allow it in this project".to_string(), "Saved to .meccha/settings.local.json".to_string()),
                ("No".to_string(), String::new()),
            ];
            if let Picked::Chosen(0) = pick_with("Allow rule", Some(&question), &options, None, color) {
                match crate::approvals::allow_in_project(&agent.runtime.cwd, &habit.rule) {
                    Ok(path) => {
                        agent.permissions.add_rule(crate::permissions::RuleKind::Allow, &habit.rule);
                        out_ok(&format!("Allowed {} · saved to {}", habit.rule, theme::display_path(&path.to_string_lossy(), &agent.runtime.cwd)), color);
                    }
                    Err(err) => out_err(&format!("Could not save the rule: {err:#}"), color),
                }
            }
        }
        Picked::Chosen(index) => {
            let entry = &entries[index - 1];
            let question = format!("Remove {}?", entry.rule);
            let options = vec![
                ("Yes, remove it".to_string(), match entry.source {
                    EntrySource::Session(_) => "Meccha asks again next time".to_string(),
                    EntrySource::Configured(_) => "For this session; your settings file is not changed".to_string(),
                }),
                ("No, keep it".to_string(), String::new()),
            ];
            if let Picked::Chosen(0) = pick_with("Remove rule", Some(&question), &options, None, color) {
                remove_permission_entry(agent, entry, color);
            }
        }
        Picked::Cancelled => {}
        Picked::Unavailable => print_permissions(agent, &entries, color),
    }
}

fn pick_permission_mode(agent: &Agent, color: bool) {
    let current = agent.permissions.current_mode();
    let picker_rows: Vec<(String, String)> = PERMISSION_MODES
        .iter()
        .map(|(mode, desc)| (mode_name(*mode).to_string(), desc.to_string()))
        .collect();
    let current_index = PERMISSION_MODES.iter().position(|(m, _)| *m == current);
    if let Picked::Chosen(index) = pick("Permission mode", &picker_rows, current_index, color) {
        let mode = PERMISSION_MODES[index].0;
        agent.permissions.set_mode(mode);
        out_ok(&format!("Permission mode set to {}", mode_name(mode)), color);
    }
}

/// Static listing for terminals without the picker.
fn print_permissions(agent: &Agent, entries: &[PermissionEntry], color: bool) {
    let current = agent.permissions.current_mode();
    out_heading("Permission mode", color);
    let rows: Vec<(String, String, String)> = PERMISSION_MODES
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
