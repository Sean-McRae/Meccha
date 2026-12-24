//! Voice in the idle prompt, and `/voice`.
//!
//! The line editor cannot redraw by itself, so while someone speaks the
//! prompt is a live region with the same rows in the same places: the text
//! is wrapped by the terminal, as the line editor's is, and nothing moves
//! when the words land and the editor takes over again.

use super::*;
use crate::dictate::words::{self, Shown};
use crate::dictate::{self, Dictation, Fed};
use crate::input::{Key, KeyReader, LineEditor};
use crate::voice::{DownloadEvent, Microphone, ModelOffer, Readiness};
use std::ops::Range;

/// What the prompt holds once a dictation is over.
pub(crate) struct Spoken {
    pub text: String,
    pub cursor: usize,
    /// A key pressed meanwhile that asks for more than editing.
    pub action: Option<ComposerAction>,
    /// Send it now (the person chose that).
    pub send: bool,
    /// Keeps keys unseen until the line editor reads again.
    pub _quiet: crate::input::QuietTypeahead,
}

/// Speak into the idle prompt: a new dictation, or one that a turn handed
/// over. The cursor is on the spacer row above the prompt; the last frame
/// stays there until the next output.
pub(crate) fn talk(shared: &Shared, mut slot: Option<Dictation>, mut editor: LineEditor, pressed: bool) -> Spoken {
    let quiet = crate::input::quiet_typeahead();
    let cwd = std::env::current_dir().unwrap_or_default();
    let mut ended = dictate::Ended::default();
    if let Some(mut reader) = KeyReader::open() {
        if slot.is_none() {
            dictate::begin(&mut slot, &editor, pressed);
        }
        while slot.is_some() {
            draw(shared, slot.as_ref(), &editor);
            let fed = match reader.read(dictate::FRAME) {
                Ok(Some(Key::BackTab)) => {
                    let mut state = shared.state.lock().unwrap();
                    state.mode = next_mode(state.mode, state.bypass_allowed);
                    Fed::Used
                }
                Ok(Some(key)) => dictate::feed(&mut slot, &key, &mut editor),
                Ok(None) => Fed::Used,
                Err(()) => {
                    if let Some(voice) = slot.take() {
                        words::insert(&mut editor, &voice.words_so_far());
                    }
                    break;
                }
            };
            let done = match fed {
                Fed::Ended(done) => Some(done),
                _ => dictate::tick(&mut slot, &mut editor),
            };
            if let Some(done) = done {
                ended = done;
                break;
            }
        }
        let before = editor.text.clone();
        let mut action = None;
        for key in ended.keys {
            match action_for(&key) {
                Some(asked) => action = action.or(Some(asked)),
                None if key == Key::Tab => editor.next_doubt(),
                None => {
                    if !crate::input::composer_edit(&mut editor, &key, &cwd) {
                        let _ = editor.apply(&key);
                    }
                }
            }
        }
        dictate::note_follows(&before, &editor.text);
        draw(shared, None, &editor);
        crate::input::release_live_region();
        shared.state.lock().unwrap().doubts = editor.doubts.clone();
        return Spoken { cursor: editor.cursor, text: editor.text, action, send: ended.send, _quiet: quiet };
    }
    Spoken { cursor: editor.cursor, text: editor.text, action: None, send: false, _quiet: quiet }
}

/// [`talk`], with the text the prompt was going to open with.
pub(crate) fn speak(shared: &Shared, handed_over: Option<(Dictation, LineEditor)>, pending: Option<(String, usize)>, pressed: bool) -> Spoken {
    let (voice, mut draft) = match handed_over {
        Some((voice, draft)) => (Some(voice), draft),
        None => (None, LineEditor::multiline()),
    };
    if let Some((text, cursor)) = pending {
        // Unsent text a turn gave back goes before its draft.
        let (joined, cursor) = if draft.text.is_empty() {
            (text, cursor)
        } else {
            let joined = format!("{text}\n{}", draft.text);
            let at = joined.len() - draft.text.len() + draft.cursor;
            (joined, at)
        };
        draft.set(joined);
        draft.cursor = cursor.min(draft.text.len());
    }
    draft.doubts.merge(&shared.state.lock().unwrap().doubts, &draft.text);
    talk(shared, voice, draft, pressed)
}

