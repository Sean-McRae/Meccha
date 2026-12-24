//! `PdfFile.sync_to_disk_sync`: browser-use renders `.pdf` files from a
//! markdown subset with reportlab (`SimpleDocTemplate(pagesize=letter)`,
//! the sample stylesheet). This writes the same story: `#`/`##`/`###`
//! headings as Title/Heading1/Heading2, `-`/`*` bullets as `• text`, fenced
//! code in Courier, blank lines as 6 pt spacers, `**bold**`, `*italic*` and
//! `` `code` `` inline, word-wrapped Helvetica on Letter pages with 1-inch
//! margins. The bytes differ from reportlab's; the content and layout rules
//! are the same.

use regex::Regex;
use std::sync::OnceLock;

const PAGE_W: f64 = 612.0;
const PAGE_H: f64 = 792.0;
// 1-inch margins plus the frame's 6 pt padding.
const X0: f64 = 78.0;
const WIDTH: f64 = 456.0;
const TOP: f64 = 714.0;
const BOTTOM: f64 = 78.0;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Font {
    Regular,
    Bold,
    Italic,
    BoldItalic,
    Courier,
}

impl Font {
    fn res(self) -> &'static str {
        match self {
            Font::Regular => "F1",
            Font::Bold => "F2",
            Font::Italic => "F3",
            Font::BoldItalic => "F4",
            Font::Courier => "F5",
        }
    }
    fn with(self, bold: bool, italic: bool) -> Font {
        if self == Font::Courier {
            return Font::Courier;
        }
        let b = bold || matches!(self, Font::Bold | Font::BoldItalic);
        let i = italic || matches!(self, Font::Italic | Font::BoldItalic);
        match (b, i) {
            (true, true) => Font::BoldItalic,
            (true, false) => Font::Bold,
            (false, true) => Font::Italic,
            (false, false) => Font::Regular,
        }
    }
}

const HELV: [u16; 95] = [
    278, 278, 355, 556, 556, 889, 667, 191, 333, 333, 389, 584, 278, 333, 278, 278, 556, 556, 556,
    556, 556, 556, 556, 556, 556, 556, 278, 278, 584, 584, 584, 556, 1015, 667, 667, 722, 722, 667,
    611, 778, 722, 278, 500, 667, 556, 833, 722, 778, 667, 778, 722, 667, 611, 722, 667, 944, 667,
    667, 611, 278, 278, 278, 469, 556, 333, 556, 556, 500, 556, 556, 278, 556, 556, 222, 222, 500,
    222, 833, 556, 556, 556, 556, 333, 500, 278, 556, 500, 722, 500, 500, 500, 334, 260, 334, 584,
];
const HELV_BOLD: [u16; 95] = [
    278, 333, 474, 556, 556, 889, 722, 238, 333, 333, 389, 584, 278, 333, 278, 278, 556, 556, 556,
    556, 556, 556, 556, 556, 556, 556, 333, 333, 584, 584, 584, 611, 975, 722, 722, 722, 722, 667,
    611, 778, 722, 278, 556, 722, 611, 833, 722, 778, 667, 778, 722, 667, 611, 722, 667, 944, 667,
    667, 611, 333, 278, 333, 584, 556, 333, 556, 611, 556, 611, 556, 333, 611, 611, 278, 278, 556,
    278, 889, 611, 611, 611, 611, 389, 556, 333, 611, 556, 778, 556, 556, 500, 389, 280, 389, 584,
];

fn char_width(c: char, font: Font, size: f64) -> f64 {
    let units = match font {
        Font::Courier => 600,
        Font::Bold | Font::BoldItalic => match c as u32 {
            32..=126 => HELV_BOLD[(c as u32 - 32) as usize],
            _ => 556,
        },
        _ => match c as u32 {
            32..=126 => HELV[(c as u32 - 32) as usize],
            _ => 556,
        },
    };
    units as f64 * size / 1000.0
}

