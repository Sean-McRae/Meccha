//! Watch: what happens in a video, an animation or a sound, as measured
//! facts and one picture (the work is in `crates/watch`).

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
            "size": {"type": "integer", "minimum": 48, "description": "Width of each frame on the sheet, in pixels. Larger shows fewer frames."}
        },
        "required": ["file"]
    }))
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
        // By name, not from reads(): `against` alone must not pass for `file`.
        let path = |key: &str| input[key].as_str().filter(|p| !p.trim().is_empty()).map(|p| resolve_user_path(p, &ctx.cwd));
        let Some(file) = path("file") else {
            return ToolOutcome::err("file is missing: the path of the video, animation or sound.");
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
        ToolOutcome { output, is_error: false, image, further: Vec::new() }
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

const DESCRIPTION: &str = "Lets you watch a video or animation and hear a sound, even if you can only see still pictures or only read text. Give file. You get facts first: length, cuts, when nothing moves or the screen is blank, what moves where, movements that repeat; for sound: loudness, silence, distortion, the beat, and when each sound starts with its pitch. Then one picture: numbered frames with their times, and the sound as a waveform and spectrum.\nLook twice. First the whole file. Then the moment that matters, with start and end (seconds), fps for more frames, crop for one part of the picture: short events show only up close. Trust what you see in the frames over a guess; the facts tell you where to look.\nGive against, a second file, to hold your result against the real thing: what differs comes first, biggest first, with times and places, and both are shown one above the other. Fix the biggest, record again, call again.\nUse it for anything that moves or sounds: a recording of your game, app or page, a render, a clip, a song, an effect you made. Reads mp4, webm, mov, mkv, gif, webp, mp3, wav, ogg, flac and more (ffmpeg needed for all but gif, webp, png, wav). It does not write down speech.";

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
            let mut made = ToolOutcome { output: String::new(), is_error: false, image: None, further: Vec::new() };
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
