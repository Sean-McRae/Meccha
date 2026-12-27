//! Whitespace-tolerant matching for Edit, MultiEdit and ApplyPatch.
//!
//! When an `old_string` matches nothing exactly but exactly one span of
//! whole lines in the file equals it up to whitespace (indentation, tabs
//! versus spaces, trailing spaces, runs of spaces), the edit applies there
//! and `new_string` is re-indented to the file's indentation. Saving the
//! round trip in which a model re-reads the file and copies the text again
//! matters most on slow local models. Two or more such spans stay an error:
//! the model has to pick one.

/// Text of `old` and `new` rewritten to apply to `content` exactly: the
/// span's real text and `new` re-indented to match. `None` when no single
/// whole-line span matches.
pub fn rewrite(content: &str, old: &str, new: &str) -> Option<Rewrite> {
    let matches = find_spans(content, old);
    let [span] = matches.as_slice() else { return None };
    let lines: Vec<&str> = split_keep(content);
    let actual: String = lines[span.0..=span.1].concat();
    // Keep the old string's (lack of a) trailing newline.
    let actual = if old.ends_with('\n') || !actual.ends_with('\n') { actual } else { actual.trim_end_matches(['\n', '\r']).to_string() };
    let unit = indent_unit(&content.lines().collect::<Vec<_>>());
    Some(Rewrite { old: actual.clone(), new: reindent(&actual, old, new, unit.as_deref()), first_line: span.0 + 1, last_line: span.1 + 1 })
}

pub struct Rewrite {
    pub old: String,
    pub new: String,
    pub first_line: usize,
    pub last_line: usize,
}

impl Rewrite {
    pub fn note(&self) -> String {
        format!(
            "Note: old_string did not match exactly; it was applied to the whitespace-equivalent lines {}–{} and new_string was re-indented to match. Check the result.",
            self.first_line, self.last_line
        )
    }
}

