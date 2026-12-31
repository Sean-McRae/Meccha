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

/// Polish a submitted prompt. `shown` is the line as typed (pastes still
/// folded, so the translator never retypes pasted text);
/// `edited` is set when this line is a polished text the person edited in
/// preview: their own words now, sent as they are.
pub(crate) async fn polish_prompt(
    agent: &Agent,
    shown: &str,
    edited: bool,
    color: bool,
) -> PolishDecision {
    // A new prompt is what the model is for now, from its first call on.
    agent.state.review.pause().await;
    let expanded = expand_pastes(shown);
    if edited {
        return PolishDecision::Send { prompt: expanded, original: None };
    }
    let settings = polish::settings(&agent.runtime.app_config);
    if settings.mode == PolishMode::Off || polish::left_to_the_agent(&agent.runtime, &agent.model) || polish::skip_reason(&crate::composer::paste::shown(shown), PolishKind::Prompt).is_some() {
        return PolishDecision::Send { prompt: expanded, original: None };
    }
    let Some(outcome) = polish_with_spinner(agent, shown).await else {
        under("Sent as typed", color);
        return PolishDecision::Send { prompt: expanded, original: None };
    };
    let polished = match &outcome {
        PolishOutcome::Polished { polished } => polished.clone(),
        other => {
            if let Some(note) = polish::sent_as_typed_note(other) {
                under(&note, color);
            }
            return PolishDecision::Send { prompt: expanded, original: None };
        }
    };
    let width = theme::content_width();
    if settings.mode == PolishMode::Preview && picker_available() {
        // The whole text, so the choice is made on what would be sent.
        if !live::on() {
            let rows = preview_rows(&crate::composer::paste::shown(&polished), width, color);
            write_out(&rows.join("\n"));
            write_out("\n");
        }
        let choices = vec![
            ("Send polished".to_string(), String::new()),
            ("Edit polished".to_string(), "open it in the composer".to_string()),
            ("Send as typed".to_string(), String::new()),
        ];
        const TITLE: (&str, &str) = ("Polished prompt", "Send the polished prompt?");
        let picked = match live::on() {
            true => live::prompter::polished(TITLE, &choices, &expand_pastes(&polished), &expanded).map_or(Picked::Cancelled, Picked::Chosen),
            false => pick_with(TITLE.0, Some(TITLE.1), &choices, None, color),
        };
        let decision = match picked {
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
    if live::on() {
        // What was sent stands in the `turn` it began.
        page::note(&format!("Polished · {}", crate::composer::paste::shown(&polished)));
    } else {
        write_out(&polish::polished_rows(&crate::composer::paste::shown(&polished), width, color).join("\n"));
        write_out("\n");
    }
    PolishDecision::Send { prompt: expand_pastes(&polished), original: Some(expanded) }
}

/// One line under the echo of what was sent.
fn under(text: &str, color: bool) {
    if live::on() {
        return page::note(text);
    }
    write_out(&result_block(&[theme::paint_hex(theme::MUTED, text, color)], color));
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

/// Run the translation under a live `Polishing your prompt   2s · esc to send
/// as typed` row. None: the person pressed Esc. Pastes go to the model as
/// their labels and come back as what they stand for.
async fn polish_with_spinner(agent: &Agent, shown: &str) -> Option<PolishOutcome> {
    let text = crate::composer::paste::shown(shown);
    let work = polish::polish_message(&agent.runtime, &agent.model, PolishKind::Prompt, &text, &agent.messages);
    // A server that is not there is said at once: the turn goes on to it, and
    // to the command that changes it.
    let work = async {
        let reach = &agent.runtime.provider.reach;
        tokio::select! {
            outcome = reach.while_open(&agent.model, work, |_| {}) => Some(outcome.unwrap_or_else(|t| PolishOutcome::Refused(t.retry.reason))),
            _ = crate::input::command_waits(changes_server) => None,
        }
    };
    let outcome = while_working(work, Working::new("Polishing your prompt", "esc to send as typed"), |_| {}).await??;
    Some(match outcome {
        PolishOutcome::Polished { polished } => PolishOutcome::Polished { polished: crate::composer::paste::marks_back(&polished, shown) },
        other => other,
    })
}

pub(crate) const SUBCOMMANDS: &[(&str, &str)] = &[
    ("on", "Polish prompts and what you type while Meccha works (the transcript shows it)"),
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
            if live::on() {
                page::heading("Prompt polish", "Translates what you type into a clear prompt.");
                let word = |mode: PolishMode| if mode == current { "in use" } else { "" }.to_string();
                page::table(&["Mode", "What it does", ""], &modes.iter().zip(&rows).map(|(mode, (name, about))| vec![name.clone(), about.clone(), word(*mode)]).collect::<Vec<_>>());
                page::note("/polish on, /polish preview or /polish off changes it. /polish plain rewrites the last answer in plain words.");
                let mode = |mode: &PolishMode, (name, about): &(String, String)| json!({"mode": mode.name(), "name": name, "about": about, "current": *mode == current, "actions": [page::action("Use", format!("/polish {}", mode.name()))]});
                page::data("polish", json!({"mode": current.name(), "modes": modes.iter().zip(&rows).map(|(m, r)| mode(m, r)).collect::<Vec<_>>(), "actions": [page::action("Last answer in plain words", "/polish plain")]}));
                return Ok(());
            }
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
        PolishMode::On if live::on() => "",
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
    agent.state.review.pause().await;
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
            if live::on() {
                page::prose(&polished, true);
                page::data("plain", json!({"text": polished}));
                return Ok(());
            }
            for line in theme::wrap_plain(&polished, out_width().saturating_sub(4)) {
                write_out(&format!("{}{line}\n", theme::INDENT));
            }
        }
        PolishOutcome::Unchanged => out_note("The last answer is already plain", color),
        PolishOutcome::Failed(reason) | PolishOutcome::Refused(reason) => out_err(&format!("Could not rewrite the last answer: {reason}"), color),
        PolishOutcome::Skipped(_) => out_note("No answer yet to rewrite", color),
    }
    Ok(())
}
