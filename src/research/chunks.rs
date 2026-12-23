//! Large pages: an outline plus the BM25-best chunks for a question, with
//! char offsets so the caller can read more.

use super::html::Heading;
use super::query_terms;

/// A slice of the page text between char offsets `start..end`.
#[derive(Debug, Clone, PartialEq)]
pub struct Chunk {
    pub start: usize,
    pub end: usize,
    pub text: String,
    /// The nearest heading above the chunk.
    pub heading: Option<String>,
}

/// Split text into chunks of whole paragraphs, about `target` chars each.
/// A paragraph longer than `target` is its own chunk (cut at `2 * target`).
pub fn chunk_text(text: &str, headings: &[Heading], target: usize) -> Vec<Chunk> {
    let mut chunks = Vec::new();
    let mut cur = String::new();
    let mut cur_start = 0usize;
    let mut pos = 0usize; // char offset of the next paragraph
    let heading_at = |offset: usize| {
        headings.iter().filter(|h| h.offset <= offset).last().map(|h| h.text.clone())
    };
    let flush = |cur: &mut String, start: usize, chunks: &mut Vec<Chunk>| {
        if !cur.trim().is_empty() {
            let len = cur.chars().count();
            chunks.push(Chunk { start, end: start + len, text: std::mem::take(cur), heading: heading_at(start) });
        }
        cur.clear();
    };
    let paragraphs: Vec<&str> = text.split("\n\n").collect();
    for (i, para) in paragraphs.iter().enumerate() {
        let para_len = para.chars().count();
        let starts_section = para.starts_with('#');
        if !cur.is_empty() && (cur.chars().count() + para_len > target || starts_section) {
            flush(&mut cur, cur_start, &mut chunks);
        }
        if cur.is_empty() {
            cur_start = pos;
        } else {
            cur.push_str("\n\n");
        }
        if para_len > target * 2 {
            // Hard-wrap one huge paragraph.
            let chars: Vec<char> = para.chars().collect();
            let mut offset = 0;
            while offset < chars.len() {
                let end = (offset + target * 2).min(chars.len());
                if !cur.is_empty() {
                    flush(&mut cur, cur_start, &mut chunks);
                }
                cur_start = pos + offset;
                cur.extend(&chars[offset..end]);
                offset = end;
            }
        } else {
            cur.push_str(para);
        }
        pos += para_len + if i + 1 < paragraphs.len() { 2 } else { 0 };
    }
    flush(&mut cur, cur_start, &mut chunks);
    chunks
}

fn tokens(text: &str) -> Vec<String> {
    query_terms(text)
        .into_iter()
        .flat_map(|t| {
            // Index both `tokio::select` and its parts.
            let parts: Vec<String> = t
                .split(|c: char| !c.is_alphanumeric())
                .filter(|p| p.len() > 1)
                .map(str::to_string)
                .collect();
            let mut out = vec![t.clone()];
            if parts.len() > 1 || parts.first().map(|p| p != &t).unwrap_or(false) {
                out.extend(parts);
            }
            // Light stemming: "lockfiles" also matches "lockfile".
            let stems: Vec<String> = out
                .iter()
                .filter(|w| w.len() > 4 && w.ends_with('s') && !w.ends_with("ss"))
                .map(|w| w[..w.len() - 1].to_string())
                .collect();
            out.extend(stems);
            out
        })
        .collect()
}

/// BM25 scores of `docs` for `query` (k1 = 1.2, b = 0.75).
pub fn bm25(docs: &[String], query: &str) -> Vec<f64> {
    let q: Vec<String> = {
        let mut q = tokens(query);
        q.sort();
        q.dedup();
        q
    };
    let doc_tokens: Vec<Vec<String>> = docs.iter().map(|d| tokens(d)).collect();
    let n = docs.len() as f64;
    let avg = doc_tokens.iter().map(|d| d.len()).sum::<usize>() as f64 / n.max(1.0);
    let (k1, b) = (1.2, 0.75);
    let df = |term: &str| doc_tokens.iter().filter(|d| d.iter().any(|t| t == term)).count() as f64;
    let idf: Vec<f64> = q.iter().map(|t| ((n - df(t) + 0.5) / (df(t) + 0.5) + 1.0).ln()).collect();
    doc_tokens
        .iter()
        .map(|d| {
            let len = d.len() as f64;
            q.iter()
                .zip(&idf)
                .map(|(term, idf)| {
                    let tf = d.iter().filter(|t| *t == term).count() as f64;
                    if tf == 0.0 {
                        0.0
                    } else {
                        idf * tf * (k1 + 1.0) / (tf + k1 * (1.0 - b + b * len / avg.max(1.0)))
                    }
                })
                .sum()
        })
        .collect()
}

/// The best chunks for `query` within `budget` chars, in document order.
pub fn best_chunks(chunks: &[Chunk], query: &str, budget: usize) -> Vec<Chunk> {
    let docs: Vec<String> = chunks
        .iter()
        .map(|c| match &c.heading {
            // Headings count twice: they name what the section is about.
            Some(h) => format!("{h} {h} {}", c.text),
            None => c.text.clone(),
        })
        .collect();
    let scores = bm25(&docs, query);
    let mut order: Vec<usize> = (0..chunks.len()).filter(|&i| scores[i] > 0.0).collect();
    order.sort_by(|&a, &b| scores[b].partial_cmp(&scores[a]).unwrap_or(std::cmp::Ordering::Equal).then(a.cmp(&b)));
    let mut picked = Vec::new();
    let mut used = 0usize;
    for i in order {
        let len = chunks[i].end - chunks[i].start;
        if used + len > budget && !picked.is_empty() {
            continue;
        }
        used += len;
        picked.push(i);
        if used >= budget {
            break;
        }
    }
    picked.sort();
    picked.into_iter().map(|i| chunks[i].clone()).collect()
}

