use crate::set::Trait;
use crate::{percent, plural, Options, Report, TOP};
use similar::{ChangeTag, TextDiff};
use std::time::Duration;

fn cut(line: &str) -> String {
    let line = line.trim_end_matches(['\n', '\r']);
    if line.chars().count() > 160 { format!("{}…", line.chars().take(160).collect::<String>()) } else { line.to_string() }
}

pub fn measure(text: &str, options: &Options) -> Report {
    let lines: Vec<&str> = text.lines().collect();
    let words = text.split_whitespace().count();
    let longest = lines.iter().map(|l| l.chars().count()).max().unwrap_or(0);
    let blank = lines.iter().filter(|l| l.trim().is_empty()).count();
    let sentences = text.split(['.', '!', '?']).filter(|s| s.split_whitespace().count() > 1).count();
    let mut out = format!("Text: {}, {} blank, {}, longest line {longest} characters", plural(lines.len(), "line"), blank, plural(words, "word"));
    if sentences > 2 {
        out.push_str(&format!(", about {:.0} words a sentence", words as f64 / sentences as f64));
    }
    let tabs = lines.iter().filter(|l| l.starts_with('\t')).count();
    let spaces = lines.iter().filter(|l| l.starts_with(' ')).count();
    if tabs + spaces > 0 {
        out.push_str(if tabs > spaces { ", indented with tabs" } else { ", indented with spaces" });
    }
    out.push_str(if text.contains("\r\n") { ", CRLF line ends" } else { "" });
    out.push_str(if text.ends_with('\n') || text.is_empty() { "." } else { ", no newline at the end." });
    if let Some([from, to, ..]) = options.region {
        for (i, line) in lines.iter().enumerate().skip(from.saturating_sub(1) as usize).take(to.saturating_sub(from.max(1)) as usize + 1).take(400) {
            out.push_str(&format!("\n{:>5} {}", i + 1, line));
        }
    }
    Report::new(out, 1.0, true)
}

pub fn compare(reference: &str, result: &str, options: &Options) -> Report {
    let pick = |t: &str| match options.region {
        Some([from, to, ..]) => t.split_inclusive('\n').skip(from.saturating_sub(1) as usize).take(to.saturating_sub(from.max(1)) as usize + 1).collect::<String>(),
        None => t.to_string(),
    };
    let (reference, result) = (pick(reference), pick(result));
    let diff = TextDiff::configure().timeout(Duration::from_secs(5)).diff_lines(&reference, &result);
    let same = reference == result;
    let mut hunks = Vec::new();
    for group in diff.grouped_ops(0) {
        let (mut wanted, mut got) = (Vec::new(), Vec::new());
        let at = group.first().map(|op| op.old_range().start + 1).unwrap_or(1);
        for op in &group {
            for change in diff.iter_changes(op) {
                match change.tag() {
                    ChangeTag::Delete => wanted.push(change.value().to_string()),
                    ChangeTag::Insert => got.push(change.value().to_string()),
                    ChangeTag::Equal => {}
                }
            }
        }
        hunks.push((at, wanted, got));
    }
    let lines: usize = hunks.iter().map(|(_, w, g)| w.len().max(g.len())).sum();
    let likeness = f64::from(diff.ratio());
    if same {
        return Report::new("Identical text.".to_string(), 1.0, true);
    }
    let mut out = format!("Text: {} the same, {} in {}. Reference {}, result {}.", percent(likeness, same), if lines == 1 { "1 line differs".to_string() } else { format!("{lines} lines differ") }, plural(hunks.len(), "place"), plural(reference.lines().count(), "line"), plural(result.lines().count(), "line"));
    if reference.split_whitespace().eq(result.split_whitespace()) {
        out.push_str(" Only spacing or line ends differ.");
    }
    hunks.sort_by_key(|(at, w, g)| (std::cmp::Reverse(w.len().max(g.len())), *at));
    for (n, (at, wanted, got)) in hunks.iter().take(TOP).enumerate() {
        out.push_str(&format!("\n{}. at reference line {at}:", n + 1));
        for (label, side) in [("reference", wanted), ("result", got)] {
            if side.is_empty() {
                out.push_str(&format!("\n   {label}: (nothing)"));
            }
            for line in side.iter().take(6) {
                out.push_str(&format!("\n   {label}: {}", cut(line)));
            }
            if side.len() > 6 {
                out.push_str(&format!("\n   {label}: … {} more", side.len() - 6));
            }
        }
    }
    if hunks.len() > TOP {
        out.push_str(&format!("\n… and {} smaller. Compare again after fixing these.", plural(hunks.len() - TOP, "difference")));
    }
    Report::new(out, likeness, false)
}

