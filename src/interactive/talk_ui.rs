//! `/talk`: voice mode in the terminal. The person speaks and hears, and the
//! prompt stays as it is: they can type at any moment. A row over it says
//! that the microphone is open, what is heard and what Meccha does, for as
//! long as it lasts ([`crate::voice_mode`] holds the talk itself).

use super::*;
use crate::composer::{self, Asked};
use crate::dictate;
use crate::input::Key;
use crate::voice::Readiness;
use crate::voice_mode::{self, Do, Hands, Port};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

pub(crate) const SUBCOMMANDS: &[(&str, &str)] = &[("key", "Listen only after ctrl+t, until ctrl+t again")];

/// What the row says.
#[derive(Default)]
struct Seen {
    state: String,
    /// What is heard right now, or what is being said.
    live: String,
    own: String,
    /// The last few levels, oldest first.
    levels: Vec<f64>,
    notice: String,
    /// Why nothing that is heard counts now.
    deaf: String,
    /// This computer plays something: it does not listen.
    plays: bool,
    key: bool,
    /// The key is held, or was pressed and not yet again.
    since: Option<Instant>,
    /// Why it ended, until the next key.
    over: Option<String>,
    /// The question that is open, and its answer by voice.
    ask: Option<(String, Option<Value>)>,
}

static SEEN: Mutex<Option<Seen>> = Mutex::new(None);

fn seen() -> MutexGuard<'static, Option<Seen>> {
    SEEN.lock().unwrap_or_else(|p| p.into_inner())
}

/// Changes what is seen, and draws it when that made a difference.
fn change(f: impl FnOnce(&mut Seen) -> bool) {
    // The prompt reads it while it draws: free by then.
    let differs = seen().as_mut().is_some_and(f);
    if differs {
        composer::redraw();
    }
}

/// The terminal's way into the session.
struct Terminal;

