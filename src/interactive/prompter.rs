//! Permission and question dialogs.
//!
//! Both are arrow-key menus drawn by [`crate::select`]. Every dialog has the
//! same shape — a lavender frame titled by kind, the minimum content needed to
//! decide, one question, numbered choices — and collapses to a single
//! `⎿` line recording the decision once answered.

use super::*;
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

/// Lines of a preview, at most this many before `… +N lines`.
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
    title: String,
    question: String,
    /// Offer "don't ask again" (not for one-off approvals like plans).
    allow_always: bool,
    yes_label: String,
    no_label: String,
}

fn mcp_parts(tool: &str) -> Option<(&str, &str)> {
    tool.strip_prefix("mcp__").and_then(|rest| rest.split_once("__"))
}

fn permission_view(tool: &str, input: &Value) -> PermissionView {
    let proceed = "Do you want to proceed?".to_string();
    let mut view = PermissionView {
        title: tool.to_string(),
        question: proceed.clone(),
        allow_always: true,
        yes_label: "Yes".to_string(),
        no_label: "No, and tell Meccha what to do differently (esc)".to_string(),
    };
    match tool {
        "Bash" => view.title = "Bash command".into(),
        "Edit" | "MultiEdit" => {
            view.title = "Edit file".into();
            view.question = format!("Do you want to make this edit to {}?", file_name(str_field(input, "file_path")));
        }
        "NotebookEdit" => {
            view.title = "Edit notebook".into();
            view.question = format!("Do you want to make this edit to {}?", file_name(str_field(input, "notebook_path")));
        }
        "Write" => {
            let raw = str_field(input, "file_path");
            let exists = crate::config::resolve_user_path(raw, &cwd()).exists();
            view.title = if exists { "Overwrite file" } else { "Create file" }.into();
            view.question = if exists {
                format!("Do you want to overwrite {}?", file_name(raw))
            } else {
                format!("Do you want to create {}?", file_name(raw))
            };
        }
        "Read" => view.title = "Read file".into(),
        "Glob" | "Grep" => view.title = "Search".into(),
        "WebFetch" => view.title = "Fetch".into(),
        "WebSearch" => view.title = "Web search".into(),
        "Agent" => view.title = "Subagent".into(),
        "Skill" => view.title = "Skill".into(),
        "ExitPlanMode" => {
            view.title = "Ready to code?".into();
            view.question = "Would you like to proceed with this plan?".into();
            view.allow_always = false;
            view.yes_label = "Yes, start implementing".into();
            view.no_label = "No, keep planning (esc)".into();
        }
        name if mcp_parts(name).is_some() => view.title = "MCP tool".into(),
        _ => {}
    }
    view
}

/// Reasons worth showing: the title already says "approval needed", so the
/// generic "<Tool> requires approval" is dropped.
fn informative_reason(reason: &str) -> Option<String> {
    let reason = reason.trim();
    if reason.is_empty()
        || reason.ends_with("requires approval")
        || reason == "approve the plan and leave plan mode"
    {
        return None;
    }
    let mut chars = reason.chars();
    let first = chars.next()?.to_uppercase().collect::<String>();
    Some(format!("{first}{}", chars.as_str()))
}

