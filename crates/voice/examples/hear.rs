//! Writes down WAV files with the speech model on this machine, one line for
//! each: its name, a tab, the words. What another voice said can be counted
//! that way (scripts/voices). Opens no microphone.
//!
//! `cargo run -p meccha-voice --example hear -- [--download] FILE...`; a name
//! that begins with a language and a dash (`de-3.wav`) is heard in it.

use meccha_voice::live::{Dictation, Upto, SPEECH};
use meccha_voice::vad::FRAME;
use meccha_voice::{features::RATE, sound::Resampler, DownloadEvent, Readiness, Scribe, Voice};
use std::path::Path;

/// The sound of a WAV file with 16-bit samples, as the model takes it.
fn sound(file: &Path) -> Vec<f32> {
    let bytes = std::fs::read(file).unwrap();
    let number = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    let find = |name: &[u8]| bytes.windows(4).position(|w| w == name).unwrap_or_else(|| panic!("{} is no WAV file", file.display())) + 8;
    let (format, data) = (find(b"fmt "), find(b"data"));
    let channels = u16::from_le_bytes([bytes[format + 2], bytes[format + 3]]) as usize;
    assert_eq!(&bytes[format + 14..format + 16], &[16, 0], "{}: 16-bit samples", file.display());
    let long = (number(data - 4) as usize).min(bytes.len() - data);
    let samples: Vec<f32> = bytes[data..data + long].chunks_exact(2 * channels).map(|s| i16::from_le_bytes([s[0], s[1]]) as f32 / 32_768.0).collect();
    let mut resampler = Resampler::between(number(format + 4), RATE as u32);
    let mut out = resampler.push(&samples);
    out.extend(resampler.finish());
    // A second of silence behind it: the last word is a whole one.
    out.resize((out.len() + RATE).next_multiple_of(FRAME), 0.0);
    out
}

#[tokio::main]
async fn main() {
    let mut files: Vec<String> = std::env::args().skip(1).collect();
    let voice = Voice::new();
    if files.first().is_some_and(|f| f == "--download") {
        files.remove(0);
        if voice.readiness() != Readiness::Ready {
            let (mut download, mut last) = (voice.download(), None);
            while let Some(event) = download.next().await {
                last = Some(event);
            }
            assert_eq!(last, Some(DownloadEvent::Done));
        }
    }
    for file in files {
        let path = Path::new(&file);
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let language = name.split_once('-').map(|(language, _)| language.to_string());
        let Ok(Scribe { mut detector, listener }) = voice.scribe(language) else { panic!("the speech model is not here: --download") };
        let mut dictation = Dictation::new(listener);
        let sound = sound(path);
        let speech: Vec<bool> = sound.chunks_exact(FRAME).map(|f| detector(f) > SPEECH).collect();
        dictation.add(&sound, &speech);
        let words = dictation.take(Upto::End).unwrap();
        println!("{name}\t{}", words.iter().map(|w| w.word.text.as_str()).collect::<String>().trim());
    }
}
