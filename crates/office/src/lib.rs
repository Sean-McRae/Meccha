//! Word, PowerPoint and Excel files as pages that any browser draws, for a
//! machine without an office program. What could not be drawn is said.
//!
//! A drawing is HTML with one `section.page` for each page. Some things are
//! only known once text is laid out (where a tab ends, where a page of
//! writing is full, whether a number fits its cell): [`LAYOUT`] settles them
//! in the browser and answers with the place of every page.

mod chart;
pub mod docs;
mod look;
mod number;
mod shape;
mod sheets;
pub mod slides;
mod words;
pub mod xml;
pub mod zip;

pub use sheets::{Book, Sheet};
pub use zip::Zip;

/// Run in the page as `LAYOUT(wanted)`; answers `{pages: [{x, y, w, h, n,
/// name}], count, fonts, wrong}`, with `fonts` those this machine does not have
/// and `wrong` what stands where it cannot be read.
pub const LAYOUT: &str = include_str!("layout.js");

pub struct Drawing {
    pub html: String,
    /// What the pages do not show as it is.
    pub missing: Vec<String>,
}

/// Fonts of the same width for those a machine lacks. The numbers are how
/// much wider or narrower the stand-in has to be, and how high and deep a
/// line of the real one is.
fn stand_ins() -> String {
    let face = |name: &str, plain: &str, bold: &str, by: u32, (up, down): (f64, f64)| {
        [(plain, 400), (bold, 700)].iter().map(|(locals, weight)| format!("@font-face{{font-family:'{name}';font-weight:{weight};size-adjust:{by}%;ascent-override:{:.1}%;descent-override:{:.1}%;line-gap-override:0%;src:{}}}", up * 1e4 / by as f64, down * 1e4 / by as f64, locals.split(',').map(|l| format!("local('{l}')")).collect::<Vec<_>>().join(","))).collect::<String>()
    };
    let (sans, sans_bold) = ("Liberation Sans,LiberationSans,Arial,ArialMT,Helvetica,DejaVu Sans", "Liberation Sans Bold,LiberationSans-Bold,Arial Bold,Arial-BoldMT,Helvetica Bold,DejaVu Sans Bold");
    let (serif, serif_bold) = ("Liberation Serif,LiberationSerif,Times New Roman,TimesNewRomanPSMT,DejaVu Serif", "Liberation Serif Bold,LiberationSerif-Bold,Times New Roman Bold,TimesNewRomanPS-BoldMT,DejaVu Serif Bold");
    face("as Calibri", sans, sans_bold, 90, (0.952, 0.269)) + &face("as narrow", sans, sans_bold, 82, (0.936, 0.212)) + &face("as Cambria", serif, serif_bold, 107, (0.95, 0.222))
}

impl Drawing {
    fn new(pages: String, said: look::Said) -> Drawing {
        let fonts: Vec<String> = said.fonts.borrow().iter().map(|f| xml::html(f)).collect();
        let html = format!(
            "<!doctype html><html data-fonts=\"{}\"><meta charset=utf-8><meta http-equiv=Content-Security-Policy content=\"default-src 'none';img-src data:;style-src 'unsafe-inline'\"><style>{}{}</style><body>{pages}</body></html>",
            fonts.join("|"),
            stand_ins(),
            include_str!("page.css")
        );
        Drawing { html, missing: said.missing.borrow().iter().cloned().collect() }
    }
}