/// What makes texts of one kind belong together, prose or code.
pub fn traits(text: &str) -> Vec<Trait> {
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    let words: Vec<&str> = text.split_whitespace().filter(|w| w.chars().any(char::is_alphanumeric)).collect();
    let sentences = text.split(['.', '!', '?', '\n']).filter(|s| s.split_whitespace().count() > 1).count().max(1) as f64;
    let n = words.len().max(1) as f64;
    let marks = |set: &[char]| text.chars().filter(|c| set.contains(c)).count() as f64 * 100.0 / n;
    let mut own: Vec<String> = words.iter().take(1_000).map(|w| w.to_lowercase()).collect();
    let counted = own.len().max(1) as f64;
    own.sort();
    own.dedup();
    let share = |f: &dyn Fn(&str) -> bool| lines.iter().filter(|l| f(l)).count() as f64 * 100.0 / lines.len().max(1) as f64;
    let less = ["Fewer.", "More."];
    vec![
        Trait::new("length", n, n * 0.1, " words", ["Shorter.", "Longer."]),
        Trait::new("words in a sentence", n / sentences, 2.0, "", ["Shorter sentences.", "Longer sentences."]),
        Trait::new("letters in a word", words.iter().map(|w| w.chars().count()).sum::<usize>() as f64 / n, 0.4, "", ["Shorter, plainer words.", "More specific words."]),
        Trait::new("different words", own.len() as f64 * 100.0 / counted, 8.0, "%", ["Reuse the same terms.", "Less repetition."]),
        Trait::new("letters in a line", lines.iter().map(|l| l.chars().count()).sum::<usize>() as f64 / lines.len().max(1) as f64, 8.0, "", ["Shorter lines.", "Longer lines."]),
        Trait::new("empty lines", text.lines().filter(|l| l.trim().is_empty()).count() as f64 * 100.0 / text.lines().count().max(1) as f64, 6.0, "%", less),
        Trait::new("headings", share(&|l| l.starts_with('#')), 4.0, "% of lines", less),
        Trait::new("list items", share(&|l| l.trim_start().starts_with(['-', '*', '•']) || l.trim_start().split_once(['.', ')']).is_some_and(|(d, _)| !d.is_empty() && d.chars().all(|c| c.is_ascii_digit()))), 8.0, "% of lines", less),
        Trait::new("indented lines", share(&|l| l.starts_with([' ', '\t'])), 8.0, "%", less),
        Trait::new("commas", marks(&[',']), 1.5, " in 100 words", less),
        Trait::new("dashes, colons and semicolons", marks(&['—', '–', ':', ';']), 1.5, " in 100 words", less),
        Trait::new("exclamation and question marks", marks(&['!', '?']), 1.0, " in 100 words", less),
        Trait::new("brackets and quotes", marks(&['(', ')', '[', ']', '{', '}', '"', '“', '”']), 3.0, " in 100 words", less),
        Trait::new("numbers", words.iter().filter(|w| w.chars().any(|c| c.is_ascii_digit())).count() as f64 * 100.0 / n, 3.0, " in 100 words", less),
    ]
}
