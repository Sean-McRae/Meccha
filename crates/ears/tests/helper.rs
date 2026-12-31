//! The way from WSL to Windows, tried on one system: this program starts itself
//! as the helper, which listens and sends the sound through its pipe. Its own
//! harness, because what the helper prints is the sound.

mod common;

use common::{hear, play, steady, tone, wanted};
use meccha_ears::remote::{Remote, FLAG};
use meccha_ears::{Played, Target};
use std::process::Command;
use std::time::Instant;

fn main() {
    if std::env::args().nth(1).as_deref() == Some(FLAG) {
        meccha_ears::remote::helper();
    }
    if !wanted() {
        return;
    }
    let mut helper = Command::new(std::env::current_exe().unwrap());
    helper.arg(FLAG);
    let _other = play(&tone(1300.0, 20.0), "EarsBeta");
    let one = play(&tone(500.0, 20.0), "EarsAlpha");
    let asked = Instant::now();
    let mut ears = Remote::through(helper, &Target::Own { name: "it".into(), pid: one.pid() }).unwrap();
    println!("open after {} ms", asked.elapsed().as_millis());
    let sound = hear(&mut ears, 8.0);
    println!("through the helper: 500 Hz {:.1} dB, the other's 1300 Hz {:.1} dB, sound open: {:?}", steady(&sound, 500.0), steady(&sound, 1300.0), ears.open());
    assert!(steady(&sound, 500.0) > -30.0 && steady(&sound, 1300.0) < -80.0);
    assert_eq!(ears.open(), Some(true));
    let ends = Instant::now();
    drop(ears);
    println!("ended after {} ms", ends.elapsed().as_millis());
    assert!(ends.elapsed().as_millis() < 380, "it ends by itself and is not killed");
}