/// Let someone still speaking finish before the screen goes to something
/// that would not show the open microphone.
pub(crate) fn finish_speaking(shared: &Shared, pending: &mut Option<(String, usize)>) {
    if let Some(running) = crate::input::take_dictation() {
        let said = speak(shared, Some(running), pending.take(), false);
        *pending = (!said.text.trim().is_empty()).then_some((said.text, said.cursor));
    }
}

fn action_for(key: &Key) -> Option<ComposerAction> {
    match key {
        Key::Ctrl('l') => Some(ComposerAction::ClearScreen),
        Key::Ctrl('o') => Some(ComposerAction::Transcript),
        Key::Ctrl('z') => Some(ComposerAction::Suspend),
        Key::Ctrl('g') if crate::attention::oldest().is_some() => Some(ComposerAction::Attention),
        _ => None,
    }
}

fn draw(shared: &Shared, voice: Option<&Dictation>, editor: &LineEditor) {
    let (cols, height, color) = (real_cols(), crate::input::terminal_height(), shared.color);
    let mut state = shared.state.lock().unwrap();
    state.width = composer_width();
    let width = state.width;
    let shown = voice.map(|v| v.shown(editor)).unwrap_or_else(|| Shown::of(editor));
    let mode = |compact| mode_indicator(state.mode, compact).map(|(text, hex)| theme::paint_hex(hex, &text, color));
    let status = match voice {
        Some(voice) => voice.rows(width, mode(true).as_deref(), color),
        None => dictate::status::after_rows(&editor.text, &editor.doubts, mode(false).as_deref(), width, color)
            .unwrap_or_else(|| vec![footer(&state, &editor.text, color)]),
    };
    let open = voice.is_some_and(|v| v.open());
    let room = height.saturating_sub(5 + status.len()).max(1);
    let rows = rows_of(&shown.text, cols).len().min(room);
    let frame = Frame {
        shown: &shown,
        least_rows: voice.map_or(rows, |v| v.steady_rows(rows, cols)).min(room),
        placeholder: if open { "" } else { &state.placeholder },
        status: &status,
        open,
    };
    let (lines, wrapped) = frame.lines(cols, width, room, color);
    let below = lines[2..].iter().map(|line| layout_rows(line, cols)).sum::<usize>().saturating_sub(1);
    state.drawn_below = state.drawn_below.max(below);
    drop(state);
    crate::input::set_wrapped_region(lines, wrapped);
}

/// The prompt as the live region draws it.
struct Frame<'a> {
    shown: &'a Shown,
    least_rows: usize,
    placeholder: &'a str,
    status: &'a [String],
    open: bool,
}

/// Where each screen row of the prompt's text begins, in bytes, as the line
/// editor lays it out: the chevron takes the first two columns, and a text
/// that fills its last row leaves the cursor on the next one.
fn rows_of(text: &str, cols: usize) -> Vec<usize> {
    let mut starts = vec![0];
    let mut col = theme::str_width(RAW_PROMPT);
    for (at, ch) in text.char_indices() {
        if ch == '\n' {
            starts.push(at + 1);
            col = 0;
            continue;
        }
        let w = if ch == '\t' { TAB_STOP - (col % TAB_STOP) } else { theme::char_width(ch) };
        col += w;
        if col > cols {
            starts.push(at);
            col = w;
        }
    }
    if col >= cols {
        starts.push(text.len());
    }
    starts
}

