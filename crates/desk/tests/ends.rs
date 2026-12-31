//! Meccha comes and goes many times on one desktop, and the desktop stays:
//! on X11 its second pointer is made and taken away again each time.

mod common;

use common::*;
use serde_json::json;
use std::time::Duration;

#[test]
fn the_desktop_outlives_every_end() {
    if !asked() || !cfg!(target_os = "linux") {
        return;
    }
    let _app = app(&[]);
    for round in 0..12 {
        let mut s = hands();
        s.ok(json!({"action": "wait", "window": "Desk test", "text": "Greet", "seconds": 60}));
        s.ok(json!({"action": "hover", "target": "Greet", "window": "Desk test"}));
        // Gone while its pointer still shows, fades, or has just moved.
        std::thread::sleep(Duration::from_millis(round * 150));
        drop(s);
        std::thread::sleep(Duration::from_millis(600));
    }
    std::thread::sleep(Duration::from_secs(4));
    let mut s = hands();
    s.ok(json!({"action": "click", "target": "Greet", "window": "Desk test"}));
    println!("ENDS linux: twelve times, and the desktop is still there");
}
