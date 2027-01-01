//! Watch: what happens in a video, an animation or a sound, as measured
//! facts and one picture (the work is in `crates/watch`).

mod along;
mod camera;
mod shown;
mod voice;

pub(crate) use along::{awaits, close_all, heed, leave, now_here, sign, stop, stop_camera, stop_one};
pub(super) use along::{source, Opens, Source};
pub(super) use shown::{find as window_or_screen, room, Found, Sits};
pub(super) use voice::chat;
pub(crate) use camera::{click, question, state as camera_state, Yes};

use super::{ToolContext, ToolOutcome};
use crate::config::resolve_user_path;
use crate::provider::ToolDef;
use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::{atomic::{AtomicBool, Ordering}, Arc};

pub fn tool_def() -> ToolDef {
    ToolDef::new("Watch", DESCRIPTION, json!({
        "type": "object",
        "properties": {
            "file": {"type": "string", "description": "The video, animation or sound."},
            "against": {"type": "string", "description": "A second file, yours, to hold against file."},
            "start": {"type": "number", "minimum": 0, "description": "Seconds from the beginning."},
            "end": {"type": "number", "minimum": 0, "description": "Seconds from the beginning."},
            "against_start": {"type": "number", "minimum": 0, "description": "Where the second file starts, if not at start."},
            "fps": {"type": "number", "exclusiveMinimum": 0, "description": "Frames to show for each second. Without it: about 20 frames, more where more happens."},
            "crop": {"type": "array", "items": {"type": "integer", "minimum": 0}, "minItems": 4, "maxItems": 4, "description": "[x, y, width, height] in the video's own pixels."},
            "size": {"type": "integer", "minimum": 48, "description": "Width of each frame on the sheet, in pixels. Larger shows fewer frames."},
            "live": {"type": "string", "description": "Instead of file, to watch along as it happens: camera, screen, a window's title or program, a file, or the address of a stream. This opens it itself, the person's camera too, and says so if there is none: nothing to look for or to set up before."},
            "for": {"type": "array", "description": "With live: what is waited for.", "items": {"type": "object", "properties": {
                "name": {"type": "string", "description": "One word."},
                "when": {"type": "string", "description": "What is seen when it happens, and what looks like it but is not it: \"a person waves an open hand at the camera; scratching the head or drinking is not it\"."},
                "say": {"type": "string", "description": "The very words the person hears at that moment, read out as they stand: \"Hello, good to see you!\" Only where they asked to be told or greeted then; what you are to notice has none. It reaches them at once, through you many seconds later."},
                "tell": {"type": "boolean", "description": "You are woken for it because there is something for you to do then. Not for a greeting or a word to them: say does that by itself. Without say this is so."},
                "after": {"type": "string", "description": "The name of what must have happened before: they can only be back after they left."},
                "still": {"type": "number", "exclusiveMinimum": 0, "description": "It is that nothing moves for so many seconds: a film is paused, somebody has fallen asleep. Needs no when."}
            }}},
            "company": {"type": "string", "description": "With live, only if the person asked for remarks or for company while you watch together: which, in their words. What is waited for in for needs none, and quiet is what there is without it."},
            "keep": {"type": "string", "description": "With live: a .jpg or .png file to save one picture in, of the moment the person last said something. One of the camera is saved only if they asked for that; where they say."},
            "now": {"type": "boolean", "description": "With keep: the picture of this moment instead."},
            "on": {"type": "boolean", "description": "With live: false ends it."}
        }
    }))
}

/// Whether a call wants to see the person.
pub(crate) fn is_camera(input: &Value) -> bool {
    along::is(input) && input["live"].as_str().is_some_and(|live| along::source(live) == along::Source::Camera)
}

/// What the permission engine makes of a call.
pub fn access(input: &Value) -> super::registry::Access {
    if along::is(input) { along::access(input) } else { super::registry::Access::Reads(reads(input)) }
}

/// What a call is about, for its line.
pub fn label(input: &Value) -> String {
    let part = |key: &str| input[key].as_str().unwrap_or("").trim().rsplit('/').next().unwrap_or("").to_string();
    if along::is(input) {
        let live = input["live"].as_str().unwrap_or("").trim();
        let end = if along::ends(input) { "end" } else if along::keep(input).is_some() { "save a picture" } else { "" };
        return [live, end].iter().filter(|p| !p.is_empty()).copied().collect::<Vec<_>>().join(" · ");
    }
    [part("file"), part("against")].into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" with ")
}

