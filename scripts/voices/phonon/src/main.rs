//! How fast the English voice speaks in a program built for every processor,
//! as Meccha is: time to the first sound, and speed against real time.

use ptts::checkpoint::{Checkpoint, ResolveOptions, DEFAULT_MODEL};
use ptts::preprocess::Lang;
use ptts::synth::{DeviceKind, Quant};
use std::time::Instant;

const TEXTS: [&str; 5] = [
    "It is four o'clock.",
    "I changed three files, and all the tests pass.",
    "The page is open. Shall I fill in the form, or do you want to look at it first?",
    "Done.",
    "The build failed because a comma is missing in line forty two of the settings file, so I put it back and started it again.",
];

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("| weights | loads ms | first sound typical ms | worst ms | times real time, slowest |\n|---|---|---|---|---|");
    for (name, quant) in [("q8", Quant::Q80), ("f32", Quant::F32)] {
        let began = Instant::now();
        let checkpoint = Checkpoint::locate(DEFAULT_MODEL, ResolveOptions { quant, weights: None })?;
        let fetched = began.elapsed();
        let mut tts = checkpoint.builder(Lang::En).device(DeviceKind::Cpu).build()?;
        checkpoint.register_voices(&mut tts);
        let loads = (began.elapsed() - fetched).as_millis();
        let (mut firsts, mut speeds) = (Vec::new(), Vec::new());
        for round in 0..3 {
            for text in TEXTS {
                let (began, mut first, mut samples) = (Instant::now(), None, 0);
                for sound in tts.stream(text)? {
                    first.get_or_insert_with(|| began.elapsed().as_secs_f64() * 1000.0);
                    samples += sound?.len();
                }
                if round > 0 {
                    firsts.push(first.unwrap());
                    speeds.push(samples as f64 / tts.sample_rate() as f64 / began.elapsed().as_secs_f64());
                }
            }
        }
        firsts.sort_by(f64::total_cmp);
        speeds.sort_by(f64::total_cmp);
        println!("| {name} | {loads} | {:.0} | {:.0} | {:.1} |", firsts[firsts.len() / 2], firsts[firsts.len() - 1], speeds[0]);
    }
    Ok(())
}
