//! How Meccha's own pointer looks on a real screen: over light and dark, and
//! on a screen twice as fine. The pictures are kept for somebody to look at.

mod common;

use common::*;
use meccha_desk::{Picture, Rect, Step};
use std::path::PathBuf;
use std::time::{Duration, Instant};

const PLACE: (i32, i32) = (200, 140);

/// What the screen itself shows, with every pointer where that can be had.
fn screen(desk: &mut dyn meccha_desk::Desk, area: Rect) -> Picture {
    if let Some(file) = std::env::var_os("MECCHA_DESK_SCREEN") {
        // The X server's own memory: a head of numbers, colors, then pixels.
        let all = std::fs::read(file).unwrap();
        let n = |i: usize| u32::from_be_bytes(all[i * 4..i * 4 + 4].try_into().unwrap()) as usize;
        let (from, wide) = (n(0) + n(19) * 12, n(12));
        let mut rgb = Vec::new();
        for y in area.y..area.y + area.h {
            for x in area.x..area.x + area.w {
                let at = from + y as usize * wide + x as usize * 4;
                rgb.extend([all[at + 2], all[at + 1], all[at]]);
            }
        }
        return Picture { w: area.w as u32, h: area.h as u32, rgb };
    }
    if cfg!(target_os = "macos") {
        let file = std::env::temp_dir().join("desk-looks.png");
        let done = std::process::Command::new("screencapture").args(["-x", "-C", "-t", "png", "-R", &format!("{},{},{},{}", area.x, area.y, area.w, area.h)]).arg(&file).status().unwrap();
        assert!(done.success(), "screencapture: {done}");
        return Picture::read(&std::fs::read(&file).unwrap()).unwrap();
    }
    desk.capture(area).unwrap()
}

/// How much of it has the pointer's own color.
fn teal(p: &Picture) -> usize {
    p.rgb.chunks_exact(3).filter(|c| [91, 208, 197].iter().zip(*c).all(|(want, is)| (*is as i32 - want).abs() < 45)).count()
}

#[test]
fn the_own_pointer_is_seen_on_light_and_dark() {
    let Some(dir) = std::env::var_os("MECCHA_DESK_PICTURES").map(PathBuf::from).filter(|_| asked()) else { return };
    // On X11 it hung on a second mouse, which programs built on Chromium do
    // not bear: nothing is drawn there until it has a way of its own.
    if cfg!(target_os = "linux") && !meccha_desk::open(&backend()).unwrap().beside() {
        println!("POINTER linux: not drawn beside the person's");
        return;
    }
    std::fs::create_dir_all(&dir).unwrap();
    let _app = browser("shade.html").and_then(|(p, args)| run(&p, &args)).expect("a browser");
    std::env::set_var("MECCHA_POINTER_IN_PICTURES", "1");
    let (mut tiles, mut faint) = (Vec::new(), Vec::new());
    for scale in [1, 2] {
        if cfg!(target_os = "linux") {
            use std::io::Write;
            let mut c = std::process::Command::new("xrdb").arg("-merge").stdin(std::process::Stdio::piped()).spawn().unwrap();
            writeln!(c.stdin.take().unwrap(), "Xft.dpi: {}", 96 * scale).unwrap();
            assert!(c.wait().unwrap().success());
        } else {
            // Its machines have screens of one kind only.
            std::env::set_var("MECCHA_POINTER_SCALE", scale.to_string());
        }
        let mut desk = meccha_desk::open(&backend()).unwrap();
        window(&mut *desk, "Desk shade");
        std::thread::sleep(Duration::from_millis(2_000));
        let w = window(&mut *desk, "Desk shade");
        for (shade, part) in [("light", 1), ("dark", 3)] {
            let (x, y) = (w.rect.x + w.rect.w * part / 4, w.rect.y + w.rect.h * 3 / 5);
            let area = Rect::new(x - 50, y - 40, PLACE.0, PLACE.1);
            // The person's own beside it, where pictures have that.
            desk.input(&[Step::Move { x: x + 90, y }]).unwrap();
            desk.cursor(None, w.id);
            std::thread::sleep(Duration::from_millis(400));
            let bare = screen(&mut *desk, area);
            desk.cursor(Some((x, y)), w.id);
            // As soon as it is there: the fox does not stay.
            let end = Instant::now() + Duration::from_secs(5);
            let mut p = screen(&mut *desk, area);
            while teal(&p) < teal(&bare) + 40 && Instant::now() < end {
                std::thread::sleep(Duration::from_millis(30));
                p = screen(&mut *desk, area);
            }
            // As between two calls: it is asked how the person is.
            for _ in 0..25 {
                std::thread::sleep(Duration::from_millis(80));
                desk.person().unwrap();
            }
            let still = screen(&mut *desk, area);
            println!("POINTER {} {shade} {scale}00 %: {} pixels of its color, {} when still, {} without it", std::env::consts::OS, teal(&p), teal(&still), teal(&bare));
            if teal(&p) < teal(&bare) + 40 {
                faint.push(format!("{shade} {scale}00 %: not to be seen"));
            }
            if teal(&still) <= teal(&bare) || teal(&still) >= teal(&p) {
                faint.push(format!("{shade} {scale}00 %: the arrow stays and the fox goes"));
            }
            for (name, p) in [("", &p), ("-still", &still)] {
                std::fs::write(dir.join(format!("pointer-{}-{shade}-{scale}00{name}.png", std::env::consts::OS)), p.png().unwrap()).unwrap();
            }
            tiles.push(p);
        }
        desk.cursor(None, w.id);
    }
    // All of them on one sheet, four times as large.
    let (tw, th) = (tiles[0].w as usize, tiles[0].h as usize);
    let mut rgb = Vec::new();
    for y in 0..th * 8 {
        for x in 0..tw * 8 {
            let t = &tiles[y / (th * 4) * 2 + x / (tw * 4)];
            let at = ((y / 4 % th).min(t.h as usize - 1) * t.w as usize + (x / 4 % tw).min(t.w as usize - 1)) * 3;
            rgb.extend(&t.rgb[at..at + 3]);
        }
    }
    let sheet = Picture { w: tw as u32 * 8, h: th as u32 * 8, rgb };
    std::fs::write(dir.join(format!("pointer-{}-all.png", std::env::consts::OS)), sheet.png().unwrap()).unwrap();
    assert!(faint.is_empty(), "{faint:?}");
}