/// The files a call reads: each is checked as a Read of it.
pub fn reads(input: &Value) -> Vec<String> {
    ["file", "against"].iter().filter_map(|k| input[*k].as_str()).filter(|p| !p.trim().is_empty()).map(str::to_string).collect()
}

/// Ends the work when the call is dropped (Esc, a steer, a timeout).
struct Halt(Arc<AtomicBool>);
impl Drop for Halt {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

pub fn run<'a>(ctx: &'a ToolContext, input: &'a Value) -> BoxFuture<'a, ToolOutcome> {
    Box::pin(async move {
        if along::is(input) {
            return along::run(ctx, input).await;
        }
        // By name, not from reads(): `against` alone must not pass for `file`.
        let path = |key: &str| input[key].as_str().filter(|p| !p.trim().is_empty()).map(|p| resolve_user_path(p, &ctx.cwd));
        let Some(file) = path("file") else {
            return ToolOutcome::err("file is missing: the path of the video, animation or sound. To watch something as it happens, give live and for or company.");
        };
        let against: Option<PathBuf> = path("against");
        // Small models send numbers as text.
        let number = |key: &str| input[key].as_f64().or_else(|| input[key].as_str()?.trim().parse().ok());
        let crop = input["crop"].as_array().and_then(|c| c.iter().map(|v| v.as_u64().map(|n| n.min(u32::MAX as u64) as u32)).collect::<Option<Vec<u32>>>()?.try_into().ok());
        if crop.is_none() && !input["crop"].is_null() {
            return ToolOutcome::err("crop must be four whole numbers: [x, y, width, height].");
        }
        let halt = Halt(Arc::new(AtomicBool::new(false)));
        let options = meccha_watch::Options {
            start: number("start"), end: number("end"), other_start: number("against_start"), fps: number("fps"),
            crop, size: number("size").map(|s| s as u32), stop: Some(halt.0.clone()),
        };
        let (one, two) = (file.clone(), against.clone());
        let done = tokio::task::spawn_blocking(move || match &two {
            Some(two) => meccha_watch::compare(&one, two, &options),
            None => meccha_watch::watch(&one, &options),
        }).await;
        let report = match done {
            Ok(Ok(report)) => report,
            Ok(Err(e)) => return ToolOutcome::err(e),
            Err(e) => return ToolOutcome::err(format!("Watching failed: {e}")),
        };
        ctx.state.read_files.lock().unwrap().extend([Some(file.clone()), against.clone()].into_iter().flatten());
        let shown = super::fs_tools::rel_display(&ctx.cwd, against.as_deref().unwrap_or(&file));
        let image = report.picture.and_then(|png| super::paint::attach(png, shown));
        let mut output = report.text;
        if let Some(sound) = report.sound {
            let part = format!("{:?} {:?}", number("start"), number("end"));
            if let Some(said) = crate::look::heard(ctx, &file, part, sound) {
                output.push_str(&format!("\n\n{said}"));
            }
        }
        ToolOutcome { output, is_error: false, image }
    })
}

/// Whether Read should open this as something that moves or sounds.
pub fn unfolds(path: &Path) -> bool {
    let ending = path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    matches!(ending.as_str(), "mp4" | "webm" | "mov" | "mkv" | "avi" | "m4v" | "ogv" | "apng" | "mp3" | "wav" | "ogg" | "oga" | "opus" | "flac" | "m4a" | "aac" | "aiff" | "aif" | "wma")
}

/// Read of such a file: the whole of it, once over.
pub async fn open(ctx: &ToolContext, path: &Path) -> ToolOutcome {
    let mut seen = run(ctx, &json!({"file": path})).await;
    if !seen.is_error {
        seen.output.push_str("\nWatch (ToolSearch loads it) opens one moment of it closely, or holds two such files against each other.");
    }
    seen
}

const DESCRIPTION: &str = "Watches a video or animation and hears a sound, or watches along live: the person's camera (it finds and opens it itself), a window, the screen, a stream. For a video, animation or sound, give file, even if you can only see still pictures or only read text. You get facts first: length, cuts, when nothing moves or the screen is blank, what moves where, movements that repeat; for sound: loudness, silence, distortion, the beat, and when each sound starts with its pitch. Then one picture: numbered frames with their times, and the sound as a waveform and spectrum.\nLook twice. First the whole file. Then the moment that matters, with start and end (seconds), fps for more frames, crop for one part of the picture: short events show only up close. Trust what you see in the frames over a guess; the facts tell you where to look.\nGive against, a second file, to hold your result against the real thing: what differs comes first, biggest first, with times and places, and both are shown one above the other. Fix the biggest, record again, call again.\nUse it for anything that moves or sounds: a recording of your game, app or page, a render, a clip, a song, an effect you made. Reads mp4, webm, mov, mkv, gif, webp, mp3, wav, ogg, flac and more (ffmpeg needed for all but gif, webp, png, wav). It does not write down speech.\nTo watch along as something happens, give live instead of file: the person's camera, a window, the screen, a film, a stream, with its sound. It goes on beside everything else until on:false. for names what is waited for: what the person is to hear then reaches them at once, and you too are told. company is for remarks, where they asked for some. Call again with the same live when they want something else, or with live alone to look at it yourself as it is now. The camera opens only on the person's own word.";

#[cfg(test)]
mod tests {
    use super::*;