/// WinAnsiEncoding byte for a character (`?` when it has none).
fn win_ansi(c: char) -> u8 {
    match c {
        ' '..='~' => c as u8,
        '\u{a0}'..='\u{ff}' => c as u32 as u8,
        '\u{20ac}' => 0x80,
        '\u{2026}' => 0x85,
        '\u{2018}' => 0x91,
        '\u{2019}' => 0x92,
        '\u{201c}' => 0x93,
        '\u{201d}' => 0x94,
        '\u{2022}' => 0x95,
        '\u{2013}' => 0x96,
        '\u{2014}' => 0x97,
        '\u{2122}' => 0x99,
        _ => b'?',
    }
}

struct Style {
    font: Font,
    size: f64,
    leading: f64,
    space_before: f64,
    space_after: f64,
    left_indent: f64,
    center: bool,
}

const NORMAL: Style = Style { font: Font::Regular, size: 10.0, leading: 12.0, space_before: 0.0, space_after: 0.0, left_indent: 0.0, center: false };
const TITLE: Style = Style { font: Font::Bold, size: 18.0, leading: 22.0, space_before: 0.0, space_after: 6.0, left_indent: 0.0, center: true };
const HEADING1: Style = Style { font: Font::Bold, size: 18.0, leading: 22.0, space_before: 0.0, space_after: 6.0, left_indent: 0.0, center: false };
const HEADING2: Style = Style { font: Font::Bold, size: 14.0, leading: 18.0, space_before: 12.0, space_after: 6.0, left_indent: 0.0, center: false };
const CODE: Style = Style { font: Font::Courier, size: 8.0, leading: 8.8, space_before: 0.0, space_after: 0.0, left_indent: 36.0, center: false };

enum Flowable {
    Spacer(f64),
    Para(&'static Style, Vec<(char, Font)>),
}

const B_ON: char = '\u{e000}';
const B_OFF: char = '\u{e001}';
const I_ON: char = '\u{e002}';
const I_OFF: char = '\u{e003}';

/// browser-use: _markdown_inline_to_rml, as styled characters.
fn inline_runs(text: &str, base: Font) -> Vec<(char, Font)> {
    static CODE_RE: OnceLock<Regex> = OnceLock::new();
    static BOLD_RE: OnceLock<Regex> = OnceLock::new();
    let code_re = CODE_RE.get_or_init(|| Regex::new(r"`[^`]+`").unwrap());
    let bold_re = BOLD_RE.get_or_init(|| Regex::new(r"\*\*([^\s*/](?:[^*]*[^\s*])?)\*\*").unwrap());
    let mut parts: Vec<(bool, String)> = Vec::new();
    let mut last = 0;
    for m in code_re.find_iter(text) {
        parts.push((false, text[last..m.start()].to_string()));
        parts.push((true, text[m.start() + 1..m.end() - 1].to_string()));
        last = m.end();
    }
    parts.push((false, text[last..].to_string()));
    let mut out = Vec::new();
    for (is_code, part) in parts {
        if is_code {
            out.extend(part.chars().map(|c| (c, Font::Courier)));
            continue;
        }
        let bolded = bold_re.replace_all(&part, format!("{B_ON}$1{B_OFF}").as_str()).into_owned();
        let italic = italicize(&bolded);
        let (mut b, mut i) = (false, false);
        for c in italic.chars() {
            match c {
                B_ON => b = true,
                B_OFF => b = false,
                I_ON => i = true,
                I_OFF => i = false,
                c => out.push((c, base.with(b, i))),
            }
        }
    }
    out
}

/// `re.sub(r'(?<!\*)\*([^\s*](?:[^*]*[^\s*])?)\*(?!\*)', r'<i>\1</i>', s)`.
fn italicize(s: &str) -> String {
    let c: Vec<char> = s.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < c.len() {
        if c[i] == '*' && (i == 0 || c[i - 1] != '*') {
            if let Some(off) = c[i + 1..].iter().position(|&x| x == '*') {
                let j = i + 1 + off;
                let content = &c[i + 1..j];
                let ok = !content.is_empty()
                    && !content[0].is_whitespace()
                    && !content[content.len() - 1].is_whitespace()
                    && c.get(j + 1) != Some(&'*');
                if ok {
                    out.push(I_ON);
                    out.extend(content.iter());
                    out.push(I_OFF);
                    i = j + 1;
                    continue;
                }
            }
        }
        out.push(c[i]);
        i += 1;
    }
    out
}

fn story(content: &str) -> Vec<Flowable> {
    static BULLET: OnceLock<Regex> = OnceLock::new();
    let bullet = BULLET.get_or_init(|| Regex::new(r"^(\s*)[-*]\s+(.*)$").unwrap());
    let mut out = Vec::new();
    let mut in_fence = false;
    for line in content.split('\n') {
        let stripped = super::registry::py_strip(line);
        if stripped.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if stripped.is_empty() {
            out.push(Flowable::Spacer(6.0));
            continue;
        }
        if in_fence {
            out.push(Flowable::Para(&CODE, line.chars().map(|c| (c, Font::Courier)).collect()));
            continue;
        }
        let (text, level) = super::fs::split_heading(line);
        if let Some(level) = level {
            let style: &'static Style = match level {
                1 => &TITLE,
                2 => &HEADING1,
                _ => &HEADING2,
            };
            out.push(Flowable::Para(style, inline_runs(text, style.font)));
            continue;
        }
        if let Some(m) = bullet.captures(line) {
            let mut runs: Vec<(char, Font)> = "\u{2022} ".chars().map(|c| (c, Font::Regular)).collect();
            runs.extend(inline_runs(&m[2], Font::Regular));
            out.push(Flowable::Para(&NORMAL, runs));
            continue;
        }
        out.push(Flowable::Para(&NORMAL, inline_runs(line, Font::Regular)));
    }
    out
}

