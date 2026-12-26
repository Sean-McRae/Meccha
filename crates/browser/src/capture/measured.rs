//! What can be measured of the words in a picture of a page, and is plainly
//! wrong for a reader: words that run out of their box, that are cut off or
//! covered, that lie on other words, a page wider than its window, letters far
//! too small for the screen. Said beside the picture, as facts; nothing is said
//! where nothing is wrong, and what may be meant so is left out. Words drawn
//! on a canvas cannot be read and are not judged.

use crate::session::Page;
use serde::Deserialize;
use std::time::Duration;

const MEASURED_JS: &str = include_str!("measured.js");
const PATIENCE: Duration = Duration::from_millis(1500);
const NAMED: usize = 5;

#[derive(Deserialize, Clone)]
struct Fault {
    kind: String,
    words: String,
    other: String,
    px: i64,
    of: usize,
    at: [f64; 4],
}

#[derive(Deserialize, Clone)]
struct Small {
    size: f64,
    words: String,
    under: i64,
    many: usize,
    of: usize,
}

#[derive(Deserialize, Clone)]
pub(super) struct Measured {
    screen: [i64; 2],
    /// Stopped before the end of the page.
    cut: bool,
    wide: i64,
    small: Option<Small>,
    out: Vec<Fault>,
}

/// `None`: the page gave no answer, see [`words`].
pub(super) async fn measured(page: &Page) -> Option<Measured> {
    let answer = tokio::time::timeout(PATIENCE, page.evaluate(MEASURED_JS)).await.ok()?.ok()?;
    serde_json::from_value(answer).ok()
}

/// What is said beside the picture: silence means that nothing was found, so
/// a page that could not be measured is named.
pub(super) fn words(measured: Option<Measured>, clip: Option<[f64; 4]>) -> Option<String> {
    measured.map_or_else(|| Some("the words of the page could not be measured".into()), |m| m.said(clip))
}

impl Measured {
    /// In words; of a part of the page (`clip`: x, y, width, height) only what is in it.
    fn said(&self, clip: Option<[f64; 4]>) -> Option<String> {
        let mut faults: Vec<&Fault> = Vec::new();
        for f in &self.out {
            let [l, t, r, b] = f.at;
            if clip.is_some_and(|[x, y, w, h]| r <= x || l >= x + w || b <= y || t >= y + h) {
                continue;
            }
            // Several lines of one text are one fault, as far as the worst goes.
            match faults.iter_mut().find(|o| o.of == f.of && o.kind == f.kind && f.kind != "covered") {
                Some(o) if o.px < f.px => *o = f,
                Some(_) => {}
                None => faults.push(f),
            }
        }
        let mut said: Vec<String> = faults.iter().take(NAMED).map(|f| {
            let (words, px) = (&f.words, f.px);
            match f.kind.as_str() {
                "out" => format!("“{words}” runs {px} px out of its box"),
                "cut" => format!("“{words}” is cut off: {px} px of it do not show"),
                "edge" => format!("“{words}” goes {px} px past the side of the window, where nobody can scroll"),
                "below" => format!("“{words}” goes {px} px below the window, and the page does not scroll"),
                "covered" => format!("“{words}” is covered by something else for about {px} px"),
                _ => format!("“{words}” and “{}” lie on each other for {px} px", f.other),
            }
        }).collect();
        if faults.len() > NAMED {
            said.push(format!("{} more like these", faults.len() - NAMED));
        }
        let [w, h] = self.screen;
        if clip.is_none() {
            if self.wide > 0 {
                said.push(format!("the page is {} px wide in a window of {w}", self.wide));
            }
            if let Some(s) = self.small.as_ref().filter(|s| s.many >= 3 && s.many * 10 >= s.of) {
                said.push(format!("{} of the {} lines of text have letters under {} px on a screen of {w}×{h}, the smallest {} px (“{}”)", s.many, s.of, s.under, s.size, s.words));
            }
        }
        if self.cut {
            said.push("the page was not measured to the end".into());
        }
        (!said.is_empty()).then(|| said.join("; "))
    }
}
