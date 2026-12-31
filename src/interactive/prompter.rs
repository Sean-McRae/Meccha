//! Permission and question dialogs.
//!
//! Both are arrow-key menus drawn by [`crate::select`]. A permission dialog
//! says in plain words what will happen, first what cannot be taken back or
//! leaves the project, then shows the command or the change itself, and the
//! answers with the letter that gives each. It collapses to a single `⎿`
//! line recording the decision once answered.

use super::*;
use crate::mission::grants;
use crate::permissions::parts::{self, Parts};
use crate::permissions::{session_grant, SessionGrant};
use crate::select::{Choice, Dialog, SelectOutcome, SelectSpec};

#[derive(Clone, Debug, Default)]
pub struct InteractivePrompter {
    pub color: bool,
}

impl InteractivePrompter {
    pub fn new(color: bool) -> Self {
        Self { color }
    }
}

/// Preview lines shown before `… +N lines (ctrl+o to expand)`. Previews are
/// built in full; the dialog trims them and Ctrl+O shows the rest.
const PREVIEW_LINES: usize = 16;

/// `  ⎿  text` — the one-line outcome left in scrollback.
fn outcome_line(text: &str, color: bool) -> String {
    format!("  {}  {text}\n", theme::paint_hex(theme::SUBTLE, theme::glyph::RESULT, color))
}

fn str_field<'a>(input: &'a Value, key: &str) -> &'a str {
    input.get(key).and_then(|v| v.as_str()).unwrap_or("")
}

fn cwd() -> PathBuf {
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

fn shown_path(raw: &str) -> String {
    let cwd = cwd();
    let resolved = crate::config::resolve_user_path(raw, &cwd);
    theme::display_path(&resolved.to_string_lossy(), &cwd)
}

fn file_name(raw: &str) -> String {
    Path::new(raw)
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| raw.to_string())
}

/// What a permission dialog shows for one tool call.
struct PermissionView {
    /// What will happen, in plain words.
    title: String,
    /// Muted after the title: how much, where, who asks.
    aside: Vec<String>,
    /// Offer "don't ask again" (not for one-off approvals like plans).
    allow_always: bool,
    yes_label: String,
    no_label: String,
    /// "No" is an answer the work goes on with, not a stop.
    no_goes_on: bool,
}

/// The deny row. Enter (or Esc) with no note stops the turn so the user can
/// answer in the prompt; a typed note is sent to the model instead.
const NOTE_PLACEHOLDER: &str = "What to do instead · enter alone stops the turn";

const NOTE_GOES_ON: &str = "What else it should know · enter alone is a plain no";

/// The engine's reason for asking about a plan, and with `, then ` the mode
/// the user had chosen before it, which an approval goes back to.
const PLAN_REASON: &str = "approve the plan and leave plan mode";

impl PermissionView {
    /// Approving options in order: the letter that gives each, its label and
    /// what it means.
    fn approvals(&self, tool: &str, grant: &SessionGrant, reason: &str) -> Vec<(char, String, PermissionChoice)> {
        if tool == "ExitPlanMode" {
            // Plans: approving also picks how the work is reviewed next.
            let onward = match reason.strip_prefix(PLAN_REASON).and_then(|rest| rest.strip_prefix(", then ")) {
                Some(mode) => format!("Yes, and go back to {mode}"),
                None => "Yes, and accept its edits without asking".to_string(),
            };
            return vec![
                ('a', onward, PermissionChoice::AllowAlways),
                ('y', "Yes, and ask me about each edit".to_string(), PermissionChoice::Allow),
            ];
        }
        let mut options = vec![('y', self.yes_label.clone(), PermissionChoice::Allow)];
        if self.allow_always && !always_asks(reason) {
            options.push(('a', grant.option_label(), PermissionChoice::AllowAlways));
        }
        options
    }

    fn aside(&self) -> Option<String> {
        (!self.aside.is_empty()).then(|| self.aside.join(" · "))
    }
}

/// The user's own ask rule asks every time: "don't ask again" would promise
/// what it does not do.
fn always_asks(reason: &str) -> bool {
    reason.starts_with(ASK_RULE)
}

const ASK_RULE: &str = "ask rule `";

fn mcp_parts(tool: &str) -> Option<(&str, &str)> {
    tool.strip_prefix("mcp__").and_then(|rest| rest.split_once("__"))
}

/// `create` or `overwrite`, for a file about to be written.
fn writes(raw: &str) -> &'static str {
    if crate::config::resolve_user_path(raw, &cwd()).exists() {
        "Overwrite"
    } else {
        "Create"
    }
}

fn permission_view(tool: &str, input: &Value) -> PermissionView {
    let mut view = PermissionView {
        title: tool.to_string(),
        aside: Vec::new(),
        allow_always: true,
        yes_label: "Yes".to_string(),
        no_label: "No, and tell Meccha what to do instead".to_string(),
        no_goes_on: false,
    };
    if let Some((file, _)) = crate::tools::registry::makes(tool, input) {
        view.title = format!("{} {}", writes(&file), file_name(&file));
        view.title = theme::reveal_controls(&view.title);
        return view;
    }
    match tool {
        "Bash" => view.title = "Run a command".into(),
        "Edit" | "MultiEdit" => view.title = format!("Edit {}", file_name(str_field(input, "file_path"))),
        "NotebookEdit" => view.title = format!("Edit {}", file_name(str_field(input, "notebook_path"))),
        "Write" => {
            let raw = str_field(input, "file_path");
            view.title = format!("{} {}", writes(raw), file_name(raw));
        }
        "Read" => view.title = format!("Read {}", file_name(str_field(input, "file_path"))),
        "Glob" | "Grep" => view.title = "Search files".into(),
        "WebFetch" => view.title = "Open a web page".into(),
        "WebSearch" => view.title = "Search the web".into(),
        "Compare" => view.title = "Compare files".into(),
        "Watch" => {
            view.title = "Watch a file".into();
            if let Some((title, more)) = crate::tools::watch::question(input) {
                view.title = title;
                view.aside.push(more);
                view.allow_always = false;
            }
        }
        "Browser" => {
            let sites = crate::tools::browser::site_names(input);
            view.title = "Use the browser".into();
            view.allow_always = crate::permissions::acts::may_last(tool, input);
            match sites.as_slice() {
                [] => {}
                [a, b] => view.aside.push(format!("{a}, {b}")),
                [a] => view.aside.push(a.to_string()),
                [a, rest @ ..] => view.aside.push(format!("{a} and {} more", rest.len())),
            }
        }
        "Computer" if crate::tools::listen::is(input) => {
            let (title, more) = crate::tools::listen::question(input);
            view.title = title;
            view.aside.push(more);
            view.allow_always = !crate::tools::listen::asks_each_time(input);
        }
        "Computer" => {
            view.allow_always = crate::permissions::acts::may_last(tool, input);
            if crate::tools::computer::asks_for_the_mouse(input) {
                view.title = "Use your mouse and keyboard for this?".into();
            }
        }
        "Agent" => view.title = "Start another agent".into(),
        "Skill" => view.title = format!("Use the skill {}", str_field(input, "skill")),
        "ExitPlanMode" => {
            view.title = "Start on this plan?".into();
            view.allow_always = false;
            view.no_label = "No, keep planning".into();
        }
        // What a mission is going to send.
        "GoalUpdate" => {
            view.title = grants::SENDS_QUESTION.into();
            view.allow_always = false;
            view.no_label = grants::SENDS_NO.into();
            view.no_goes_on = true;
        }
        name => match mcp_parts(name) {
            Some((server, action)) => {
                view.title = format!("Use {server}");
                view.aside.push(action.to_string());
            }
            None => {
                if let Some((label, _)) = crate::tools::registry::label(name, input) {
                    view.title = label;
                }
            }
        },
    }
    view.title = theme::reveal_controls(&view.title);
    for aside in &mut view.aside {
        *aside = theme::reveal_controls(aside);
    }
    view
}

