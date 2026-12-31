//! What was heard, in plain text for whoever asked.

use crate::listening::{Brief, Heard, Line, Written};
use meccha_voice::Readiness;

/// Loudness apart by less than this is the same to a listener who is told
/// about minutes.
const LOUDER: f32 = 4.0;

/// `0:07`, `12:30`, `1:02:03`.
pub fn clock(seconds: f64) -> String {
    let s = seconds.max(0.0) as u64;
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) }
}

/// `4 s`, `2.5 s`, `3 min 10 s`.
pub fn length(seconds: f64) -> String {
    if seconds < 10.0 {
        format!("{} s", (seconds * 10.0).round() / 10.0)
    } else if seconds < 120.0 {
        format!("{seconds:.0} s")
    } else {
        format!("{} min {} s", seconds as u64 / 60, seconds as u64 % 60)
    }
}

/// Neighbours that sound alike, as one.
fn joined(briefs: &[Brief]) -> Vec<Brief> {
    let mut out: Vec<Brief> = Vec::new();
    for brief in briefs {
        let alike = |last: &Brief| {
            let loud = match (last.loud, brief.loud) {
                (Some(a), Some(b)) => (a - b).abs() < LOUDER,
                (None, None) => true,
                _ => false,
            };
            loud && match (last.beat, brief.beat) {
                (Some(a), Some(b)) => (a - b).abs() < 2.0,
                (None, None) => true,
                _ => false,
            }
        };
        match out.last_mut().filter(|last| alike(last)) {
            Some(last) => {
                last.to = brief.to;
                last.silent.extend(brief.silent.iter().copied());
            }
            None => out.push(brief.clone()),
        }
    }
    out
}

/// What of `spans` is not in `unsure`.
fn known(spans: &[(f64, f64)], unsure: &[(f64, f64)]) -> Vec<(f64, f64)> {
    let mut left = spans.to_vec();
    for u in unsure {
        left = left.iter().flat_map(|s| [(s.0, s.1.min(u.0)), (s.0.max(u.1), s.1)]).filter(|s| s.1 > s.0).collect();
    }
    left
}

fn brief(b: &Brief, unsure: &[(f64, f64)]) -> String {
    let span = format!("{} to {}", clock(b.from), clock(b.to));
    let Some(loud) = b.loud else {
        let doubted = unsure.iter().any(|u| u.0 < b.to && u.1 > b.from);
        return format!("{span}: {}", if doubted { "nothing came" } else { "silent" });
    };
    let mut out = format!("{span}: {loud:.0} LUFS");
    match b.beat {
        Some(beat) => out += &format!(", a steady beat of {beat:.0} a minute (music, most likely)"),
        None => out += ", no steady beat",
    }
    // Only pauses a listener would mention.
    let long: Vec<String> = known(&b.silent, unsure).iter().filter(|s| s.1 - s.0 >= 1.5).map(|s| format!("{} for {}", clock(s.0), length(s.1 - s.0))).collect();
    if !long.is_empty() {
        let more = if long.len() > 8 { format!(" and {} more", long.len() - 8) } else { String::new() };
        out += &format!("; silent at {}{more}", long.iter().take(8).cloned().collect::<Vec<_>>().join(", "));
    }
    out
}

fn line(l: &Line) -> String {
    format!("[{}] {}", clock(l.at), l.text.trim())
}

/// How the person gets the words, where the recogniser is missing.
pub fn no_words(why: &Readiness) -> String {
    match why {
        Readiness::NeedsModel(offer) => format!(
            "What was said is not written down: the speech model is not on this computer yet. The person gets it with /voice (once, {} MB from {}); then listen writes words too.",
            offer.bytes.saturating_sub(offer.done).div_ceil(1_000_000),
            offer.host
        ),
        Readiness::Unavailable(error) => format!("What was said is not written down: {}. {}.", error.message.trim_end_matches('.'), error.fix.trim_end_matches('.')),
        Readiness::Ready => "What was said is not written down.".into(),
    }
}

