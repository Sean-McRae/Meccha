//! `/voice`: turning speech on, its settings, and what the engine should
//! know about the project. The dictation itself is part of the prompt
//! ([`crate::composer`]).

use super::*;
use crate::dictate;
use crate::voice::settings::{Settings as Voice, SPEEDS, SYSTEM};
use crate::voice::talk::{mouth, natural};
use crate::voice::{DownloadEvent, Microphone, ModelOffer, Readiness};

// ── What the engine should know about this project ──────────────────────────

/// Gather the names the person may say, in the background.
pub(crate) fn refresh_vocabulary(agent: &Agent, files: &[String]) {
    /// Messages looked through, newest first.
    const MESSAGES: usize = 40;
    let mut names: Vec<String> = Vec::new();
    names.extend(git_branch(&agent.runtime.cwd));
    names.extend(agent.runtime.kinds().into_keys());
    names.extend(agent.runtime.now().skills.keys().cloned());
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
    ("set <setting> <value>", "Change one of them: microphone, language, voice, speed, send or waveform"),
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
        words if words.starts_with("set ") => set_voice(&words[4..], color).await,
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

/// The speech model is there: it was, or it is fetched after a question.
/// What keeps it away is said.
pub(crate) async fn fetched(color: bool) -> bool {
    match dictate::engine().readiness() {
        Readiness::Ready => return true,
        Readiness::Unavailable(error) => {
            out_err_hint(&error.message, &error.fix, color);
            return false;
        }
        Readiness::NeedsModel(offer) => {
            if !offered(&SPEECH, &offer, color) {
                out_note("Nothing was downloaded", color);
                return false;
            }
        }
    }
    let got = download(&SPEECH, dictate::engine().download(), color).await;
    if got {
        dictate::downloaded();
    }
    got
}

/// They want Meccha's own voice as far as is known, do not have it, and were
/// not asked yet.
pub(crate) fn asks_for_voice() -> bool {
    !dictate::settings().asked_voice && mouth::speaker(&Voice::load().unwrap_or_default()).is_some() && !natural::installed()
}

/// Meccha's own voice, offered once: without it this computer's voice speaks.
pub(crate) async fn offer_voice(color: bool) {
    if asks_for_voice() {
        let _ = dictate::save("asked_voice", json!(true));
        if !fetch_voice(color).await {
            out_note("This computer's own voice speaks · /voice settings has the other one", color);
        }
    }
}

async fn fetch_voice(color: bool) -> bool {
    natural::installed() || offered(&SPEAKING, &natural::offer(), color) && download(&SPEAKING, natural::download(), color).await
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
            if live::on() {
                return say_voice().await;
            }
            TALK_NEXT.store(true, std::sync::atomic::Ordering::SeqCst);
            return Ok(());
        }
        Readiness::NeedsModel(offer) => {
            if !offered(&SPEECH, &offer, color) {
                out_note("Nothing was downloaded · /voice when you want it", color);
                return Ok(());
            }
        }
    }
    if download(&SPEECH, dictate::engine().download(), color).await {
        dictate::downloaded();
        dictate::save("on", json!(true))?;
        dictate::engine().warm_up();
        out_ok_hint("Voice is ready", if live::on() { "/voice settings" } else { "ctrl+t to talk, ctrl+t to finish · /voice settings" }, color);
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

/// What can be fetched, in words.
struct Wanted {
    name: &'static str,
    question: &'static str,
    why: &'static str,
    again: &'static str,
}

const SPEECH: Wanted = Wanted {
    name: "the speech model",
    question: "Download the speech model?",
    why: "Speak instead of typing. Speech is recognized on this machine and no sound leaves it; the words go into your prompt for you to review.",
    again: "/voice goes on from there",
};

const SPEAKING: Wanted = Wanted {
    name: "the voice",
    question: "Download a voice that sounds like a person?",
    why: "Meccha speaks with it in English, on this machine and without the internet. Until then, and in every other language, this computer's own voice speaks. It takes about 300 MB of memory while it is in use.",
    again: "/voice settings goes on from there",
};

/// Say what is needed, and ask before anything is fetched.
fn offered(wanted: &'static Wanted, offer: &ModelOffer, color: bool) -> bool {
    let Some(mut dialog) = crate::select::Dialog::open(color) else { return false };
    let left = megabytes(offer.bytes.saturating_sub(offer.done));
    let yes = if offer.done > 0 { format!("Yes, download the remaining {left}") } else { format!("Yes, download {left}") };
    let mut spec = crate::select::SelectSpec::new(vec![crate::select::Choice::new(yes), crate::select::Choice::new("Not now").closes()], color);
    spec.title = Some("Voice".to_string());
    spec.question = Some(wanted.question.to_string());
    spec.hints = vec![("↑↓", "to navigate"), ("enter", "to select"), ("esc", "to cancel")];
    spec.opened_by_key = true;
    spec.body = Some(Box::new(|width| {
        let mut rows = theme::wrap_plain(wanted.why, width);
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

/// `Downloading the speech model   42% · 62 of 148 MB · 9s · esc to pause`
/// over a line that fills.
fn downloading(wanted: &Wanted, done: u64, total: u64, started: std::time::Instant) -> (Working, State) {
    let part = if total == 0 { 0.0 } else { (done as f32 / total as f32).min(1.0) };
    let amount = format!("{} of {}", megabytes(done).trim_end_matches(" MB").trim_end_matches(" GB"), megabytes(total));
    let facts = vec![format!("{}%", (part * 100.0).floor() as u64), amount];
    let working = Working { started, facts, ..Working::new(format!("Downloading {}", wanted.name), "esc to pause") };
    (working, State::Filled { since: started, from: 0.0, to: part, at: std::time::Instant::now() })
}

/// Fetch it with a progress row. True when it is ready to use.
async fn download(wanted: &Wanted, mut download: crate::voice::Download, color: bool) -> bool {
    let input = crate::input::TurnInput::start(true);
    let session = input.as_ref().map(|input| input.session());
    if live::on() {
        page::note(&format!("Downloading {}.", wanted.name));
    }
    let started = std::time::Instant::now();
    let show = |(working, state): (Working, State)| {
        if live::on() {
            return;
        }
        crate::composer::work(working, state);
        crate::input::draw_bottom_line();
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
                        live::dictation::downloading(done, total);
                        show(downloading(wanted, done, total, started));
                    }
                    Some(DownloadEvent::Checking) => show((Working { started, ..Working::new("Checking the download", "") }, State::Working { since: started })),
                    Some(DownloadEvent::Done) => break Ok(true),
                    Some(DownloadEvent::Failed(error)) => break Err(error),
                    None => break Ok(false),
                },
                _ = &mut stopped => break Ok(false),
            }
        }
    };
    drop(download);
    drop(input);
    match end {
        Ok(true) => return true,
        Ok(false) => out_note(&format!("Stopped at {} of {} · {}", megabytes(got.0), megabytes(got.1), wanted.again), color),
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

/// Windows has no LANG variable: ask the user's own regional settings.
#[cfg(windows)]
fn windows_language() -> Option<String> {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetUserDefaultLocaleName(name: *mut u16, size: i32) -> i32;
    }
    let mut buffer = [0u16; 85];
    // SAFETY: the buffer holds `buffer.len()` UTF-16 code units.
    let len = unsafe { GetUserDefaultLocaleName(buffer.as_mut_ptr(), buffer.len() as i32) };
    if len <= 1 {
        return None;
    }
    let locale = String::from_utf16_lossy(&buffer[..(len - 1) as usize]);
    language_code(&locale)
}

/// The system's own language, from the locale.
fn system_language() -> Option<String> {
    let from_env = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .find_map(|name| std::env::var(name).ok().filter(|v| !v.is_empty()))
        .and_then(|locale| language_code(&locale));
    #[cfg(windows)]
    if from_env.is_none() {
        return windows_language();
    }
    from_env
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

/// `/voice set <setting> <value>`: what the settings dialog changes.
async fn set_voice(words: &str, color: bool) -> Result<()> {
    let (setting, value) = words.trim().split_once(char::is_whitespace).map(|(s, v)| (s, v.trim())).unwrap_or((words.trim(), ""));
    let switch = match value {
        "on" => Some(true),
        "off" => Some(false),
        _ => None,
    };
    let done = match (setting, switch) {
        ("send", Some(on)) => dictate::save("send", json!(on))?,
        ("waveform", Some(on)) => dictate::save("animation", json!(on))?,
        ("voice", _) if value == SYSTEM => dictate::save("speaks_as", json!(SYSTEM))?,
        ("voice", _) if natural::speaker(value).is_some() => dictate::save("speaks_as", json!(natural::speaker(value).map(|v| v.name)))?,
        ("speed", _) if value.parse::<f32>().is_ok_and(|n| SPEEDS.contains(&n)) => dictate::save("speed", json!(value.parse::<f64>().ok()))?,
        ("language", _) if value == "auto" => dictate::save("language", Value::Null)?,
        ("language", _) if language_code(value).is_some() => dictate::save("language", json!(language_code(value)))?,
        ("microphone", _) if value == "default" => dictate::save("microphone", Value::Null)?,
        ("microphone", _) if !value.is_empty() => {
            let found = dictate::engine().microphones().await.unwrap_or_default();
            let Some(mic) = found.iter().find(|m| page::id(&[&m.id]) == value || m.name.eq_ignore_ascii_case(value)) else {
                out_err_hint(&format!("No microphone {value}"), "/voice settings lists them", color);
                return Ok(());
            };
            dictate::save("microphone", json!(mic.id))?
        }
        _ => {
            out_usage("/voice set microphone <name>|default · language <name>|auto · voice <name>|system · speed 0.5 to 3 · send on|off · waveform on|off", color);
            return Ok(());
        }
    };
    let () = done;
    out_ok(&format!("Voice: {setting} is {value}"), color);
    Ok(())
}

/// The settings of a live session.
async fn say_voice() -> Result<()> {
    let settings = dictate::settings();
    let speaks = Voice::load().unwrap_or_default();
    let found = dictate::engine().microphones().await.unwrap_or_default();
    let on = |on: bool| if on { "on" } else { "off" };
    let language = settings.language.as_deref().map(language_name).unwrap_or_else(|| "Detect automatically".into());
    page::heading("Voice", if settings.on { "On. Speech is recognized on this machine and no sound leaves it." } else { "Off. /voice turns it on." });
    page::facts(&[
        ("Microphone", microphone_line(settings.microphone.as_deref(), &found)),
        ("Language", language.clone()),
        ("When you finish", if settings.send { "Send it" } else { "Leave it in the prompt to review" }.to_string()),
        ("Waveform", if settings.animation { "Moving" } else { "Off" }.to_string()),
        ("Meccha speaks as", speaks_as(&speaks)),
        ("How fast", format!("{}×", speaks.speed.unwrap_or(1.0))),
    ]);
    page::note("/voice set microphone <name>, /voice set language <name>, /voice set voice <name>, /voice set speed 1.2, /voice set send on and /voice set waveform off change them.");
    let set = |label: &str, line: String| page::action(label, format!("/voice set {line}"));
    let current = mouth::speaker(&speaks).map(|v| v.name);
    let mut voices: Vec<Value> = natural::VOICES.iter().map(|v| json!({"name": v.name, "accent": v.accent, "current": current == Some(v.name), "actions": [set("Use", format!("voice {}", v.name))]})).collect();
    voices.push(json!({"name": "This computer's own voice", "current": current.is_none(), "actions": [set("Use", format!("voice {SYSTEM}"))]}));
    let mut microphones = vec![json!({"name": "System default", "current": settings.microphone.is_none(), "actions": [set("Use", "microphone default".into())]})];
    microphones.extend(found.iter().map(|m| json!({"name": m.name, "muted": m.muted, "current": settings.microphone.as_deref() == Some(m.id.as_str()), "actions": [set("Use", format!("microphone {}", page::id(&[&m.id])))]})));
    let mut languages = vec![json!({"name": "Detect automatically", "current": settings.language.is_none(), "actions": [set("Use", "language auto".into())]})];
    languages.extend(LANGUAGES.iter().map(|(code, name)| json!({"name": name, "code": code, "current": settings.language.as_deref() == Some(*code), "actions": [set("Use", format!("language {code}"))]})));
    page::data("voice", json!({
        "on": settings.on, "language": settings.language, "send": settings.send, "waveform": settings.animation,
        "microphones": microphones, "languages": languages, "voices": voices, "speed": speaks.speed.unwrap_or(1.0).to_string(),
        "actions": [
            if settings.on { page::action("Turn voice off", "/voice off") } else { page::action("Turn voice on", "/voice on") },
            set(if settings.send { "Leave it in the prompt" } else { "Send it when you finish" }, format!("send {}", on(!settings.send))),
            set(if settings.animation { "No waveform" } else { "Show the waveform" }, format!("waveform {}", on(!settings.animation))),
        ],
    }));
    Ok(())
}

/// Who speaks, and who does until that voice is there.
fn speaks_as(settings: &Voice) -> String {
    match mouth::speaker(settings) {
        None => "This computer's own voice".to_string(),
        Some(voice) if natural::installed() => format!("{} · English, {}", voice.name, voice.accent),
        Some(voice) => format!("This computer's own voice · {} is not downloaded", voice.name),
    }
}

/// Who speaks: with a voice of Meccha's that is not here yet, after a question.
async fn choose_voice(color: bool) -> Result<()> {
    let current = mouth::speaker(&Voice::load().unwrap_or_default()).map(|v| v.name);
    let mut rows: Vec<(String, String)> = natural::VOICES.iter().map(|v| (v.name.to_string(), format!("{}, {}", if v.woman { "woman" } else { "man" }, v.accent))).collect();
    rows.push(("This computer's own voice".to_string(), "Needs nothing, and speaks every other language in any case".to_string()));
    let at = natural::VOICES.iter().position(|v| Some(v.name) == current).unwrap_or(rows.len() - 1);
    let Picked::Chosen(index) = pick_with("Voice", Some("Who speaks English for Meccha? A voice of Meccha's own takes about 300 MB of memory while it is in use"), &rows, Some(at), color) else { return Ok(()) };
    let name = natural::VOICES.get(index).map_or(SYSTEM, |v| v.name);
    if name == SYSTEM || fetch_voice(color).await {
        dictate::save("speaks_as", json!(name))?;
        dictate::save("asked_voice", json!(true))?;
    }
    Ok(())
}

fn choose_speed(color: bool) -> Result<()> {
    const CHOICES: [f64; 7] = [0.8, 1.0, 1.1, 1.2, 1.4, 1.7, 2.0];
    let current = f64::from(Voice::load().unwrap_or_default().speed.unwrap_or(1.0));
    let rows: Vec<(String, String)> = CHOICES.iter().map(|n| (format!("{n}×"), String::new())).collect();
    let at = CHOICES.iter().position(|n| (n - current).abs() < 0.01);
    if let Picked::Chosen(index) = pick_with("Voice", Some("How fast does it speak?"), &rows, at, color) {
        dictate::save("speed", json!(CHOICES[index]))?;
    }
    Ok(())
}

async fn settings_menu(color: bool) -> Result<()> {
    let engine = dictate::engine();
    if let Readiness::Unavailable(error) = engine.readiness() {
        out_err_hint(&error.message, &error.fix, color);
        return Ok(());
    }
    if live::on() {
        return say_voice().await;
    }
    let mut at = 0;
    loop {
        let settings = dictate::settings();
        let speaks = Voice::load().unwrap_or_default();
        let found = engine.microphones().await.unwrap_or_default();
        let rows: Vec<(String, String)> = [
            ("Microphone", microphone_line(settings.microphone.as_deref(), &found)),
            ("Language", settings.language.as_deref().map(language_name).unwrap_or_else(|| "Detect automatically".into())),
            ("When you finish", if settings.send { "Send it" } else { "Leave it in the prompt to review" }.to_string()),
            ("Waveform", if settings.animation { "Moving" } else { "Off" }.to_string()),
            ("Meccha speaks as", speaks_as(&speaks)),
            ("How fast", format!("{}×", speaks.speed.unwrap_or(1.0))),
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
            3 => dictate::save("animation", json!(!settings.animation))?,
            4 => choose_voice(color).await?,
            _ => choose_speed(color)?,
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
        let started = std::time::Instant::now();
        let (working, state) = downloading(&SPEECH, 62_000_000, 148_000_000, started);
        assert!(matches!(state, State::Filled { to, .. } if (0.41..0.42).contains(&to)));
        for width in [40, 60, 100] {
            let row = working.row(width, false, started).0;
            assert!(theme::str_width(&row) <= width && row.contains("esc to pause"), "{row}");
        }
        let row = working.row(100, false, started).0;
        assert!(row.contains("41% · 62 of 148 MB"), "{row}");
    }
}