impl Frame<'_> {
    /// The region's lines and which of them the terminal wraps. At most
    /// `room` rows of text: the ones around the cursor.
    fn lines(&self, cols: usize, width: usize, room: usize, color: bool) -> (Vec<String>, Range<usize>) {
        let tint = if self.open { theme::MODE_VOICE } else { theme::SUBTLE };
        let mut lines = vec![String::new(), rule(width, tint, color)];
        let text = self.shown.text.as_str();
        let chevron = theme::paint_bold(theme::BRAND, theme::glyph::POINTER, color);
        let starts = rows_of(text, cols);
        let (from, to) = if starts.len() > room {
            let row = starts.iter().rposition(|at| *at <= self.shown.cursor).unwrap_or(0);
            let first = (row + 1).saturating_sub(room);
            let cut = |at: usize| text[..at].strip_suffix('\n').map_or(at, str::len);
            (starts[first], starts.get(first + room).map_or(text.len(), |at| cut(*at)))
        } else {
            (0, text.len())
        };
        let mut at = from;
        let mut rows = 0;
        for piece in text[from..to].split('\n') {
            let mut line = if at == 0 { format!("{chevron} ") } else { String::new() };
            line.push_str(&self.paint(at, at + piece.len(), color));
            if text.is_empty() && !self.placeholder.is_empty() {
                line = format!("{chevron} {}", theme::paint_hex(theme::MUTED, &theme::truncate_visible(self.placeholder, width.saturating_sub(3)), color));
            }
            rows += layout_rows(&line, cols);
            lines.push(line);
            at += piece.len() + 1;
        }
        let wrapped = 2..lines.len();
        for _ in rows..self.least_rows {
            lines.push(String::new());
        }
        lines.push(rule(width, tint, color));
        lines.extend(self.status.iter().map(|row| theme::truncate_visible(row, width)));
        (lines, wrapped)
    }

    /// Bytes `from..to` of the text, with the cursor's cell if it is there.
    fn paint(&self, from: usize, to: usize, color: bool) -> String {
        let Shown { text, cursor, marks } = self.shown;
        let plain = |text: &str| if color { highlight_mentions(text) } else { text.to_string() };
        let paint = |from: usize, to: usize| words::paint(&text[from..to], from, marks, color, &plain);
        if !(from..=to).contains(cursor) {
            return paint(from, to);
        }
        let under = text[*cursor..to].chars().next();
        let after = cursor + under.map_or(0, char::len_utf8);
        format!("{}\x1b[7m{}\x1b[27m{}", paint(from, *cursor), under.unwrap_or(' '), paint(after, to))
    }
}

// ── What the engine should know about this project ──────────────────────────

/// Gather the names the person may say, in the background.
pub(crate) fn refresh_vocabulary(agent: &Agent, files: &[String]) {
    /// Messages looked through, newest first.
    const MESSAGES: usize = 40;
    let mut names: Vec<String> = Vec::new();
    names.extend(git_branch(&agent.runtime.cwd));
    names.extend(agent.runtime.agents.keys().cloned());
    names.extend(agent.runtime.loaded.skills.keys().cloned());
    names.extend(all_slash_entries(agent).iter().map(|entry| entry.command_plain().to_string()));
    dictate::vocabulary::refresh(dictate::vocabulary::Sources {
        cwd: agent.runtime.cwd.clone(),
        files: files.to_vec(),
        talk: agent.messages.iter().rev().take(MESSAGES).map(|m| m.text()).collect(),
        names,
    });
}

// ── /voice ──────────────────────────────────────────────────────────────────

pub(crate) const SUBCOMMANDS: &[(&str, &str)] = &[
    ("settings", "Microphone, language, and what happens when you finish"),
    ("off", "Turn voice off; ctrl+t does nothing again"),
];

/// `/voice` was asked for and can start: the prompt opens listening.
static TALK_NEXT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub(crate) fn take_talk_request() -> bool {
    TALK_NEXT.swap(false, std::sync::atomic::Ordering::SeqCst)
}

/// `/voice` needs no setup: it can start without leaving a line behind.
pub(crate) fn starts_at_once(line: &str) -> bool {
    line == "/voice" && dictate::settings().on && dictate::engine().readiness() == Readiness::Ready
}

/// `/voice [settings|off]`.
pub(crate) async fn voice_command(args: &str, color: bool) -> Result<()> {
    match args.trim() {
        "" => start(color).await,
        "settings" | "config" => settings_menu(color).await,
        "off" => {
            dictate::save("on", json!(false))?;
            out_ok_hint("Voice is off", "/voice to turn it back on", color);
            Ok(())
        }
        "on" => start(color).await,
        _ => {
            out_usage(&subcommand_usage("/voice", SUBCOMMANDS), color);
            Ok(())
        }
    }
}