    fn wav(samples: &[i16]) -> Vec<u8> {
        let mut wav = b"RIFF".to_vec();
        wav.extend((36 + samples.len() as u32 * 2).to_le_bytes());
        wav.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
        wav.extend(16_000u32.to_le_bytes());
        wav.extend(32_000u32.to_le_bytes());
        wav.extend(b"\x02\0\x10\0data");
        wav.extend((samples.len() as u32 * 2).to_le_bytes());
        wav.extend(samples.iter().flat_map(|s| s.to_le_bytes()));
        wav
    }

    #[tokio::test]
    async fn a_sound_heard_again_says_which_stretch_changed() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = crate::tools::tests::test_context(dir.path());
        // Six notes of half a second.
        let tune = |notes: [f32; 6]| wav(&(0..48_000).map(|i| ((i as f32 * notes[i / 8_000] * std::f32::consts::TAU / 16_000.0).sin() * 9_000.0) as i16).collect::<Vec<_>>());
        let hear = async |notes| {
            std::thread::sleep(std::time::Duration::from_millis(20));
            std::fs::write(ctx.cwd.join("tune.wav"), tune(notes)).unwrap();
            let mut made = ToolOutcome { output: String::new(), is_error: false, image: None };
            crate::look::after(&ctx, "Write", &json!({"file_path": "tune.py"}), &mut made).await;
            crate::tools::execute_tool(&ctx, "Read", &json!({"file_path": "tune.wav"})).await.output
        };
        let first = hear([440.0, 494.0, 523.0, 587.0, 659.0, 698.0]).await;
        assert!(!first.contains("last time"), "{first}");
        let same = hear([440.0, 494.0, 523.0, 587.0, 659.0, 698.0]).await;
        assert!(same.contains("no difference was measured in the level of any pitch."), "{same}");
        // One note a semitone higher.
        let one = hear([440.0, 494.0, 554.0, 587.0, 659.0, 698.0]).await;
        let said = one.split("to about a tenth of a second:").nth(1).unwrap_or_else(|| panic!("{one}"));
        let line = said.trim().lines().next().unwrap();
        assert!(["1.0 to 1.5 s", "1.0 to 1.6 s", "0.9 to 1.5 s", "0.9 to 1.6 s"].iter().any(|t| line.starts_with(t)), "{line}");
        assert!(line.contains(" Hz (C5); now ") && line.ends_with(" Hz (C#5)"), "{line}");
        assert_eq!(said.matches(" s: before").count(), 1, "{said}");
    }

    #[tokio::test]
    async fn reading_a_sound_tells_what_is_heard() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = crate::tools::tests::test_context(dir.path());
        // Half a second of silence, then half a second of 440 Hz.
        let samples: Vec<i16> = (0..16_000).map(|i| if i < 8_000 { 0 } else { ((i as f32 * 440.0 * std::f32::consts::TAU / 16_000.0).sin() * 12_000.0) as i16 }).collect();
        std::fs::write(ctx.cwd.join("tone.wav"), wav(&samples)).unwrap();
        let read = crate::tools::execute_tool(&ctx, "Read", &json!({"file_path": "tone.wav"})).await;
        assert!(!read.is_error && read.output.contains("SOUND") && read.image.is_some(), "{}", read.output);
    }
}