/// What makes this call more than a step in the project: what it does that
/// cannot be taken back or that leaves the project, then why Meccha asks
/// when that is not simply that nobody allowed it yet.
fn warnings(tool: &str, input: &Value, reason: &str) -> Vec<String> {
    warned(tool, input, reason).into_iter().map(|(text, _)| text).collect()
}

/// The same, each with the parts of the command it speaks of. None where it
/// speaks of the whole, or where they are not known.
fn warned(tool: &str, input: &Value, reason: &str) -> Vec<(String, Parts)> {
    let cwd = cwd();
    let inside = |path: &Path| crate::config::normalize_path(path).starts_with(&cwd);
    let whole = |text: String| (text, Parts::new());
    // What is sent is said with whom it goes to.
    use crate::permissions::acts::{sending, POSTS};
    let sends = sending::of_call(tool, input);
    let more = (!sends.is_empty() && !sending::alone(tool, input) && !sending::works(tool, input)).then(|| "A lasting yes is for working there: sending is asked for by itself".to_string());
    let effects = parts::of_effects(tool, input, &cwd, &inside).into_iter().filter(|(effect, _)| sends.is_empty() || effect != POSTS).map(|(effect, parts)| (begun(&effect), parts));
    let beforehand = if tool == "GoalUpdate" { grants::to_send(input).unwrap_or_default() } else { Vec::new() };
    let effects = beforehand.iter().map(|s| s.sentence()).chain(sends.iter().map(|s| s.sentence())).map(whole).chain(effects).chain(more.map(whole));
    let unconfined = (tool == "Bash" && crate::tools::sandbox::leaves(input)).then(|| "Runs outside the sandbox: it can change any file and use the network".to_string());
    let stays = (tool == "Bash" && crate::tools::shell::stays(input)).then(|| "Goes on running after Meccha exits".to_string());
    let unread = (tool == "Computer" && crate::tools::computer::unread(input) || tool == "Browser" && crate::tools::browser::unread(input)).then(|| "Nothing there has a name: Meccha cannot tell you what a press does".to_string());
    let command = if tool == "Bash" { str_field(input, "command") } else { "" };
    let asked = informative_reason(reason).map(|text| (text, parts::of_reason(reason, command, &cwd)));
    let shown = |(text, parts): (String, Parts)| (theme::reveal_controls(&text), parts.iter().map(|part| theme::reveal_controls(part)).collect::<Parts>());
    effects.chain(unread.into_iter().chain(unconfined).chain(stays).map(whole)).chain(asked).map(shown).collect()
}

/// `text` begun as a sentence. The name of a file stays as it is.
fn begun(text: &str) -> String {
    let named = |then: &str| text.split_once(then).is_some_and(|(name, _)| !name.contains("; "));
    if text.ends_with("has not run before") && named(" came from ") || named(" is protected: ") || named(" is one of Meccha's own records") {
        return text.to_string();
    }
    let mut chars = text.chars();
    chars.next().map(|first| first.to_uppercase().collect::<String>() + chars.as_str()).unwrap_or_default()
}

/// Reasons worth showing: the title already says "approval needed", so the
/// generic "<Tool> requires approval" is dropped.
fn informative_reason(reason: &str) -> Option<String> {
    let reason = reason.trim();
    if reason.is_empty() || reason.ends_with("requires approval") || reason.starts_with(PLAN_REASON) {
        return None;
    }
    if let Some((rule, rest)) = reason.strip_prefix(ASK_RULE).and_then(|rest| rest.split_once('`')) {
        return Some(format!("Your rule {rule} asks every time{rest}"));
    }
    Some(begun(reason))
}

/// Content lines (without indent) laid out for `width` columns.
fn permission_body(tool: &str, input: &Value, reason: &str, width: usize, color: bool) -> Vec<String> {
    // A carriage return or an escape sequence in a command could otherwise
    // draw something else over what will run.
    let warnings = warnings(tool, input, reason);
    let input = &theme::reveal_controls_in(input);
    let mut lines: Vec<String> = Vec::new();
    let text = |s: &str| theme::paint_hex(theme::TEXT, s, color);
    let muted = |s: &str| theme::paint_hex(theme::MUTED, s, color);
    let push_wrapped = |lines: &mut Vec<String>, value: &str, style: &dyn Fn(&str) -> String, max: usize| {
        let parts = theme::wrap_plain(value, width);
        let total = parts.len();
        for part in parts.into_iter().take(max) {
            lines.push(style(&part));
        }
        if total > max {
            lines.push(muted(&theme::more_lines(total - max)));
        }
    };
    // First what it leads to: a long command must not push it off.
    for warning in warnings {
        let mark = format!("{} ", theme::glyph::WARN);
        let hang = theme::str_width(&mark);
        for (i, part) in theme::wrap_plain(&warning, width.saturating_sub(hang).max(10)).into_iter().enumerate() {
            let lead = if i == 0 { mark.clone() } else { " ".repeat(hang) };
            lines.push(theme::paint_hex(theme::WARNING, &format!("{lead}{part}"), color));
        }
    }
    if !lines.is_empty() {
        lines.push(String::new());
    }
    // The title names the file; where it is, when that says more.
    let place = |raw: &str| {
        let shown = shown_path(raw);
        (shown != file_name(raw)).then(|| muted(&theme::fit_path(&shown, width)))
    };
    // Every value of the call, under its name.
    let values = |map: &serde_json::Map<String, Value>| -> Vec<String> {
        let mut rows = Vec::new();
        for line in named_values(map, 0) {
            let said = line.trim_start();
            let pad = " ".repeat(line.len() - said.len());
            rows.extend(theme::wrap_plain(said, width.saturating_sub(pad.len())).iter().map(|part| muted(&format!("{pad}{part}"))));
        }
        rows
    };
    if let Some((file, from)) = crate::tools::registry::makes(tool, input) {
        lines.extend(place(&file));
        if !from.is_empty() {
            push_wrapped(&mut lines, &format!("Made from {}", from.iter().map(|f| shown_path(f)).collect::<Vec<_>>().join(", ")), &text, usize::MAX);
        }
        lines.extend(input.as_object().map(values).unwrap_or_default());
        return lines;
    }
    match tool {
        "Bash" => {
            // Verbatim: the user approves exactly what runs. Only a leading
            // `cd <cwd> &&` is dropped and paths under cwd shown relative.
            let shown = crate::shell::display_command(str_field(input, "command"), &cwd());
            for part in theme::wrap_verbatim(shown.trim_start_matches(['\n', '\r']), width, 2) {
                lines.push(text(&part));
            }
            // The model's words, never in place of the command.
            let description = str_field(input, "description");
            if !description.trim().is_empty() {
                lines.push(String::new());
                push_wrapped(&mut lines, &format!("Meccha says: {}", description.trim()), &muted, 3);
            }
        }
        "Edit" | "MultiEdit" => {
            let raw = str_field(input, "file_path");
            lines.extend(place(raw));
            lines.extend(edit_preview(tool, input, width, color));
        }
        "Write" => {
            let raw = str_field(input, "file_path");
            lines.extend(place(raw));
            let content = str_field(input, "content");
            let path = crate::config::resolve_user_path(raw, &cwd());
            match std::fs::read_to_string(&path) {
                Ok(old) => lines.extend(diff_preview(&old, content, width, color)),
                Err(_) => lines.extend(file_preview(content, width, color)),
            }
        }
        "NotebookEdit" => {
            let raw = str_field(input, "notebook_path");
            lines.extend(place(raw));
            push_wrapped(&mut lines, str_field(input, "new_source"), &text, usize::MAX);
        }
        "Read" | "Glob" | "Grep" => {
            let target = permission_target(tool, input);
            let path = str_field(input, "file_path");
            let path = if path.is_empty() { str_field(input, "path") } else { path };
            if !target.is_empty() {
                push_wrapped(&mut lines, &target, &text, 3);
            }
            if tool != "Read" && !path.is_empty() {
                push_wrapped(&mut lines, &format!("in {}", shown_path(path)), &muted, 2);
            }
        }
        "WebFetch" => {
            push_wrapped(&mut lines, str_field(input, "url"), &text, usize::MAX);
            if input.get("pictures").and_then(Value::as_bool) == Some(true) {
                lines.push(muted("Its pictures too: Meccha looks at them and keeps a copy"));
            }
            let prompt = str_field(input, "prompt");
            if !prompt.trim().is_empty() {
                push_wrapped(&mut lines, prompt.trim(), &muted, 2);
            }
        }
        "Browser" => {
            // In words first, then every detail in full: this is what the
            // user agrees to.
            push_wrapped(&mut lines, &crate::render::browser::action_phrase(input), &text, 4);
            if let Ok(call) = crate::tools::browser::parse_call(input) {
                lines.extend(values(&call.params));
            }
        }
        "WebSearch" => {
            push_wrapped(&mut lines, &format!("\"{}\"", str_field(input, "query")), &text, usize::MAX);
            if input.get("pictures").and_then(Value::as_bool) == Some(true) {
                lines.push(muted("Opens the pages it finds too, to look at their pictures"));
            }
        }
        "Agent" => {
            let kind = input
                .get("subagent_type")
                .and_then(|v| v.as_str())
                .unwrap_or("general-purpose");
            let description = str_field(input, "description");
            let head = if description.is_empty() {
                kind.to_string()
            } else {
                format!("{description} · {kind}")
            };
            push_wrapped(&mut lines, &head, &text, 2);
            let prompt = crate::shell::relativize_paths(str_field(input, "prompt"), &cwd());
            if !prompt.trim().is_empty() {
                push_wrapped(&mut lines, prompt.trim(), &muted, usize::MAX);
            }
        }
        "Skill" => push_wrapped(&mut lines, str_field(input, "args"), &text, usize::MAX),
        "ExitPlanMode" => {
            let plan = str_field(input, "plan");
            if !plan.trim().is_empty() {
                lines.extend(markdown_preview(plan.trim(), width, color));
            }
        }
        // All of it stands above, as sentences.
        "GoalUpdate" => {}
        "Computer" => {
            if let Some(why) = crate::tools::computer::why_the_mouse(input) {
                push_wrapped(&mut lines, &why, &text, usize::MAX);
            }
            lines.extend(crate::tools::computer::as_called(input).as_object().map(values).unwrap_or_default());
        }
        _ => lines.extend(input.as_object().map(values).unwrap_or_default()),
    }
    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    lines
}