async fn start(color: bool) -> Result<()> {
    if !picker_available() {
        out_note("Voice needs an interactive terminal", color);
        return Ok(());
    }
    match dictate::engine().readiness() {
        Readiness::Unavailable(error) => {
            out_err_hint(&error.message, &error.fix, color);
            return Ok(());
        }
        Readiness::Ready => {
            dictate::save("on", json!(true))?;
            TALK_NEXT.store(true, std::sync::atomic::Ordering::SeqCst);
            return Ok(());
        }
        Readiness::NeedsModel(offer) => {
            if !offered(&offer, color) {
                out_note("Nothing was downloaded · /voice when you want it", color);
                return Ok(());
            }
        }
    }
    if download(color).await {
        dictate::downloaded();
        dictate::save("on", json!(true))?;
        dictate::engine().warm_up();
        out_ok_hint("Voice is ready", "ctrl+t to talk, ctrl+t to finish · /voice settings", color);
    }
    Ok(())
}

fn megabytes(bytes: u64) -> String {
    let mb = bytes as f64 / 1_000_000.0;
    if mb >= 1000.0 {
        format!("{:.1} GB", mb / 1000.0)
    } else {
        format!("{} MB", mb.ceil() as u64)
    }
}

/// Say what voice needs, and ask before anything is fetched.
fn offered(offer: &ModelOffer, color: bool) -> bool {
    let Some(mut dialog) = crate::select::Dialog::open(color) else { return false };
    let left = megabytes(offer.bytes.saturating_sub(offer.done));
    let yes = if offer.done > 0 { format!("Yes, download the remaining {left}") } else { format!("Yes, download {left}") };
    let mut spec = crate::select::SelectSpec::new(vec![crate::select::Choice::new(yes), crate::select::Choice::new("Not now")], color);
    spec.title = Some("Voice".to_string());
    spec.question = Some("Download the speech model?".to_string());
    spec.hints = vec![("↑↓", "to navigate"), ("enter", "to select"), ("esc", "to cancel")];
    spec.opened_by_key = true;
    spec.body = Some(Box::new(|width| {
        let mut rows = theme::wrap_plain("Speak instead of typing. Speech is recognized on this machine and no sound leaves it; the words go into your prompt for you to review.", width);
        rows.push(String::new());
        let facts = [
            ("Model", offer.name.clone()),
            ("By", offer.credit.clone()),
            ("Size", megabytes(offer.bytes)),
            ("From", offer.host.clone()),
            ("Kept in", theme::fit_path(&theme::short_path(&offer.folder), width.saturating_sub(9).max(10))),
        ];
        for (label, value) in facts {
            for (n, part) in theme::wrap_plain(&value, width.saturating_sub(9).max(10)).into_iter().enumerate() {
                let label = if n == 0 { label } else { "" };
                rows.push(format!("{}{}", theme::paint_hex(theme::MUTED, &format!("{label:<9}"), color), theme::paint_hex(theme::TEXT, &part, color)));
            }
        }
        rows
    }));
    matches!(dialog.select(&spec), crate::select::SelectOutcome::Chosen { index: 0, .. })
}

/// `  ⠋ Downloading the speech model ━━━━━───── 42% · 62 of 148 MB · esc to pause`
fn download_row(done: u64, total: u64, width: usize, color: bool) -> String {
    const BAR: usize = 20;
    let part = if total == 0 { 0.0 } else { (done as f64 / total as f64).min(1.0) };
    let full = (part * BAR as f64).round() as usize;
    let bar = format!("{}{}", theme::paint_hex(theme::BRAND, &"━".repeat(full), color), theme::paint_hex(theme::SUBTLE, &"─".repeat(BAR - full), color));
    let head = theme::paint_hex(theme::TEXT, "Downloading", color);
    let percent = format!("{:>3}%", (part * 100.0).floor() as u64);
    let amount = theme::paint_hex(theme::MUTED, &format!("{} of {}", megabytes(done).trim_end_matches(" MB").trim_end_matches(" GB"), megabytes(total)), color);
    let esc = theme::key_hints(&[("esc", "to pause")], color);
    let sep = theme::paint_hex(theme::MUTED, " · ", color);
    let rows = [
        format!("  {head} {bar} {percent}{sep}{amount}{sep}{esc}"),
        format!("  {head} {percent}{sep}{amount}{sep}{esc}"),
        format!("  {head} {percent}{sep}{esc}"),
    ];
    rows.iter().find(|row| theme::visible_width(row) <= width).unwrap_or(&rows[2]).clone()
}

