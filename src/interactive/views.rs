//! Read-only views printed by slash commands: banner, palette, status, doctor, diff, subagents.

use super::*;
use crate::provider::Message;

pub(crate) fn shorten(text: &str, max: usize) -> String {
    let flat = text.replace(['\n', '\r', '\t'], " ");
    if flat.chars().count() > max {
        format!("{}…", flat.chars().take(max).collect::<String>())
    } else {
        flat
    }
}

pub(crate) fn subagent_short(id: &str) -> String {
    let tail = id
        .rsplit(['-', '_'])
        .find(|part| !part.is_empty())
        .unwrap_or(id);
    tail.chars().take(6).collect()
}

pub(crate) fn pick_subagent(records: &[SubagentRecord], raw: &str) -> Option<SubagentRecord> {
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

pub(crate) fn git_branch(cwd: &Path) -> Option<String> {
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

/// Provider host without scheme or trailing slash: `api.example.com`.
pub(crate) fn provider_host(agent: &Agent) -> String {
    agent
        .runtime
        .provider
        .config
        .base_url
        .trim_start_matches("http://")
        .trim_start_matches("https://")
        .trim_end_matches('/')
        .split('/')
        .next()
        .unwrap_or("")
        .to_string()
}

/// `~/code/project · main`, shortened in the middle to fit `max` columns.
fn cwd_line(agent: &Agent, max: usize) -> String {
    let branch = git_branch(&agent.runtime.cwd);
    let reserve = branch.as_ref().map(|b| theme::str_width(b) + 3).unwrap_or(0);
    let path = middle_ellipsis(
        &theme::short_path(&agent.runtime.cwd),
        max.saturating_sub(reserve).max(12),
    );
    match branch {
        Some(branch) => format!("{path} · {branch}"),
        None => path,
    }
}

/// `model · host` for the welcome box: always the model and where it runs.
/// The `default` placeholder is not a model name, so it is left out (the
/// protocol lives in /status).
pub(crate) fn model_host_line(model: &str, host: &str) -> String {
    match (crate::setup::shown_model(model), host.is_empty()) {
        (Some(model), false) => format!("{model} · {host}"),
        (Some(model), true) => model.to_string(),
        (None, _) => host.to_string(),
    }
}

/// The one-line header after Ctrl+L and /clear.
/// When it does not fit `width`, segments are dropped (version first, then
/// branch, then model) rather than squeezing the path below a readable
/// length; the path is only shortened in the middle.
pub(crate) fn compact_header_text(model: Option<&str>, path: &str, branch: Option<&str>, width: usize) -> String {
    /// Shortest a shortened path may get while other segments remain.
    const PATH_FLOOR: usize = 28;
    let build = |version: bool, model: Option<&str>, branch: Option<&str>, path: &str| {
        let mut parts = vec![if version { format!("Meccha v{VERSION}") } else { "Meccha".to_string() }];
        if let Some(model) = model {
            parts.push(model.to_string());
        }
        parts.push(path.to_string());
        if let Some(branch) = branch {
            parts.push(branch.to_string());
        }
        parts.join(" · ")
    };
    // The last column stays free so the line never ends in the terminal's
    // pending-wrap state.
    let room = width.saturating_sub(1);
    let path_w = theme::str_width(path);
    let attempts = [
        (true, model, branch),
        (false, model, branch),
        (false, model, None),
        (false, None, None),
    ];
    for (version, model, branch) in attempts {
        let fixed = theme::str_width(&build(version, model, branch, ""));
        let avail = room.saturating_sub(fixed);
        if avail >= path_w {
            return build(version, model, branch, path);
        }
        if avail >= PATH_FLOOR.min(path_w) {
            return build(version, model, branch, &middle_ellipsis(path, avail));
        }
    }
    let fixed = theme::str_width(&build(false, None, None, ""));
    build(false, None, None, &middle_ellipsis(path, room.saturating_sub(fixed).max(8)))
}

/// What kind of folder Meccha started in: project advice (`/init`,
/// "explain this codebase") only makes sense in a project.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Workspace {
    Project,
    Home,
    NoCode,
}

/// Files that mark a project even before it has source files.
const PROJECT_MARKERS: &[&str] = &[
    "Cargo.toml", "package.json", "pyproject.toml", "setup.py", "go.mod", "Gemfile", "pom.xml",
    "build.gradle", "Makefile", "CMakeLists.txt", "MECCHA.md", "AGENTS.md",
];

pub(crate) fn workspace_kind(cwd: &Path, files: &[String]) -> Workspace {
    let same = |a: &Path, b: &Path| {
        let a = meccha_sys::path::canonicalize(&a).unwrap_or_else(|_| a.to_path_buf());
        let b = meccha_sys::path::canonicalize(&b).unwrap_or_else(|_| b.to_path_buf());
        a == b
    };
    if dirs::home_dir().map(|home| same(&home, cwd)).unwrap_or(false) {
        return Workspace::Home;
    }
    let has_code = PROJECT_MARKERS.iter().any(|name| cwd.join(name).is_file())
        || files.iter().any(|f| {
            f.rsplit_once('.')
                .map(|(_, ext)| SOURCE_EXTS.contains(&ext.to_ascii_lowercase().as_str()))
                .unwrap_or(false)
        });
    if has_code {
        Workspace::Project
    } else {
        Workspace::NoCode
    }
}

/// Join `segments` with ` · `, dropping trailing ones that do not fit.
pub(crate) fn fit_segments(segments: &[&str], width: usize) -> String {
    let mut kept: Vec<&str> = segments.to_vec();
    while kept.len() > 1 && theme::str_width(&kept.join(" · ")) > width {
        kept.pop();
    }
    kept.join(" · ")
}

/// The welcome lines inside the box, as (plain text, styled text) pairs.
/// `problem` is a provider problem and its next step, shown as a warning.
pub(crate) fn banner_lines(
    model: &str,
    host: &str,
    cwd: &str,
    problem: Option<(&str, &str)>,
    inner: usize,
    color: bool,
) -> Vec<(String, String)> {
    let title_plain = format!("Meccha  v{VERSION}");
    let title = format!(
        "{}  {}",
        theme::paint_bold(theme::BRAND, "Meccha", color),
        theme::paint_hex(theme::MUTED, &format!("v{VERSION}"), color)
    );
    let model_line = model_host_line(model, host);
    let mut lines = vec![(title_plain, title), (String::new(), String::new())];
    // With nothing configured, the built-in default host is not a choice the
    // user made: naming it beside "No provider configured" only confuses.
    if !model_line.is_empty() {
        lines.push((model_line.clone(), theme::paint_hex(theme::MUTED, &model_line, color)));
    }
    lines.push((cwd.to_string(), theme::paint_hex(theme::MUTED, cwd, color)));
    if let Some((summary, next)) = problem {
        let warn = format!("{} {summary}", theme::glyph::WARN);
        lines.push((String::new(), String::new()));
        lines.push((warn.clone(), theme::paint_hex(theme::WARNING, &warn, color)));
        for part in theme::wrap_plain(next, inner.saturating_sub(2).max(16)) {
            lines.push((format!("  {part}"), format!("  {}", theme::paint_hex(theme::MUTED, &part, color))));
        }
    }
    lines
}

/// A plain rounded box sized to its content, never wider than `max_width`.
pub(crate) fn content_box(lines: &[(String, String)], border: &str, max_width: usize, color: bool) -> String {
    if crate::motion::screen_reader() {
        return lines.iter().filter(|(plain, _)| !plain.trim().is_empty()).map(|(_, styled)| format!("{}\n", styled.trim_start())).collect();
    }
    let content_w = lines.iter().map(|(p, _)| theme::str_width(p)).max().unwrap_or(0);
    let width = (content_w + 4).max(44).min(max_width.max(20));
    let inner = width - 4;
    let mut out = String::new();
    out.push_str(&theme::paint_hex(border, &format!("╭{}╮", "─".repeat(width - 2)), color));
    out.push('\n');
    for (_, styled) in lines {
        let cut = theme::truncate_visible(styled, inner);
        out.push_str(&theme::paint_hex(border, "│ ", color));
        out.push_str(&theme::pad_visible(&cut, inner));
        out.push_str(&theme::paint_hex(border, " │", color));
        out.push('\n');
    }
    out.push_str(&theme::paint_hex(border, &format!("╰{}╯", "─".repeat(width - 2)), color));
    out.push('\n');
    out
}

/// True when the project has no memory file yet.
fn needs_init(cwd: &Path) -> bool {
    !["MECCHA.md", "AGENTS.md"].iter().any(|name| cwd.join(name).is_file())
}

/// Columns between the fox and the welcome text.
const FOX_GAP: usize = 3;
/// Narrowest text column worth showing next to the fox (the title is 15).
const FOX_MIN_TEXT: usize = 30;
/// The fox's corner of the welcome box. The box keeps this size whatever
/// the fox's own size; the fox sits centered in it.
const FOX_SLOT_COLS: usize = 30;
const FOX_SLOT_ROWS: usize = 11;
/// On a narrow terminal the corner gives up width down to the fox and a
/// column either side, before the box drops the fox.
const FOX_SLOT_MIN_COLS: usize = crate::mascot::WIDTH + 2;
/// Terminal rows the box, a tip and the composer need to still leave room
/// for the conversation when the box has the fox in it.
const FOX_MIN_TERM_ROWS: usize = FOX_SLOT_ROWS + 12;

/// Width of the fox's corner in a box at most `max_width` wide, or `None`
/// when there is no room for the fox beside the text.
pub(crate) fn fox_slot_cols(max_width: usize) -> Option<usize> {
    let cols = max_width.saturating_sub(4 + FOX_GAP + FOX_MIN_TEXT).min(FOX_SLOT_COLS);
    (cols >= FOX_SLOT_MIN_COLS).then_some(cols)
}

/// Whether a terminal this tall has room for the box with the fox (unknown
/// size: yes).
pub(crate) fn fox_tall_enough(term_rows: Option<usize>) -> bool {
    term_rows.is_none_or(|rows| rows >= FOX_MIN_TERM_ROWS)
}

/// Lay the fox's rows to the left of the welcome text, in a corner `slot`
/// columns wide and at least [`FOX_SLOT_ROWS`] tall: the fox centered in
/// it, the text vertically centered beside it (or the fox centered on the
/// text when the text is taller). Returns the merged lines and the fox's
/// first content row and its column within the corner.
pub(crate) fn fox_beside(fox: &[String], text: &[(String, String)], slot: usize) -> (Vec<(String, String)>, usize, usize) {
    let width = crate::mascot::WIDTH;
    let slot = slot.max(width);
    let height = FOX_SLOT_ROWS.max(fox.len()).max(text.len());
    let text_top = (height - text.len()) / 2;
    let fox_top = (height - fox.len()) / 2;
    let left = (slot - width) / 2;
    let blank = " ".repeat(slot);
    let (lpad, rpad) = (" ".repeat(left), " ".repeat(slot - width - left));
    let gap = " ".repeat(FOX_GAP);
    let lines = (0..height)
        .map(|row| {
            let art = row.checked_sub(fox_top).and_then(|i| fox.get(i));
            let (plain, styled) = row
                .checked_sub(text_top)
                .and_then(|i| text.get(i))
                .cloned()
                .unwrap_or_default();
            let corner = match art {
                Some(art) => format!("{lpad}{art}{rpad}"),
                None => blank.clone(),
            };
            (format!("{blank}{gap}{plain}"), format!("{corner}{gap}{styled}"))
        })
        .collect();
    (lines, fox_top, left)
}

/// Rows from the fox's top row down to the cursor after the welcome box:
/// the fox starts on content row `fox_top`, and the cursor ends on the row
/// after the bottom border.
pub(crate) fn fox_rows_up(content_rows: usize, fox_top: usize) -> usize {
    content_rows + 1 - fox_top
}

/// The fox in the welcome box, still or not yet there: it starts moving
/// with the prompt.
#[derive(Default)]
pub(crate) struct WelcomeFox {
    spot: Option<FoxSpot>,
}

struct FoxSpot {
    /// Rows from the fox's top row down to the cursor.
    rows_up: usize,
    col: usize,
    shown: Vec<String>,
    painter: crate::mascot::Painter,
}

impl WelcomeFox {
    /// `text` was printed after the welcome (it moves the fox up).
    pub(crate) fn printed(&mut self, text: &str) {
        if let Some(spot) = &mut self.spot {
            spot.rows_up += crate::mascot::printed_rows(text, real_cols());
        }
    }

    /// The prompt comes next, in the row the cursor is in: the fox moves
    /// until anything else is printed.
    pub(crate) fn wake(self) {
        if let Some(spot) = self.spot {
            crate::bottom::set_picture(crate::mascot::alive(spot.rows_up, spot.col, spot.painter, spot.shown, crate::composer::typed));
        }
    }
}

pub(crate) fn print_banner(agent: &Agent, color: bool) -> WelcomeFox {
    // As wide as the composer rules at most, so the two line up.
    let max_width = composer_width().max(20);
    let motion = crate::mascot::current_motion(color);
    // Narrow or short terminals get the text-only box.
    let slot = fox_slot_cols(max_width)
        .filter(|_| motion != crate::mascot::Motion::Hidden && fox_tall_enough(crate::mascot::term_rows()));
    let with_fox = slot.is_some();
    let text_width = max_width.saturating_sub(4 + slot.unwrap_or(0) + FOX_GAP);
    let inner = if with_fox { text_width } else { max_width.saturating_sub(4) };
    // A long path fills the box to the rule width.
    let cwd = cwd_line(agent, inner);
    let problem = crate::setup::provider_problem(&agent.runtime.provider.config, &agent.runtime.provider_source);
    let problem_text = problem.as_ref().map(|p| (p.summary(), p.repl_step()));
    let unconfigured = problem == Some(crate::setup::ProviderProblem::NotConfigured);
    let (shown_model, shown_host) =
        if unconfigured { (String::new(), String::new()) } else { (agent.model.clone(), provider_host(agent)) };
    let mut lines = banner_lines(
        &shown_model,
        &shown_host,
        &cwd,
        problem_text.as_ref().map(|(a, b)| (a.as_str(), b.as_str())),
        inner,
        color,
    );
    let mut fox = WelcomeFox::default();
    if with_fox {
        let painter = crate::mascot::current_painter();
        // An animated fox drops in once the composer is up; until then
        // its corner of the box is empty.
        let rows = if motion == crate::mascot::Motion::Animated {
            painter.blank()
        } else {
            painter.rows(crate::mascot::Pose::default())
        };
        for (plain, styled) in lines.iter_mut() {
            *styled = theme::truncate_visible(styled, text_width);
            if theme::str_width(plain) > text_width {
                *plain = theme::truncate_visible(plain, text_width);
            }
        }
        let (merged, fox_top, fox_left) = fox_beside(&rows, &lines, slot.unwrap_or(FOX_SLOT_COLS));
        let rows_up = fox_rows_up(merged.len(), fox_top);
        lines = merged;
        if motion == crate::mascot::Motion::Animated {
            // Inside the border and its one column of padding.
            fox.spot = Some(FoxSpot { rows_up, col: 2 + fox_left, shown: rows, painter });
        }
    }
    if crate::bottom::plain() {
        let text: String = lines.iter().map(|(plain, _)| format!("{}\n", plain.trim_end())).collect();
        write_out(&format!("\n{text}"));
    } else {
        write_out(&format!("\n{}", content_box(&lines, theme::BRAND, max_width, color)));
    }
    if !agent.messages.is_empty() {
        // The replayed transcript pushes the welcome out of reach.
        fox.spot = None;
        print_resumed(agent, color);
        return fox;
    }
    let files = if crate::config::is_home_or_above(&agent.runtime.cwd) { Vec::new() } else { collect_project_files(&agent.runtime.cwd, 300) };
    let segments: &[&str] = match workspace_kind(&agent.runtime.cwd, &files) {
        Workspace::Home if out_width() >= 88 => {
            &["You're in your home directory", "start Meccha in a project folder for best results"]
        }
        Workspace::Home => &["You're in your home directory", "start Meccha in a project folder"],
        Workspace::NoCode => &["No code in this folder yet", "/help for commands"],
        Workspace::Project if needs_init(&agent.runtime.cwd) => &["/init to set up MECCHA.md", "/help for commands"],
        Workspace::Project if list_sessions(None).map(|s| s.is_empty()).unwrap_or(false) => {
            &["/help for commands", "? for shortcuts"]
        }
        Workspace::Project => &[],
    };
    let tip = (!segments.is_empty()).then(|| fit_segments(segments, out_width().saturating_sub(3)));
    if let Some(tip) = tip.as_deref() {
        out_note(tip, color);
        if let Some(spot) = &mut fox.spot {
            spot.rows_up += theme::wrap_plain(tip, out_width().saturating_sub(4)).len();
        }
    }
    fox
}

/// One-line header used after Ctrl+L and /clear.
pub(crate) fn print_banner_compact(agent: &Agent, color: bool) {
    let path = theme::short_path(&agent.runtime.cwd);
    let branch = git_branch(&agent.runtime.cwd);
    let text = compact_header_text(
        crate::setup::shown_model(&agent.model),
        &path,
        branch.as_deref(),
        composer_width(),
    );
    let facts = text.strip_prefix("Meccha").unwrap_or(&text);
    write_out(&format!("{}{}\n", theme::paint_bold(theme::BRAND, "Meccha", color), theme::paint_hex(theme::MUTED, facts, color)));
}

// ── Resumed conversations ───────────────────────────────────────────────────

/// Prompts replayed into scrollback when a session is resumed.
const REPLAY_PROMPTS: usize = 6;
static RESUMED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// True when this session was resumed in this process (usage counts start
/// at the resume, not at the session's beginning).
pub(crate) fn was_resumed() -> bool {
    RESUMED.load(std::sync::atomic::Ordering::Relaxed)
}

pub(crate) fn set_resumed(value: bool) {
    RESUMED.store(value, std::sync::atomic::Ordering::Relaxed);
}

/// A replayed `Agent` call: the same finished block a live subagent prints
/// (`● Task(…) · type` / `⎿  Done (N tool uses · 41s)` / report preview).
fn replay_agent_block(call: &crate::viewer::lines::ToolCall, records: &[SubagentRecord], cwd: &Path, width: usize, color: bool) -> Vec<String> {
    let result = call.result.as_deref().unwrap_or("");
    let record = call.subagent_id.as_ref().and_then(|id| records.iter().find(|r| &r.id == id));
    let background = crate::agent::is_background_start(result);
    if result.starts_with(crate::ui::USER_DENIED_PREFIX) || (background && record.is_none()) {
        return crate::render::finished_tool_block(&call.name, &call.input, result, call.is_error, false, cwd, width, color);
    }
    let field = |key: &str| call.input.get(key).and_then(|v| v.as_str()).unwrap_or("").to_string();
    let description = record.map(|r| r.description.clone()).filter(|d| !d.trim().is_empty()).unwrap_or_else(|| field("description"));
    let agent_type = record
        .map(|r| r.agent_type.clone())
        .or_else(|| Some(field("subagent_type")).filter(|t| !t.is_empty()))
        .unwrap_or_else(|| "general-purpose".to_string());
    let (status, report, duration, uses) = match record {
        Some(r) => {
            let status = match r.status.as_str() {
                "done" | "interrupted" | "stopped" => r.status.clone(),
                // Still running when the session was saved: it did not finish.
                "running" => "interrupted".to_string(),
                _ => "error".to_string(),
            };
            let report = if r.report.trim().is_empty() { result.to_string() } else { r.report.clone() };
            (status, report, crate::viewer::lines::record_duration(r), r.tool_calls)
        }
        None => ((if call.is_error { "error" } else { "done" }).to_string(), result.to_string(), 0, 0),
    };
    crate::render::subagent_block(&description, &agent_type, &status, &report, duration, uses, width, color)
}

/// `Conversation compacted` and the first lines of the summary that
/// replaced the earlier messages.
fn replay_summary_block(text: &str, width: usize, color: bool) -> Vec<String> {
    use crate::viewer::lines::{markdown, split_meta, strip_preamble};
    const PREVIEW: usize = 4;
    let (_, body) = split_meta(text);
    // Headings say less than the points under them.
    let body: String = strip_preamble("conversation_summary", &body)
        .lines()
        .filter(|l| !l.trim_start().starts_with('#'))
        .collect::<Vec<_>>()
        .join("\n");
    let lines: Vec<String> = markdown(&body, width.saturating_sub(5), false)
        .into_iter()
        .filter(|l| !l.trim().is_empty())
        .collect();
    let mut rows: Vec<String> = lines.iter().take(PREVIEW).map(|l| theme::paint_hex(theme::MUTED, l, color)).collect();
    if lines.len() > PREVIEW {
        rows.push(theme::paint_hex(
            theme::MUTED,
            &format!("{} (ctrl+o to expand)", theme::more_lines(lines.len() - PREVIEW)),
            color,
        ));
    }
    let mut out = vec![format!(
        "  {}",
        theme::paint_hex(theme::MUTED, "Conversation compacted · summary of the earlier messages", color)
    )];
    for (i, row) in rows.into_iter().enumerate() {
        let lead = if i == 0 { format!("  {}  ", theme::paint_hex(theme::SUBTLE, theme::glyph::RESULT, color)) } else { "     ".to_string() };
        out.push(format!("{lead}{row}"));
    }
    out
}

/// The tail of a conversation in the transcript grammar: the last few user
/// prompts and everything after them, each block printed by the same
/// functions the live renderer uses (adjacent reads merge, denials read
/// `Denied · "note"`, subagents are one `Done` block). Returns the lines and
/// how many earlier prompts were left out.
pub(crate) fn replay_lines(messages: &[Message], records: &[SubagentRecord], cwd: &Path, width: usize, color: bool) -> (Vec<String>, usize) {
    use crate::viewer::lines::{events_from_messages, link_subagents, split_meta, Event};
    let mut events = events_from_messages(messages);
    link_subagents(&mut events, records);
    let prompts: Vec<usize> = events
        .iter()
        .enumerate()
        .filter(|(_, e)| matches!(e, Event::User(_)))
        .map(|(i, _)| i)
        .collect();
    let skipped = prompts.len().saturating_sub(REPLAY_PROMPTS);
    let start = if skipped > 0 { prompts[skipped] } else { 0 };
    let mut blocks: Vec<Vec<String>> = Vec::new();
    // The run of adjacent Read/search calls the last block shows.
    let mut group: Vec<(bool, String)> = Vec::new();
    for event in &events[start..] {
        let block: Vec<String> = match event {
            Event::User(text) => user_echo(text.trim(), theme::glyph::USER, theme::MUTED, color)
                .lines()
                .map(str::to_string)
                .collect(),
            Event::Text(text) => crate::render::prose_rows(text, width, color),
            Event::Tool(call) if call.name == "Agent" => replay_agent_block(call, records, cwd, width, color),
            Event::Tool(call) => {
                let result = call.result.as_deref().unwrap_or("");
                let block = crate::render::finished_tool_block(&call.name, &call.input, result, call.is_error, call.creates, cwd, width, color);
                let item = call
                    .result
                    .as_ref()
                    .and_then(|_| crate::render::groupable_item(&call.name, &call.input, call.is_error, cwd));
                match item {
                    // Adjacent reads and searches merge, as they do live.
                    Some(item) if !group.is_empty() => {
                        group.push(item);
                        blocks.pop();
                        blocks.push(crate::render::group_block(&group, width, color));
                        continue;
                    }
                    Some(item) => {
                        blocks.push(block);
                        group = vec![item];
                        continue;
                    }
                    None => block,
                }
            }
            Event::Meta(text) if split_meta(text).0 == "conversation_summary" => replay_summary_block(text, width, color),
            Event::Meta(text) => match crate::viewer::lines::followup_note(
                text,
                &crate::viewer::lines::RenderCtx { width, color, cwd, subagents: records },
            ) {
                Some(rows) => rows.into_iter().map(|r| format!("  {r}")).collect(),
                None => continue,
            },
            // Thinking collapses out of scrollback; it never splits a run of reads.
            Event::Thinking(_) | Event::Notice(_) | Event::Report(_) | Event::Compacted => continue,
        };
        group.clear();
        blocks.push(block);
    }
    let mut out: Vec<String> = Vec::new();
    for block in blocks {
        // The user echo carries its own spacing in the live transcript: a
        // blank line before it, none between it and the reply's first block.
        if !out.is_empty() {
            out.push(String::new());
        }
        out.extend(block);
    }
    (out, skipped)
}

/// Replay a resumed conversation into scrollback, then one muted line naming
/// the session.
pub(crate) fn print_resumed(agent: &Agent, color: bool) {
    set_resumed(true);
    let title = agent
        .session_meta()
        .and_then(|m| m.title.clone())
        .unwrap_or_else(|| agent.session_id.chars().take(8).collect());
    let active = agent.session_meta().map(|meta| relative_time(&meta.updated_at)).filter(|when| when != "just now");
    if live::on() {
        // Who draws the session has its messages from the session's file.
        let when = active.map(|when| format!(" · last active {when}")).unwrap_or_default();
        page::status(theme::glyph::CHECK, &format!("Resumed \"{title}\""), &format!("{}{when}", pluralize(agent.messages.len(), "message")));
        return page::data("resumed", json!({"session_id": agent.session_id, "title": title, "messages": agent.messages.len(), "path": agent.session.as_ref().map(|s| s.path.display().to_string())}));
    }
    let mut records = agent.state.subagents.lock().unwrap().clone();
    for saved in crate::agent::saved_subagent_records(&agent.session_dir) {
        if !records.iter().any(|r| r.id == saved.id) {
            records.push(saved);
        }
    }
    let (lines, skipped) = replay_lines(&agent.messages, &records, &agent.runtime.cwd, crate::render::block_width(), color);
    write_out("\n");
    if skipped > 0 {
        out_note(
            &format!(
                "{} {skipped} earlier prompt{} · ctrl+o to view all",
                theme::glyph::ELLIPSIS,
                if skipped == 1 { "" } else { "s" }
            ),
            color,
        );
        write_out("\n");
    }
    for line in lines {
        write_out(&format!("{line}\n"));
    }
    let count = agent.messages.len();
    write_out("\n");
    // One line: the title gives way to the width.
    let mut tail = format!("\" · {count} message{}", if count == 1 { "" } else { "s" });
    // Work picked up after hours or days says how long it rested.
    if let Some(when) = active {
        tail.push_str(&format!(" · last active {when}"));
    }
    let room = crate::render::block_width().saturating_sub(2 + "Resumed \"".len() + theme::str_width(&tail)).max(12);
    out_note(&format!("Resumed \"{}{tail}", shorten(&title, room - 1)), color);
}

/// What `/help` starts with, in a person's words; the rest is in the `/`
/// menu and under `/help all`.
const ESSENTIALS: &[(&str, &[(&str, &str)])] = &[
    ("Start", &[("/init", "teach Meccha this project"), ("/model", "choose the model"), ("/config", "every setting")]),
    ("Work", &[("/plan", "agree on a plan before edits"), ("/diff", "see what changed"), ("/review", "get a second opinion"), ("/undo", "take back the last change")]),
    ("Session", &[("/resume", "open an earlier session"), ("/clear", "start a new one"), ("/status", "where things stand")]),
    ("Long runs", &[("/mission", "keep working until it is done"), ("/inbox", "what needs you")]),
];

/// The title of a sheet, with what it is about beside it.
pub(crate) fn sheet_title(title: &str, about: &str, width: usize, color: bool) -> String {
    let about = theme::truncate_visible(about, width.saturating_sub(6 + theme::str_width(title)));
    format!("  {}  {}", theme::paint_bold(theme::TEXT, title, color), theme::paint_hex(theme::MUTED, &about, color)).trim_end().to_string()
}

/// Rows of `name  what it does` by group. The group's name stands before
/// its first row, or over it where there is no room beside.
fn grouped_rows(groups: &[(String, Vec<(String, String)>)], width: usize, color: bool) -> Vec<String> {
    let group_w = groups.iter().map(|(name, _)| theme::str_width(name)).max().unwrap_or(0) + 2;
    let name_w = groups.iter().flat_map(|(_, rows)| rows).map(|(name, _)| theme::str_width(name)).max().unwrap_or(0) + 2;
    let beside = width >= 60;
    let lead = 2 + if beside { group_w } else { 2 };
    let room = width.saturating_sub(lead + name_w).max(16);
    let muted = |text: &str| theme::paint_hex(theme::MUTED, text, color);
    let mut out = Vec::new();
    for (group, rows) in groups {
        if !beside {
            if !out.is_empty() {
                out.push(String::new());
            }
            out.push(format!("  {}", muted(group)));
        }
        for (at, (name, what)) in rows.iter().enumerate() {
            let before = if beside && at == 0 { muted(group) } else { String::new() };
            for (i, part) in theme::wrap_plain(what, room).iter().enumerate() {
                let head = if i == 0 { format!("  {}{}", theme::pad_visible(&before, lead - 2), theme::pad_visible(&theme::paint_hex(theme::TEXT, name, color), name_w)) } else { " ".repeat(lead + name_w) };
                out.push(format!("{head}{}", muted(part)));
            }
        }
    }
    out
}

/// `/help`: a dozen ways to begin.
pub(crate) fn help_lines(width: usize, color: bool) -> Vec<String> {
    let groups: Vec<(String, Vec<(String, String)>)> =
        ESSENTIALS.iter().map(|(group, rows)| (group.to_string(), rows.iter().map(|(name, what)| (name.to_string(), what.to_string())).collect())).collect();
    let mut out = vec![sheet_title("Help", "type what you want, or start with one of these", width, color), String::new()];
    out.extend(grouped_rows(&groups, width, color));
    out.push(String::new());
    let next = "/ searches everything · ? shows keys · ! runs a shell command · # remembers · /help all";
    out.extend(theme::wrap_plain(next, width.saturating_sub(4)).iter().map(|l| format!("  {}", theme::paint_hex(theme::MUTED, l, color))));
    out
}

/// `/help all`: every command by group, then the keys.
pub(crate) fn help_all_lines(entries: &[SlashEntry], width: usize, color: bool) -> Vec<String> {
    let mut groups: Vec<(String, Vec<(String, String)>)> = Vec::new();
    for entry in entries {
        let row = (entry.called().to_string(), theme::first_sentence(&entry.description));
        match groups.iter_mut().find(|(g, _)| *g == entry.group) {
            Some((_, list)) => list.push(row),
            None => groups.push((entry.group.clone(), vec![row])),
        }
    }
    let mut out = vec![sheet_title("Help", &format!("{} commands · /help <name> says more about one", entries.len()), width, color), String::new()];
    out.extend(grouped_rows(&groups, width, color));
    out.push(String::new());
    out.push(format!("  {}", theme::paint_bold(theme::TEXT, "Keys", color)));
    out.push(String::new());
    out.extend(shortcuts_panel(width, color));
    out
}

/// `/help undo`, `/help ctrl+t`: one command with what it takes, or a key.
pub(crate) fn help_about(entries: &[SlashEntry], about: &str, width: usize, color: bool) -> Option<Vec<String>> {
    let name = about.trim_start_matches('/');
    let command = command_named(name, |own| entries.iter().any(|e| e.command_plain().eq_ignore_ascii_case(own)));
    if let Some(entry) = entries.iter().find(|e| e.command_plain().eq_ignore_ascii_case(&command)) {
        let mut out = vec![sheet_title(entry.command(), &entry.description, width.max(200), color)];
        if theme::visible_width(&out[0]) > width {
            out = vec![format!("  {}", theme::paint_bold(theme::TEXT, entry.command(), color))];
            out.extend(theme::wrap_plain(&entry.description, width.saturating_sub(4)).iter().map(|l| format!("  {}", theme::paint_hex(theme::MUTED, l, color))));
        }
        let mut rows: Vec<(String, String)> = entry.subcommands.iter().map(|(usage, what)| (format!("{} {usage}", entry.command()), what.to_string())).collect();
        if rows.is_empty() && !entry.args().is_empty() {
            rows.push((entry.name.clone(), String::new()));
        }
        let others = other_names(entry.command_plain());
        if !rows.is_empty() {
            out.push(String::new());
            let name_w = rows.iter().map(|(name, _)| theme::str_width(name)).max().unwrap_or(0) + 2;
            let room = width.saturating_sub(4 + name_w).max(16);
            for (name, what) in &rows {
                for (i, part) in theme::wrap_plain(what, room).iter().enumerate() {
                    let head = if i == 0 { theme::pad_visible(&theme::paint_hex(theme::TEXT, name, color), name_w) } else { " ".repeat(name_w) };
                    out.push(format!("    {head}{}", theme::paint_hex(theme::MUTED, part, color)).trim_end().to_string());
                }
            }
        }
        if !others.is_empty() {
            out.push(String::new());
            out.push(format!("  {}", theme::paint_hex(theme::MUTED, &format!("Also {}", others.join(", ")), color)));
        }
        return Some(out);
    }
    let keys = shortcuts().into_iter().flatten().filter(|(key, _)| key.split(' ').any(|k| k.eq_ignore_ascii_case(about)) || key.eq_ignore_ascii_case(about));
    let rows: Vec<String> = keys.map(|(key, what)| format!("  {}  {}", theme::paint_bold(theme::TEXT, key, color), theme::paint_hex(theme::MUTED, what, color))).collect();
    (!rows.is_empty()).then_some(rows)
}

/// `/help`, `/help all` and `/help <name>` in a live session. False when
/// there is no such command.
pub(crate) fn say_help(entries: &[SlashEntry], about: &str) -> bool {
    let table = |rows: Vec<Vec<String>>| page::table(&["Command", "What it does"], &rows);
    match about {
        "" => {
            page::heading("Help", "Type what you want, or start with one of these.");
            for (group, rows) in ESSENTIALS {
                page::say(&format!("### {group}"));
                table(rows.iter().map(|(name, what)| vec![name.to_string(), what.to_string()]).collect());
            }
            page::note("A line that begins with ! runs in your shell, and one that begins with # is remembered. /help all lists every command.");
        }
        "all" => {
            page::heading("Help", &format!("{} commands. /help <name> says more about one.", entries.len()));
            let mut groups: Vec<&str> = Vec::new();
            for entry in entries {
                if !groups.contains(&entry.group.as_str()) {
                    groups.push(&entry.group);
                }
            }
            for group in groups {
                page::say(&format!("### {}", page::line(group)));
                table(entries.iter().filter(|e| e.group == group).map(|e| vec![e.name.trim_end().to_string(), theme::first_sentence(&e.description)]).collect());
            }
        }
        about => {
            let name = command_named(about.trim_start_matches('/'), |own| entries.iter().any(|e| e.command_plain().eq_ignore_ascii_case(own)));
            let Some(entry) = entries.iter().find(|e| e.command_plain().eq_ignore_ascii_case(&name)) else { return false };
            page::heading(entry.command(), &entry.description);
            let rows: Vec<Vec<String>> = entry.subcommands.iter().map(|(usage, what)| vec![format!("{} {usage}", entry.command()), what.to_string()]).collect();
            if rows.is_empty() && !entry.args().is_empty() {
                page::note(&format!("Usage: {}", entry.name));
            }
            table(rows);
            let others = other_names(entry.command_plain());
            if !others.is_empty() {
                page::note(&format!("Also {}", others.join(", ")));
            }
            let all = live::state::commands();
            let one = all.as_array().into_iter().flatten().filter(|c| c["name"] == entry.name.as_str()).cloned().collect::<Vec<_>>();
            page::data("help", json!({"commands": one, "other_names": others}));
            return true;
        }
    }
    page::data("help", json!({"commands": live::state::commands()}));
    true
}

pub(crate) fn print_lines(lines: &[String]) {
    write_out(&lines.iter().map(|line| format!("{line}\n")).collect::<String>());
}

// ── Pickers ─────────────────────────────────────────────────────────────────

/// Result of an arrow-key picker.
pub(crate) enum Picked {
    Chosen(usize),
    Cancelled,
    /// No interactive terminal: the caller prints a static list instead.
    Unavailable,
}

/// An arrow-key picker (`crate::select`) titled `title`. Rows are
/// (label, description); `current` is focused first and marked with ✓.
pub(crate) fn pick(title: &str, rows: &[(String, String)], current: Option<usize>, color: bool) -> Picked {
    pick_with(title, None, rows, current, color)
}

/// `pick` with a bold question above the choices.
pub(crate) fn pick_with(
    title: &str,
    question: Option<&str>,
    rows: &[(String, String)],
    current: Option<usize>,
    color: bool,
) -> Picked {
    pick_full(title, question, rows, &[], current, None, color)
}

/// `pick_with` whose last row leaves everything as it is.
pub(crate) fn pick_or_leave(title: &str, question: &str, rows: &[(String, String)], color: bool) -> Picked {
    pick_full(title, Some(question), rows, &[], None, rows.len().checked_sub(1), color)
}

/// `pick_with` for a page one opens to look around in: a program gets the
/// list instead, with the lines that act on it.
pub(crate) fn browse(title: &str, question: Option<&str>, rows: &[(String, String)], current: Option<usize>, color: bool) -> Picked {
    if live::on() { Picked::Unavailable } else { pick_with(title, question, rows, current, color) }
}

/// `pick` with a styled sample after each label (`samples[i]`, when set);
/// `closes` is the row that leaves everything as it is.
pub(crate) fn pick_full(
    title: &str,
    question: Option<&str>,
    rows: &[(String, String)],
    samples: &[Option<String>],
    current: Option<usize>,
    closes: Option<usize>,
    color: bool,
) -> Picked {
    let Some(mut dialog) = crate::select::Dialog::open(color) else {
        return Picked::Unavailable;
    };
    let sample_col = rows
        .iter()
        .enumerate()
        .filter(|(index, _)| samples.get(*index).map(Option::is_some).unwrap_or(false))
        .map(|(index, (label, _))| theme::str_width(label) + if Some(index) == current { 2 } else { 0 })
        .max()
        .unwrap_or(0);
    let choices: Vec<crate::select::Choice> = rows
        .iter()
        .enumerate()
        .map(|(index, (label, description))| {
            let label = if Some(index) == current {
                format!("{label} {}", theme::glyph::CHECK)
            } else {
                label.clone()
            };
            // Samples line up in one column after the longest label.
            let pad = sample_col.saturating_sub(theme::str_width(&label));
            let mut choice = crate::select::Choice::new(label).describe(description.clone());
            choice.closes = closes == Some(index);
            match samples.get(index).cloned().flatten() {
                Some(sample) => choice.sample(format!("{}{sample}", " ".repeat(pad))),
                None => choice,
            }
        })
        .collect();
    let mut spec = crate::select::SelectSpec::new(choices, color);
    spec.title = Some(title.to_string());
    spec.question = question.map(str::to_string);
    spec.initial = current.unwrap_or(0);
    spec.hints = vec![("↑↓", "to navigate"), ("enter", "to select"), ("esc", "to cancel")];
    match dialog.select(&spec) {
        crate::select::SelectOutcome::Chosen { index, .. } => Picked::Chosen(index),
        _ => Picked::Cancelled,
    }
}

pub(crate) fn print_workflow_overview(color: bool) {
    out_heading("Workflow", color);
    let rows = [
        ("/mission <goal>", "Run a mission: keep working, steer it, audit before finishing (alias /goal)"),
        ("/spec <task>", "Write goal, constraints, and acceptance criteria"),
        ("/plan [task]", "Plan before editing"),
        ("/research <question>", "Gather and cross-check sources, cite them"),
        ("/review [focus]", "Independent review of the current diff"),
        ("/ux [focus]", "Interface audit with the ux-reviewer"),
        ("/verify [focus]", "Run focused checks and report evidence"),
        ("/ship [message]", "Verify, review, and commit"),
        ("/learn <lesson>", "Save a lesson for future sessions"),
        ("/evolve [name]", "Turn this session into a reusable skill"),
    ];
    let list: Vec<(String, String, String)> = rows
        .iter()
        .map(|(name, desc)| (String::new(), theme::paint_hex(theme::TEXT, name, color), desc.to_string()))
        .collect();
    out_list(&list, color);
    write_out("\n");
    out_note("Every station is optional · use them in any order, or not at all", color);
    // What stands after the name is for the person to add.
    let steps = rows.iter().map(|(usage, about)| json!({"command": usage, "about": about, "line": format!("{} ", usage.split_whitespace().next().unwrap_or(usage))}));
    page::data("workflow", json!({"steps": steps.collect::<Vec<_>>()}));
}

/// Background commands still running, oldest first.
pub(crate) fn running_background(agent: &Agent) -> Vec<crate::tools::BackgroundTask> {
    let mut tasks: Vec<crate::tools::BackgroundTask> = agent
        .state
        .background
        .lock()
        .unwrap()
        .values()
        .filter(|t| t.status.lock().unwrap().as_str() == "running")
        .cloned()
        .collect();
    tasks.sort_by_key(|t| t.id.trim_start_matches("bg_").parse::<u64>().unwrap_or(u64::MAX));
    tasks
}

/// The open-work strip printed above the composer, if there is open work:
/// the mission's row, then `3 of 5 todos done · next: <todo> · /todos`,
/// with `1 background task · /tasks` while commands run in the background.
pub(crate) fn workflow_strip(agent: &Agent, color: bool) -> Option<String> {
    let todos = agent.state.todos.lock().unwrap().clone();
    let mission = agent.state.mission.lock().unwrap().clone();
    let background = running_background(agent).len();
    // Only surface work that is still open; finished todos and subagents are
    // already in the transcript (and in /todos, /subagents).
    let open_todos = todos
        .iter()
        .any(|t| t.get("status").and_then(|v| v.as_str()) != Some("completed"));
    let active_mission = mission.as_ref().map(|m| m.is_live()).unwrap_or(false);
    if !open_todos && !active_mission && background == 0 {
        // Decisions or held actions from a mission that is no longer
        // running still need the user.
        let attention = super::missions::mission_review(agent)?;
        return Some(format!("\n{}", theme::status_note(&attention, color)));
    }
    let goal = mission.as_ref().filter(|_| active_mission).map(StripGoal::of);
    let todo_counts = open_todos.then(|| {
        let status = |t: &serde_json::Value| t.get("status").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let done = todos.iter().filter(|t| status(t) == "completed").count();
        // Name the open work, so the line reads on its own (after an
        // interrupt it is the only trace of the plan).
        let next = todos
            .iter()
            .find(|t| status(t) == "in_progress")
            .or_else(|| todos.iter().find(|t| status(t) == "pending"))
            .and_then(|t| t.get("content").and_then(|v| v.as_str()))
            .map(|c| c.split_whitespace().collect::<Vec<_>>().join(" "))
            .filter(|c| !c.is_empty());
        (done, todos.len(), next)
    });
    // The room `status_note` leaves after its indent, so the line never wraps.
    let room = crate::render::block_width().min(theme::content_width().saturating_sub(1)).saturating_sub(2);
    let text = strip_text(goal.as_ref(), todo_counts.as_ref(), background, room);
    let mut out = String::from("\n");
    if let Some(face) = crate::attention::session_face().filter(|_| active_mission) {
        out.push_str(&format!("{}\n", face.row(room + 2, chrono::Utc::now(), None, color)));
    }
    if !text.is_empty() {
        out.push_str(&theme::status_note(&text, color));
    }
    if let Some(attention) = super::missions::mission_review(agent) {
        out.push_str(&theme::status_note(&theme::truncate_visible(&attention, room), color));
    }
    Some(out)
}

/// The mission's state beside its row (which has the goals and the time).
pub(crate) struct StripGoal {
    /// `blocked` (shown when not active).
    status: Option<String>,
}

/// The open-work strip's text in `room` columns. The next todo is what the
/// line is for, so it keeps at least a readable stretch: when the full
/// wording leaves too little room, the `/todos` hint goes first, then the
/// counts take their short forms (`todos 2/5 · … · 1 in background ·
/// /tasks`); only if even that is too wide does the todo go.
impl StripGoal {
    fn of(mission: &crate::harness::Mission) -> Self {
        let (done, total) = (mission.done_criteria(), mission.criteria.len());
        // Met by the agent's count is not done: say what is left.
        let status = match mission.autonomy.audits.last() {
            _ if mission.status != "active" => Some(mission.status.clone()),
            _ if done < total || total == 0 => None,
            Some(audit) if audit.verdict != "met" && audit.gaps > 0 => Some(format!("audit found {}", pluralize(audit.gaps, "gap"))),
            _ => Some("audit next".to_string()),
        };
        Self { status }
    }
}

fn strip_text(goal: Option<&StripGoal>, todos: Option<&(usize, usize, Option<String>)>, background: usize, room: usize) -> String {
    const MIN_NEXT: usize = 16;
    let parts = |short: bool, hint: bool| -> (Vec<String>, Vec<String>) {
        let mut head = Vec::new();
        if let Some(status) = goal.and_then(|g| g.status.as_ref()) {
            head.push(status.clone());
        }
        if let Some((done, total, _)) = todos {
            head.push(if short { format!("todos {done}/{total}") } else { format!("{done} of {total} todos done") });
        }
        let mut tail = Vec::new();
        if hint && (todos.is_some() || goal.is_some()) {
            tail.push(if todos.is_some() { "/todos" } else { "/mission opens it" }.to_string());
        }
        if background > 0 {
            let label = match (short, background) {
                (false, 1) => "1 background task".to_string(),
                (false, n) => format!("{n} background tasks"),
                (true, n) => format!("{n} in background"),
            };
            tail.push(format!("{label} · /tasks"));
        }
        (head, tail)
    };
    let join = |head: &[String], next: Option<String>, tail: &[String]| {
        head.iter().cloned().chain(next).chain(tail.iter().cloned()).collect::<Vec<_>>().join(" · ")
    };
    let next = todos.and_then(|(_, _, next)| next.as_deref());
    if let Some(next) = next {
        for (short, hint) in [(false, true), (false, false), (true, false)] {
            let (head, tail) = parts(short, hint);
            let fixed = theme::str_width(&join(&head, Some("next: ".to_string()), &tail));
            if room >= fixed + MIN_NEXT {
                let shown = format!("next: {}", theme::truncate_visible(next, room - fixed));
                return join(&head, Some(shown), &tail);
            }
        }
    }
    // No todo to name, or no room for it: the longest wording that fits.
    for (short, hint) in [(false, true), (false, false), (true, false)] {
        let (head, tail) = parts(short, hint);
        let text = join(&head, None, &tail);
        if theme::str_width(&text) <= room {
            return text;
        }
    }
    let (head, tail) = parts(true, false);
    join(&head, None, &tail)
}

pub(crate) fn print_subagent_list(records: &[SubagentRecord], color: bool) {
    if live::on() {
        return say_subagents(records);
    }
    let width = theme::content_width();
    write_out(&format!(
        "\n  {} {}\n\n",
        theme::paint_bold(theme::TEXT, "Subagents", color),
        theme::paint_hex(theme::MUTED, &format!("({})", records.len()), color)
    ));
    for line in crate::viewer::subagent_list_lines(records, width, color) {
        write_out(&format!("{line}\n"));
    }
    write_out(&format!(
        "\n{}",
        theme::status_note("/subagents <number|id> prints one subagent's full session", color)
    ));
}

fn say_subagents(records: &[SubagentRecord]) {
    page::heading("Subagents", &format!("{} in this session", records.len()));
    page::table(
        &["#", "Task", "Type", "State", "Tool calls"],
        &records
            .iter()
            .enumerate()
            .map(|(at, r)| vec![(at + 1).to_string(), r.description.clone(), r.agent_type.clone(), r.status.clone(), r.tool_calls.to_string()])
            .collect::<Vec<_>>(),
    );
    page::note("/subagents <number or id> shows one with its report.");
    let rows: Vec<Value> = records.iter().map(say_subagent_row).collect();
    page::data("subagents", json!({"subagents": rows}));
}

fn say_subagent_row(r: &SubagentRecord) -> Value {
    json!({
        "id": r.id, "parent_id": r.parent_id, "agent_type": r.agent_type, "description": r.description, "model": r.model, "status": r.status,
        "started_at": r.started_at, "tool_calls": r.tool_calls, "actions": [page::action("Show", format!("/subagents {}", r.id))],
    })
}

pub(crate) fn print_subagent_detail(record: &SubagentRecord, records: &[SubagentRecord], cwd: &Path, color: bool) {
    if live::on() {
        page::heading(&record.description, "");
        page::facts(&[
            ("type", record.agent_type.clone()),
            ("model", record.model.clone()),
            ("state", record.status.clone()),
            ("tool calls", record.tool_calls.to_string()),
        ]);
        if !record.prompt.trim().is_empty() {
            page::say(&format!("### Task\n\n{}", page::words(&record.prompt)));
        }
        // The helper wrote it, in Markdown.
        let report = crate::input::strip_terminal_sequences(&record.report);
        if !report.trim().is_empty() {
            page::say(&format!("### Report\n\n{}", report.trim()));
        }
        return page::data("subagent", say_subagent_row(record));
    }
    let width = theme::content_width().saturating_sub(2);
    write_out("\n");
    for line in crate::viewer::subagent_lines(record, records, cwd, width, color) {
        write_out(&format!("  {line}\n"));
    }
}

pub(crate) fn edit_distance(a: &str, b: &str) -> usize {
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

/// The names of `listed` that `typed` may stand for, nearest first: those
/// that hold it, and those a few wrong letters away.
pub(crate) fn near_names(typed: &str, listed: &[String]) -> Vec<String> {
    let typed = typed.to_lowercase();
    let mut near: Vec<(usize, &String)> = listed
        .iter()
        .filter_map(|name| {
            let low = name.to_lowercase();
            let away = edit_distance(&typed, &low);
            let holds = low.contains(&typed) || typed.contains(&low);
            (holds || away * 3 <= typed.chars().count().max(3)).then_some((if holds { 0 } else { away }, name))
        })
        .collect();
    near.sort_by_key(|(away, _)| *away);
    near.into_iter().take(5).map(|(_, name)| name.clone()).collect()
}

pub(crate) fn suggest_command(name: &str, entries: &[SlashEntry]) -> Option<String> {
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

pub(crate) fn context_bar(estimate: usize, window: usize, color: bool) -> String {
    let window = window.max(1);
    let ratio = (estimate as f64 / window as f64).clamp(0.0, 1.0);
    let cells = 20usize;
    let filled = ((ratio * cells as f64).round() as usize).min(cells);
    // Full is not a failure: it is something to look at.
    let hex = if ratio >= 0.7 { theme::WARNING } else { theme::BRAND };
    format!(
        "{}{}",
        theme::paint_hex(hex, &"━".repeat(filled), color),
        theme::paint_hex(theme::SUBTLE, &"╌".repeat(cells - filled), color)
    )
}

// ── /diff ───────────────────────────────────────────────────────────────────

/// One file of a working-tree diff.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct FileDiff {
    pub path: String,
    /// `M`, `A`, `D`, `R`, or `?` (untracked).
    pub status: char,
    pub adds: usize,
    pub dels: usize,
    /// Hunks from the first `@@` on (empty for binary files).
    pub body: String,
    pub binary: bool,
}

/// Split `git diff` output into files.
pub(crate) fn parse_git_diff(text: &str) -> Vec<FileDiff> {
    let mut files: Vec<FileDiff> = Vec::new();
    for chunk in text.split("diff --git ").skip(1) {
        let mut lines = chunk.lines();
        let header = lines.next().unwrap_or("");
        let mut file = FileDiff {
            path: header.rsplit(" b/").next().unwrap_or(header).to_string(),
            status: 'M',
            adds: 0,
            dels: 0,
            body: String::new(),
            binary: false,
        };
        let mut in_hunks = false;
        for line in lines {
            if in_hunks || line.starts_with("@@") {
                in_hunks = true;
                if line.starts_with('+') {
                    file.adds += 1;
                } else if line.starts_with('-') {
                    file.dels += 1;
                }
                file.body.push_str(line);
                file.body.push('\n');
            } else if line.starts_with("new file mode") {
                file.status = 'A';
            } else if line.starts_with("deleted file mode") {
                file.status = 'D';
            } else if line.starts_with("rename from") {
                file.status = 'R';
            } else if line.starts_with("Binary files") {
                file.binary = true;
            }
        }
        files.push(file);
    }
    files
}

/// True when a file looks binary the way git decides it: a NUL byte in the
/// first 8000 bytes.
fn looks_binary(path: &Path) -> bool {
    use std::io::Read as _;
    let mut head = [0u8; 8000];
    let n = std::fs::File::open(path).and_then(|mut f| f.read(&mut head)).unwrap_or(0);
    head[..n].contains(&0)
}

/// True when `path` (relative to `cwd`) sits in a directory tagged as a
/// cache (`CACHEDIR.TAG`, the Cache Directory Tagging convention used by
/// pytest, cargo, and others).
fn in_cache_dir(cwd: &Path, path: &str) -> bool {
    let full = cwd.join(path);
    full.ancestors()
        .skip(1)
        .take_while(|dir| dir.starts_with(cwd) && *dir != cwd)
        .any(|dir| dir.join("CACHEDIR.TAG").is_file())
}

/// Untracked files `/diff` leaves out: binaries (bytecode, build output,
/// images nobody has added yet) and anything in a tagged cache directory.
/// Tracked binaries still show; they are real changes.
fn hidden_untracked(cwd: &Path, path: &str) -> bool {
    looks_binary(&cwd.join(path)) || in_cache_dir(cwd, path)
}

/// An untracked file as an all-additions diff.
fn untracked_diff(cwd: &Path, path: &str) -> FileDiff {
    let bytes = std::fs::read(cwd.join(path)).unwrap_or_default();
    let mut file = FileDiff {
        path: path.to_string(),
        status: '?',
        adds: 0,
        dels: 0,
        body: String::new(),
        binary: false,
    };
    match String::from_utf8(bytes) {
        Ok(text) if !text.contains('\0') => {
            let count = text.lines().count();
            if count > 0 {
                file.body = format!("@@ -0,0 +1,{count} @@\n");
                for line in text.lines() {
                    file.body.push('+');
                    file.body.push_str(line);
                    file.body.push('\n');
                }
            }
            file.adds = count;
        }
        _ => file.binary = true,
    }
    file
}

/// Files that differ from the last commit, new ones included.
pub(crate) fn changed_files(cwd: &Path) -> Option<usize> {
    git_output(cwd, &["status", "--porcelain"]).ok().map(|out| out.lines().count())
}

fn git_output(cwd: &Path, args: &[&str]) -> std::result::Result<String, String> {
    let output = crate::security::gitcfg::command(cwd)
        .args(crate::security::gitcfg::args(args))
        .output()
        .map_err(|err| format!("Could not run git: {err}"))?;
    if !output.status.success() {
        let message = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let first = message.lines().next().unwrap_or("git failed").trim_start_matches("fatal: ").to_string();
        return Err(first);
    }
    Ok(String::from_utf8_lossy(&output.stdout).to_string())
}

/// Tracked changes against HEAD plus untracked files, optionally limited to
/// `path`, and how many untracked files were left out (see
/// [`hidden_untracked`]).
pub(crate) fn working_tree_diff(cwd: &Path, path: &str) -> std::result::Result<(Vec<FileDiff>, usize), String> {
    working_tree_diff_since(cwd, "HEAD", path)
}

/// [`working_tree_diff`] against `base` (a mission's base commit).
pub(crate) fn working_tree_diff_since(cwd: &Path, base: &str, path: &str) -> std::result::Result<(Vec<FileDiff>, usize), String> {
    let has_head = git_output(cwd, &["rev-parse", "--verify", "--quiet", base]).is_ok();
    let mut args = vec!["diff", "--no-color", "--no-ext-diff"];
    if has_head {
        args.push(base);
    }
    if !path.is_empty() {
        args.extend(["--", path]);
    }
    let mut files = parse_git_diff(&git_output(cwd, &args)?);
    let mut untracked_args = vec!["ls-files", "--others", "--exclude-standard"];
    if !path.is_empty() {
        untracked_args.extend(["--", path]);
    }
    let mut hidden = 0;
    if let Ok(list) = git_output(cwd, &untracked_args) {
        for name in list.lines().filter(|l| !l.trim().is_empty()) {
            if hidden_untracked(cwd, name) {
                hidden += 1;
            } else {
                files.push(untracked_diff(cwd, name));
            }
        }
    }
    Ok((files, hidden))
}

/// Diffs longer than this many rows print the summary only.
const DIFF_INLINE_ROWS: usize = 120;

pub(crate) fn diff_counts(adds: usize, dels: usize, binary: bool, color: bool) -> String {
    if binary {
        return theme::paint_hex(theme::MUTED, "binary", color);
    }
    let mut parts = Vec::new();
    if adds > 0 || dels == 0 {
        parts.push(theme::paint_hex(theme::SUCCESS, &format!("+{adds}"), color));
    }
    if dels > 0 {
        parts.push(theme::paint_hex(theme::ERROR, &format!("-{dels}"), color));
    }
    parts.join(" ")
}

/// What Meccha changed, from the copies it keeps to undo with: each file as
/// it was before the first change against how it is now.
fn checkpoint_diff(changes: &[crate::tools::Checkpoint], cwd: &Path, only: &str) -> Vec<FileDiff> {
    let within = (!only.is_empty()).then(|| crate::config::resolve_user_path(only, cwd));
    let mut firsts: Vec<&crate::tools::Checkpoint> = Vec::new();
    for change in changes.iter().filter(|c| !c.git && !c.folder).filter(|c| within.as_ref().is_none_or(|w| c.path.starts_with(w))) {
        if !firsts.iter().any(|first| first.path == change.path) {
            firsts.push(change);
        }
    }
    let read = |path: &Path| std::fs::read(path).unwrap_or_default();
    firsts
        .into_iter()
        .filter_map(|first| {
            let there = first.path.is_file();
            let (old, new) = (first.backup.as_deref().map(read).unwrap_or_default(), read(&first.path));
            if first.existed == there && old == new || !first.existed && !there {
                return None;
            }
            let path = first.path.strip_prefix(cwd).unwrap_or(&first.path).display().to_string();
            let status = if !first.existed { 'A' } else if !there { 'D' } else { 'M' };
            let mut file = FileDiff { path, status, adds: 0, dels: 0, body: String::new(), binary: false };
            match (String::from_utf8(old), String::from_utf8(new)) {
                (Ok(old), Ok(new)) if !old.contains('\0') && !new.contains('\0') => {
                    (file.adds, file.dels) = crate::code::change_counts(&old, &new);
                    let diff = crate::code::unified_diff(&old, &new, usize::MAX);
                    file.body = diff.find("@@").map(|at| format!("{}\n", &diff[at..])).unwrap_or_default();
                }
                _ => file.binary = true,
            }
            Some(file)
        })
        .collect()
}

/// `/diff`: against the last commit, or, in a folder without git, what
/// Meccha itself changed.
pub(crate) fn print_diff(agent: &Agent, path: &str, color: bool) {
    let cwd = &agent.runtime.cwd;
    let versioned = git_output(cwd, &["rev-parse", "--is-inside-work-tree"]).is_ok_and(|out| out.trim() == "true");
    if versioned {
        match working_tree_diff(cwd, path) {
            Ok((files, hidden)) => print_files(&files, hidden, path, "Diff", "No changes in the working tree", color),
            Err(err) => out_err(&err, color),
        }
        return;
    }
    let changes = agent.state.checkpoints.lock().unwrap().clone();
    let files = checkpoint_diff(&changes, cwd, path);
    print_files(&files, 0, path, "What Meccha changed", "Meccha has changed nothing here in this session", color);
}

/// What the newest `count` changes made of the files.
pub(crate) fn print_changes_since(agent: &Agent, count: usize, color: bool) {
    let changes = agent.state.checkpoints.lock().unwrap().clone();
    let files = checkpoint_diff(&changes[changes.len().saturating_sub(count)..], &agent.runtime.cwd, "");
    print_files(&files, 0, "", "What changed since", "No file is another than it was then", color);
}

/// Rows of a diff a program is given at once, with the rest named.
const DIFF_LIVE_ROWS: usize = 4000;

/// The files of a diff in a live session: a table, then each as a diff.
pub(crate) fn say_files(files: &[FileDiff], hidden: Option<&str>, title: &str, adds: usize, dels: usize, all: bool) {
    let counts = |adds, dels, binary| diff_counts(adds, dels, binary, false);
    page::heading(title, &format!("{} · {}", pluralize(files.len(), "file"), counts(adds, dels, false)));
    let state = |status| match status {
        'A' => "added",
        'D' => "deleted",
        'R' => "renamed",
        '?' => "new, not in git yet",
        _ => "changed",
    };
    page::table(&["File", "State", "Lines"], &files.iter().map(|f| vec![f.path.clone(), state(f.status).to_string(), counts(f.adds, f.dels, f.binary)]).collect::<Vec<_>>());
    let mut room = if all { DIFF_LIVE_ROWS } else { usize::MAX };
    let mut left: Vec<&str> = Vec::new();
    for file in files.iter().filter(|f| !f.body.is_empty()) {
        let rows = file.body.lines().count();
        if rows > room {
            left.push(&file.path);
            continue;
        }
        room -= rows;
        page::say(&format!("### {}\n\n{}", page::line(&file.path), page::code("diff", &file.body)));
    }
    if let Some(first) = left.first() {
        page::note(&format!("Not shown: {} · /diff {first} shows a file in full", left.join(", ")));
    }
    if let Some(hidden) = hidden {
        page::note(hidden);
    }
    let rows: Vec<serde_json::Value> = files
        .iter()
        .map(|f| json!({"path": f.path, "state": state(f.status), "added": f.adds, "removed": f.dels, "binary": f.binary, "actions": [page::action("Show", format!("/diff {}", f.path))]}))
        .collect();
    page::data("diff", json!({"files": rows, "added": adds, "removed": dels}));
}

fn print_files(files: &[FileDiff], hidden: usize, path: &str, title: &str, none: &str, color: bool) {
    let hidden_note = (hidden > 0).then(|| {
        format!("{} not shown (binary or cache)", pluralize(hidden, "untracked file"))
    });
    if files.is_empty() {
        let mut note = if path.is_empty() {
            none.to_string()
        } else {
            format!("No changes in {path}")
        };
        if let Some(hidden) = &hidden_note {
            note.push_str(&format!(" · {hidden}"));
        }
        out_note(&note, color);
        return;
    }
    let width = out_width();
    let adds: usize = files.iter().map(|f| f.adds).sum();
    let dels: usize = files.iter().map(|f| f.dels).sum();
    if live::on() {
        return say_files(files, hidden_note.as_deref(), title, adds, dels, path.is_empty());
    }
    out_heading_with(
        title,
        &format!(
            "{} · {}",
            pluralize(files.len(), "file"),
            crate::viewer::lines::strip_ansi(&diff_counts(adds, dels, false, false))
        ),
        color,
    );
    // Summary: `M  src/x.py  +12 -3`.
    let path_w = files
        .iter()
        .map(|f| theme::str_width(&f.path))
        .max()
        .unwrap_or(0)
        .min(width.saturating_sub(20).max(12));
    for file in files {
        let hex = match file.status {
            'A' => theme::SUCCESS,
            'D' => theme::ERROR,
            '?' => theme::MUTED,
            _ => theme::WARNING,
        };
        write_out(&format!(
            "    {}  {}  {}\n",
            theme::paint_hex(hex, &file.status.to_string(), color),
            theme::pad_visible(&theme::paint_hex(theme::TEXT, &theme::fit_path(&file.path, path_w), color), path_w),
            diff_counts(file.adds, file.dels, file.binary, color)
        ));
    }
    let body_width = width.saturating_sub(4).max(20);
    let rendered: Vec<(&FileDiff, Vec<String>)> = files
        .iter()
        .filter(|f| !f.body.is_empty())
        .map(|f| (f, crate::render::unified_diff_lines(&f.body, body_width, color)))
        .collect();
    let print_hidden = || {
        if let Some(note) = &hidden_note {
            write_out("\n");
            out_note(note, color);
        }
    };
    if rendered.is_empty() {
        print_hidden();
        return;
    }
    // Print whole files while they fit the budget; name the rest so one
    // `/diff <path>` shows each in full. A single path is never cut.
    let mut budget = if path.is_empty() { DIFF_INLINE_ROWS } else { usize::MAX };
    let mut skipped: Vec<&FileDiff> = Vec::new();
    for (file, lines) in rendered {
        if lines.len() + 2 > budget {
            skipped.push(file);
            budget = 0;
            continue;
        }
        budget -= lines.len() + 2;
        write_out(&format!(
            "\n    {}  {}\n",
            theme::paint_bold(theme::TEXT, &theme::fit_path(&file.path, body_width.saturating_sub(12)), color),
            diff_counts(file.adds, file.dels, false, color)
        ));
        for line in lines {
            write_out(&format!("    {line}\n"));
        }
    }
    if let Some(first) = skipped.first() {
        let names: Vec<&str> = skipped.iter().map(|f| f.path.as_str()).collect();
        write_out("\n");
        out_note(
            &format!(
                "Not shown: {} · /diff {} shows a file in full",
                shorten(&names.join(", "), 60),
                first.path
            ),
            color,
        );
    }
    print_hidden();
}

// ── /doctor ─────────────────────────────────────────────────────────────────

pub(crate) async fn print_doctor(agent: &Agent, color: bool) {
    let check = |ok: bool| {
        if ok {
            theme::paint_hex(theme::SUCCESS, theme::glyph::CHECK, color)
        } else {
            theme::paint_hex(theme::ERROR, theme::glyph::CROSS, color)
        }
    };
    let config = &agent.runtime.provider.config;
    let source = agent.runtime.provider_source.as_str();
    let problem = crate::setup::provider_problem(config, source);
    // Without a usable provider there is nothing to ask the network.
    let models = match &problem {
        Some(problem) => Err(problem.summary()),
        None => agent.runtime.provider.list_models().await.map_err(|err| format!("{err:#}")),
    };
    let estimate = live::beside::told().map_or_else(|| agent.estimate_request_tokens(), |(filling, _)| filling.total);
    let window = agent.window().max(1);
    let pct = (estimate as f64 / window as f64 * 100.0).round() as usize;
    let shown_model = crate::setup::shown_model(&agent.model);
    let model_listed = models
        .as_ref()
        .map(|list| list.models.is_empty() || list.models.iter().any(|m| m.id == agent.model))
        .unwrap_or(false);
    out_heading_with(
        "Doctor",
        &format!("Meccha v{VERSION} · {}/{}", std::env::consts::OS, std::env::consts::ARCH),
        color,
    );
    let provider_value = match &models {
        Ok(list) => format!(
            "{} {} · {} · {} model{}",
            check(true),
            config.protocol,
            provider_host(agent),
            list.models.len(),
            if list.models.len() == 1 { "" } else { "s" }
        ),
        Err(err) => format!(
            "{} {}",
            check(false),
            theme::paint_hex(theme::ERROR, &shorten(&crate::render::friendly_error(err), 80), color)
        ),
    };
    let (auth_ok, auth_text) = crate::setup::auth_status(config, source);
    let warnings = &agent.runtime.loaded.warnings;
    let rows: Vec<(&str, String)> = vec![
        ("provider", provider_value),
        (
            "model",
            match shown_model {
                Some(model) => format!(
                    "{} {model}{}",
                    check(models.is_ok() && model_listed),
                    if models.is_ok() && !model_listed {
                        theme::paint_hex(theme::WARNING, " · not in the provider's model list", color)
                    } else {
                        String::new()
                    }
                ),
                None => format!("{} {}", check(false), theme::paint_hex(theme::ERROR, "not set", color)),
            },
        ),
        (
            "auth",
            format!(
                "{} {}",
                check(auth_ok),
                if auth_ok { auth_text } else { theme::paint_hex(theme::ERROR, &auth_text, color) }
            ),
        ),
        (
            "context",
            format!(
                "{} {pct}% used · {} of {} tokens",
                check(pct < 80),
                theme::format_tokens(estimate),
                theme::format_tokens(window)
            ),
        ),
        (
            "config",
            format!(
                "{} {}",
                check(warnings.is_empty()),
                match warnings.len() {
                    0 => "no warnings".to_string(),
                    1 => "1 warning".to_string(),
                    n => format!("{n} warnings"),
                }
            ),
        ),
        ("sandbox", {
            let status = crate::tools::sandbox::current_status();
            match status.trim_start_matches("sandbox: ") {
                // Off is a choice, not a check that passed.
                text if text.starts_with("off") => "off · /config sandbox turns it on".to_string(),
                text => format!("{} {text}", check(!text.starts_with("unavailable"))),
            }
        }),
        ("tuned to", commands::model_adaptivity_line(agent)),
    ];
    out_kv(&rows, color);
    if live::on() {
        let plain = |text: &str| crate::input::strip_terminal_sequences(text);
        page::data("doctor", json!({"checks": rows.iter().map(|(name, said)| json!({"name": name, "said": plain(said), "ok": !plain(said).starts_with(theme::glyph::CROSS)})).collect::<Vec<_>>(), "warnings": warnings}));
    }
    let hint = match (&problem, &models) {
        (Some(problem), _) => Some(problem.repl_step()),
        (None, Err(err)) => Some(crate::setup::repl_provider_hint(err)),
        _ => None,
    };
    if let Some(hint) = hint {
        write_out("\n");
        out_note(&hint, color);
    }
    if !warnings.is_empty() {
        write_out("\n");
        for warning in warnings {
            out_warn(warning, color);
        }
    }
}

// ── Checkpoints ─────────────────────────────────────────────────────────────

/// File checkpoints made while answering one user prompt.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct CheckpointGroup {
    /// The prompt, or `None` for changes made before any recorded prompt.
    pub prompt: Option<String>,
    pub time: chrono::DateTime<chrono::Utc>,
    /// Index of the group's first checkpoint; rewinding to this group
    /// restores every checkpoint from here on.
    pub first: usize,
    /// Files touched, in order, without repeats; `true` when created.
    pub files: Vec<(PathBuf, bool)>,
}

/// Group chronological checkpoints `(time, path, existed)` by the latest
/// prompt sent at or before each one. Oldest group first.
pub(crate) fn group_checkpoints(
    checkpoints: &[(chrono::DateTime<chrono::Utc>, PathBuf, bool)],
    prompts: &[(chrono::DateTime<chrono::Utc>, String)],
) -> Vec<CheckpointGroup> {
    let mut groups: Vec<(Option<usize>, CheckpointGroup)> = Vec::new();
    for (index, (time, path, existed)) in checkpoints.iter().enumerate() {
        let owner = prompts.iter().rposition(|(sent, _)| sent <= time);
        match groups.last_mut().filter(|(o, _)| *o == owner) {
            Some((_, group)) => {
                if !group.files.iter().any(|(p, _)| p == path) {
                    group.files.push((path.clone(), !existed));
                }
            }
            None => groups.push((
                owner,
                CheckpointGroup {
                    prompt: owner.map(|i| prompts[i].1.clone()),
                    time: owner.map(|i| prompts[i].0).unwrap_or(*time),
                    first: index,
                    files: vec![(path.clone(), !existed)],
                },
            )),
        }
    }
    groups.into_iter().map(|(_, group)| group).collect()
}

/// Checkpoint groups of the current session.
pub(crate) fn checkpoint_groups(agent: &Agent) -> Vec<CheckpointGroup> {
    let checkpoints: Vec<(chrono::DateTime<chrono::Utc>, PathBuf, bool)> = agent
        .state
        .checkpoints
        .lock()
        .unwrap()
        .iter()
        .filter(|c| !c.aside)
        .map(|c| {
            let time = chrono::DateTime::parse_from_rfc3339(&c.created_at)
                .map(|t| t.with_timezone(&chrono::Utc))
                .unwrap_or_else(|_| chrono::Utc::now());
            (time, c.path.clone(), c.existed)
        })
        .collect();
    let prompts = agent
        .session
        .as_ref()
        .map(|s| crate::sessions::prompt_timeline(&s.path))
        .unwrap_or_default();
    group_checkpoints(&checkpoints, &prompts)
}

/// `14:02`, or `Dec 20 14:02` when not today.
pub(crate) fn clock_time(time: &chrono::DateTime<chrono::Utc>) -> String {
    let local = time.with_timezone(&chrono::Local);
    if local.date_naive() == chrono::Local::now().date_naive() {
        local.format("%H:%M").to_string()
    } else {
        local.format("%b %d %H:%M").to_string()
    }
}

/// `src/x.py, tests/new.py (new)`, fitted to `max` columns.
pub(crate) fn files_summary(files: &[(PathBuf, bool)], cwd: &Path, max: usize) -> String {
    let names: Vec<String> = files
        .iter()
        .map(|(path, created)| {
            let shown = nice_path(path, cwd);
            if *created { format!("{shown} (new)") } else { shown }
        })
        .collect();
    let all = names.join(", ");
    if theme::str_width(&all) <= max {
        return all;
    }
    let first = theme::fit_path(&names[0], max.saturating_sub(12).max(8));
    format!("{first} +{} more", names.len() - 1)
}

/// `restored 2 files · removed 1 new file`.
pub(crate) fn pluralize(n: usize, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}

/// Sessions with what opens each.
pub(crate) fn say_sessions(title: &str, cwd: &Path, infos: &[crate::sessions::SessionInfo], current: &str) {
    page::heading(title, &format!("{} in {}", pluralize(infos.len(), "session"), theme::short_path(cwd)));
    let short = |id: &str| id.chars().take(8).collect::<String>();
    page::table(
        &["Session", "Last active", "Messages", "Id"],
        &infos
            .iter()
            .map(|info| vec![format!("{}{}", info.title, if info.id == current { " (this one)" } else { "" }), relative_time(&info.updated_at), info.message_count.to_string(), short(&info.id)])
            .collect::<Vec<_>>(),
    );
    page::note("/resume <id> goes on with one.");
    let rows: Vec<Value> = infos
        .iter()
        .map(|info| {
            let mut row = serde_json::to_value(info).unwrap_or_default();
            row["current"] = json!(info.id == current);
            row["actions"] = json!([page::action("Resume", format!("/resume {}", info.id))]);
            row
        })
        .collect();
    page::data("sessions", json!({"sessions": rows}));
}

pub(crate) fn print_sessions(cwd: &Path, current: &str, color: bool) {
    match list_sessions(Some(cwd)) {
        Ok(infos) if infos.is_empty() => out_note("No saved sessions in this directory", color),
        Ok(infos) if live::on() => say_sessions("Sessions", cwd, &infos, current),
        Ok(infos) => {
            out_heading("Sessions", color);
            let rows: Vec<(String, String, String)> = infos
                .iter()
                .take(12)
                .map(|info| {
                    let id: String = info.id.chars().take(8).collect();
                    let marker = if info.id == current {
                        theme::paint_hex(theme::BRAND, theme::glyph::BULLET, color)
                    } else {
                        String::new()
                    };
                    let name = theme::paint_hex(theme::TEXT, &shorten(&info.title, 44), color);
                    let desc = format!(
                        "{id} · {} · {} message{}",
                        relative_time(&info.updated_at),
                        info.message_count,
                        if info.message_count == 1 { "" } else { "s" }
                    );
                    (marker, name, desc)
                })
                .collect();
            out_list(&rows, color);
            write_out("\n");
            out_note("/resume <id> to continue a session", color);
        }
        Err(err) => out_err(&format!("Could not list sessions: {err:#}"), color),
    }
}

pub(crate) fn expand_command_body(body: &str, args: &str) -> String {
    let mut prompt = body.replace("$ARGUMENTS", args.trim());
    for i in 1..=9 {
        let value = args.split_whitespace().nth(i - 1).unwrap_or("");
        prompt = prompt.replace(&format!("${i}"), value);
    }
    prompt
}

pub(crate) fn skill_invocation_prompt(skill: &crate::context::Skill, args: &str) -> String {
    if skill.builtin {
        return format!("<skill_content name=\"{}\">\nArguments: {}\n\n{}\n</skill_content>", skill.name, args.trim(), skill.body);
    }
    format!(
        "<skill_content name=\"{}\">\nBase directory: {}\nArguments: {}\n\n{}\n\nPaths inside this skill resolve from the base directory above.\n</skill_content>",
        skill.name,
        skill.base_dir.display(),
        args.trim(),
        skill.body
    )
}


// ── Output grammar for slash commands ───────────────────────────────────────
//
//   Heading                      bold, two-space indent
//     key        value           kv rows, values wrap under the value column
//     name       description     two-column lists, one line each
//   note                         muted, two-space indent

/// Usable width for command output.
pub(crate) fn out_width() -> usize {
    theme::content_width().max(40)
}

pub(crate) fn out_heading(title: &str, color: bool) {
    if live::on() {
        return page::heading(title, "");
    }
    write_out(&theme::heading(title, color));
}

/// Like `out_heading`, with a muted suffix: `Models  from config.json`.
pub(crate) fn out_heading_with(title: &str, detail: &str, color: bool) {
    if live::on() {
        return page::heading(title, detail);
    }
    write_out(&format!(
        "{}{}  {}\n",
        theme::INDENT,
        theme::paint_bold(theme::TEXT, title, color),
        theme::paint_hex(theme::MUTED, detail, color)
    ));
}

/// The title of a sheet with what it is about, and room under it.
pub(crate) fn out_sheet(title: &str, about: &str, color: bool) {
    if live::on() {
        return page::heading(title, about);
    }
    write_out(&format!("{}\n\n", sheet_title(title, about, out_width(), color)));
}

/// Key/value rows. Values wrap with a hanging indent at the value column
/// (styled ones keep their colors across the break); single tokens such as
/// paths are shortened in the middle instead.
pub(crate) fn out_kv(rows: &[(&str, String)], color: bool) {
    if live::on() {
        return page::facts(rows);
    }
    let key_w = rows.iter().map(|(k, _)| theme::str_width(k)).max().unwrap_or(0);
    let value_col = 4 + key_w + 2;
    let avail = out_width().saturating_sub(value_col).max(16);
    let mut out = String::new();
    for (key, value) in rows {
        let pad = " ".repeat(key_w.saturating_sub(theme::str_width(key)) + 2);
        let parts: Vec<String> = if value.contains('\x1b') {
            wrap_styled(value, avail)
        } else if !value.contains(char::is_whitespace) {
            // Paths and identifiers: shorten in the middle rather than wrap.
            vec![theme::paint_hex(theme::TEXT, &middle_ellipsis(value, avail), color)]
        } else {
            theme::wrap_plain(value, avail)
                .into_iter()
                .map(|p| theme::paint_hex(theme::TEXT, &p, color))
                .collect()
        };
        for (index, part) in parts.iter().enumerate() {
            if index == 0 {
                out.push_str(&format!("    {}{pad}{part}\n", theme::paint_hex(theme::MUTED, key, color)));
            } else {
                out.push_str(&format!("{}{part}\n", " ".repeat(value_col)));
            }
        }
    }
    write_out(&out);
}

/// Wrap text that carries ANSI styling between words. A style open at a
/// break is closed at the end of the row and reopened on the next, so every
/// row stands alone. Words wider than `width` are cut.
pub(crate) fn wrap_styled(text: &str, width: usize) -> Vec<String> {
    let width = width.max(4);
    let mut rows: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut current_w = 0usize;
    // The SGR sequence in effect at the end of `current`, if any.
    let mut active: Option<String> = None;
    for word in text.split(' ') {
        let word_w = theme::visible_width(word);
        if current_w > 0 && current_w + 1 + word_w > width {
            if active.is_some() {
                current.push_str("\x1b[0m");
            }
            rows.push(std::mem::take(&mut current));
            current_w = 0;
            if let Some(seq) = &active {
                current.push_str(seq);
            }
        } else if current_w > 0 || !current.is_empty() {
            current.push(' ');
            current_w += 1;
        }
        let shown = if word_w > width { theme::truncate_visible(word, width) } else { word.to_string() };
        current_w += theme::visible_width(&shown);
        current.push_str(&shown);
        // Track the last SGR in the word to know what carries over.
        let mut rest = word;
        while let Some(start) = rest.find("\x1b[") {
            let tail = &rest[start..];
            let Some(end) = tail.find('m') else { break };
            let seq = &tail[..=end];
            active = if seq == "\x1b[0m" || seq == "\x1b[m" { None } else { Some(seq.to_string()) };
            rest = &tail[end + 1..];
        }
    }
    if !current.is_empty() || rows.is_empty() {
        rows.push(current);
    }
    rows
}

/// Below this width, list descriptions go on their own line under the name
/// instead of being cut into noise.
const STACK_BELOW: usize = 60;

/// A description column narrower than this wraps instead of being cut, so
/// a 60-80 column terminal still reads whole descriptions.
const WRAP_DESC_BELOW: usize = 40;

/// Two-column `name  description` rows; `marker` is an optional styled
/// one-column prefix (e.g. `●`). Descriptions are cut to one line, or, on
/// narrow terminals, wrapped on their own indented lines under the name.
pub(crate) fn out_list(rows: &[(String, String, String)], color: bool) {
    if live::on() {
        return page::items(rows);
    }
    write_out(&list_rows(rows, out_width(), color));
}

fn list_rows(rows: &[(String, String, String)], width: usize, color: bool) -> String {
    let has_marker = rows.iter().any(|(m, _, _)| !m.is_empty());
    let lead = if has_marker { 6 } else { 4 };
    let prefix_for = |marker: &String| {
        if has_marker {
            format!("    {} ", if marker.is_empty() { " ".to_string() } else { marker.clone() })
        } else {
            "    ".to_string()
        }
    };
    let mut out = String::new();
    if width < STACK_BELOW {
        let room = width.saturating_sub(lead + 3).max(12);
        for (marker, name, desc) in rows {
            out.push_str(&format!(
                "{}{}\n",
                prefix_for(marker),
                theme::truncate_visible(name.trim_end(), width.saturating_sub(lead + 1))
            ));
            if !desc.is_empty() {
                for part in theme::wrap_plain(desc, room) {
                    out.push_str(&format!(
                        "{}  {}\n",
                        " ".repeat(lead),
                        theme::paint_hex(theme::MUTED, &part, color)
                    ));
                }
            }
        }
        return out;
    }
    let name_w = rows
        .iter()
        .map(|(_, n, _)| theme::visible_width(n))
        .max()
        .unwrap_or(0)
        .min(width / 2);
    let avail = width.saturating_sub(lead + name_w + 2);
    for (marker, name, desc) in rows {
        let name_cell = theme::pad_visible(&theme::truncate_visible(name, name_w), name_w);
        if desc.is_empty() || avail < 12 {
            out.push_str(&format!("{}{}\n", prefix_for(marker), name_cell.trim_end()));
            continue;
        }
        // A second row rather than a cut sentence; only long prose (a
        // skill's) is cut, where there is room to read enough of it.
        let mut parts = theme::wrap_plain(desc, avail);
        if avail >= WRAP_DESC_BELOW && parts.len() > 2 {
            let rest = parts.split_off(1).join(" ");
            parts.push(theme::truncate_visible(&rest, avail));
        }
        for (i, part) in parts.iter().enumerate() {
            let cell = if i == 0 { format!("{}{name_cell}", prefix_for(marker)) } else { " ".repeat(lead + name_w) };
            out.push_str(&format!("{cell}  {}\n", theme::paint_hex(theme::MUTED, part, color)));
        }
    }
    out
}

/// A muted note, wrapped, two-space indent.
pub(crate) fn out_note(text: &str, color: bool) {
    if live::on() {
        return page::note(text);
    }
    for part in theme::wrap_plain(text, out_width().saturating_sub(4)) {
        write_out(&theme::status_note(&part, color));
    }
}

/// Muted lines of their own, each in full.
pub(crate) fn out_small(lines: &[String], color: bool) {
    if live::on() {
        return page::items(&lines.iter().map(|line| (String::new(), String::new(), line.clone())).collect::<Vec<_>>());
    }
    for line in lines {
        write_out(&format!("    {}\n", theme::paint_hex(theme::MUTED, &shorten(line, out_width().saturating_sub(6)), color)));
    }
}

pub(crate) fn out_ok(text: &str, color: bool) {
    if live::on() {
        return page::status(theme::glyph::CHECK, text, "");
    }
    write_out(&theme::status_ok(text, color));
}

pub(crate) fn out_warn(text: &str, color: bool) {
    if live::on() {
        return page::status(theme::glyph::WARN, text, "");
    }
    write_out(&theme::status_warn(text, color));
}

/// `✓ text · hint` with the hint muted, or the hint on its own muted line
/// under the check when both do not fit on one line.
pub(crate) fn out_ok_hint(text: &str, hint: &str, color: bool) {
    if live::on() {
        return page::status(theme::glyph::CHECK, text, hint);
    }
    let room = out_width().saturating_sub(4);
    if theme::str_width(text) + 3 + theme::str_width(hint) <= room {
        out_ok(&format!("{text} {}", theme::paint_hex(theme::MUTED, &format!("· {hint}"), color)), color);
    } else {
        out_ok(text, color);
        for part in theme::wrap_plain(hint, room.saturating_sub(2)) {
            write_out(&format!("    {}\n", theme::paint_hex(theme::MUTED, &part, color)));
        }
    }
}

/// `✗ Text`: failures start with a capital, whatever produced them.
pub(crate) fn out_err(text: &str, color: bool) {
    let text = crate::render::capitalize(text);
    if live::on() {
        live::command_failed();
        return page::status(theme::glyph::CROSS, &text, "");
    }
    write_out(&theme::status_err(&text, color));
}

/// A slash command that failed: the cause, and a next step when one is known.
pub(crate) fn out_failure(err: &anyhow::Error, color: bool) {
    let raw = format!("{err:#}");
    let text = crate::render::friendly_error(&raw);
    match crate::render::repl_error_hint(&raw) {
        Some(hint) => out_err_hint(&text, &hint, color),
        None => out_err(&text, color),
    }
}

/// `✗ What happened` with what to do next on a muted line under it.
pub(crate) fn out_err_hint(text: &str, hint: &str, color: bool) {
    if live::on() {
        live::command_failed();
        return page::status(theme::glyph::CROSS, &crate::render::capitalize(text), hint);
    }
    out_err(text, color);
    for part in theme::wrap_plain(hint, out_width().saturating_sub(6)) {
        write_out(&format!("    {}\n", theme::paint_hex(theme::MUTED, &part, color)));
    }
}

pub(crate) fn out_usage(usage: &str, color: bool) {
    if live::on() {
        live::command_failed();
        return page::note(&format!("Usage: {usage}"));
    }
    write_out(&theme::status_note(&format!("Usage: {usage}"), color));
}

/// `3h ago` style relative time from an RFC 3339 timestamp.
pub(crate) fn relative_time(rfc3339: &str) -> String {
    let Ok(then) = chrono::DateTime::parse_from_rfc3339(rfc3339) else {
        return rfc3339.to_string();
    };
    let then = then.with_timezone(&chrono::Utc);
    // Only the day is known (notes keep a date): count days, not the hours
    // since midnight.
    if rfc3339.ends_with("T00:00:00Z") {
        return match (chrono::Utc::now().date_naive() - then.date_naive()).num_days() {
            ..=0 => "today".to_string(),
            1 => "yesterday".to_string(),
            days => format!("{days}d ago"),
        };
    }
    let secs = (chrono::Utc::now() - then).num_seconds().max(0);
    match secs {
        0..=59 => "just now".to_string(),
        60..=3599 => format!("{}m ago", secs / 60),
        3600..=86_399 => format!("{}h ago", secs / 3600),
        _ => format!("{}d ago", secs / 86_400),
    }
}

/// Display a path for output: relative to the working directory, `~` for home.
pub(crate) fn nice_path(path: &Path, cwd: &Path) -> String {
    theme::display_path(&path.display().to_string(), cwd)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_date_without_a_time_reads_as_a_day() {
        let day = |ago: i64| format!("{}T00:00:00Z", (chrono::Utc::now() - chrono::Duration::days(ago)).format("%Y-%m-%d"));
        assert_eq!([0, 1, 5].map(|n| relative_time(&day(n))), ["today", "yesterday", "5d ago"]);
        assert_eq!(relative_time(&chrono::Utc::now().to_rfc3339()), "just now");
    }

    #[test]
    fn narrow_description_columns_wrap_instead_of_cutting() {
        let rows = vec![
            (String::new(), "/review [focus]".to_string(), "Review the current diff with an independent reviewer".to_string()),
            (String::new(), "/diff".to_string(), "Show the working-tree diff".to_string()),
        ];
        let out = list_rows(&rows, 60, false);
        assert_eq!(
            out,
            "    /review [focus]  Review the current diff with an\n                     independent reviewer\n    /diff            Show the working-tree diff\n"
        );
        assert!(!out.contains('…'));
        // Wide terminals keep one line per entry.
        let wide = list_rows(&rows, 120, false);
        assert_eq!(wide.lines().count(), 2, "{wide}");
    }

    #[test]
    fn the_strip_does_not_call_an_unconfirmed_goal_met() {
        let mut mission = crate::harness::Mission::new("Cache");
        mission.criteria = serde_json::from_value(serde_json::json!([{"id": "C1", "text": "fast", "status": "done"}, {"id": "C2", "text": "small", "status": "pending"}])).unwrap();
        let text = |m: &crate::harness::Mission| strip_text(Some(&StripGoal::of(m)), None, 0, 77);
        assert!(!text(&mission).contains("audit"), "{}", text(&mission));
        for c in mission.criteria.iter_mut() {
            c.status = "done".into();
            c.belief.kind = crate::evidence::BeliefKind::Observed;
            c.belief.evidence = vec![crate::evidence::Evidence::File { path: "a.rs".into(), sha256: String::new() }];
        }
        assert!(text(&mission).contains("audit next"), "{}", text(&mission));
        mission.autonomy.audits.push(crate::autonomy::audit::AuditRecord { verdict: "not_met".into(), gaps: 2, ..Default::default() });
        assert!(text(&mission).contains("audit found 2 gaps"), "{}", text(&mission));
    }

    #[test]
    fn progress_strip_keeps_the_next_todo_at_every_width() {
        let goal = StripGoal { status: Some("blocked".into()) };
        let todos = (1, 3, Some("Update the changelog with every user-visible change".to_string()));
        for room in [77, 97, 137] {
            let text = strip_text(Some(&goal), Some(&todos), 1, room);
            assert!(theme::str_width(&text) <= room, "{room}: {text}");
            assert!(text.contains("next: Update the"), "{room}: {text}");
            assert!(text.ends_with("/tasks"), "{room}: {text}");
        }
        // Wide: the full wording and the /todos hint.
        let wide = strip_text(Some(&goal), Some(&todos), 1, 137);
        assert!(wide.starts_with("blocked · 1 of 3 todos done · next: "), "{wide}");
        assert!(wide.contains(" · /todos · 1 background task · /tasks"), "{wide}");
        // 80 columns: short counts make room for the todo.
        let narrow = strip_text(Some(&goal), Some(&todos), 1, 77);
        assert!(narrow.starts_with("blocked · todos 1/3 · next: Update the"), "{narrow}");
        assert!(narrow.ends_with(" · 1 in background · /tasks"), "{narrow}");
        // Too narrow for a readable todo: the counts alone.
        assert_eq!(strip_text(Some(&goal), Some(&todos), 1, 50), "blocked · todos 1/3 · 1 in background · /tasks");
        // Nothing to name: the longest wording that fits.
        assert_eq!(strip_text(None, None, 2, 77), "2 background tasks · /tasks");
    }

    #[test]
    fn diff_marks_untracked_and_hides_binaries_and_caches() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let git = |args: &[&str]| {
            std::process::Command::new("git").current_dir(root).args(args).output().map(|o| o.status.success()).unwrap_or(false)
        };
        if !git(&["init", "-q"]) {
            return; // git is not installed
        }
        std::fs::write(root.join("new.py"), "print('hi')\n").unwrap();
        std::fs::create_dir_all(root.join("pkg/__pycache__")).unwrap();
        std::fs::write(root.join("pkg/__pycache__/a.cpython-312.pyc"), b"\x00\x01binary").unwrap();
        std::fs::create_dir_all(root.join(".tool_cache/v")).unwrap();
        std::fs::write(root.join(".tool_cache/CACHEDIR.TAG"), "Signature: 8a477f597d28d172789f06886806bc55\n").unwrap();
        std::fs::write(root.join(".tool_cache/v/notes.txt"), "cached\n").unwrap();
        let (files, hidden) = working_tree_diff(root, "").unwrap();
        let shown: Vec<(char, &str)> = files.iter().map(|f| (f.status, f.path.as_str())).collect();
        assert_eq!(shown, vec![('?', "new.py")]);
        assert_eq!(hidden, 3);
    }
    use chrono::{TimeZone, Utc};

    #[test]
    fn welcome_fox_sits_centered_in_its_corner_and_is_measured() {
        let w = crate::mascot::WIDTH;
        let fox: Vec<String> = (0..crate::mascot::ROWS).map(|i| char::from(b'a' + i as u8).to_string().repeat(w)).collect();
        let text = vec![
            ("title".to_string(), "title".to_string()),
            (String::new(), String::new()),
            ("  model".to_string(), "  model".to_string()),
            ("  cwd".to_string(), "  cwd".to_string()),
        ];
        let (lines, fox_top, left) = fox_beside(&fox, &text, FOX_SLOT_COLS);
        // The box keeps the corner's size, whatever the fox's.
        assert_eq!(lines.len(), FOX_SLOT_ROWS);
        assert_eq!(fox_top, (FOX_SLOT_ROWS - crate::mascot::ROWS) / 2);
        assert_eq!(left, (FOX_SLOT_COLS - w) / 2);
        // Text centered in the corner's height, after the corner and a gap.
        let pad = " ".repeat(FOX_SLOT_COLS + FOX_GAP);
        let mid = (FOX_SLOT_ROWS - text.len()) / 2;
        assert_eq!(lines[mid].0, format!("{pad}title"));
        let row = mid - fox_top;
        let art = format!("{}{}{}", " ".repeat(left), fox[row], " ".repeat(FOX_SLOT_COLS - w - left));
        assert_eq!(lines[mid].1, format!("{art}{}title", " ".repeat(FOX_GAP)));
        assert_eq!(lines[0].1.trim(), "");
        // Count rows from the fox's top row to the cursor in the real box.
        let boxed = content_box(&lines, theme::BRAND, 100, false);
        let start = boxed.find(&fox[0]).unwrap();
        let below = boxed[start..].matches('\n').count();
        assert_eq!(below, fox_rows_up(lines.len(), fox_top));
        // The fox's column on screen: border, padding, then the corner's.
        let first = boxed.lines().find(|l| l.contains(&fox[0])).unwrap();
        assert_eq!(theme::str_width(&first[..first.find(&fox[0]).unwrap()]), 2 + left);
        // Taller text (a provider problem): the fox is centered instead.
        let tall: Vec<(String, String)> = (0..14).map(|i| (format!("t{i}"), format!("t{i}"))).collect();
        let (lines, fox_top, _) = fox_beside(&fox, &tall, FOX_SLOT_COLS);
        assert_eq!(lines.len(), 14);
        assert_eq!(fox_top, (14 - crate::mascot::ROWS) / 2);
        let boxed = content_box(&lines, theme::BRAND, 100, false);
        let start = boxed.find(&fox[0]).unwrap();
        assert_eq!(boxed[start..].matches('\n').count(), fox_rows_up(lines.len(), fox_top));
        // A narrow corner still holds the whole fox.
        let (lines, _, left) = fox_beside(&fox, &text, FOX_SLOT_MIN_COLS);
        assert_eq!(left, 1);
        assert!(lines.iter().all(|(p, _)| p.starts_with(&" ".repeat(FOX_SLOT_MIN_COLS + FOX_GAP)) || p.trim().is_empty()));
    }

    #[test]
    fn welcome_fox_corner_follows_terminal_size() {
        // Wide: the full corner, and the text gets the rest.
        assert_eq!(fox_slot_cols(159), Some(FOX_SLOT_COLS));
        assert_eq!(fox_slot_cols(4 + FOX_SLOT_COLS + FOX_GAP + FOX_MIN_TEXT), Some(FOX_SLOT_COLS));
        // Narrower: the corner gives up width before the text does.
        assert_eq!(fox_slot_cols(4 + FOX_SLOT_COLS + FOX_GAP + FOX_MIN_TEXT - 1), Some(FOX_SLOT_COLS - 1));
        let narrowest = 4 + FOX_SLOT_MIN_COLS + FOX_GAP + FOX_MIN_TEXT;
        assert_eq!(fox_slot_cols(narrowest), Some(FOX_SLOT_MIN_COLS));
        // Then no fox at all.
        assert_eq!(fox_slot_cols(narrowest - 1), None);
        assert_eq!(fox_slot_cols(0), None);
        assert!(fox_tall_enough(None));
        assert!(fox_tall_enough(Some(FOX_MIN_TERM_ROWS)));
        assert!(!fox_tall_enough(Some(FOX_MIN_TERM_ROWS - 1)));
        assert_eq!(FOX_MIN_TERM_ROWS, 23);
    }

    #[test]
    fn checkpoints_group_by_prompt() {
        let t = |s: i64| Utc.timestamp_opt(1_700_000_000 + s, 0).unwrap();
        let prompts = vec![(t(10), "first".to_string()), (t(100), "second".to_string())];
        let cps = vec![
            (t(5), PathBuf::from("/w/early.rs"), true),
            (t(20), PathBuf::from("/w/a.rs"), true),
            (t(30), PathBuf::from("/w/a.rs"), true),
            (t(40), PathBuf::from("/w/new.rs"), false),
            (t(120), PathBuf::from("/w/b.rs"), true),
        ];
        let groups = group_checkpoints(&cps, &prompts);
        assert_eq!(groups.len(), 3);
        assert_eq!(groups[0].prompt, None);
        assert_eq!(groups[1].prompt.as_deref(), Some("first"));
        assert_eq!(groups[1].first, 1);
        assert_eq!(groups[1].files, vec![(PathBuf::from("/w/a.rs"), false), (PathBuf::from("/w/new.rs"), true)]);
        assert_eq!(groups[2].first, 4);
        assert_eq!(files_summary(&groups[1].files, Path::new("/w"), 80), "a.rs, new.rs (new)");
    }

    #[test]
    fn a_model_name_with_a_slip_finds_the_one_meant() {
        let listed = ["qwen3-coder:30b", "llama3.1:8b", "gpt-oss:20b"].map(String::from);
        assert_eq!(near_names("qwen3-codr:30b", &listed), ["qwen3-coder:30b"]);
        assert_eq!(near_names("LLAMA", &listed), ["llama3.1:8b"]);
        assert!(near_names("wrong-name", &listed).is_empty());
    }

    #[test]
    fn without_git_the_diff_is_what_meccha_changed() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path();
        let kept = |name: &str, text: &str| { let p = cwd.join(name); std::fs::write(&p, text).unwrap(); p };
        let change = |name: &str, backup: Option<std::path::PathBuf>| crate::tools::Checkpoint {
            path: cwd.join(name), existed: backup.is_some(), backup, created_at: String::new(), after: None, during_command: false,
            mode: None, made_dir: None, lost: None, aside: false, folder: false, git: false,
        };
        kept("calc.py", "a\nnew\nc\n");
        kept("made.txt", "one\n");
        kept("same.txt", "x\n");
        let changes = [
            change("calc.py", Some(kept("1.bak", "a\nb\nc\n"))),
            change("calc.py", Some(kept("2.bak", "a\nhalf\nc\n"))),
            change("made.txt", None),
            change("same.txt", Some(kept("3.bak", "x\n"))),
            change("gone.txt", Some(kept("4.bak", "y\n"))),
        ];
        let files = checkpoint_diff(&changes, cwd, "");
        let seen: Vec<_> = files.iter().map(|f| (f.path.as_str(), f.status, f.adds, f.dels)).collect();
        assert_eq!(seen, [("calc.py", 'M', 1, 1), ("made.txt", 'A', 1, 0), ("gone.txt", 'D', 0, 1)]);
        assert!(files[0].body.starts_with("@@") && files[0].body.contains("-b\n+new"), "{}", files[0].body);
        assert_eq!(checkpoint_diff(&changes, cwd, "made.txt").len(), 1);
    }

    #[test]
    fn git_diff_is_split_per_file() {
        let text = "diff --git a/src/x.py b/src/x.py\nindex 1..2 100644\n--- a/src/x.py\n+++ b/src/x.py\n@@ -1,2 +1,2 @@\n a\n-b\n+c\n+d\ndiff --git a/new.txt b/new.txt\nnew file mode 100644\n--- /dev/null\n+++ b/new.txt\n@@ -0,0 +1 @@\n+hi\n";
        let files = parse_git_diff(text);
        assert_eq!(files.len(), 2);
        assert_eq!((files[0].path.as_str(), files[0].status, files[0].adds, files[0].dels), ("src/x.py", 'M', 2, 1));
        assert!(files[0].body.starts_with("@@"));
        assert_eq!((files[1].path.as_str(), files[1].status, files[1].adds), ("new.txt", 'A', 1));
    }

    #[test]
    fn replay_renders_tool_calls_like_the_live_transcript() {
        use crate::provider::Block;
        use serde_json::json;
        let call = |id: &str, name: &str, input: serde_json::Value| Block::ToolUse { id: id.into(), name: name.into(), input };
        let result = |id: &str, text: &str, is_error: bool| Block::ToolResult {
            tool_use_id: id.into(),
            content: text.into(),
            is_error,
        };
        let messages = vec![
            Message::user_text("fix it"),
            Message::assistant_blocks(vec![
                call("1", "Read", json!({"file_path": "/w/a.py"})),
                call("2", "Glob", json!({"pattern": "**/*"})),
                call("3", "Read", json!({"file_path": "/w/b.py"})),
            ]),
            Message::user_blocks(vec![
                result("1", "     1\tx = 1\n     2\ty = 2", false),
                result("2", "a.py\nb.py", false),
                result("3", "     1\tz = 3", false),
            ]),
            Message::assistant_blocks(vec![call("4", "Edit", json!({"file_path": "/w/a.py", "old_string": "x", "new_string": "w"}))]),
            Message::user_blocks(vec![result(
                "4",
                "Updated a.py.\n--- before\n+++ after\n@@ -1,2 +1,2 @@\n-x = 1\n+w = 1\n y = 2\n",
                false,
            )]),
            Message::assistant_blocks(vec![
                call("5", "Bash", json!({"command": "cd /w && python3 -m pytest -q", "description": "Run tests"})),
                call("6", "Bash", json!({"command": "rm -rf build"})),
            ]),
            Message::user_blocks(vec![
                result("5", "stderr:\nsh: 1: pytest: not found\n\nExit code: 127", true),
                result("6", &crate::ui::denial_message("Bash", Some("keep the build")), true),
            ]),
            Message::assistant_blocks(vec![call(
                "7",
                "Agent",
                json!({"description": "Review store", "subagent_type": "code-reviewer", "prompt": "review"}),
            )]),
            Message::user_blocks(vec![result("7", "## Findings\n\nThe store loses ids after a delete.\n\n[agent_id: abc-sub-1]", false)]),
        ];
        let (lines, _) = replay_lines(&messages, &[], Path::new("/w"), 80, false);
        let text = lines.join("\n");
        assert!(text.contains("● Read 2 files, searched 1 pattern"), "{text}");
        assert!(text.contains("⎿  a.py, b.py (ctrl+o to expand)"), "{text}");
        assert!(text.contains("Updated a.py with 1 addition and 1 removal"), "{text}");
        assert!(text.contains("● Bash(python3 -m pytest -q)"), "{text}");
        assert!(text.contains("⎿  Error: Exit code 127"), "{text}");
        assert!(text.contains("● Bash(rm -rf build)\n  ⎿  Denied · \"keep the build\""), "{text}");
        assert!(text.contains("● Task(Review store) · code-reviewer\n  ⎿  Done\n"), "{text}");
        assert!(text.contains("The store loses ids after a delete."), "{text}");
        assert!(!text.contains("agent_id") && !text.contains("## Findings"), "{text}");
        assert!(lines.iter().all(|l| theme::str_width(l) <= 80), "{text}");
    }

    #[test]
    fn replay_of_a_compacted_session_shows_the_summary() {
        let messages = vec![
            Message::user_text("<conversation_summary>\nThis summary replaces earlier messages.\n\nWe built the parser.\n</conversation_summary>"),
            Message::assistant_text("Understood. I will continue from this summary."),
        ];
        let (lines, _) = replay_lines(&messages, &[], Path::new("/w"), 80, false);
        let text = lines.join("\n");
        assert!(text.contains("Conversation compacted"), "{text}");
        assert!(text.contains("We built the parser."), "{text}");
    }

    #[test]
    fn replay_keeps_the_last_prompts() {
        let mut messages = Vec::new();
        for i in 0..9 {
            messages.push(Message::user_text(format!("prompt {i}")));
            messages.push(Message::assistant_text(format!("answer {i}")));
        }
        let (lines, skipped) = replay_lines(&messages, &[], Path::new("/"), 80, false);
        assert_eq!(skipped, 3);
        let text = lines.join("\n");
        assert!(!text.contains("prompt 2") && text.contains("prompt 3") && text.contains("answer 8"));
    }

    #[test]
    fn compact_header_drops_version_then_branch_then_model() {
        let full = compact_header_text(Some("my-model"), "~/code/meccha", Some("master"), 120);
        assert_eq!(full, format!("Meccha v{VERSION} · my-model · ~/code/meccha · master"));
        // 44-hdr40: the version goes first, then the branch, then the model.
        let at = |w| compact_header_text(Some("my-model"), "~/code/meccha", Some("master"), w);
        assert_eq!(at(48), "Meccha · my-model · ~/code/meccha · master");
        assert_eq!(at(40), "Meccha · my-model · ~/code/meccha");
        assert_eq!(at(30), "Meccha · ~/code/meccha");
        // A long path is shortened in the middle, never below a readable
        // length while other segments could go instead.
        let path = "/tmp/agents-100/project/scratchpad/pt-ptf";
        for width in [40, 50, 60, 70, 80] {
            let text = compact_header_text(Some("my-model"), path, Some("master"), width);
            assert!(theme::str_width(&text) < width, "{width}: {text}");
            assert!(!text.contains('…') || text.split(" · ").any(|p| theme::str_width(p) >= 28), "{width}: {text}");
        }
        assert_eq!(
            compact_header_text(Some("my-model"), path, Some("master"), 40),
            format!("Meccha · {}", middle_ellipsis(path, 30))
        );
    }

    #[test]
    fn welcome_names_the_model_and_host_never_the_protocol() {
        assert_eq!(model_host_line("my-model", "192.168.1.2:8731"), "my-model · 192.168.1.2:8731");
        assert_eq!(model_host_line("default", "api.anthropic.com"), "api.anthropic.com");
        assert_eq!(model_host_line("gpt-x", ""), "gpt-x");
    }

    #[test]
    fn tips_drop_segments_that_do_not_fit() {
        let segs = ["/init to set up MECCHA.md", "/help for commands"];
        assert_eq!(fit_segments(&segs, 80), "/init to set up MECCHA.md · /help for commands");
        assert_eq!(fit_segments(&segs, 37), "/init to set up MECCHA.md");
    }

    #[test]
    fn workspace_kind_spots_projects() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(workspace_kind(dir.path(), &["notes.txt".to_string()]), Workspace::NoCode);
        assert_eq!(workspace_kind(dir.path(), &["src/app.py".to_string()]), Workspace::Project);
        std::fs::write(dir.path().join("Cargo.toml"), "").unwrap();
        assert_eq!(workspace_kind(dir.path(), &[]), Workspace::Project);
        if let Some(home) = dirs::home_dir() {
            assert_eq!(workspace_kind(&home, &["src/app.py".to_string()]), Workspace::Home);
        }
    }

    #[test]
    fn styled_values_wrap_and_keep_their_color() {
        let value = format!("\x1b[32m✓\x1b[0m {}", theme::paint_hex(theme::ERROR, "provider reachable on the local network", true));
        let rows = wrap_styled(&value, 20);
        assert!(rows.len() > 1, "{rows:?}");
        for row in &rows {
            assert!(theme::visible_width(row) <= 20, "{row:?}");
        }
        // The error color is reopened on the continuation row and closed.
        assert!(rows[1].starts_with("\x1b["), "{:?}", rows[1]);
        assert!(rows[0].ends_with("\x1b[0m"));
        let plain: Vec<String> = rows.iter().map(|r| crate::interactive::complete::strip_ansi(r)).collect();
        assert_eq!(plain.join(" "), "✓ provider reachable on the local network");
    }
}