/// An outline of the headings with their offsets, at most `max` lines.
pub fn outline(headings: &[Heading], max: usize) -> String {
    if headings.is_empty() {
        return String::new();
    }
    let min_level = headings.iter().map(|h| h.level).min().unwrap_or(1);
    // Too many headings: keep the top levels.
    let mut keep_level = 6;
    while keep_level > min_level && headings.iter().filter(|h| h.level <= keep_level).count() > max {
        keep_level -= 1;
    }
    let mut out = String::new();
    let shown: Vec<&Heading> = headings.iter().filter(|h| h.level <= keep_level).collect();
    for h in shown.iter().take(max) {
        out.push_str(&format!(
            "{}- {} (offset {})\n",
            "  ".repeat(h.level - min_level),
            h.text,
            h.offset
        ));
    }
    if shown.len() > max {
        out.push_str(&format!("  … {} more headings\n", shown.len() - max));
    }
    out
}

/// Headings of Markdown text (`# Title` lines outside code fences) with
/// their char offsets: the outline of a cached page needs no stored DOM.
pub fn headings_from_markdown(text: &str) -> Vec<Heading> {
    let mut out = Vec::new();
    let mut offset = 0usize;
    let mut in_fence = false;
    for line in text.split('\n') {
        if line.starts_with("```") {
            in_fence = !in_fence;
        } else if !in_fence {
            let level = line.chars().take_while(|c| *c == '#').count();
            if (1..=6).contains(&level) && line[level..].starts_with(' ') {
                let title = line[level..].trim();
                if !title.is_empty() {
                    out.push(Heading { level, text: title.to_string(), offset });
                }
            }
        }
        offset += line.chars().count() + 1;
    }
    out
}

/// Chars `offset..offset + len` of `text`.
pub fn slice_chars(text: &str, offset: usize, len: usize) -> String {
    text.chars().skip(offset).take(len).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page() -> (String, Vec<Heading>) {
        let mut text = String::new();
        let mut headings = Vec::new();
        for (title, body) in [
            ("Installation", "Add the crate to Cargo.toml and enable the full feature flag for everything."),
            ("Spawning tasks", "Use tokio::spawn to run a future concurrently on the runtime; it returns a JoinHandle."),
            ("Select", "The select! macro waits on multiple concurrent branches, returning when the first branch completes. Cancellation drops the other branches."),
            ("Channels", "mpsc, oneshot, broadcast and watch channels send values between tasks."),
        ] {
            if !text.is_empty() {
                text.push_str("\n\n");
            }
            headings.push(Heading { level: 2, text: title.to_string(), offset: text.chars().count() });
            text.push_str(&format!("## {title}\n\n{body}"));
        }
        (text, headings)
    }

    #[test]
    fn chunks_keep_offsets_and_headings() {
        let (text, headings) = page();
        let chunks = chunk_text(&text, &headings, 60);
        assert!(chunks.len() >= 4);
        for c in &chunks {
            assert_eq!(slice_chars(&text, c.start, c.end - c.start), c.text, "offsets must address the text");
        }
        let select = chunks.iter().find(|c| c.text.contains("select! macro")).unwrap();
        assert_eq!(select.heading.as_deref(), Some("Select"));
    }

    #[test]
    fn bm25_picks_the_relevant_section() {
        let (text, headings) = page();
        let chunks = chunk_text(&text, &headings, 200);
        let best = best_chunks(&chunks, "how does select cancellation work", 150);
        assert!(!best.is_empty());
        assert!(best[0].text.contains("select! macro"), "{best:?}");
        assert!(best.iter().all(|c| !c.text.contains("Channels")));
        let scores = bm25(&["using lockfiles".into(), "gamma".into()], "lockfile");
        assert!(scores[0] > 0.0, "plural matches singular");
        let scores = bm25(&["alpha beta".into(), "gamma".into()], "beta");
        assert!(scores[0] > 0.0 && scores[1] == 0.0);
        assert!(best_chunks(&chunks, "zzzz", 100).is_empty());
    }

    #[test]
    fn outline_lists_headings_with_offsets() {
        let (_, headings) = page();
        let out = outline(&headings, 10);
        assert!(out.starts_with("- Installation (offset 0)\n"), "{out}");
        assert!(out.contains("- Select (offset "));
        let many: Vec<Heading> = (0..30)
            .map(|i| Heading { level: if i % 5 == 0 { 2 } else { 3 }, text: format!("H{i}"), offset: i * 10 })
            .collect();
        let out = outline(&many, 10);
        assert_eq!(out.lines().count(), 6, "{out}");
    }

    #[test]
    fn markdown_headings_match_extraction_offsets() {
        let (text, headings) = page();
        assert_eq!(headings_from_markdown(&text), headings);
        let fenced = "intro\n\n```\n# not a heading\n```\n\n### Real";
        let found = headings_from_markdown(fenced);
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].level, found[0].text.as_str()), (3, "Real"));
        assert!(slice_chars(fenced, found[0].offset, 8).starts_with("### Real"));
    }

    #[test]
    fn huge_paragraph_is_split() {
        let text = "x".repeat(1000);
        let chunks = chunk_text(&text, &[], 100);
        assert_eq!(chunks.len(), 5);
        assert_eq!(chunks[4].end, 1000);
    }
}