/// Every value of a call under its name: a nested one indented below it, the
/// items of a list numbered. Nothing is left out.
fn named_values(map: &serde_json::Map<String, Value>, depth: usize) -> Vec<String> {
    let pad = "  ".repeat(depth);
    let mut out = Vec::new();
    for (k, v) in map {
        match v {
            Value::Object(o) if !o.is_empty() => {
                out.push(format!("{pad}{k}:"));
                out.extend(named_values(o, depth + 1));
            }
            Value::Array(a) if a.iter().any(Value::is_object) => {
                out.push(format!("{pad}{k}:"));
                for (i, item) in a.iter().enumerate() {
                    match item.as_object() {
                        Some(o) => {
                            let inside: Vec<String> = named_values(o, 0).iter().map(|l| l.trim().to_string()).filter(|l| l != "params:").collect();
                            out.push(format!("{pad}  {}. {}", i + 1, inside.join(" · ")));
                        }
                        None => out.push(format!("{pad}  {}. {item}", i + 1)),
                    }
                }
            }
            Value::String(s) => out.push(format!("{pad}{k}: {s}")),
            v => out.push(format!("{pad}{k}: {v}")),
        }
    }
    out
}

/// Light markdown for plan previews: headings bold, list items with a
/// hanging indent, inline `code`/**bold** styled.
pub(crate) fn markdown_preview(source: &str, width: usize, color: bool) -> Vec<String> {
    let mut lines = Vec::new();
    for raw in source.lines() {
        let line = raw.trim_end();
        if line.trim().is_empty() {
            if lines.last().is_some_and(|l: &String| !l.is_empty()) {
                lines.push(String::new());
            }
            continue;
        }
        let trimmed = line.trim_start();
        if let Some(heading) = trimmed.strip_prefix('#') {
            let heading = heading.trim_start_matches('#').trim();
            for part in theme::wrap_plain(heading, width) {
                lines.push(theme::paint_bold(theme::TEXT, &part, color));
            }
            continue;
        }
        let lead = line.len() - trimmed.len();
        let marker_len = if trimmed.starts_with("- ") || trimmed.starts_with("* ") {
            2
        } else {
            trimmed
                .find(". ")
                .filter(|&i| i > 0 && i <= 3 && trimmed[..i].chars().all(|c| c.is_ascii_digit()))
                .map(|i| i + 2)
                .unwrap_or(0)
        };
        let indent = lead.min(8) + marker_len;
        let (marker, body) = trimmed.split_at(marker_len);
        let marker = if marker.starts_with(['-', '*']) { "• " } else { marker };
        for (i, part) in theme::wrap_plain(body, width.saturating_sub(indent).max(10)).iter().enumerate() {
            let styled = crate::render::format_inline(part, color);
            if i == 0 {
                lines.push(format!("{}{}{styled}", " ".repeat(lead.min(8)), theme::paint_hex(theme::MUTED, marker, color)));
            } else {
                lines.push(format!("{}{styled}", " ".repeat(indent)));
            }
        }
    }
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    lines
}