/// Fetch the model with a progress row. True when it is ready to use.
async fn download(color: bool) -> bool {
    let input = crate::input::TurnInput::start(false);
    let session = input.as_ref().map(|input| input.session());
    let mut download = dictate::engine().download();
    let show = |row: String| {
        if crate::input::set_bottom_line(Some(row)) {
            crate::input::draw_bottom_line();
        }
    };
    let mut got = (0u64, 0u64);
    let end = {
        let stopped = async {
            match &session {
                Some(session) => session.wait_interrupt().await,
                None => std::future::pending::<()>().await,
            }
        };
        tokio::pin!(stopped);
        loop {
            tokio::select! {
                event = download.next() => match event {
                    Some(DownloadEvent::Progress { done, total }) => {
                        got = (done, total);
                        show(download_row(done, total, out_width(), color));
                    }
                    Some(DownloadEvent::Checking) => show(format!("  {}", theme::paint_hex(theme::TEXT, "Checking the download…", color))),
                    Some(DownloadEvent::Done) => break Ok(true),
                    Some(DownloadEvent::Failed(error)) => break Err(error),
                    None => break Ok(false),
                },
                _ = &mut stopped => break Ok(false),
            }
        }
    };
    drop(download);
    crate::input::clear_bottom_line();
    drop(input);
    match end {
        Ok(true) => return true,
        Ok(false) => out_note(&format!("Stopped at {} of {} · /voice goes on from there", megabytes(got.0), megabytes(got.1)), color),
        Err(error) => out_err_hint(&error.message, &error.fix, color),
    }
    false
}

// ── Settings ────────────────────────────────────────────────────────────────

/// Languages by the names people look for; any other goes in by its code.
const LANGUAGES: &[(&str, &str)] = &[
    ("ar", "Arabic"), ("bg", "Bulgarian"), ("ca", "Catalan"), ("cs", "Czech"), ("da", "Danish"), ("de", "German"),
    ("el", "Greek"), ("en", "English"), ("es", "Spanish"), ("et", "Estonian"), ("fa", "Persian"), ("fi", "Finnish"),
    ("fr", "French"), ("he", "Hebrew"), ("hi", "Hindi"), ("hr", "Croatian"), ("hu", "Hungarian"), ("id", "Indonesian"),
    ("it", "Italian"), ("ja", "Japanese"), ("ko", "Korean"), ("lt", "Lithuanian"), ("lv", "Latvian"), ("ms", "Malay"),
    ("nl", "Dutch"), ("no", "Norwegian"), ("pl", "Polish"), ("pt", "Portuguese"), ("ro", "Romanian"), ("ru", "Russian"),
    ("sk", "Slovak"), ("sl", "Slovenian"), ("sr", "Serbian"), ("sv", "Swedish"), ("ta", "Tamil"), ("th", "Thai"),
    ("tr", "Turkish"), ("uk", "Ukrainian"), ("ur", "Urdu"), ("vi", "Vietnamese"), ("zh", "Chinese"),
];

fn language_name(code: &str) -> String {
    LANGUAGES.iter().find(|(c, _)| *c == code).map(|(_, name)| name.to_string()).unwrap_or_else(|| code.to_string())
}

/// `German`, `german`, `de`, `de_DE.UTF-8` → `de`.
fn language_code(text: &str) -> Option<String> {
    let text = text.trim().to_lowercase();
    if let Some((code, _)) = LANGUAGES.iter().find(|(_, name)| name.to_lowercase() == text) {
        return Some(code.to_string());
    }
    let code = text.split(['_', '-', '.', '@']).next().unwrap_or("");
    ((2..=3).contains(&code.len()) && code.chars().all(|c| c.is_ascii_lowercase())).then(|| code.to_string())
}

/// The system's own language, from the locale.
fn system_language() -> Option<String> {
    ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .find_map(|name| std::env::var(name).ok().filter(|v| !v.is_empty()))
        .and_then(|locale| language_code(&locale))
}

fn microphone_line(chosen: Option<&str>, found: &[Microphone]) -> String {
    match chosen {
        None => match found.iter().find(|m| m.is_default) {
            Some(mic) => format!("System default · {}", mic.name),
            None => "System default".to_string(),
        },
        Some(id) => match found.iter().find(|m| m.id == id) {
            Some(mic) => mic.name.clone(),
            None => "Not connected · the system default is used".to_string(),
        },
    }
}