/// Content lines (without indent) laid out for `width` columns.
fn permission_body(tool: &str, input: &Value, reason: &str, width: usize, color: bool) -> Vec<String> {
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
            lines.push(muted(&format!("… +{} lines", total - max)));
        }
    };
    match tool {
        "Bash" => {
            push_wrapped(&mut lines, str_field(input, "command").trim_end(), &text, PREVIEW_LINES);
            let description = str_field(input, "description");
            if !description.trim().is_empty() {
                push_wrapped(&mut lines, description.trim(), &muted, 3);
            }
        }
        "Edit" | "MultiEdit" => {
            let raw = str_field(input, "file_path");
            lines.push(theme::paint_bold(theme::TEXT, &theme::fit_path(&shown_path(raw), width), color));
            lines.extend(edit_preview(tool, input, width, color));
        }
        "Write" => {
            let raw = str_field(input, "file_path");
            lines.push(theme::paint_bold(theme::TEXT, &theme::fit_path(&shown_path(raw), width), color));
            let content = str_field(input, "content");
            let path = crate::config::resolve_user_path(raw, &cwd());
            match std::fs::read_to_string(&path) {
                Ok(old) => lines.extend(diff_preview(&old, content, width, color)),
                Err(_) => lines.extend(file_preview(content, width, color)),
            }
        }
        "NotebookEdit" => {
            let raw = str_field(input, "notebook_path");
            lines.push(theme::paint_bold(theme::TEXT, &theme::fit_path(&shown_path(raw), width), color));
            push_wrapped(&mut lines, str_field(input, "new_source"), &text, 8);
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
            push_wrapped(&mut lines, str_field(input, "url"), &text, 4);
            let prompt = str_field(input, "prompt");
            if !prompt.trim().is_empty() {
                push_wrapped(&mut lines, prompt.trim(), &muted, 2);
            }
        }
        "WebSearch" => push_wrapped(&mut lines, &format!("\"{}\"", str_field(input, "query")), &text, 4),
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
            let prompt = str_field(input, "prompt");
            if !prompt.trim().is_empty() {
                push_wrapped(&mut lines, prompt.trim(), &muted, 3);
            }
        }
        "Skill" => {
            push_wrapped(&mut lines, str_field(input, "skill"), &text, 2);
            let args = str_field(input, "args");
            if !args.is_empty() {
                push_wrapped(&mut lines, args, &muted, 2);
            }
        }
        "ExitPlanMode" => {
            let plan = str_field(input, "plan");
            if !plan.trim().is_empty() {
                lines.extend(markdown_preview(plan.trim(), width, color));
            }
        }
        _ => {
            if let Some((server, name)) = mcp_parts(tool) {
                lines.push(format!("{} {}", text(name), muted(&format!("· {server}"))));
            }
            lines.extend(params_preview(input, width, color));
        }
    }
    if let Some(reason) = informative_reason(reason) {
        if !lines.is_empty() {
            lines.push(String::new());
        }
        push_wrapped(&mut lines, &reason, &|s: &str| theme::paint_hex(theme::WARNING, s, color), 3);
    }
    lines
}

