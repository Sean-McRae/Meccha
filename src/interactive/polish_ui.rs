//! Prompt polish in the composer: the live `Polishing…` row (Esc sends the
//! prompt as typed), the `⎿  Polished · …` row under the echo, the preview
//! dialog, and `/polish`. The translation itself is `crate::polish`.

use super::*;
use crate::polish::{self, PolishKind, PolishMode, PolishOutcome};

/// What to do with a submitted prompt once polish has had its say.
pub(crate) enum PolishDecision {
    /// Send `prompt`; `original` (what was typed) rides along when set.
    Send { prompt: String, original: Option<String> },
    /// Preview: the person chose to edit the polished text in the composer.
    Edit { text: String, original: String },
    /// Preview cancelled: put what was typed back in the composer.
    Restore(String),
}

/// Polish a submitted prompt. `shown` is the line as typed (paste chips
/// still collapsed, so the translator never retypes pasted text);
/// `edited_from` is set when this line is a polished text the person edited
/// in preview, which is sent as it is, with that original.
pub(crate) async fn polish_prompt(
    agent: &Agent,
    shown: &str,
    edited_from: Option<String>,
    allow_preview: bool,
    color: bool,
) -> PolishDecision {
    let expanded = expand_pastes(shown);
    if let Some(original) = edited_from {
        return PolishDecision::Send { prompt: expanded, original: Some(original) };
    }
    let settings = polish::settings(&agent.runtime.app_config);
    if settings.mode == PolishMode::Off || polish::skip_reason(shown, PolishKind::Prompt).is_some() {
        return PolishDecision::Send { prompt: expanded, original: None };
    }
    let Some(outcome) = polish_with_spinner(agent, shown, color).await else {
        write_out(&result_block(&[theme::paint_hex(theme::MUTED, "Sent as typed", color)], color));
        return PolishDecision::Send { prompt: expanded, original: None };
    };
    let polished = match &outcome {
        PolishOutcome::Polished { polished } => polished.clone(),
        other => {
            if let Some(note) = polish::sent_as_typed_note(other) {
                write_out(&result_block(&[theme::paint_hex(theme::MUTED, &note, color)], color));
            }
            return PolishDecision::Send { prompt: expanded, original: None };
        }
    };
    let width = theme::content_width();
    if settings.mode == PolishMode::Preview && allow_preview && picker_available() {
        // The whole text, so the choice is made on what would be sent.
        let rows = preview_rows(&polished, width, color);
        write_out(&rows.join("\n"));
        write_out("\n");
        let choices = vec![
            ("Send polished".to_string(), String::new()),
            ("Edit polished".to_string(), "open it in the composer".to_string()),
            ("Send as typed".to_string(), String::new()),
        ];
        let decision = match pick_with("Polished prompt", Some("Send the polished prompt?"), &choices, None, color) {
            Picked::Chosen(0) | Picked::Unavailable => Some(true),
            Picked::Chosen(1) => {
                out_note("Edit the polished prompt, then press enter to send it", color);
                return PolishDecision::Edit { text: polished, original: expanded };
            }
            Picked::Chosen(_) => Some(false),
            Picked::Cancelled => None,
        };
        return match decision {
            Some(true) => {
                out_note("Sent polished", color);
                PolishDecision::Send { prompt: expand_pastes(&polished), original: Some(expanded) }
            }
            Some(false) => {
                out_note("Sent as typed", color);
                PolishDecision::Send { prompt: expanded, original: None }
            }
            None => {
                out_note("Not sent · the prompt is back in the composer", color);
                PolishDecision::Restore(shown.to_string())
            }
        };
    }
    write_out(&polish::polished_rows(&polished, width, color).join("\n"));
    write_out("\n");
    PolishDecision::Send { prompt: expand_pastes(&polished), original: Some(expanded) }
}

/// Every row of the polished text under `⎿`, for the preview.
fn preview_rows(polished: &str, width: usize, color: bool) -> Vec<String> {
    let lines = theme::wrap_plain(&format!("Polished · {}", polished.trim()), width.saturating_sub(5).max(20));
    lines
        .iter()
        .enumerate()
        .map(|(index, line)| {
            let lead = if index == 0 { format!("  {}  ", theme::glyph::RESULT) } else { "     ".to_string() };
            theme::paint_hex(theme::MUTED, &format!("{lead}{line}"), color)
        })
        .collect()
}