/// Everything about one stretch. `whom`: "Firefox".
pub fn told(heard: &Heard, whom: &str) -> String {
    let mut out = format!("Heard {whom} for {} ({} to {}).", length(heard.to - heard.from), clock(heard.from), clock(heard.to));
    if let Some(why) = &heard.ended {
        out += &format!(" Listening ended: {}.", why.trim_end_matches('.'));
    }
    let spoken = !heard.lines.is_empty() || !heard.unfinished.is_empty();
    if let Some(why) = heard.doubt {
        // First of all: nobody is to take it for a fact about the program.
        let spans: Vec<String> = heard.unsure.iter().take(8).map(|u| format!("{} to {}", clock(u.0), clock(u.1))).collect();
        let more = if heard.unsure.len() > 8 { format!(" and {} more", heard.unsure.len() - 8) } else { String::new() };
        out += &format!("\nNOT KNOWN, and not to be called silence: {}{more}. {why}", spans.join(", "));
    }
    if heard.silence() && heard.doubt.is_none() {
        out += " Nothing was heard: silence all the time.";
        if heard.open == Some(false) {
            out += &format!(" {whom} has no sound open now, so nothing is playing there.");
        }
    } else if heard.silence() {
        out += "\nNothing came in all that time.";
    }
    if spoken {
        out += "\n\nSaid (time in this listening):";
        for l in &heard.lines {
            out += &format!("\n{}", line(l));
        }
        if !heard.unfinished.is_empty() {
            out += &format!("\n[now] {} …", heard.unfinished);
        }
    }
    match &heard.written {
        Written::Upto(at) if heard.to - at > 1.0 => out += &format!("\n\nWords are written down up to {} so far; listen again for the rest.", clock(*at)),
        Written::Upto(_) if !spoken && !heard.silence() => out += if heard.doubt.is_none() { "\n\nNobody speaks in it." } else { "\n\nNobody speaks in what came." },
        Written::Cannot(why) => out += &format!("\n\n{}", no_words(why)),
        _ => {}
    }
    if heard.silence() {
        return out;
    }
    match &heard.sounds {
        // Close measures where the sound itself is what matters.
        Some(sounds) if !spoken && heard.doubt.is_none() => out += &format!("\n\nSound:\n{}", sounds.facts(heard.from)),
        _ => {
            out += "\n\nSound:";
            for b in joined(&heard.briefs) {
                out += &format!("\n{}", brief(&b, &heard.unsure));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn heard(lines: Vec<Line>, briefs: Vec<Brief>) -> Heard {
        Heard { from: 60.0, to: 60.0 + briefs.iter().map(|b| b.to - b.from).sum::<f64>(), lines, unfinished: String::new(), briefs, sounds: None, written: Written::No, ended: None, open: None, unsure: Vec::new(), doubt: None }
    }

    fn piece(n: usize, loud: Option<f32>, beat: Option<f32>, silent: Vec<(f64, f64)>) -> Brief {
        Brief { from: 60.0 * n as f64, to: 60.0 * (n + 1) as f64, loud, beat, silent }
    }

    #[test]
    fn minutes_that_sound_alike_are_one_line() {
        let all = vec![piece(1, Some(-18.0), None, vec![]), piece(2, Some(-19.0), None, vec![(130.0, 133.0), (140.0, 140.5)]), piece(3, Some(-12.0), Some(120.0), vec![]), piece(4, None, None, vec![(240.0, 300.0)])];
        let text = told(&heard(vec![Line { at: 65.0, to: 66.0, text: "Hello there.".into() }], all), "Firefox");
        assert!(text.starts_with("Heard Firefox for 4 min 0 s (1:00 to 5:00)."), "{text}");
        assert!(text.contains("\n[1:05] Hello there."), "{text}");
        assert!(text.contains("\n1:00 to 3:00: -18 LUFS, no steady beat; silent at 2:10 for 3 s\n3:00 to 4:00: -12 LUFS, a steady beat of 120 a minute"), "{text}");
        assert!(text.ends_with("4:00 to 5:00: silent"), "{text}");
    }

    #[test]
    fn silence_says_whether_the_program_plays_at_all() {
        let mut quiet = heard(vec![], vec![piece(1, None, None, vec![(60.0, 120.0)])]);
        quiet.open = Some(false);
        let text = told(&quiet, "VLC");
        assert!(text.contains("silence all the time. VLC has no sound open now") && !text.contains("LUFS"), "{text}");
        // The system says otherwise: then it is not known.
        (quiet.open, quiet.unsure, quiet.doubt) = (Some(true), vec![(60.0, 120.0)], Some("It plays."));
        let text = told(&quiet, "VLC");
        assert!(text.contains("NOT KNOWN, and not to be called silence: 1:00 to 2:00. It plays.") && !text.contains("silence all") && !text.contains("silent"), "{text}");
    }

    #[test]
    fn a_hole_in_the_sound_is_no_pause() {
        let mut holed = heard(vec![], vec![piece(1, Some(-18.0), None, vec![(62.0, 65.0), (80.0, 118.0)])]);
        (holed.unsure, holed.doubt) = (vec![(85.0, 118.0)], Some("It hung."));
        let text = told(&holed, "VLC");
        assert!(text.contains("silence: 1:25 to 1:58. It hung."), "{text}");
        assert!(text.contains("silent at 1:02 for 3 s, 1:20 for 5 s") && !text.contains("38 s"), "{text}");
        assert!(brief(&piece(1, None, None, vec![(60.0, 120.0)]), &holed.unsure).ends_with("nothing came"));
    }

    #[test]
    fn without_the_model_it_says_how_to_get_it() {
        let offer = meccha_voice::ModelOffer { name: "M".into(), credit: String::new(), bytes: 545_000_000, done: 0, host: "example.org".into(), folder: Default::default() };
        let mut some = heard(vec![], vec![piece(1, Some(-20.0), None, vec![])]);
        some.written = Written::Cannot(Readiness::NeedsModel(offer));
        let text = told(&some, "VLC");
        assert!(text.contains("/voice (once, 545 MB from example.org)"), "{text}");
    }

    #[test]
    fn times_read_as_on_a_clock() {
        assert_eq!([clock(7.9), clock(754.0), clock(3723.0)], ["0:07", "12:34", "1:02:03"]);
        assert_eq!([length(2.54), length(30.2), length(190.0)], ["2.5 s", "30 s", "3 min 10 s"]);
    }
}