/// Apply Edit/MultiEdit to the file's current text so the preview shows the
/// real change with real line numbers. Falls back to old→new strings.
fn edit_preview(tool: &str, input: &Value, width: usize, color: bool) -> Vec<String> {
    let edits: Vec<(String, String, bool)> = if tool == "MultiEdit" {
        input
            .get("edits")
            .and_then(|v| v.as_array())
            .map(|items| {
                items
                    .iter()
                    .map(|e| {
                        (
                            str_field(e, "old_string").to_string(),
                            str_field(e, "new_string").to_string(),
                            e.get("replace_all").and_then(|v| v.as_bool()).unwrap_or(false),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default()
    } else {
        vec![(
            str_field(input, "old_string").to_string(),
            str_field(input, "new_string").to_string(),
            input.get("replace_all").and_then(|v| v.as_bool()).unwrap_or(false),
        )]
    };
    let raw_path = str_field(input, "file_path");
    let path = crate::config::resolve_user_path(raw_path, &cwd());
    let mut not_found = false;
    if let Ok(original) = std::fs::read_to_string(&path) {
        let mut updated = original.clone();
        let mut applied = true;
        for (old, new, all) in &edits {
            if old.is_empty() || !updated.contains(old.as_str()) {
                applied = false;
                break;
            }
            updated = if *all { updated.replace(old.as_str(), new) } else { updated.replacen(old.as_str(), new, 1) };
        }
        if applied {
            return diff_preview(&original, &updated, width, color);
        }
        not_found = edits.iter().any(|(old, _, _)| !old.is_empty());
    }
    let old: Vec<&str> = edits.iter().map(|(o, _, _)| o.as_str()).collect();
    let new: Vec<&str> = edits.iter().map(|(_, n, _)| n.as_str()).collect();
    if !not_found {
        return diff_preview(&old.join("\n"), &new.join("\n"), width, color);
    }
    // The text to replace is not in the file: say so, and show the strings
    // without line numbers (there is no line they belong to).
    let name = std::path::Path::new(raw_path).file_name().and_then(|n| n.to_str()).unwrap_or(raw_path);
    let mut rows = vec![theme::paint_hex(
        theme::WARNING,
        &theme::truncate_visible(&format!("{} The text to replace is not in {name} · this edit will fail", theme::glyph::WARN), width),
        color,
    )];
    rows.extend(unanchored_rows(&old.join("\n"), "-", theme::DIFF_DEL_BG, width, color));
    rows.extend(unanchored_rows(&new.join("\n"), "+", theme::DIFF_ADD_BG, width, color));
    rows
}

/// `- line` / `+ line` rows with the diff bands, for text not tied to a
/// line of the file.
fn unanchored_rows(text: &str, sign: &str, bg: &str, width: usize, color: bool) -> Vec<String> {
    text.lines()
        .map(|line| {
            let plain = theme::truncate_visible(&format!("{sign} {}", line.replace('\t', "    ")), width);
            if color {
                theme::style_hex(Some(theme::TEXT), Some(bg), "", &theme::pad_visible(&plain, width), true)
            } else {
                plain
            }
        })
        .collect()
}

/// Compact colored diff: changed lines with two lines of context, a line
/// number gutter, `+`/`-` signs, and full-width bands.
pub(crate) fn diff_preview(old: &str, new: &str, width: usize, color: bool) -> Vec<String> {
    use similar::{ChangeTag, TextDiff};
    let diff = TextDiff::from_lines(old, new);
    let groups = diff.grouped_ops(2);
    if groups.is_empty() {
        return vec![theme::paint_hex(theme::MUTED, "No changes", color)];
    }
    let max_line = old.lines().count().max(new.lines().count()).max(1);
    let gutter = max_line.to_string().len();
    let mut rows: Vec<String> = Vec::new();
    for (gi, group) in groups.iter().enumerate() {
        if gi > 0 {
            rows.push(theme::paint_hex(theme::SUBTLE, &format!("{:>gutter$}", "⋮"), color));
        }
        // Blank context lines at the edges of a hunk carry no information.
        let mut hunk: Vec<(String, bool)> = Vec::new();
        for op in group {
            for change in diff.iter_changes(op) {
                let (sign, number, bg) = match change.tag() {
                    ChangeTag::Delete => ("-", change.old_index().map(|i| i + 1), Some(theme::DIFF_DEL_BG)),
                    ChangeTag::Insert => ("+", change.new_index().map(|i| i + 1), Some(theme::DIFF_ADD_BG)),
                    ChangeTag::Equal => (" ", change.new_index().map(|i| i + 1), None),
                };
                let value = change.value().trim_end_matches(['\n', '\r']).replace('\t', "    ");
                let number = number.map(|n| n.to_string()).unwrap_or_default();
                let plain = format!("{number:>gutter$} {sign} {value}");
                let fitted = theme::truncate_visible(&plain, width);
                let row = match bg {
                    Some(bg) if color => theme::style_hex(
                        Some(theme::TEXT),
                        Some(bg),
                        "",
                        &theme::pad_visible(&fitted, width),
                        true,
                    ),
                    _ if change.tag() == ChangeTag::Equal => {
                        let num = format!("{number:>gutter$}");
                        let rest = theme::truncate_visible(&format!("   {value}"), width.saturating_sub(gutter));
                        format!("{}{}", theme::paint_hex(theme::MUTED, &num, color), theme::paint_hex(theme::TEXT, &rest, color))
                    }
                    _ => fitted,
                };
                hunk.push((row, change.tag() == ChangeTag::Equal && value.trim().is_empty()));
            }
        }
        while hunk.last().is_some_and(|(_, blank)| *blank) {
            hunk.pop();
        }
        let lead = hunk.iter().take_while(|(_, blank)| *blank).count();
        rows.extend(hunk.into_iter().skip(lead).map(|(row, _)| row));
    }
    rows
}

/// A new file with a muted line-number gutter.
fn file_preview(content: &str, width: usize, color: bool) -> Vec<String> {
    if content.is_empty() {
        return vec![theme::paint_hex(theme::MUTED, "(empty file)", color)];
    }
    let gutter = content.lines().count().to_string().len();
    content
        .lines()
        .enumerate()
        .map(|(i, line)| {
            let line = line.replace('\t', "    ");
            format!(
                "{} {}",
                theme::paint_hex(theme::MUTED, &format!("{:>gutter$}", i + 1), color),
                theme::paint_hex(theme::TEXT, &theme::truncate_visible(&line, width.saturating_sub(gutter + 1)), color)
            )
        })
        .collect()
}

/// Plain numbered prompt for terminals where the arrow-key menu cannot run.
fn fallback_permission(tool: &str, input: &Value, reason: &str, view: &PermissionView, grant: &SessionGrant, color: bool) -> PermissionChoice {
    let width = theme::content_width().saturating_sub(4);
    let aside = view.aside().map(|aside| theme::paint_hex(theme::MUTED, &format!(" · {aside}"), color)).unwrap_or_default();
    let mut out = format!("\n  {}{aside}\n\n", theme::paint_bold(theme::AMBER, &view.title, color));
    // All of it: nothing here can be opened to show the rest.
    for line in permission_body(tool, input, reason, width, color) {
        out.push_str(&format!("  {line}\n"));
    }
    out.push('\n');
    let approvals = view.approvals(tool, grant, reason);
    for (i, (_, label, _)) in approvals.iter().enumerate() {
        out.push_str(&format!("  {}. {label}\n", i + 1));
    }
    let deny_number = approvals.len() + 1;
    out.push_str(&format!("  {deny_number}. {}\n", view.no_label));
    write_out(&out);
    write_out(&format!("  Choose [1-{deny_number}] › "));
    let answer = match crate::input::read_line_prompt() {
        crate::input::LineOutcome::Line(line) => line.trim().to_string(),
        _ => return PermissionChoice::Interrupt,
    };
    let lower = answer.to_ascii_lowercase();
    if let Some(n) = lower.parse::<usize>().ok().filter(|n| (1..=approvals.len()).contains(n)) {
        return approvals[n - 1].2.clone();
    }
    let letter = if lower == "yes" { "y" } else { lower.as_str() };
    if let Some((_, _, choice)) = approvals.iter().find(|(key, _, _)| letter.chars().eq([*key])) {
        return choice.clone();
    }
    if lower.is_empty() || lower == "n" || lower == "no" || lower.parse::<usize>().is_ok() {
        return if view.no_goes_on && !lower.is_empty() { PermissionChoice::Deny } else { PermissionChoice::Interrupt };
    }
    // Anything else typed is a note for the model.
    PermissionChoice::DenyWithFeedback(answer)
}

/// What is said about one call that needs the person's word, wherever they are
/// asked: the terminal's dialog, or a program that draws its own.
pub(crate) struct PermissionWords {
    /// The call as it is checked and granted.
    pub(crate) tool: String,
    pub(crate) input: Value,
    view: PermissionView,
    pub(crate) grant: SessionGrant,
    /// The answers that approve: letter, label, meaning.
    pub(crate) approvals: Vec<(char, String, PermissionChoice)>,
    /// `Bash(cargo bench)`, for the list of what needs the person.
    pub(crate) label: String,
}

impl PermissionWords {
    pub(crate) fn new(agent: Option<&str>, tool: &str, input: &Value, reason: &str) -> Self {
        // A call checked as another (a terminal or REPL running a command is
        // checked as Bash) is shown as that call: the user approves exactly
        // what runs, and "don't ask again" names what it grants.
        let aliased = crate::tools::registry::permission_alias(tool, input);
        let shown_as = aliased.as_ref().map(|_| crate::tools::registry::label(tool, input).map(|l| l.0).unwrap_or_else(|| tool.to_string()));
        let (tool, input) = aliased.unwrap_or_else(|| (tool.to_string(), input.clone()));
        let mut view = permission_view(&tool, &input);
        if let Some(shown_as) = shown_as {
            view.aside.insert(0, format!("in {shown_as}"));
        }
        if let Some(agent) = agent {
            view.aside.push(format!("asked by the {agent} agent"));
        }
        let grant = session_grant(&tool, &input, &cwd());
        let approvals = view.approvals(&tool, &grant, reason);
        let target = crate::permissions::permission_target(&tool, &input);
        let label = if target.is_empty() { tool.clone() } else { format!("{tool}({target})") };
        Self { tool, input, view, grant, approvals, label }
    }

    /// What will happen, with how much and where.
    pub(crate) fn title(&self) -> String {
        let asides = self.view.aside.iter().filter(|aside| !aside.starts_with("asked by the "));
        std::iter::once(&self.view.title).chain(asides).cloned().collect::<Vec<_>>().join(" · ")
    }

    pub(crate) fn no_label(&self) -> &str {
        &self.view.no_label
    }

    /// Each warning with the parts of the command it speaks of.
    pub(crate) fn warned(&self, reason: &str) -> Vec<(String, Parts)> {
        warned(&self.tool, &self.input, reason)
    }
}

impl InteractivePrompter {
    fn permission_dialog(&self, agent: Option<&str>, tool: &str, input: &Value, reason: &str, while_there: bool) -> PermissionChoice {
        let color = self.color;
        let PermissionWords { tool, input, view, grant, approvals, label } = PermissionWords::new(agent, tool, input, reason);
        let (tool, input) = (tool.as_str(), &input);
        let Some(mut dialog) = Dialog::open(color) else {
            return fallback_permission(tool, input, reason, &view, &grant, color);
        };
        // While the dialog waits it is something that needs the user (a
        // notification after 6 s when they are away).
        let _waiting = crate::attention::permission_waiting(&label, agent.unwrap_or(""));
        // Said aloud in voice mode, and answered there: what a yes needs is
        // judged by the mode (`voice_mode::consent`).
        let aside: Vec<&String> = view.aside.iter().filter(|aside| !aside.starts_with("asked by the ")).collect();
        let aloud = super::talk_ui::Aloud::ask(json!({
            "kind": if tool == "ExitPlanMode" { "plan" } else { "permission" },
            "agent": agent,
            "tool": tool,
            "input": theme::reveal_controls_in(input),
            "title": std::iter::once(&view.title).chain(aside).cloned().collect::<Vec<_>>().join(" · "),
            "warnings": warnings(tool, input, reason),
        }));
        let said = |choice: &str| aloud.as_ref().is_some_and(|aloud| aloud.answer().is_some_and(|line| line["choice"] == choice));
        let refused = || said("deny");
        let left = || refused() || said("allow") || (while_there && !crate::presence::local().attended());
        let mut choices: Vec<Choice> = approvals.iter().map(|(_, label, _)| Choice::new(label.clone())).collect();
        let deny_index = choices.len();
        choices.push(Choice::new(view.no_label.clone()).editable(if view.no_goes_on { NOTE_GOES_ON } else { NOTE_PLACEHOLDER }));
        let mut spec = SelectSpec::new(choices, color);
        spec.title = Some(view.title.clone());
        spec.title_right = view.aside();
        spec.asks = true;
        // Text typed for the composer as a dialog appears must never approve
        // ("yes…") or deny ("no…") a tool: a letter answers only alone, at a
        // dialog that has been up for a moment (`select::Lone`).
        spec.hotkeys = approvals.iter().enumerate().map(|(row, (key, ..))| (*key, row)).chain([('n', deny_index)]).collect();
        spec.type_to_edit = false;
        spec.hints = vec![("↑↓", "to choose"), ("tab", "to add a note"), ("enter", "to confirm"), ("esc", "to stop")];
        if tool == "ExitPlanMode" {
            spec.hints = vec![("↑↓", "to choose"), ("enter", "to confirm"), ("esc", "to keep planning")];
        }
        // `tab` on an approval attaches a note: `Yes · "and use --release"`
        // (the dialog looks the same until then).
        spec.note_on_tab = tool != "ExitPlanMode";
        spec.body_limit = if matches!(tool, "ExitPlanMode" | "GoalUpdate") { usize::MAX } else { PREVIEW_LINES };
        let tool_owned = tool.to_string();
        let input_owned = input.clone();
        let reason_owned = reason.to_string();
        spec.body = Some(Box::new(move |width| permission_body(&tool_owned, &input_owned, &reason_owned, width, color)));

        if while_there || aloud.is_some() {
            spec.give_up = Some(&left);
        }

        let mut outcome = dialog.select(&spec);
        let refused = refused();
        let allowed = outcome == SelectOutcome::GaveUp && said("allow");
        if outcome == SelectOutcome::GaveUp {
            if !refused && !allowed {
                return PermissionChoice::Away;
            }
            outcome = SelectOutcome::Cancelled;
        }
        let muted = |s: &str| theme::paint_hex(theme::MUTED, s, color);
        // Approvals leave no trace: the header bullet turns green when the
        // tool succeeds. A note leaves one line; stopping leaves none here,
        // because the turn's own `Interrupted · What should Meccha do
        // instead?` line follows.
        let choice = match outcome {
            SelectOutcome::Chosen { index, text } if index < approvals.len() && !text.trim().is_empty() => PermissionChoice::AllowWithNote {
                note: text.trim().to_string(),
                always: approvals[index].2 == PermissionChoice::AllowAlways,
            },
            SelectOutcome::Chosen { index, .. } if index < approvals.len() => approvals[index].2.clone(),
            SelectOutcome::Chosen { text, .. } if !text.trim().is_empty() => {
                PermissionChoice::DenyWithFeedback(text.trim().to_string())
            }
            SelectOutcome::Chosen { .. } if view.no_goes_on => PermissionChoice::Deny,
            _ if allowed => PermissionChoice::Allow,
            _ if refused => PermissionChoice::Deny,
            _ => PermissionChoice::Interrupt,
        };
        match &choice {
            // A subagent's call is not in scrollback (its live tree shows
            // it), so an outcome line would have nothing above it.
            _ if agent.is_some() => {
                if choice == PermissionChoice::Interrupt {
                    dialog.interrupt_turn();
                }
            }
            PermissionChoice::AllowWithNote { note, .. } => {
                let shown = theme::truncate_visible(note, theme::content_width().saturating_sub(20).max(20));
                let approved = theme::paint_hex(theme::SUCCESS, "Approved", color);
                dialog.print(&outcome_line(&format!("{approved}{}", muted(&format!(" · \"{shown}\""))), color));
            }
            PermissionChoice::DenyWithFeedback(note) => {
                let shown = theme::truncate_visible(note, theme::content_width().saturating_sub(20).max(20));
                let denied = if tool == "ExitPlanMode" {
                    muted("Kept planning")
                } else {
                    if agent.is_none() {
                        dialog.recolor_header(theme::ERROR);
                    }
                    theme::paint_hex(theme::ERROR, "Denied", color)
                };
                dialog.print(&outcome_line(&format!("{denied}{}", muted(&format!(" · \"{shown}\""))), color));
            }
            PermissionChoice::Interrupt => {
                // Their own decision, not a fault.
                if tool != "ExitPlanMode" && agent.is_none() {
                    dialog.recolor_header(theme::MUTED);
                }
                dialog.interrupt_turn();
            }
            _ => {}
        }
        let approved = matches!(choice, PermissionChoice::Allow | PermissionChoice::AllowAlways | PermissionChoice::AllowWithNote { .. });
        crate::approvals::record(&grant.rule_text(), approved);
        choice
    }
}

impl Prompter for InteractivePrompter {
    fn ask_permission(&self, tool: &str, input: &Value, reason: &str) -> PermissionChoice {
        self.permission_dialog(None, tool, input, reason, false)
    }

    fn ask_subagent_permission(&self, agent: &str, tool: &str, input: &Value, reason: &str) -> PermissionChoice {
        self.permission_dialog(Some(agent), tool, input, reason, false)
    }

    fn ask_permission_while_there(&self, agent: Option<&str>, tool: &str, input: &Value, reason: &str) -> PermissionChoice {
        self.permission_dialog(agent, tool, input, reason, true)
    }

    fn ask_question(&self, questions: &Value) -> Result<String, String> {
        self.question_dialog(questions, None).map(|(answers, _)| answers)
    }

    fn ask_question_unless(&self, questions: &Value, gone: &dyn Fn() -> bool) -> Result<(String, usize), String> {
        self.question_dialog(questions, Some(gone))
    }
}

impl InteractivePrompter {
    /// The answers, and how many questions they cover: fewer than were asked
    /// when `gone` said nobody is there.
    fn question_dialog(&self, questions: &Value, gone: Option<&dyn Fn() -> bool>) -> Result<(String, usize), String> {
        let Some(items) = questions.as_array() else {
            return Err("questions must be an array".to_string());
        };
        let parsed: Vec<Question> = items.iter().map(Question::parse).collect();
        if parsed.is_empty() {
            return Err("no questions given".to_string());
        }
        let color = self.color;
        let Some(mut dialog) = Dialog::open(color) else {
            return fallback_questions(&parsed, color, gone);
        };
        // While it is open it needs the user, like a permission dialog.
        let _waiting = crate::attention::question_waiting(&parsed[0].question);
        // In voice mode it is asked aloud as well. What the agent wants to
        // know may be answered so; what a command of theirs asks may not.
        let mut said = json!({"kind": "question", "questions": questions});
        if crate::input::turn_running() {
            said["tool_use_id"] = json!("open");
        }
        let aloud = super::talk_ui::Aloud::ask(said);
        let spoken = || aloud.as_ref().and_then(|aloud| aloud.answer());
        let left = || spoken().is_some() || gone.is_some_and(|gone| gone());
        let total = parsed.len();
        let mut answers: Vec<(String, String, String)> = Vec::new();
        for (qi, q) in parsed.iter().enumerate() {
            let mut choices: Vec<Choice> = q
                .options
                .iter()
                .map(|(label, description)| Choice::new(label.clone()).describe(description.clone()))
                .collect();
            let other = choices.len();
            choices.push(Choice::new("Other").editable("Type your answer"));
            let mut spec = SelectSpec::new(choices, color);
            spec.title = Some(q.header.clone());
            spec.title_right = (total > 1).then(|| format!("{} of {total}", qi + 1));
            spec.question = Some(q.question.clone());
            spec.multi = q.multi;
            spec.give_up = if aloud.is_some() { Some(&left as &dyn Fn() -> bool) } else { gone };
            // Least important first: narrow screens drop from the front.
            spec.hints = if q.multi {
                vec![("↑↓", "to navigate"), ("space", "to toggle"), ("enter", "to submit"), ("esc", "to cancel")]
            } else {
                vec![("↑↓", "to navigate"), ("enter", "to select"), ("esc", "to cancel")]
            };
            let picked = match dialog.select(&spec) {
                SelectOutcome::Chosen { index, text } => {
                    if index == other {
                        text
                    } else {
                        q.options[index].0.clone()
                    }
                }
                SelectOutcome::Multi { indices, text } => indices
                    .iter()
                    .map(|&i| if i == other { text.clone() } else { q.options[i].0.clone() })
                    .filter(|s| !s.trim().is_empty())
                    .collect::<Vec<_>>()
                    .join(", "),
                // Answered by voice: the rest of them as well.
                SelectOutcome::GaveUp if spoken().is_some() => {
                    let line = spoken().unwrap_or_default();
                    let answered = |n: usize| {
                        let answer = &line["answers"][n];
                        let label = answer["labels"].as_array().into_iter().flatten().filter_map(Value::as_str).collect::<Vec<_>>().join(", ");
                        if label.is_empty() { answer["other"].as_str().unwrap_or("(no answer)").to_string() } else { label }
                    };
                    let rest = parsed.iter().enumerate().skip(qi);
                    answers.extend(rest.map(|(n, q)| (q.header.clone(), q.question.clone(), answered(n))));
                    break;
                }
                // The work goes on; the answers so far are kept (`tools::ask`).
                SelectOutcome::GaveUp => return Ok((format_answers(&answers), answers.len())),
                SelectOutcome::Cancelled => {
                    // Under the agent's question, this records the answer;
                    // a dialog the person opened themselves just closes.
                    if crate::input::turn_running() {
                        dialog.print(&outcome_line(&theme::paint_hex(theme::MUTED, "Dismissed", color), color));
                    }
                    return Err(DISMISSED.to_string());
                }
                SelectOutcome::Interrupted => {
                    dialog.print(&outcome_line(&theme::paint_hex(theme::ERROR, "Interrupted", color), color));
                    return Err("Interrupted by user.".to_string());
                }
            };
            let picked = if picked.trim().is_empty() { "(no answer)".to_string() } else { picked };
            answers.push((q.header.clone(), q.question.clone(), picked));
        }
        let mut summary = String::new();
        for (i, (header, _, answer)) in answers.iter().enumerate() {
            let row = format!(
                "{} {}",
                theme::paint_hex(theme::MUTED, &format!("{header}:"), color),
                theme::paint_hex(theme::TEXT, if parsed[i].secret { "kept, not shown" } else { answer }, color)
            );
            if i == 0 {
                summary.push_str(&outcome_line(&row, color));
            } else {
                summary.push_str(&format!("     {row}\n"));
            }
        }
        dialog.print(&summary);
        Ok((format_answers(&answers), answers.len()))
    }
}

/// What the agent hears of a question that was closed without an answer.
pub(crate) const DISMISSED: &str = "The user dismissed the question without answering. Proceed with your best judgment, or ask in plain text.";

pub(crate) struct Question {
    pub(crate) header: String,
    pub(crate) question: String,
    pub(crate) options: Vec<(String, String)>,
    pub(crate) multi: bool,
    /// The answer is a key: never written on the screen again.
    pub(crate) secret: bool,
    /// The option that leaves everything as it is. Only Meccha's own
    /// questions name one.
    pub(crate) closes: Option<String>,
}

impl Question {
    pub(crate) fn parse(item: &Value) -> Self {
        let header = str_field(item, "header");
        Self {
            header: if header.trim().is_empty() { "Question".to_string() } else { header.trim().to_string() },
            question: str_field(item, "question").trim().to_string(),
            options: item
                .get("options")
                .and_then(|v| v.as_array())
                .map(|opts| {
                    opts.iter()
                        .map(|o| (str_field(o, "label").to_string(), str_field(o, "description").to_string()))
                        .filter(|(label, _)| !label.trim().is_empty())
                        .collect()
                })
                .unwrap_or_default(),
            multi: item.get("multiSelect").and_then(|v| v.as_bool()).unwrap_or(false),
            secret: item.get("secret").and_then(|v| v.as_bool()).unwrap_or(false),
            closes: item["options"].as_array().into_iter().flatten().find(|o| o["closes"] == true).map(|o| str_field(o, "label").to_string()),
        }
    }
}

pub(crate) fn format_answers(answers: &[(String, String, String)]) -> String {
    answers
        .iter()
        .map(|(header, question, answer)| {
            if question.is_empty() {
                format!("{header}: {answer}")
            } else {
                format!("{header} — {question}\nAnswer: {answer}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// Numbered prompt for terminals without the arrow-key menu.
fn fallback_questions(questions: &[Question], color: bool, gone: Option<&dyn Fn() -> bool>) -> Result<(String, usize), String> {
    let mut answers = Vec::new();
    let total = questions.len();
    for (qi, q) in questions.iter().enumerate() {
        let progress = if total > 1 { format!(" ({}/{})", qi + 1, total) } else { String::new() };
        let mut out = format!("\n  {}{progress}\n", theme::paint_bold(theme::LAVENDER, &q.header, color));
        out.push_str(&format!("  {}\n", q.question));
        for (i, (label, description)) in q.options.iter().enumerate() {
            out.push_str(&format!("  {}. {label}\n", i + 1));
            if !description.is_empty() {
                out.push_str(&format!("     {}\n", theme::paint_hex(theme::MUTED, description, color)));
            }
        }
        write_out(&out);
        let hint = if q.multi { "Numbers, comma separated, or type an answer › " } else { "Number, or type an answer › " };
        write_out(&format!("  {hint}"));
        let raw = match crate::input::read_line_prompt_unless(gone) {
            Some(crate::input::LineOutcome::Line(line)) => line,
            None => return Ok((format_answers(&answers), answers.len())),
            Some(crate::input::LineOutcome::Cancelled) => return Err("The user dismissed the question without answering.".to_string()),
            Some(crate::input::LineOutcome::Interrupted) => return Err("Interrupted by user.".to_string()),
        };
        let picks: Option<Vec<String>> = raw
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|part| part.parse::<usize>().ok().filter(|n| *n >= 1 && *n <= q.options.len()).map(|n| q.options[n - 1].0.clone()))
            .collect();
        let answer = match picks {
            Some(list) if !list.is_empty() => list.join(", "),
            _ if raw.trim().is_empty() => "(no answer)".to_string(),
            _ => raw.trim().to_string(),
        };
        answers.push((q.header.clone(), q.question.clone(), answer));
    }
    Ok((format_answers(&answers), answers.len()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn titles_follow_tool_kind() {
        assert_eq!(permission_view("Bash", &json!({"command": "ls"})).title, "Run a command");
        assert_eq!(permission_view("Edit", &json!({"file_path": "src/a.rs"})).title, "Edit a.rs");
        assert_eq!(
            permission_view("Write", &json!({"file_path": "/definitely/not/here.txt"})).title,
            "Create here.txt"
        );
        let mcp = permission_view("mcp__github__create_issue", &json!({}));
        assert_eq!((mcp.title.as_str(), mcp.aside().as_deref()), ("Use github", Some("create_issue")));
        assert_eq!(permission_view("Paint", &json!({"to": "art/fox.png"})).title, "Create fox.png");
        assert!(!permission_view("ExitPlanMode", &json!({})).allow_always);
    }

    #[test]
    fn the_persons_mouse_is_asked_for_with_the_reason() {
        let input = json!({"action": "click", "target": "Save", "by": "shared", "backend": "x11", "program": ["Chrome", meccha_desk::hands::MOUSE]});
        assert_eq!(permission_view("Computer", &input).title, "Use your mouse and keyboard for this?");
        let rows = permission_body("Computer", &input, "", 80, false);
        assert_eq!(rows[0], "On this desktop Meccha cannot work beside you in Chrome.", "{rows:?}");
        let own = json!({"action": "click", "target": "Save", "program": "Chrome"});
        assert_eq!(permission_view("Computer", &own).title, "Computer");
    }

    #[test]
    fn nothing_in_a_command_can_draw_over_it() {
        let command = "rm -rf build\r echo ok\u{1b}[2K\u{202e} \u{200b}x";
        let rows = permission_body("Bash", &json!({"command": command}), "", 80, false).join("\n");
        assert_eq!(rows, "rm -rf build␍ echo ok␛[2K⟨U+202E⟩ ⟨U+200B⟩x");
        assert_eq!(crate::permissions::permission_target_full("Bash", &json!({"command": command})), rows);
        // Line ends, tabs and joined emoji are ordinary text.
        assert_eq!(theme::reveal_controls("a\r\n\tb 👩‍💻 é"), "a\n\tb 👩‍💻 é");
        let fields = permission_body("mcp__s__t", &json!({"note": "a\u{1b}]0;x\u{7}b"}), "", 80, false).join("\n");
        assert!(!fields.contains('\u{1b}') && fields.contains('␛'), "{fields:?}");
    }

    #[test]
    fn bash_preview_is_verbatim() {
        let cwd = cwd();
        let command = format!(
            "cd {} && python3 - <<'PY'\nimport sys\n\ndef f():\n    return  1\nPY",
            meccha_sys::path::shown(&cwd)
        );
        let rows = permission_body("Bash", &json!({"command": command, "description": "Probe"}), "", 60, false);
        assert_eq!(rows, vec!["python3 - <<'PY'", "import sys", "", "def f():", "    return  1", "PY", "", "Meccha says: Probe"]);
    }

    #[test]
    fn what_leaves_the_project_is_said_first() {
        let push = json!({"command": "git push origin main", "description": "Save the work"});
        let rows = permission_body("Bash", &push, "Bash requires approval", 60, false);
        assert_eq!(rows, vec!["⚠ Pushes to a remote repository", "", "git push origin main", "", "Meccha says: Save the work"]);
        let rows = permission_body("Bash", &json!({"command": "rm -rf /srv/other"}), "", 60, false);
        assert_eq!(rows[0], "⚠ Deletes files outside the project");
        // The part a warning speaks of is letter for letter as it is shown.
        let long = json!({"command": "ls\r\nrm -rf \"/srv/a\u{200b}b\"\r\nls", "run_in_background": false});
        let said = warned("Bash", &long, "Bash requires approval");
        assert_eq!(said, [("Deletes files outside the project".to_string(), vec!["rm -rf \"/srv/a⟨U+200B⟩b\"".to_string()])]);
        assert!(theme::reveal_controls(long["command"].as_str().unwrap()).contains(&said[0].1[0]));
        assert_eq!(permission_body("Bash", &json!({"command": "touch a"}), "Bash requires approval", 60, false), vec!["touch a"]);
    }

    #[test]
    fn every_value_of_an_unknown_tool_is_shown_in_full() {
        let long = "word ".repeat(40);
        let input = json!({"a": 1, "b": 2, "c": 3, "d": 4, "e": 5, "f": long, "notify": true, "items": [{"to": "x"}]});
        let rows = permission_body("mcp__s__t", &input, "", 60, false);
        assert!(rows.contains(&"notify: true".to_string()) && rows.iter().any(|r| r.contains("to: x")), "{rows:#?}");
        assert_eq!(rows.iter().map(|r| r.matches("word").count()).sum::<usize>(), 40);
        assert!(rows.iter().all(|r| theme::str_width(r) <= 60));
    }

    #[test]
    fn a_picture_made_from_others_names_them_and_grants_like_any_file() {
        let input = json!({"to": "art/fox.png", "trace": "ref/real.png"});
        let rows = permission_body("Paint", &input, "Write requires approval", 60, false);
        assert_eq!(rows[..2], ["art/fox.png", "Made from ref/real.png"]);
        assert_eq!(session_grant("Paint", &input, &cwd()), SessionGrant::WorkspaceEdits);
    }

    #[test]
    fn dont_ask_again_is_not_offered_where_a_rule_asks_every_time() {
        let input = json!({"command": "cargo test"});
        let (view, grant) = (permission_view("Bash", &input), session_grant("Bash", &input, Path::new("/tmp")));
        let keys = |reason: &str| view.approvals("Bash", &grant, reason).iter().map(|a| a.0).collect::<String>();
        assert_eq!((keys("Bash requires approval").as_str(), keys("ask rule `Bash(cargo:*)`").as_str()), ("ya", "y"));
        assert_eq!(informative_reason("ask rule `Bash(cargo:*)`").as_deref(), Some("Your rule Bash(cargo:*) asks every time"));
    }

    #[test]
    fn a_browser_step_shows_every_value_under_its_name() {
        let fill = json!({"action": "fill", "fields": {"Name": "Ada", "Business": true}, "submit": "Book"});
        assert_eq!(permission_body("Browser", &fill, "", 60, false)[1..], ["fields:", "  Name: Ada", "  Business: true", "submit: Book"]);
        let batch = json!({"action": "batch", "steps": [{"action": "click", "params": {"index": 4}}, {"action": "input", "target": "City", "text": "Oslo"}]});
        assert_eq!(
            permission_body("Browser", &batch, "", 60, false)[1..],
            ["steps:", "  1. action: click · index: 4", "  2. action: input · target: City · text: Oslo"]
        );
    }

    /// Sending is asked for with what goes to whom, and a yes to it may last;
    /// one to buying never does.
    #[test]
    fn what_is_sent_is_said_and_who_gets_it() {
        for (tool, place) in [("Computer", "Mail"), ("Browser", "mail.example")] {
            let call = |acts: Value, more: Value| {
                let mut put = json!({"acts": acts, "sites": [place], "sends": [{"place": place, "to": "Anna", "what": "At one?"}]});
                more.as_object().unwrap().iter().for_each(|(k, v)| put[k] = v.clone());
                json!({"action": "click", "index": 3, "program": place, (if tool == "Browser" { "@page" } else { "@desk" }): put})
            };
            let labels = |input: &Value| PermissionWords::new(None, tool, input, "requires approval").approvals.into_iter().map(|a| a.1).collect::<Vec<_>>();
            let sends = crate::permissions::acts::POSTS;
            let one = call(json!([sends]), json!({"alone": true}));
            let at = if tool == "Browser" { "on" } else { "in" };
            assert_eq!(warnings(tool, &one, ""), [format!("Sends to Anna {at} {place}: “At one?”")]);
            assert_eq!(labels(&one), ["Yes".to_string(), format!("Yes, and send to Anna {at} {place} without asking for this session")]);
            // What comes with it is asked for first.
            let both = call(json!([sends]), json!({}));
            assert!(warnings(tool, &both, "")[1].contains("sending is asked for by itself") && !labels(&both)[1].contains("send"), "{:?}", labels(&both));
            assert!(labels(&call(json!([sends]), json!({"works": true})))[1].contains("send to Anna"));
            assert_eq!(labels(&call(json!([sends, crate::permissions::acts::SPENDS]), json!({"alone": true}))), ["Yes"]);
        }
    }

    /// What a mission is going to send is asked once, with place and
    /// recipient, and a no does not stop the work.
    #[test]
    fn sending_beforehand_is_asked_with_place_and_recipient() {
        let input = json!({"sends": [{"place": "mail.example", "recipient": "Anna", "what": "the weekly report"}, {"place": "blog.example", "recipient": "", "what": ""}]});
        let words = PermissionWords::new(None, "GoalUpdate", &input, grants::SENDS_NOTE);
        assert_eq!((words.title().as_str(), words.no_label()), (grants::SENDS_QUESTION, grants::SENDS_NO));
        assert_eq!(words.approvals.iter().map(|a| a.1.as_str()).collect::<Vec<_>>(), ["Yes"]);
        let said = warnings(&words.tool, &words.input, grants::SENDS_NOTE);
        assert_eq!(said[..2], ["Sends to Anna on mail.example: “the weekly report”", "Sends or publishes something on blog.example"]);
        assert!(said[2].starts_with("Yes counts for every message there until this mission ends"), "{said:?}");
        assert!(words.view.no_goes_on);
        assert_eq!(permission_body("GoalUpdate", &input, grants::SENDS_NOTE, 400, false).len(), 3);
    }

    #[test]
    fn generic_reasons_are_hidden() {
        assert_eq!(informative_reason("Bash requires approval"), None);
        assert_eq!(
            informative_reason("write outside the folder: /tmp/x").as_deref(),
            Some("Write outside the folder: /tmp/x")
        );
        // A file is called what it is called.
        for reason in ["get.js came from https://x.example/get.js in this session and has not run before", "install is protected: it runs by itself"] {
            assert_eq!(informative_reason(reason).as_deref(), Some(reason));
        }
    }

    #[test]
    fn diff_preview_numbers_and_signs() {
        let old = "a\nb\nc\nd\n";
        let new = "a\nB\nc\nd\n";
        let rows = diff_preview(old, new, 30, false);
        let text: Vec<String> = rows.iter().map(|r| r.trim_end().to_string()).collect();
        assert!(text.contains(&"2 - b".to_string()), "{text:?}");
        assert!(text.contains(&"2 + B".to_string()), "{text:?}");
        assert!(text.iter().any(|r| r.starts_with("1") && r.ends_with("a")));
    }

    #[test]
    fn an_edit_whose_text_is_not_in_the_file_says_so_without_fake_line_numbers() {
        let dir = std::env::temp_dir().join(format!("meccha-edit-preview-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("app.py");
        std::fs::write(&file, "def add(a, b):\n    return a + b\n").unwrap();
        let input = json!({"file_path": file.display().to_string(), "old_string": "not in file", "new_string": "x"});
        let rows = edit_preview("Edit", &input, 60, false);
        assert_eq!(rows, vec!["⚠ The text to replace is not in app.py · this edit will fail", "- not in file", "+ x"]);
        // A matching edit still shows the real change at its real line.
        let input = json!({"file_path": file.display().to_string(), "old_string": "a + b", "new_string": "b + a"});
        let rows: Vec<String> = edit_preview("Edit", &input, 60, false).iter().map(|r| r.trim_end().to_string()).collect();
        assert!(rows.contains(&"2 -     return a + b".to_string()), "{rows:?}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn previews_are_built_in_full() {
        // The dialog trims them and Ctrl+O shows the rest.
        let content: String = (0..50).map(|i| format!("line {i}\n")).collect();
        let rows = file_preview(&content, 40, false);
        assert_eq!(rows.len(), 50);
        assert!(rows.last().unwrap().ends_with("line 49"));
    }

    #[test]
    fn plan_dialog_offers_edit_modes() {
        let view = permission_view("ExitPlanMode", &json!({"plan": "do it"}));
        let grant = session_grant("ExitPlanMode", &json!({}), Path::new("/tmp"));
        let labels = view.approvals("ExitPlanMode", &grant, PLAN_REASON);
        assert_eq!(labels[0], ('a', "Yes, and accept its edits without asking".to_string(), PermissionChoice::AllowAlways));
        assert_eq!(labels[1], ('y', "Yes, and ask me about each edit".to_string(), PermissionChoice::Allow));
        assert_eq!(view.no_label, "No, keep planning");
        // Where the user had chosen a wider mode, the answer names it.
        let back = view.approvals("ExitPlanMode", &grant, "approve the plan and leave plan mode, then bypass permissions");
        assert_eq!(back[0].1, "Yes, and go back to bypass permissions");
    }

    #[test]
    fn answers_include_the_question() {
        let out = format_answers(&[("Auth".into(), "Which auth?".into(), "OAuth".into())]);
        assert_eq!(out, "Auth — Which auth?\nAnswer: OAuth");
    }
}