/// One line for `/config`.
pub(crate) fn voice_setting_line() -> String {
    let settings = dictate::settings();
    if settings.on { format!("on · {}", settings.language.as_deref().map(language_name).unwrap_or_else(|| "any language".into())) } else { "off".to_string() }
}

async fn settings_menu(color: bool) -> Result<()> {
    let engine = dictate::engine();
    if let Readiness::Unavailable(error) = engine.readiness() {
        out_err_hint(&error.message, &error.fix, color);
        return Ok(());
    }
    let mut at = 0;
    loop {
        let settings = dictate::settings();
        let found = engine.microphones().await.unwrap_or_default();
        let rows: Vec<(String, String)> = [
            ("Microphone", microphone_line(settings.microphone.as_deref(), &found)),
            ("Language", settings.language.as_deref().map(language_name).unwrap_or_else(|| "Detect automatically".into())),
            ("When you finish", if settings.send { "Send it" } else { "Leave it in the prompt to review" }.to_string()),
            ("Waveform", if settings.animation { "Moving" } else { "Off" }.to_string()),
        ]
        .into_iter()
        .map(|(label, value)| (label.to_string(), value))
        .collect();
        if !picker_available() {
            out_heading("Voice", color);
            out_kv(&rows.iter().map(|(label, value)| (label.as_str(), value.clone())).collect::<Vec<_>>(), color);
            return Ok(());
        }
        let Some(mut dialog) = crate::select::Dialog::open(color) else { return Ok(()) };
        let choices = rows.iter().map(|(label, value)| crate::select::Choice::new(label.as_str()).describe(value.as_str())).collect();
        let mut spec = crate::select::SelectSpec::new(choices, color);
        spec.title = Some("Voice".to_string());
        spec.question = Some("Which setting?".to_string());
        spec.initial = at;
        spec.opened_by_key = true;
        spec.hints = vec![("↑↓", "to navigate"), ("enter", "to change"), ("esc", "to close")];
        let crate::select::SelectOutcome::Chosen { index, .. } = dialog.select(&spec) else { return Ok(()) };
        drop(dialog);
        at = index;
        match index {
            0 => choose_microphone(color).await?,
            1 => choose_language(color)?,
            2 => {
                let rows = [
                    ("Leave it in the prompt".to_string(), "You review it and press enter".to_string()),
                    ("Send it".to_string(), "Except when a word is in doubt, and never a command".to_string()),
                ];
                if let Picked::Chosen(index) = pick_with("Voice", Some("When you finish speaking"), &rows, Some(usize::from(settings.send)), color) {
                    dictate::save("send", json!(index == 1))?;
                }
            }
            _ => dictate::save("animation", json!(!settings.animation))?,
        }
    }
}

async fn choose_microphone(color: bool) -> Result<()> {
    let found = match dictate::engine().microphones().await {
        Ok(found) => found,
        Err(error) => {
            out_err_hint(&error.message, &error.fix, color);
            return Ok(());
        }
    };
    let chosen = dictate::settings().microphone;
    let mut rows = vec![("System default".to_string(), "Follows the system's sound settings".to_string())];
    for mic in &found {
        rows.push((mic.name.clone(), if mic.muted { "Muted in the system's sound settings".to_string() } else { String::new() }));
    }
    let current = match &chosen {
        None => Some(0),
        Some(id) => found.iter().position(|m| m.id == *id).map(|n| n + 1),
    };
    if let Picked::Chosen(index) = pick_with("Voice", Some("Which microphone?"), &rows, current, color) {
        dictate::save("microphone", index.checked_sub(1).map_or(serde_json::Value::Null, |n| json!(found[n].id)))?;
    }
    Ok(())
}

