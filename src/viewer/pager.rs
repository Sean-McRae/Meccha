//! Pure scroll and search math for the viewer.

/// Highest valid top line for a document of `total` lines in `height` rows.
pub fn max_top(total: usize, height: usize) -> usize {
    total.saturating_sub(height.max(1))
}

/// Clamp `top` after a scroll by `delta` lines.
pub fn scrolled(top: usize, delta: isize, total: usize, height: usize) -> usize {
    let next = top as isize + delta;
    (next.max(0) as usize).min(max_top(total, height))
}

/// The smallest scroll change that brings lines `start..end` into view,
/// preferring the start when the block is taller than the viewport.
pub fn reveal(top: usize, start: usize, end: usize, total: usize, height: usize) -> usize {
    let height = height.max(1);
    let end = end.max(start + 1);
    let mut top = top;
    if end > top + height {
        top = end - height;
    }
    if start < top {
        top = start;
    }
    top.min(max_top(total, height))
}

/// Footer position label: `42–80 of 310 · 25%`, or `310 lines` when it all fits.
pub fn position_label(top: usize, height: usize, total: usize) -> String {
    if total <= height {
        return format!("{total} line{}", if total == 1 { "" } else { "s" });
    }
    let first = top + 1;
    let last = (top + height).min(total);
    let max = max_top(total, height).max(1);
    // Floor, so 100% means the very bottom.
    let pct = top * 100 / max;
    format!("{first}–{last} of {total} · {}%", pct.min(100))
}

/// One search hit: line index and the char range within the line's plain text.
#[derive(Clone, Debug, PartialEq)]
pub struct Hit {
    pub line: usize,
    pub start: usize,
    pub len: usize,
}

/// Smart-case search: case-insensitive unless the query has an uppercase char.
pub fn find(lines: &[String], query: &str) -> Vec<Hit> {
    if query.is_empty() {
        return Vec::new();
    }
    let sensitive = query.chars().any(|c| c.is_uppercase());
    let fold = |c: char| if sensitive { c } else { c.to_lowercase().next().unwrap_or(c) };
    let needle: Vec<char> = query.chars().map(fold).collect();
    let mut hits = Vec::new();
    for (line_no, line) in lines.iter().enumerate() {
        let hay: Vec<char> = line.chars().map(fold).collect();
        if hay.len() < needle.len() {
            continue;
        }
        let mut i = 0;
        while i + needle.len() <= hay.len() {
            if hay[i..i + needle.len()] == needle[..] {
                hits.push(Hit { line: line_no, start: i, len: needle.len() });
                i += needle.len();
            } else {
                i += 1;
            }
        }
    }
    hits
}

/// Index of the first hit at or after `line` (wrapping), for `n`.
pub fn next_hit(hits: &[Hit], line: usize) -> Option<usize> {
    if hits.is_empty() {
        return None;
    }
    hits.iter().position(|h| h.line >= line).or(Some(0))
}

/// Index of the last hit before `line` (wrapping), for `N`.
pub fn prev_hit(hits: &[Hit], line: usize) -> Option<usize> {
    if hits.is_empty() {
        return None;
    }
    hits.iter().rposition(|h| h.line < line).or(Some(hits.len() - 1))
}

/// Re-render a line's plain text with its hits highlighted (reverse video;
/// the current hit also bold).
pub fn highlight(plain: &str, hits: &[&Hit], current: Option<&Hit>) -> String {
    let chars: Vec<char> = plain.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    let mut sorted: Vec<&&Hit> = hits.iter().collect();
    sorted.sort_by_key(|h| h.start);
    for hit in sorted {
        if hit.start < i {
            continue;
        }
        out.extend(&chars[i..hit.start.min(chars.len())]);
        let end = (hit.start + hit.len).min(chars.len());
        let is_current = current.map(|c| c == *hit).unwrap_or(false);
        out.push_str(if is_current { "\x1b[1;7m" } else { "\x1b[7m" });
        out.extend(&chars[hit.start.min(chars.len())..end]);
        out.push_str("\x1b[0m");
        i = end;
    }
    if i < chars.len() {
        out.extend(&chars[i..]);
    }
    out
}

