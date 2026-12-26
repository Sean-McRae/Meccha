//! One piece against several real examples of its kind.
//!
//! An original has no single thing to equal. What tells it apart from the
//! real ones is a property that lies outside what they all share, and that
//! can be measured: each kind has a list of properties, the examples give
//! each property's range, and the piece is told where it falls outside.

use crate::{picture, plural, sound, text, Kind, Report};
use meccha_pixels::at_once;
use std::path::PathBuf;

/// From this share of one real piece's shading on, a picture is that piece
/// again: pieces of one source share up to about 40%, recolored ones 90%.
pub(crate) const TAKEN: f64 = 0.6;

/// One measured property.
#[derive(Clone, Debug)]
pub struct Trait {
    pub name: &'static str,
    pub value: f64,
    /// The smallest difference anyone could notice.
    pub least: f64,
    pub unit: &'static str,
    /// What to do when it is above, and when it is below.
    pub fix: [&'static str; 2],
}

impl Trait {
    pub fn new(name: &'static str, value: f64, least: f64, unit: &'static str, fix: [&'static str; 2]) -> Self {
        Trait { name, value, least, unit, fix }
    }
    fn show(&self, value: f64) -> String {
        let digits = if value.abs() >= 20.0 || value.fract().abs() < 1e-9 { 0 } else if value.abs() >= 2.0 { 1 } else { 2 };
        format!("{value:.digits$}{}", self.unit)
    }
}

struct Judged {
    off: f64,
    line: String,
}

/// `examples` and `result` list the same traits in the same order.
pub fn judge(examples: &[Vec<Trait>], result: &[Trait]) -> (Vec<String>, Vec<String>) {
    let mut outside: Vec<Judged> = Vec::new();
    let mut inside = Vec::new();
    for (i, t) in result.iter().enumerate() {
        let mut values: Vec<f64> = examples.iter().filter_map(|e| e.get(i)).map(|e| e.value).filter(|v| v.is_finite()).collect();
        if values.is_empty() || !t.value.is_finite() {
            continue;
        }
        values.sort_by(f64::total_cmp);
        let (low, high) = (values[0], values[values.len() - 1]);
        // A few examples do not show the whole range of what is real.
        let slack = ((high - low) * if values.len() < 4 { 0.5 } else { 0.15 }).max(t.least);
        let range = if t.show(low) == t.show(high) { t.show(low) } else { format!("{} to {}", t.show(low), t.show(high)) };
        let past = if t.value > high { t.value - high } else { low - t.value };
        if past > slack {
            let fix = t.fix[usize::from(t.value < low)];
            outside.push(Judged { off: past / slack, line: format!("{}: yours {}, the examples {range}. {fix}", t.name, t.show(t.value)) });
        } else {
            inside.push(format!("{} {} ({range})", t.name, t.show(t.value)));
        }
    }
    outside.sort_by(|a, b| b.off.total_cmp(&a.off));
    (outside.into_iter().map(|j| j.line).collect(), inside)
}

fn traits_of(bytes: &[u8], kind: Kind) -> Result<Vec<Trait>, String> {
    match kind {
        Kind::Picture => picture::traits(bytes),
        Kind::Sound => sound::traits(bytes),
        Kind::Text | Kind::Data => Ok(text::traits(&String::from_utf8_lossy(bytes))),
        Kind::Folder | Kind::Bytes => Err("a set of examples works for pictures, sounds and text".to_string()),
    }
}

/// What several real examples have in common: the range of each property,
/// and the parts their makers used again.
pub fn measure_set(examples: &[(PathBuf, Vec<u8>)], kind: Kind) -> Result<Report, String> {
    let measured: Vec<Vec<Trait>> = at_once(examples.len(), |i| traits_of(&examples[i].1, kind).ok()).into_iter().flatten().collect();
    let Some(first) = measured.first() else { return Err("none of the examples could be read".into()) };
    let mut out = format!("What {} share (lowest, middle, highest):\n", plural(measured.len(), "real example"));
    for (i, t) in first.iter().enumerate() {
        let mut values: Vec<f64> = measured.iter().filter_map(|m| m.get(i)).map(|t| t.value).filter(|v| v.is_finite()).collect();
        values.sort_by(f64::total_cmp);
        let (Some(low), Some(high)) = (values.first(), values.last()) else { continue };
        let line = if t.show(*low) == t.show(*high) { t.show(*low) } else { format!("{}, {}, {}", t.show(*low), t.show(values[values.len() / 2]), t.show(*high)) };
        out.push_str(&format!("- {}: {line}\n", t.name));
    }
    let mut report = Report::new(String::new(), 1.0, false);
    if kind == Kind::Picture {
        let named: Vec<(String, &[u8])> = examples.iter().take(8).map(|(p, b)| (p.file_name().unwrap_or_default().to_string_lossy().into_owned(), b.as_slice())).collect();
        let shared = picture::shared_parts(&named);
        if !shared.is_empty() {
            out.push_str("\nUsed again pixel for pixel (positions are in the drawn area of the first one named):\n");
            for line in &shared {
                out.push_str(&format!("- {line}\n"));
            }
            out.push_str("What several have in common is how their makers build one; what differs is where each is its own.\n");
        }
        report.picture = picture::line_up(&named.iter().take(6).map(|(_, b)| *b).collect::<Vec<_>>());
    }
    report.text = out.trim_end().to_string();
    Ok(report)
}

/// Measure `result` against `examples` (files of the same kind).
pub fn compare_set(examples: &[(PathBuf, Vec<u8>)], result: (&PathBuf, &[u8]), kind: Kind) -> Result<Report, String> {
    let of = |bytes: &[u8]| traits_of(bytes, kind);
    let mine = of(result.1)?;
    let measured: Vec<Vec<Trait>> = at_once(examples.len(), |i| of(&examples[i].1).ok()).into_iter().flatten().collect();
    if measured.is_empty() {
        return Err("none of the examples could be read".into());
    }
    let (outside, inside) = judge(&measured, &mine);
    let total = outside.len() + inside.len();
    let names: Vec<String> = examples.iter().take(4).map(|(p, _)| p.file_name().unwrap_or_default().to_string_lossy().into_owned()).collect();
    // A count of what fits reads as a mark, and a high one as praise.
    let count = if outside.is_empty() { "nothing measured lies outside what they show".to_string() } else { format!("{} of {total} measured properties lie outside what they show", outside.len()) };
    let mut out = format!("Measured against {} ({}{}): {count}.\n", plural(measured.len(), "real example"), names.join(", "), if examples.len() > 4 { ", …" } else { "" });
    if measured.len() == 1 {
        out.push_str("One example shows no range, so a difference may be the example's own: give several.\n");
    }
    if outside.is_empty() {
        out.push_str("Nothing measured sets it apart from them, which is not yet proof: numbers miss what an eye sees at once (a misplaced feature, a wrong shape, a part that does not read). Look at them together, enlarged, part by part, and fix what gives yours away.\n");
    } else {
        out.push_str("\nOutside their range, furthest first:\n");
        for line in &outside {
            out.push_str(&format!("- {line}\n"));
        }
    }
    if !inside.is_empty() {
        out.push_str(&format!("\nWithin: {}\n", inside.join("; ")));
    }
    // An original is not a copy of one of them either.
    if let Some((path, _)) = examples.iter().find(|(_, bytes)| bytes == result.1) {
        out.push_str(&format!("\nIt is a copy of {}.\n", path.file_name().unwrap_or_default().to_string_lossy()));
    } else if kind == Kind::Picture {
        let near = picture::small(result.1).and_then(|mine| examples.iter().filter_map(|(p, b)| Some((p, picture::follows(&mine, b)?))).max_by(|a, b| a.1.total_cmp(&b.1)));
        if let Some((path, share)) = near.filter(|(_, s)| *s >= TAKEN) {
            out.push_str(&format!("\n{:.0}% of its shading is that of {}, step for step: largely that one again, in other colors. An original has its own parts.\n", share * 100.0, path.file_name().unwrap_or_default().to_string_lossy()));
        }
    }
    let mut report = Report::new(out.trim_end().to_string(), inside.len() as f64 / total.max(1) as f64, false);
    report.fits = outside.is_empty();
    if kind == Kind::Picture {
        let all: Vec<&[u8]> = examples.iter().take(5).map(|(_, b)| b.as_slice()).chain([result.1]).collect();
        report.picture = picture::line_up(&all);
    }
    Ok(report)
}