fn choose_language(color: bool) -> Result<()> {
    use crate::select::{Choice, SelectOutcome, SelectSpec};
    let chosen = dictate::settings().language;
    let system = system_language();
    let mut known: Vec<Option<String>> = vec![None];
    known.extend(system.iter().cloned().map(Some));
    if chosen.is_some() && !known.contains(&chosen) {
        known.push(chosen.clone());
    }
    let mut choices: Vec<Choice> = known
        .iter()
        .map(|code| {
            let label = code.as_deref().map(language_name).unwrap_or_else(|| "Detect automatically".into());
            let label = if *code == chosen { format!("{label} {}", theme::glyph::CHECK) } else { label };
            Choice::new(label).describe(match code {
                None => "For people who switch between languages",
                _ => "Surer than detecting it, when you always speak it",
            })
        })
        .collect();
    choices.push(Choice::new("Another language").editable("Its name or code, e.g. German or de"));
    let mut question = "Which language do you speak?".to_string();
    let mut at = known.iter().position(|code| *code == chosen).unwrap_or(0);
    loop {
        let Some(mut dialog) = crate::select::Dialog::open(color) else { return Ok(()) };
        let mut spec = SelectSpec::new(choices.clone(), color);
        spec.title = Some("Voice".to_string());
        spec.question = Some(question.clone());
        spec.initial = at;
        spec.opened_by_key = true;
        spec.hints = vec![("↑↓", "to navigate"), ("enter", "to select"), ("esc", "to cancel")];
        let SelectOutcome::Chosen { index, text } = dialog.select(&spec) else { return Ok(()) };
        let code = match known.get(index) {
            Some(code) => code.clone(),
            None => match language_code(&text) {
                Some(code) => Some(code),
                None => {
                    at = index;
                    question = format!("\"{}\" is not a language I know. Try its code, e.g. de", text.trim());
                    continue;
                }
            },
        };
        return dictate::save("language", code.map_or(serde_json::Value::Null, |c| json!(c)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dictate::words::Look;

    fn frame(text: &str, cursor: usize, cols: usize, room: usize) -> Vec<String> {
        let shown = Shown { text: text.into(), cursor, marks: vec![(0..0, Look::Changing)] };
        let status = vec!["  status".to_string()];
        let frame = Frame { shown: &shown, least_rows: 1, placeholder: "Try it", status: &status, open: false };
        frame.lines(cols, cols - 1, room, false).0.iter().map(|l| strip_ansi(l)).collect()
    }

    #[test]
    fn the_prompt_keeps_the_line_editors_rows() {
        let rule = "─".repeat(19);
        assert_eq!(frame("", 0, 20, 10), ["", &rule, "❯ Try it", &rule, "  status"]);
        assert_eq!(frame("one\ntwo", 7, 20, 10), ["", &rule, "❯ one", "two ", &rule, "  status"]);
        // 18 characters fill the first row; the cursor's cell opens the next.
        let full = "a".repeat(18);
        let lines = frame(&full, 18, 20, 10);
        assert_eq!(layout_rows(&lines[2], 20), 2);
        assert_eq!(layout_rows(&lines[2], 20), layout_end_row(&format!("{RAW_PROMPT}{full}"), 20) + 1);
    }

    #[test]
    fn a_text_taller_than_the_screen_shows_the_rows_around_the_cursor() {
        let text = (0..12).map(|n| format!("row {n}")).collect::<Vec<_>>().join("\n");
        let lines = frame(&text, text.len(), 20, 3);
        assert_eq!(&lines[2..5], ["row 9", "row 10", "row 11 "]);
        let lines = frame(&text, 0, 20, 3);
        assert_eq!(&lines[2..5], ["❯ row 0", "row 1", "row 2"]);
        let long = "word ".repeat(40);
        let lines = frame(&long, long.len(), 20, 4);
        assert_eq!(lines[2..lines.len() - 2].iter().map(|l| layout_rows(l, 20)).sum::<usize>(), 4, "{lines:?}");
    }

    #[test]
    fn languages_are_found_by_name_code_and_locale() {
        assert_eq!(language_code("German").as_deref(), Some("de"));
        assert_eq!(language_code("de_DE.UTF-8").as_deref(), Some("de"));
        assert_eq!(language_code("yo").as_deref(), Some("yo"));
        assert_eq!(language_code("C.UTF-8"), None);
        assert_eq!(language_code("the usual"), None);
    }

    #[test]
    fn the_download_row_fits_and_counts() {
        for width in [40, 60, 100] {
            let row = download_row(62_000_000, 148_000_000, width, false);
            assert!(theme::visible_width(&row) <= width, "{row}");
            assert!(row.contains("41%") && row.contains("esc"), "{row}");
        }
        assert_eq!(megabytes(1_620_000_000), "1.6 GB");
    }
}