/// Light markdown for plan previews: headings bold, list items with a
/// hanging indent, inline `code`/**bold** styled.
fn markdown_preview(source: &str, width: usize, color: bool) -> Vec<String> {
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

/// `key: value` rows for tools without a dedicated preview.
fn params_preview(input: &Value, width: usize, color: bool) -> Vec<String> {
    let Some(map) = input.as_object() else {
        return Vec::new();
    };
    let mut lines = Vec::new();
    for (key, value) in map.iter().take(6) {
        let shown = match value {
            Value::String(s) => s.replace('\n', " "),
            other => other.to_string(),
        };
        let row = format!("{} {}", theme::paint_hex(theme::MUTED, &format!("{key}:"), color), shown);
        lines.push(theme::truncate_visible(&row, width));
    }
    if map.len() > 6 {
        lines.push(theme::paint_hex(theme::MUTED, &format!("… +{} more", map.len() - 6), color));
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
    let path = crate::config::resolve_user_path(str_field(input, "file_path"), &cwd());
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
    }
    let old: Vec<&str> = edits.iter().map(|(o, _, _)| o.as_str()).collect();
    let new: Vec<&str> = edits.iter().map(|(_, n, _)| n.as_str()).collect();
    diff_preview(&old.join("\n"), &new.join("\n"), width, color)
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
    cap_rows(rows, color)
}

/// First lines of a new file with a muted line-number gutter.
fn file_preview(content: &str, width: usize, color: bool) -> Vec<String> {
    if content.is_empty() {
        return vec![theme::paint_hex(theme::MUTED, "(empty file)", color)];
    }
    let total = content.lines().count();
    let gutter = total.min(PREVIEW_LINES).to_string().len();
    let rows = content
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
        .collect();
    cap_rows(rows, color)
}

fn cap_rows(mut rows: Vec<String>, color: bool) -> Vec<String> {
    if rows.len() > PREVIEW_LINES {
        let hidden = rows.len() - (PREVIEW_LINES - 1);
        rows.truncate(PREVIEW_LINES - 1);
        rows.push(theme::paint_hex(theme::MUTED, &format!("… +{hidden} lines"), color));
    }
    rows
}

/// Plain numbered prompt for terminals where the arrow-key menu cannot run.
fn fallback_permission(tool: &str, input: &Value, reason: &str, view: &PermissionView, grant: &SessionGrant, color: bool) -> PermissionChoice {
    let width = theme::content_width().saturating_sub(4);
    let mut out = format!("\n  {}\n", theme::paint_bold(theme::LAVENDER, &view.title, color));
    for line in permission_body(tool, input, reason, width, color) {
        out.push_str(&format!("  {line}\n"));
    }
    out.push_str(&format!("\n  {}\n", view.question));
    out.push_str(&format!("  1. {}\n", view.yes_label));
    let deny_number = if view.allow_always {
        out.push_str(&format!("  2. {}\n", grant.option_label()));
        3
    } else {
        2
    };
    out.push_str(&format!("  {deny_number}. {}\n", view.no_label));
    write_out(&out);
    write_out(&format!("  Choose [1-{deny_number}] › "));
    let answer = match crate::input::read_line_prompt() {
        crate::input::LineOutcome::Line(line) => line.trim().to_ascii_lowercase(),
        crate::input::LineOutcome::Cancelled => return PermissionChoice::Deny,
        crate::input::LineOutcome::Interrupted => return PermissionChoice::Interrupt,
    };
    match answer.as_str() {
        "1" | "y" | "yes" => PermissionChoice::Allow,
        "2" | "a" | "always" if view.allow_always => PermissionChoice::AllowAlways,
        _ => PermissionChoice::Deny,
    }
}

impl Prompter for InteractivePrompter {
    fn ask_permission(&self, tool: &str, input: &Value, reason: &str) -> PermissionChoice {
        let color = self.color;
        let view = permission_view(tool, input);
        let grant = session_grant(tool, input, &cwd());
        let Some(mut dialog) = Dialog::open(color) else {
            return fallback_permission(tool, input, reason, &view, &grant, color);
        };
        let mut choices = vec![Choice::new(view.yes_label.clone())];
        if view.allow_always {
            choices.push(Choice::new(grant.option_label()));
        }
        let deny_index = choices.len();
        choices.push(Choice::new(view.no_label.clone()).editable("Add a note for Meccha (optional), then press enter", false));
        let mut spec = SelectSpec::new(choices, color);
        spec.title = Some(view.title.clone());
        spec.question = Some(view.question.clone());
        spec.hotkeys = vec![('y', 0), ('n', deny_index)];
        let tool_owned = tool.to_string();
        let input_owned = input.clone();
        let reason_owned = reason.to_string();
        spec.body = Some(Box::new(move |width| permission_body(&tool_owned, &input_owned, &reason_owned, width, color)));

        let outcome = dialog.select(&spec);
        let muted = |s: &str| theme::paint_hex(theme::MUTED, s, color);
        let denied = if tool == "ExitPlanMode" {
            muted("Kept planning")
        } else {
            theme::paint_hex(theme::ERROR, "Denied", color)
        };
        // Approvals leave no trace: the header bullet turns green when the
        // tool succeeds. Denials and interrupts keep one explanatory line.
        let (choice, line) = match outcome {
            SelectOutcome::Chosen { index: 0, .. } => (PermissionChoice::Allow, None),
            SelectOutcome::Chosen { index, .. } if view.allow_always && index == 1 => {
                (PermissionChoice::AllowAlways, None)
            }
            SelectOutcome::Chosen { text, .. } if !text.trim().is_empty() => {
                let note = text.trim().to_string();
                let shown = theme::truncate_visible(&note, theme::content_width().saturating_sub(20).max(20));
                (
                    PermissionChoice::DenyWithFeedback(note),
                    Some(format!("{denied}{}", muted(&format!(" · \"{shown}\""))))
                )
            }
            SelectOutcome::Interrupted => (
                PermissionChoice::Interrupt,
                Some(theme::paint_hex(theme::ERROR, "Interrupted", color)),
            ),
            _ => (PermissionChoice::Deny, Some(denied)),
        };
        match line {
            None => dialog.print(""),
            Some(line) => {
                if tool != "ExitPlanMode" {
                    dialog.recolor_header(theme::ERROR);
                }
                dialog.print(&outcome_line(&line, color));
            }
        }
        choice
    }

    fn ask_question(&self, questions: &Value) -> Result<String, String> {
        let Some(items) = questions.as_array() else {
            return Err("questions must be an array".to_string());
        };
        let parsed: Vec<Question> = items.iter().map(Question::parse).collect();
        if parsed.is_empty() {
            return Err("no questions given".to_string());
        }
        let color = self.color;
        let Some(mut dialog) = Dialog::open(color) else {
            return fallback_questions(&parsed, color);
        };
        let total = parsed.len();
        let mut answers: Vec<(String, String, String)> = Vec::new();
        for (qi, q) in parsed.iter().enumerate() {
            let mut choices: Vec<Choice> = q
                .options
                .iter()
                .map(|(label, description)| Choice::new(label.clone()).describe(description.clone()))
                .collect();
            let other = choices.len();
            choices.push(Choice::new("Other").editable("Type your own answer", true));
            let mut spec = SelectSpec::new(choices, color);
            spec.title = Some(q.header.clone());
            spec.title_right = (total > 1).then(|| format!("{}/{}", qi + 1, total));
            spec.question = Some(q.question.clone());
            spec.multi = q.multi;
            spec.hints = if q.multi {
                vec![("space", "toggle"), ("enter", "submit"), ("esc", "cancel")]
            } else {
                vec![("↑↓", "navigate"), ("enter", "select"), ("esc", "cancel")]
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
                SelectOutcome::Cancelled => {
                    dialog.print(&outcome_line(&theme::paint_hex(theme::MUTED, "Dismissed", color), color));
                    return Err("The user dismissed the question without answering. Proceed with your best judgment, or ask in plain text.".to_string());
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
                theme::paint_hex(theme::TEXT, answer, color)
            );
            if i == 0 {
                summary.push_str(&outcome_line(&row, color));
            } else {
                summary.push_str(&format!("     {row}\n"));
            }
        }
        dialog.print(&summary);
        Ok(format_answers(&answers))
    }
}

struct Question {
    header: String,
    question: String,
    options: Vec<(String, String)>,
    multi: bool,
}

impl Question {
    fn parse(item: &Value) -> Self {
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
        }
    }
}

fn format_answers(answers: &[(String, String, String)]) -> String {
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
fn fallback_questions(questions: &[Question], color: bool) -> Result<String, String> {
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
        let raw = match crate::input::read_line_prompt() {
            crate::input::LineOutcome::Line(line) => line,
            crate::input::LineOutcome::Cancelled => return Err("The user dismissed the question without answering.".to_string()),
            crate::input::LineOutcome::Interrupted => return Err("Interrupted by user.".to_string()),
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
    Ok(format_answers(&answers))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn titles_follow_tool_kind() {
        assert_eq!(permission_view("Bash", &json!({"command": "ls"})).title, "Bash command");
        assert_eq!(permission_view("Edit", &json!({"file_path": "a.rs"})).title, "Edit file");
        assert_eq!(
            permission_view("Write", &json!({"file_path": "/definitely/not/here.txt"})).title,
            "Create file"
        );
        assert_eq!(permission_view("mcp__github__create_issue", &json!({})).title, "MCP tool");
        assert!(!permission_view("ExitPlanMode", &json!({})).allow_always);
    }

    #[test]
    fn generic_reasons_are_hidden() {
        assert_eq!(informative_reason("Bash requires approval"), None);
        assert_eq!(
            informative_reason("write outside the working directory: /tmp/x").as_deref(),
            Some("Write outside the working directory: /tmp/x")
        );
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
    fn long_previews_are_capped() {
        let content: String = (0..50).map(|i| format!("line {i}\n")).collect();
        let rows = file_preview(&content, 40, false);
        assert_eq!(rows.len(), PREVIEW_LINES);
        assert!(rows.last().unwrap().contains("+35 lines"));
    }

    #[test]
    fn answers_include_the_question() {
        let out = format_answers(&[("Auth".into(), "Which auth?".into(), "OAuth".into())]);
        assert_eq!(out, "Auth — Which auth?\nAnswer: OAuth");
    }
}