/// Paragraph words (whitespace collapsed, as reportlab does) wrapped to
/// `width`.
fn wrap(runs: &[(char, Font)], size: f64, width: f64) -> Vec<Vec<Vec<(char, Font)>>> {
    let mut words: Vec<Vec<(char, Font)>> = Vec::new();
    let mut cur = Vec::new();
    for &(c, f) in runs {
        if c.is_whitespace() {
            if !cur.is_empty() {
                words.push(std::mem::take(&mut cur));
            }
        } else {
            cur.push((c, f));
        }
    }
    if !cur.is_empty() {
        words.push(cur);
    }
    let w = |word: &[(char, Font)]| word.iter().map(|&(c, f)| char_width(c, f, size)).sum::<f64>();
    let mut lines: Vec<Vec<Vec<(char, Font)>>> = Vec::new();
    let mut line: Vec<Vec<(char, Font)>> = Vec::new();
    let mut lw = 0.0;
    for word in words {
        let ww = w(&word);
        let space = char_width(' ', word[0].1, size);
        if !line.is_empty() && lw + space + ww > width {
            lines.push(std::mem::take(&mut line));
            lw = 0.0;
        }
        lw += if line.is_empty() { ww } else { space + ww };
        line.push(word);
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}

fn pdf_string(chars: &[(char, Font)]) -> Vec<u8> {
    let mut out = vec![b'('];
    for &(c, _) in chars {
        let b = win_ansi(c);
        if matches!(b, b'(' | b')' | b'\\') {
            out.push(b'\\');
        }
        out.push(b);
    }
    out.push(b')');
    out
}

/// The PDF bytes for markdown `content`.
pub fn markdown_pdf(content: &str) -> Vec<u8> {
    let mut pages: Vec<Vec<u8>> = vec![Vec::new()];
    let mut y = TOP;
    let mut at_top = true;
    for f in story(content) {
        match f {
            Flowable::Spacer(h) => {
                if y - h < BOTTOM {
                    pages.push(Vec::new());
                    y = TOP;
                    at_top = true;
                    continue;
                }
                y -= h;
                at_top = false;
            }
            Flowable::Para(style, runs) => {
                if !at_top {
                    y -= style.space_before;
                }
                let width = WIDTH - style.left_indent;
                for line in wrap(&runs, style.size, width) {
                    if y - style.leading < BOTTOM {
                        pages.push(Vec::new());
                        y = TOP;
                    }
                    let baseline = y - style.size;
                    let lw: f64 = line
                        .iter()
                        .map(|word| word.iter().map(|&(c, f)| char_width(c, f, style.size)).sum::<f64>())
                        .sum::<f64>()
                        + (line.len().saturating_sub(1)) as f64 * char_width(' ', style.font, style.size);
                    let mut x = X0 + style.left_indent;
                    if style.center {
                        x += ((width - lw) / 2.0).max(0.0);
                    }
                    let page = pages.last_mut().unwrap();
                    // One text object per same-font span.
                    let mut spans: Vec<(Font, Vec<(char, Font)>)> = Vec::new();
                    for (wi, word) in line.iter().enumerate() {
                        if wi > 0 {
                            let f = word[0].1;
                            match spans.last_mut() {
                                Some((sf, s)) if *sf == f => s.push((' ', f)),
                                _ => spans.push((f, vec![(' ', f)])),
                            }
                        }
                        for &(c, f) in word {
                            match spans.last_mut() {
                                Some((sf, s)) if *sf == f => s.push((c, f)),
                                _ => spans.push((f, vec![(c, f)])),
                            }
                        }
                    }
                    for (f, s) in spans {
                        page.extend_from_slice(
                            format!("BT /{} {} Tf 1 0 0 1 {:.2} {:.2} Tm ", f.res(), style.size, x, baseline).as_bytes(),
                        );
                        page.extend_from_slice(&pdf_string(&s));
                        page.extend_from_slice(b" Tj ET\n");
                        x += s.iter().map(|&(c, f)| char_width(c, f, style.size)).sum::<f64>();
                    }
                    y -= style.leading;
                }
                y -= style.space_after;
                at_top = false;
            }
        }
    }
    write_pdf(&pages)
}

fn write_pdf(pages: &[Vec<u8>]) -> Vec<u8> {
    let fonts = ["Helvetica", "Helvetica-Bold", "Helvetica-Oblique", "Helvetica-BoldOblique", "Courier"];
    let n = pages.len();
    // 1 catalog, 2 pages, 3..=7 fonts, then (page, content) pairs.
    let first_page = 8;
    let mut objs: Vec<Vec<u8>> = Vec::new();
    objs.push(b"<< /Type /Catalog /Pages 2 0 R >>".to_vec());
    let kids: Vec<String> = (0..n).map(|i| format!("{} 0 R", first_page + 2 * i)).collect();
    objs.push(format!("<< /Type /Pages /Kids [{}] /Count {n} >>", kids.join(" ")).into_bytes());
    for f in fonts {
        objs.push(
            format!("<< /Type /Font /Subtype /Type1 /BaseFont /{f} /Encoding /WinAnsiEncoding >>").into_bytes(),
        );
    }
    for (i, content) in pages.iter().enumerate() {
        let content_id = first_page + 2 * i + 1;
        objs.push(
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {PAGE_W} {PAGE_H}] /Resources << /Font << /F1 3 0 R /F2 4 0 R /F3 5 0 R /F4 6 0 R /F5 7 0 R >> >> /Contents {content_id} 0 R >>"
            )
            .into_bytes(),
        );
        let mut s = format!("<< /Length {} >>\nstream\n", content.len()).into_bytes();
        s.extend_from_slice(content);
        s.extend_from_slice(b"\nendstream");
        objs.push(s);
    }
    let mut out = b"%PDF-1.4\n%\x93\x8c\x8b\x9e\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        out.extend_from_slice(o);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for off in offsets {
        out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes(),
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn styled(s: &str) -> String {
        inline_runs(s, Font::Regular)
            .into_iter()
            .map(|(c, f)| match f {
                Font::Bold => c.to_ascii_uppercase(),
                Font::Italic => '_',
                Font::Courier => '#',
                _ => c,
            })
            .collect()
    }

    #[test]
    fn inline_markdown_like_browser_use() {
        assert_eq!(styled("a **bold** b"), "a BOLD b");
        assert_eq!(styled("2 * 3 * 4"), "2 * 3 * 4");
        assert_eq!(styled("x *it* y"), "x __ y");
        assert_eq!(styled("**/foo/**"), "**/foo/**");
        assert_eq!(styled("`*a*` b"), "### b");
        assert_eq!(styled("snake_case"), "snake_case");
    }

    #[test]
    fn pages_break() {
        let long = "word ".repeat(20000);
        let pdf = markdown_pdf(&long);
        assert!(pdf.starts_with(b"%PDF-1.4"));
        let text = String::from_utf8_lossy(&pdf);
        assert!(text.contains("/Count 2") || text.contains("/Count 3") || text.matches("/Type /Page ").count() > 1);
    }
}