impl Port for Terminal {
    fn tell(&self, event: Value) {
        let text = |key: &str| event[key].as_str().unwrap_or("").to_string();
        match event["type"].as_str().unwrap_or("") {
            "state" => change(|seen| {
                seen.state = text("state");
                true
            }),
            "text" => change(|seen| {
                seen.live = text("text");
                true
            }),
            "said" => change(|seen| {
                (seen.live, seen.own, seen.notice, seen.deaf) = Default::default();
                true
            }),
            "speaks" => change(|seen| {
                seen.own = text("text");
                true
            }),
            "spoken" => change(|seen| {
                seen.own.clear();
                true
            }),
            "deaf" => change(|seen| {
                seen.plays = event["why"] == "plays";
                seen.deaf = match event["why"].as_str() {
                    Some("speaks") => text("message").replace(" Click or press Esc to interrupt.", ""),
                    _ => text("message"),
                };
                true
            }),
            "levels" => {
                let new: Vec<f64> = event["levels"].as_array().into_iter().flatten().filter_map(Value::as_f64).collect();
                change(|seen| {
                    let before = bars(&seen.levels);
                    // One bar for what came since the last time.
                    seen.levels.push(new.iter().copied().fold(0.0, f64::max));
                    let most = seen.levels.len().saturating_sub(BARS);
                    seen.levels.drain(..most);
                    bars(&seen.levels) != before
                });
            }
            "notice" => change(|seen| {
                seen.notice = text("message");
                true
            }),
            "ended" => end(None),
            "needs_model" => end(Some("Voice mode needs the speech model · /talk offers it".into())),
            "error" => {
                let lost = text("text");
                if !lost.trim().is_empty() {
                    crate::input::append_to_draft(lost.trim());
                }
                end(Some([text("message"), text("fix")].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ")));
            }
            _ => {}
        }
    }

    fn send(&self, _: &str, text: &str) {
        let words = as_message(text);
        // To the work that runs, else as the next thing the prompt gives.
        if !crate::input::steer(words) {
            composer::lock(&composer::session()).asks_for(Asked::Said(words.to_string()));
        }
    }

    fn interrupt(&self) {
        if let Some(session) = crate::input::active_session() {
            session.request_interrupt();
        }
    }

    fn works(&self) -> bool {
        crate::input::turn_running()
    }

    fn answer(&self, id: &str, line: Value) {
        if let Some((_, answer)) = seen().as_mut().and_then(|seen| seen.ask.as_mut()).filter(|(open, _)| open == id) {
            *answer = Some(line);
        }
    }
}

/// Spoken words are for the agent: they never become a command, a shell
/// line or a lesson, whatever the transcription begins them with.
fn as_message(text: &str) -> &str {
    text.trim().trim_start_matches(['/', '!', '#', '?']).trim_start()
}

fn end(over: Option<String>) {
    let mut now = seen();
    *now = over.map(|over| Seen { over: Some(over), ..Seen::default() });
    drop(now);
    composer::redraw();
}

fn begin(key: bool) {
    let hands = if key { Hands::Key } else { Hands::Free };
    *seen() = Some(Seen { state: "preparing".into(), key, ..Seen::default() });
    if !voice_mode::start(None, hands, Box::new(Terminal)) {
        *seen() = None;
    }
}

/// `/talk` that can be done at once, in the middle of a turn too: end it, or
/// begin it where nothing has to be fetched.
pub(crate) fn at_once(line: &str) -> bool {
    let key = match line {
        "/talk" => false,
        "/talk key" => true,
        _ => return false,
    };
    if voice_mode::on() {
        voice_mode::stop();
        return true;
    }
    let ready = !live::on() && picker_available() && dictate::engine().readiness() == Readiness::Ready && !voice_ui::asks_for_voice();
    if ready {
        begin(key);
    }
    ready
}

/// `/talk` where something is missing yet.
pub(crate) async fn talk_command(args: &str, color: bool) -> Result<()> {
    let key = match args.trim() {
        "" => false,
        "key" => true,
        _ => {
            out_usage(&subcommand_usage("/talk", SUBCOMMANDS), color);
            return Ok(());
        }
    };
    if live::on() {
        page::note("Voice mode begins with the button beside the microphone, or ctrl+shift+j.");
        return Ok(());
    }
    if !picker_available() {
        out_note("Voice mode needs an interactive terminal", color);
        return Ok(());
    }
    if voice_mode::on() {
        voice_mode::stop();
    } else if voice_ui::fetched(color).await {
        voice_ui::offer_voice(color).await;
        begin(key);
    }
    Ok(())
}

/// A key while the mode is on. True when it was for it.
pub(crate) fn key(key: &Key) -> bool {
    /// Held longer than this, letting go is the end.
    const TAP: Duration = Duration::from_millis(400);
    if !voice_mode::on() {
        // Why it ended has been read by now.
        let mut now = seen();
        if now.as_ref().is_some_and(|seen| seen.over.is_some()) {
            *now = None;
        }
        return false;
    }
    let what = {
        let mut now = seen();
        let Some(seen) = now.as_mut() else { return false };
        match key {
            Key::Ctrl(dictate::TALK) if seen.key => match seen.since.take() {
                Some(_) => Do::Release,
                None => {
                    seen.since = Some(Instant::now());
                    Do::Press
                }
            },
            Key::Release(dictate::TALK) if seen.key => {
                if seen.since.is_none_or(|since| since.elapsed() < TAP) {
                    return true;
                }
                seen.since = None;
                Do::Release
            }
            Key::Ctrl(dictate::TALK) if seen.state == "muted" => Do::Unmute,
            Key::Ctrl(dictate::TALK) => Do::Mute,
            // First silence; the next one is for the work.
            Key::Esc if !seen.own.is_empty() => Do::Hush,
            // Written words interrupt it as well, and go on their way.
            Key::Enter if !seen.own.is_empty() => {
                voice_mode::order(None, Do::Hush);
                return false;
            }
            _ => return false,
        }
    };
    voice_mode::order(None, what);
    true
}

const BARS: usize = 6;

fn bars(levels: &[f64]) -> String {
    const HEIGHTS: [char; 7] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇'];
    let bar = |level: &f64| HEIGHTS[((level.clamp(0.0, 1.0) * 6.0).round() as usize).min(6)];
    let missing = BARS.saturating_sub(levels.len());
    std::iter::repeat_n(HEIGHTS[0], missing).chain(levels.iter().map(bar)).collect()
}

/// The row over the prompt while the mode is on.
pub(crate) fn row(width: usize, color: bool) -> Option<String> {
    let now = seen();
    let seen = now.as_ref()?;
    if let Some(over) = &seen.over {
        return Some(theme::truncate_visible(&format!("  {}", theme::paint_hex(theme::WARNING, over, color)), width));
    }
    let state = match seen.state.as_str() {
        "preparing" => "One moment",
        "hearing" => "Listening to you",
        "thinking" => "Working",
        "speaking" => "Speaking",
        "muted" if seen.key => "Microphone off",
        "muted" => "Muted",
        "listening" if seen.plays => "Not listening",
        _ => "Listening",
    };
    let open = !matches!(seen.state.as_str(), "muted" | "preparing") && !seen.plays;
    let mark = theme::paint_hex(if open { theme::MODE_VOICE } else { theme::MUTED }, if open { "●" } else { "○" }, color);
    let level = if open { format!(" {}", theme::paint_hex(theme::MUTED, &bars(&seen.levels), color)) } else { String::new() };
    let keys: &[(&str, &str)] = match (seen.key, seen.state.as_str()) {
        (true, _) => &[("ctrl+t", "to talk"), ("/talk", "to end")],
        (_, "muted") => &[("ctrl+t", "to unmute"), ("/talk", "to end")],
        (_, "speaking") => &[("esc", "for silence"), ("/talk", "to end")],
        _ => &[("ctrl+t", "to mute"), ("/talk", "to end")],
    };
    let left = format!("  {mark}{level} {}", theme::paint_hex(theme::TEXT, state, color));
    let right = theme::key_hints(keys, color);
    let words = [&seen.live, &seen.deaf, &seen.notice, &seen.own].into_iter().find(|text| !text.trim().is_empty()).map(|text| text.split_whitespace().collect::<Vec<_>>().join(" ")).unwrap_or_default();
    let taken = theme::visible_width(&left) + theme::visible_width(&right) + 4;
    let (right, room) = match width.checked_sub(taken) {
        Some(room) if words.is_empty() || room >= 12 => (right, room),
        _ => (String::new(), width.saturating_sub(theme::visible_width(&left) + 2)),
    };
    // The newest words count: a long sentence is cut in front.
    let words = theme::paint_hex(theme::MUTED, &last_words(&words, room), color);
    Some(complete::footer_layout(&format!("{left}  {words}"), &right, width))
}

/// The end of a text in `room` columns, from a whole word on.
fn last_words(text: &str, room: usize) -> String {
    if theme::str_width(text) <= room {
        return text.to_string();
    }
    let mut kept: Vec<&str> = Vec::new();
    let mut wide = 1;
    for word in text.split(' ').rev() {
        wide += theme::str_width(word) + 1;
        if wide > room {
            break;
        }
        kept.push(word);
    }
    kept.reverse();
    if kept.is_empty() { String::new() } else { format!("… {}", kept.join(" ")) }
}

// ── Questions ───────────────────────────────────────────────────────────────

/// A dialog that is open, said aloud as well: its answer may come by voice.
pub(crate) struct Aloud(String);

impl Aloud {
    /// None when nobody listens.
    pub(crate) fn ask(mut event: Value) -> Option<Aloud> {
        static COUNT: AtomicU64 = AtomicU64::new(0);
        if live::on() || !voice_mode::on() {
            return None;
        }
        let id = format!("dialog-{}", COUNT.fetch_add(1, Ordering::SeqCst) + 1);
        event["id"] = json!(id);
        seen().as_mut()?.ask = Some((id.clone(), None));
        voice_mode::asked(&event);
        Some(Aloud(id))
    }

    /// What was said to it, once there is an answer.
    pub(crate) fn answer(&self) -> Option<Value> {
        seen().as_ref()?.ask.as_ref().filter(|(id, _)| *id == self.0)?.1.clone()
    }
}

impl Drop for Aloud {
    fn drop(&mut self) {
        if let Some(seen) = seen().as_mut() {
            seen.ask.take_if(|(id, _)| *id == self.0);
        }
        voice_mode::settled(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spoken_words_never_become_a_command() {
        assert_eq!(as_message(" /exit now"), "exit now");
        assert_eq!(as_message("!rm it"), "rm it");
        assert_eq!(as_message("# and ? this"), "and ? this");
    }

    #[test]
    fn the_row_fits_every_width_and_keeps_the_newest_words() {
        for (state, live) in [("listening", ""), ("hearing", "tell me what is in the third of the folders over there"), ("speaking", "")] {
            *seen() = Some(Seen { state: state.into(), live: live.into(), own: "The list has nine rows.".into(), levels: vec![0.2, 1.0], ..Seen::default() });
            for width in [20, 40, 60, 100, 160] {
                let row = row(width, false).unwrap();
                assert!(theme::visible_width(&row) <= width, "{width}: {row}");
            }
            assert!(row(160, false).unwrap().contains("/talk to end"));
        }
        *seen() = Some(Seen { state: "hearing".into(), live: "one two three four five six".into(), ..Seen::default() });
        assert_eq!(last_words("one two three four five six", 12), "… five six");
        *seen() = Some(Seen { state: "listening".into(), plays: true, deaf: "This computer is playing something.".into(), ..Seen::default() });
        let playing = row(160, false).unwrap();
        assert!(playing.contains("○ Not listening") && playing.contains("is playing something"), "{playing}");
        *seen() = None;
        assert_eq!(row(80, false), None);
    }
}
