//! Permission and question dialogs.

use super::*;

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