fn squash(line: &str) -> String {
    line.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Lines with their line endings kept.
fn split_keep(text: &str) -> Vec<&str> {
    text.split_inclusive('\n').collect()
}

/// Line ranges (0-based, inclusive) of `content` equal to `old` up to
/// whitespace, whole lines only.
pub fn find_spans(content: &str, old: &str) -> Vec<(usize, usize)> {
    let wanted: Vec<String> = old.trim_end_matches(['\n', '\r']).lines().map(squash).collect();
    // Leading/trailing blank lines in old_string do not anchor anything.
    let first = wanted.iter().position(|l| !l.is_empty());
    let last = wanted.iter().rposition(|l| !l.is_empty());
    let (Some(first), Some(last)) = (first, last) else { return Vec::new() };
    if first != 0 || last + 1 != wanted.len() {
        return Vec::new();
    }
    let have: Vec<String> = content.lines().map(squash).collect();
    let n = wanted.len();
    let mut spans = Vec::new();
    let mut start = 0;
    while start + n <= have.len() {
        if have[start..start + n] == wanted[..] {
            spans.push((start, start + n - 1));
            start += n;
        } else {
            start += 1;
        }
    }
    spans
}

/// The file's indentation unit: a tab, or the smallest run of spaces.
pub fn indent_unit(lines: &[&str]) -> Option<String> {
    let mut min_spaces = usize::MAX;
    for line in lines {
        let lead: String = line.chars().take_while(|c| *c == ' ' || *c == '\t').collect();
        if lead.is_empty() || line.trim().is_empty() {
            continue;
        }
        if lead.contains('\t') {
            return Some("\t".into());
        }
        min_spaces = min_spaces.min(lead.len());
    }
    (min_spaces != usize::MAX).then(|| " ".repeat(min_spaces))
}

fn depth(lead: &str, unit: &str) -> usize {
    if unit == "\t" {
        lead.chars().map(|c| if c == '\t' { 1.0 } else { 0.25 }).sum::<f64>().round() as usize
    } else {
        let width: usize = lead.chars().map(|c| if c == '\t' { 4 } else { 1 }).sum();
        (width as f64 / unit.len().max(1) as f64).round() as usize
    }
}

fn lead_of(line: &str) -> &str {
    &line[..line.len() - line.trim_start_matches([' ', '\t']).len()]
}

fn first_depth(text: &str, unit: &str) -> Option<usize> {
    text.lines().find(|l| !l.trim().is_empty()).map(|l| depth(lead_of(l), unit))
}

/// `new` moved from `old`'s indentation to `actual`'s, in the file's unit.
/// When old and actual differ by one offset throughout, every new line
/// shifts by it. When they differ line by line (the model flattened or
/// mangled the indentation), each new line takes the offset of the old line
/// it lines up with in a diff of old against new.
pub fn reindent(actual: &str, old: &str, new: &str, file_unit: Option<&str>) -> String {
    let Some(file_unit) = file_unit else { return new.to_string() };
    // Indented alike already (only a line end or a space inside differs): the
    // guessed units may still disagree, and must not move anything.
    if old.lines().zip(actual.lines()).all(|(o, a)| o.trim().is_empty() || lead_of(o) == lead_of(a)) {
        return new.to_string();
    }
    let source_unit = indent_unit(&old.lines().collect::<Vec<_>>())
        .or_else(|| indent_unit(&new.lines().collect::<Vec<_>>()))
        .unwrap_or_else(|| file_unit.to_string());
    if first_depth(actual, file_unit).is_none() || first_depth(old, &source_unit).is_none() {
        return new.to_string();
    }
    // Offset per old line (blank lines take their neighbour's).
    let actual_lines: Vec<&str> = actual.lines().collect();
    let old_lines: Vec<&str> = old.lines().collect();
    let mut offsets: Vec<Option<i64>> = old_lines
        .iter()
        .zip(&actual_lines)
        .map(|(o, a)| (!o.trim().is_empty()).then(|| depth(lead_of(a), file_unit) as i64 - depth(lead_of(o), &source_unit) as i64))
        .collect();
    let mut last = offsets.iter().flatten().next().copied().unwrap_or(0);
    for slot in offsets.iter_mut() {
        match slot {
            Some(v) => last = *v,
            None => *slot = Some(last),
        }
    }
    let offsets: Vec<i64> = offsets.into_iter().map(|o| o.unwrap_or(0)).collect();
    let uniform = offsets.windows(2).all(|w| w[0] == w[1]);
    if uniform && offsets.first().copied().unwrap_or(0) == 0 && source_unit == file_unit {
        return new.to_string();
    }
    let new_lines: Vec<&str> = new.split_inclusive('\n').collect();
    let per_line: Vec<i64> = if uniform {
        vec![offsets.first().copied().unwrap_or(0); new_lines.len()]
    } else {
        let old_keys: Vec<String> = old_lines.iter().map(|l| squash(l)).collect();
        let new_keys: Vec<String> = new_lines.iter().map(|l| squash(l)).collect();
        let mut out = vec![0i64; new_lines.len()];
        let mut carry = offsets.first().copied().unwrap_or(0);
        for op in similar::capture_diff_slices(similar::Algorithm::Myers, &old_keys, &new_keys) {
            match op {
                similar::DiffOp::Equal { old_index, new_index, len } => {
                    for k in 0..len {
                        carry = offsets.get(old_index + k).copied().unwrap_or(carry);
                        out[new_index + k] = carry;
                    }
                }
                similar::DiffOp::Delete { .. } => {}
                similar::DiffOp::Insert { new_index, new_len, .. } => {
                    for slot in &mut out[new_index..new_index + new_len] {
                        *slot = carry;
                    }
                }
                similar::DiffOp::Replace { old_index, old_len, new_index, new_len } => {
                    for k in 0..new_len {
                        carry = offsets.get(old_index + k.min(old_len.saturating_sub(1))).copied().unwrap_or(carry);
                        out[new_index + k] = carry;
                    }
                }
            }
        }
        out
    };
    new_lines
        .iter()
        .zip(per_line)
        .map(|(line, offset)| {
            let body = line.trim_start_matches([' ', '\t']);
            if body.trim().is_empty() {
                return line.to_string();
            }
            let d = (depth(lead_of(line), &source_unit) as i64 + offset).max(0) as usize;
            format!("{}{body}", file_unit.repeat(d))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_that_only_lacks_the_last_line_end_keeps_its_indentation() {
        // The file's smallest indentation is no unit of it: one line of a comment.
        let content = "\"\"\"\n  usage\n\"\"\"\ndef f():\n    for a in b:\n        g(a)\n    return b";
        let edit = rewrite(content, "        g(a)\n    return b\n", "        g(a)\n    return b\n\n# sizes\nW = 142\ndef h():\n    pass\n").unwrap();
        assert_eq!(content.replacen(&edit.old, &edit.new, 1), format!("{content}\n\n# sizes\nW = 142\ndef h():\n    pass\n"));
    }

    #[test]
    fn a_unique_indentation_mismatch_is_applied_and_reindented() {
        let file = "fn main() {\n    if x {\n        call(a,  b);\n    }\n}\n";
        let old = "if x {\n    call(a, b);\n}";
        let new = "if y {\n    call(b, a);\n    more();\n}";
        let rw = rewrite(file, old, new).unwrap();
        assert_eq!(rw.old, "    if x {\n        call(a,  b);\n    }");
        assert_eq!(rw.new, "    if y {\n        call(b, a);\n        more();\n    }");
        assert_eq!((rw.first_line, rw.last_line), (2, 4));
        assert!(file.contains(&rw.old));
    }

    #[test]
    fn tabs_files_get_tabs_and_ambiguous_or_partial_matches_are_refused() {
        let file = "func f() {\n\tif ok {\n\t\treturn 1\n\t}\n}\n";
        let rw = rewrite(file, "  if ok {\n    return 1\n  }", "  if ok {\n    return 2\n  }").unwrap();
        assert_eq!(rw.new, "\tif ok {\n\t\treturn 2\n\t}");
        let twice = "a\n  b\nc\n  b\n";
        assert!(rewrite(twice, "b", "x").is_none());
        // Part of a line never matches: the rest of the line would be lost.
        assert!(rewrite("let value = compute(1);\n", "compute(1)", "x").is_none());
        assert!(rewrite("x\n", "", "y").is_none());
    }
}