/// Highlight hits inside an already-styled line, keeping its own styling.
/// Other hits use reverse video; the current hit a bright marker background.
pub fn highlight_styled(styled: &str, hits: &[&Hit], current: Option<&Hit>, color: bool) -> String {
    let on_for = |hit: &Hit| -> &'static str {
        if current.map(|c| c == hit).unwrap_or(false) {
            if color { "\x1b[1;30;103m" } else { "\x1b[1;7m" }
        } else {
            "\x1b[7m"
        }
    };
    let off = "\x1b[22;27;39;49m";
    let mut out = String::with_capacity(styled.len() + 32);
    let mut col = 0usize; // visible char index
    let mut active: Option<&Hit> = None;
    let mut chars = styled.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' && chars.peek() == Some(&'[') {
            out.push(ch);
            out.push(chars.next().unwrap());
            for next in chars.by_ref() {
                out.push(next);
                if next.is_ascii_alphabetic() || next == '~' {
                    break;
                }
            }
            // The line's own styling may reset ours mid-hit; re-assert it.
            if let Some(hit) = active {
                out.push_str(on_for(hit));
            }
            continue;
        }
        if active.is_none() {
            if let Some(hit) = hits.iter().find(|h| h.start == col && h.len > 0) {
                active = Some(hit);
                out.push_str(on_for(hit));
            }
        }
        out.push(ch);
        col += 1;
        if let Some(hit) = active {
            if col >= hit.start + hit.len {
                active = None;
                out.push_str(off);
            }
        }
    }
    if active.is_some() {
        out.push_str(off);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scroll_is_clamped() {
        assert_eq!(scrolled(0, -5, 100, 20), 0);
        assert_eq!(scrolled(70, 50, 100, 20), 80);
        assert_eq!(scrolled(0, 5, 10, 20), 0);
        assert_eq!(max_top(10, 20), 0);
    }

    #[test]
    fn reveal_moves_minimally() {
        // Already visible: no change.
        assert_eq!(reveal(10, 12, 15, 100, 20), 10);
        // Below: scroll so the end is on the last row.
        assert_eq!(reveal(0, 25, 30, 100, 20), 10);
        // Above: scroll to the start.
        assert_eq!(reveal(50, 40, 42, 100, 20), 40);
        // Taller than the view: start wins.
        assert_eq!(reveal(0, 30, 90, 100, 20), 30);
    }

    #[test]
    fn position_label_reads_well() {
        assert_eq!(position_label(0, 20, 12), "12 lines");
        assert_eq!(position_label(0, 20, 100), "1–20 of 100 · 0%");
        assert_eq!(position_label(80, 20, 100), "81–100 of 100 · 100%");
        assert_eq!(position_label(40, 20, 100), "41–60 of 100 · 50%");
    }

    #[test]
    fn search_is_smart_case_and_wraps() {
        let lines: Vec<String> = vec!["Foo bar".into(), "nothing".into(), "foo FOO".into()];
        let hits = find(&lines, "foo");
        assert_eq!(hits.len(), 3);
        assert_eq!(find(&lines, "FOO").len(), 1);
        assert_eq!(next_hit(&hits, 1), Some(1));
        assert_eq!(next_hit(&hits, 3), Some(0));
        assert_eq!(prev_hit(&hits, 0), Some(2));
        assert_eq!(prev_hit(&hits, 2), Some(0));
        let line_hits: Vec<&Hit> = hits.iter().filter(|h| h.line == 2).collect();
        assert_eq!(highlight(&lines[2], &line_hits, None), "\x1b[7mfoo\x1b[0m \x1b[7mFOO\x1b[0m");
    }

    #[test]
    fn styled_highlight_keeps_line_styling() {
        let hit = Hit { line: 0, start: 2, len: 3 };
        let out = highlight_styled("\x1b[3mab\x1b[0mcde", &[&hit], None, false);
        assert_eq!(out, "\x1b[3mab\x1b[0m\x1b[7mcde\x1b[22;27;39;49m");
        let out = highlight_styled("\x1b[3mabcd\x1b[0mef", &[&Hit { line: 0, start: 1, len: 4 }], None, false);
        // The reset inside the hit is followed by the highlight again.
        assert!(out.contains("\x1b[0m\x1b[7m"));
    }

    #[test]
    fn search_handles_wide_chars() {
        let lines: Vec<String> = vec!["日本語 text".into()];
        let hits = find(&lines, "本語");
        assert_eq!(hits, vec![Hit { line: 0, start: 1, len: 2 }]);
    }
}
