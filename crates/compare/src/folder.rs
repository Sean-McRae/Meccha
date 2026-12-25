use crate::{compare as compare_files, percent, plural, Options, Report, TOP};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const MAX_FILES: usize = 2_000;

fn files(root: &Path) -> Result<BTreeMap<String, PathBuf>, String> {
    let (mut out, mut todo) = (BTreeMap::new(), vec![root.to_path_buf()]);
    while let Some(dir) = todo.pop() {
        for entry in std::fs::read_dir(&dir).map_err(|e| format!("cannot read {}: {e}", dir.display()))?.flatten() {
            // Links are not followed: they may lead out of the folder.
            let Ok(kind) = entry.file_type() else { continue };
            if kind.is_dir() {
                if entry.file_name() != ".git" {
                    todo.push(entry.path());
                }
            } else if kind.is_file() {
                let rel = entry.path().strip_prefix(root).map(|p| p.to_string_lossy().replace('\\', "/")).unwrap_or_default();
                out.insert(rel, entry.path());
            }
            if out.len() > MAX_FILES {
                return Err(format!("more than {MAX_FILES} files in {}; compare a subfolder", root.display()));
            }
        }
    }
    Ok(out)
}

pub fn measure(root: &Path) -> Result<Report, String> {
    let files = files(root)?;
    let mut out = format!("Folder: {}.", plural(files.len(), "file"));
    for (name, path) in files.iter().take(60) {
        out.push_str(&format!("\n{name} ({} bytes)", std::fs::metadata(path).map(|m| m.len()).unwrap_or(0)));
    }
    if files.len() > 60 {
        out.push_str(&format!("\n… and {} more", files.len() - 60));
    }
    Ok(Report::new(out, 1.0, true))
}

pub fn compare(reference: &Path, result: &Path) -> Result<Report, String> {
    let (a, b) = (files(reference)?, files(result)?);
    let mut found: Vec<(f64, String)> = Vec::new();
    for name in b.keys().filter(|n| !a.contains_key(*n)) {
        found.push((1.0, format!("{name}: only in the result")));
    }
    for (name, path) in &a {
        match b.get(name) {
            None => found.push((1.0, format!("{name}: missing from the result"))),
            Some(other) => match compare_files(path, other, &Options::default()) {
                Ok(r) if r.same => {}
                Ok(r) => found.push((1.0 - r.likeness, format!("{name}: {}", r.text.lines().next().unwrap_or("differs")))),
                Err(e) => found.push((1.0, format!("{name}: {e}"))),
            },
        }
    }
    if found.is_empty() {
        return Ok(Report::new(format!("The same {}.", plural(a.len(), "file")), 1.0, true));
    }
    let total = a.keys().chain(b.keys()).collect::<std::collections::BTreeSet<_>>().len().max(1);
    let likeness = 1.0 - found.iter().map(|(w, _)| w).sum::<f64>() / total as f64;
    found.sort_by(|x, y| y.0.total_cmp(&x.0));
    let mut out = format!("Folder: {} the same, {} of {} differ.", percent(likeness, false), found.len(), plural(total, "file"));
    for (n, (_, line)) in found.iter().take(TOP * 3).enumerate() {
        out.push_str(&format!("\n{}. {line}", n + 1));
    }
    if found.len() > TOP * 3 {
        out.push_str(&format!("\n… and {} more", found.len() - TOP * 3));
    }
    Ok(Report::new(out, likeness, false))
}