/// Run the translation with a live `✻ Polishing prompt… (2s · esc to send
/// as typed)` row. None: the person pressed Esc.
async fn polish_with_spinner(agent: &Agent, shown: &str, color: bool) -> Option<PolishOutcome> {
    let input = crate::input::TurnInput::start(false);
    let session = input.as_ref().map(|input| input.session());
    let started = std::time::Instant::now();
    let outcome = {
        let mut run = Box::pin(polish::polish_message(&agent.runtime, &agent.model, PolishKind::Prompt, shown, &agent.messages));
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
                    let line = format!(
                        "{} {} {}",
                        theme::paint_hex(theme::BRAND, glyph, color),
                        theme::paint_hex(theme::BRAND, "Polishing prompt…", color),
                        theme::paint_hex(theme::MUTED, &format!("({}s · esc to send as typed)", started.elapsed().as_secs()), color)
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

pub(crate) const SUBCOMMANDS: &[(&str, &str)] = &[
    ("on", "Polish prompts and steers, then send (the transcript shows what was sent)"),
    ("preview", "Show the polished prompt first: send, edit, or send as typed"),
    ("off", "Send everything as typed"),
    ("plain", "Rewrite the last answer in plain words"),
];

fn mode_line(mode: PolishMode) -> &'static str {
    match mode {
        PolishMode::On => "on · prompts are polished, then sent",
        PolishMode::Preview => "preview · you confirm each polished prompt",
        PolishMode::Off => "off · prompts are sent as typed",
    }
}

pub(crate) fn polish_setting_line(agent: &Agent) -> String {
    polish::settings(&agent.runtime.app_config).mode.name().to_string()
}

/// `/polish [on|preview|off|plain]`.
pub(crate) async fn polish_command(agent: &mut Agent, args: &str, color: bool) -> Result<()> {
    let arg = args.trim();
    let current = polish::settings(&agent.runtime.app_config).mode;
    let chosen = match arg {
        "" | "status" => {
            let modes = [PolishMode::On, PolishMode::Preview, PolishMode::Off];
            let rows: Vec<(String, String)> = modes
                .iter()
                .map(|mode| {
                    let (label, detail) = mode_line(*mode).split_once(" · ").unwrap_or((mode.name(), ""));
                    (label[..1].to_uppercase() + &label[1..], detail.to_string())
                })
                .collect();
            let at = modes.iter().position(|m| *m == current);
            match pick_with("Prompt polish", Some("Translate what you type into a clear prompt?"), &rows, at, color) {
                Picked::Chosen(index) => modes[index],
                Picked::Cancelled => return Ok(()),
                Picked::Unavailable => {
                    out_heading("Prompt polish", color);
                    out_kv(&[("Mode", mode_line(current).to_string())], color);
                    write_out("\n");
                    out_note("/polish on, /polish preview or /polish off to change it", color);
                    return Ok(());
                }
            }
        }
        "plain" => return plain_summary(agent, color).await,
        other => match PolishMode::parse(other) {
            Some(mode) => mode,
            None => {
                out_usage(&subcommand_usage("/polish", SUBCOMMANDS), color);
                return Ok(());
            }
        },
    };
    polish::set_mode(chosen)?;
    let hint = match chosen {
        PolishMode::On => "esc while polishing sends as typed",
        PolishMode::Preview => "each polished prompt waits for you",
        PolishMode::Off => "/polish on to turn it back on",
    };
    out_ok_hint(&format!("Prompt polish {}", chosen.name()), hint, color);
    Ok(())
}

/// `/polish plain`: the last answer, rewritten for a person.
async fn plain_summary(agent: &mut Agent, color: bool) -> Result<()> {
    let Some(answer) = last_answer(agent) else {
        out_note("No answer yet to rewrite", color);
        return Ok(());
    };
    let context = polish::context_from(&agent.runtime.cwd, &[]);
    let model = polish::settings(&agent.runtime.app_config)
        .model
        .map(|m| agent.runtime.model_for(Some(&m)))
        .unwrap_or_else(|| agent.model.clone());
    let timeout = polish::settings(&agent.runtime.app_config).timeout.max(std::time::Duration::from_secs(30));
    let outcome = polish::polish_with(&agent.runtime.provider, &model, PolishKind::PlainSummary, &answer, &context, timeout).await;
    match outcome {
        PolishOutcome::Polished { polished } => {
            out_heading("Plain summary", color);
            for line in theme::wrap_plain(&polished, out_width().saturating_sub(4)) {
                write_out(&format!("{}{line}\n", theme::INDENT));
            }
        }
        PolishOutcome::Unchanged => out_note("The last answer is already plain", color),
        PolishOutcome::Failed(reason) => out_err(&format!("Could not rewrite the last answer: {reason}"), color),
        PolishOutcome::Skipped(_) => out_note("No answer yet to rewrite", color),
    }
    Ok(())
}
