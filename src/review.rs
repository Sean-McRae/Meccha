//! Review-first mission endings. What a finished mission changed since its
//! base commit, grouped by directory: test, CI and criteria files flagged
//! (the tamper diff's `protected_kind`), lock and generated files
//! collapsed. Also the header block a finished mission opens with. All of
//! it is presentation over harness facts and git; no model call.

use crate::harness::Mission;
use crate::theme;
use std::path::Path;

/// One changed file.
#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    pub path: String,
    /// `M`, `A`, `D`, `R` or `?` (untracked).
    pub status: char,
    pub adds: usize,
    pub dels: usize,
    pub binary: bool,
    /// Hunks (empty for binary files).
    pub body: String,
    /// `test`, `ci`, `criteria`… : a file the tamper diff guards.
    pub protected: Option<&'static str>,
    /// A lock file or generated output: collapsed by default.
    pub noise: bool,
}

/// The changes since a base, with the commits on top of it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Review {
    pub base: String,
    /// What the base is (`the mission's base`, `main`, `2h ago`).
    pub label: String,
    pub commits: usize,
    pub branch: String,
    pub files: Vec<Change>,
    /// Untracked files left out (binary or cache).
    pub hidden: usize,
}

/// Lock files and generated output: their diffs are noise to a reviewer.
pub fn is_noise(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    let name = lower.rsplit('/').next().unwrap_or(&lower);
    const LOCKS: [&str; 14] = [
        "cargo.lock",
        "package-lock.json",
        "yarn.lock",
        "pnpm-lock.yaml",
        "bun.lockb",
        "poetry.lock",
        "pipfile.lock",
        "uv.lock",
        "gemfile.lock",
        "composer.lock",
        "go.sum",
        "flake.lock",
        "mix.lock",
        "podfile.lock",
    ];
    LOCKS.contains(&name)
        || name.ends_with(".min.js")
        || name.ends_with(".min.css")
        || name.ends_with(".map")
        || name.ends_with(".pb.go")
        || name.ends_with("_pb2.py")
        || name.ends_with(".g.dart")
        || name.ends_with(".generated.ts")
        || lower.split('/').any(|c| matches!(c, "dist" | "generated" | "__generated__" | "vendor" | "node_modules"))
}

/// The directory a path is grouped under (`.` for the top level).
pub fn dir_of(path: &str) -> &str {
    match path.rfind('/') {
        Some(i) => &path[..i],
        None => ".",
    }
}

/// Files grouped by directory, in path order; noise sorts last in a group.
pub fn groups(files: &[Change]) -> Vec<(String, Vec<&Change>)> {
    let mut sorted: Vec<&Change> = files.iter().collect();
    sorted.sort_by(|a, b| dir_of(&a.path).cmp(dir_of(&b.path)).then(a.noise.cmp(&b.noise)).then(a.path.cmp(&b.path)));
    let mut out: Vec<(String, Vec<&Change>)> = Vec::new();
    for change in sorted {
        let dir = dir_of(&change.path).to_string();
        match out.last_mut() {
            Some((last, list)) if *last == dir => list.push(change),
            _ => out.push((dir, vec![change])),
        }
    }
    out
}

fn git(cwd: &Path, args: &[&str]) -> Option<String> {
    crate::security::gitcfg::command(cwd)
        .args(crate::security::gitcfg::args(args))
        .stderr(std::process::Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
}

/// Resolve `/diff since <ref>`: a ref, or a span (`2h`, `30m`, `1d`) back.
pub fn resolve_since(cwd: &Path, text: &str) -> Result<(String, String), String> {
    let text = text.trim();
    if text.is_empty() {
        return Err("Usage: /diff since <ref or span> (main, HEAD~3, 2h)".to_string());
    }
    if let Some(span) = crate::catchup::parse_span(text) {
        let stamp = (chrono::Utc::now() - chrono::Duration::seconds(span.as_secs() as i64)).to_rfc3339();
        let commit = git(cwd, &["rev-list", "-1", &format!("--before={stamp}"), "HEAD"]).filter(|c| !c.is_empty());
        return match commit {
            Some(commit) => Ok((commit, format!("{text} ago"))),
            None => Err(format!("No commit is older than {text}")),
        };
    }
    match git(cwd, &["rev-parse", "--verify", "--quiet", &format!("{text}^{{commit}}")]) {
        Some(commit) if !commit.is_empty() => Ok((commit, text.to_string())),
        _ => Err(format!("Not a commit: {text}")),
    }
}

/// The changes in `cwd` since `base` (committed and not), with the commits
/// on top of it.
pub fn collect(cwd: &Path, base: &str, label: &str) -> Result<Review, String> {
    let (files, hidden) = crate::interactive::diff_since(cwd, base)?;
    let commits = git(cwd, &["rev-list", "--count", &format!("{base}..HEAD")]).and_then(|n| n.parse().ok()).unwrap_or(0);
    let branch = git(cwd, &["rev-parse", "--abbrev-ref", "HEAD"]).filter(|b| b != "HEAD").unwrap_or_default();
    let files = files
        .into_iter()
        .map(|(path, status, adds, dels, binary, body)| Change {
            protected: crate::evidence::protected_kind(Path::new(&path)),
            noise: is_noise(&path),
            path,
            status,
            adds,
            dels,
            binary,
            body,
        })
        .collect();
    Ok(Review { base: base.to_string(), label: label.to_string(), commits, branch, files, hidden })
}

/// `7 files · +412 −96 · 3 commits on meccha/perf`.
pub fn summary(review: &Review) -> String {
    let adds: usize = review.files.iter().map(|f| f.adds).sum();
    let dels: usize = review.files.iter().map(|f| f.dels).sum();
    let mut parts = vec![plural(review.files.len(), "file"), format!("+{adds} −{dels}")];
    if review.commits > 0 {
        let on = if review.branch.is_empty() { String::new() } else { format!(" on {}", review.branch) };
        parts.push(format!("{}{on}", plural(review.commits, "commit")));
    }
    let flagged = review.files.iter().filter(|f| f.protected.is_some()).count();
    if flagged > 0 {
        parts.push(format!("{flagged} flagged"));
    }
    parts.join(" · ")
}

fn plural(n: usize, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}

/// The grouped file list, one row per file: status, path, counts, and a
/// flag on protected files; collapsed noise ends its group as one row.
pub fn file_rows(review: &Review, width: usize, color: bool) -> Vec<String> {
    let mut out = Vec::new();
    let path_w = review.files.iter().map(|f| theme::str_width(&f.path)).max().unwrap_or(0).min(width.saturating_sub(28).max(12));
    for (dir, files) in groups(&review.files) {
        let adds: usize = files.iter().map(|f| f.adds).sum();
        let dels: usize = files.iter().map(|f| f.dels).sum();
        let head = format!("{dir}/ · {} · +{adds} −{dels}", plural(files.len(), "file"));
        out.push(format!("  {}", theme::paint_bold(theme::TEXT, &theme::truncate_visible(&head, width.saturating_sub(2)), color)));
        let (noise, real): (Vec<&&Change>, Vec<&&Change>) = files.iter().partition(|f| f.noise);
        for file in real {
            let hex = match file.status {
                'A' | '?' => theme::SUCCESS,
                'D' => theme::ERROR,
                _ => theme::WARNING,
            };
            let counts = if file.binary { "binary".to_string() } else { format!("+{} −{}", file.adds, file.dels) };
            let flag = match file.protected {
                Some(kind) => format!("  {}", theme::paint_hex(theme::WARNING, &format!("⚠ {kind} file"), color)),
                None => String::new(),
            };
            out.push(format!(
                "    {}  {}  {}{flag}",
                theme::paint_hex(hex, &file.status.to_string(), color),
                theme::pad_visible(&theme::paint_hex(theme::TEXT, &theme::fit_path(&file.path, path_w), color), path_w),
                theme::paint_hex(theme::MUTED, &counts, color),
            ));
        }
        if !noise.is_empty() {
            let adds: usize = noise.iter().map(|f| f.adds).sum();
            let dels: usize = noise.iter().map(|f| f.dels).sum();
            let names: Vec<&str> = noise.iter().map(|f| f.path.rsplit('/').next().unwrap_or(&f.path)).collect();
            let text = format!("… {} collapsed ({}) · +{adds} −{dels}", plural(noise.len(), "lock or generated file"), names.join(", "));
            out.push(format!("    {}", theme::paint_hex(theme::MUTED, &theme::truncate_visible(&text, width.saturating_sub(4)), color)));
        }
    }
    out
}

/// What a mission is reviewed against: its base commit, when it recorded
/// one and that commit still exists.
pub fn mission_base(cwd: &Path, mission: &Mission) -> Option<String> {
    let base = mission.base_commit.trim();
    if base.is_empty() {
        return None;
    }
    git(cwd, &["rev-parse", "--verify", "--quiet", &format!("{base}^{{commit}}")]).filter(|c| !c.is_empty())
}

/// How long a mission ran, from its ledger.
pub fn mission_took(mission: &Mission) -> Option<std::time::Duration> {
    let start = chrono::DateTime::parse_from_rfc3339(&mission.created_at).ok()?;
    let end = chrono::DateTime::parse_from_rfc3339(&mission.updated_at).ok()?;
    Some(std::time::Duration::from_secs((end - start).num_seconds().max(0) as u64))
}

/// The block a finished mission opens with, review first:
///
/// ```text
/// ● Mission met · Speed up the parser 2x · 3h 12m
///   ⎿  Review      7 files · +412 −96 · 3 commits on meccha/perf · /diff mission
///      Verified    3 of 3 criteria (observed) · 4 of 4 checks passed at the audit
///      Decided     2 without you · /mission decisions
///      Next        a SIMD lexer would buy about 30% more (auditor)
/// ```
pub fn ending_block(mission: &Mission, review: Option<&Review>, width: usize, color: bool) -> Vec<String> {
    let (verdict, hex) = match mission.status.as_str() {
        "done" => ("Mission met", theme::SUCCESS),
        "impossible" => ("Mission judged impossible", theme::WARNING),
        "stopped" => ("Mission stopped", theme::WARNING),
        _ => ("Mission ended", theme::MUTED),
    };
    let goal = mission.goal.lines().next().unwrap_or("").trim();
    let took = mission_took(mission).filter(|d| d.as_secs() >= 60).map(|d| crate::mission::short_duration(d.as_secs() as i64)).unwrap_or_default();
    let mut head = vec![verdict.to_string(), goal.to_string()];
    if !took.is_empty() {
        head.push(took);
    }
    let head_text = theme::truncate_visible(&head.join(" · "), width.saturating_sub(2));
    let mut rows: Vec<(String, String)> = Vec::new();
    if let Some(review) = review.filter(|r| !r.files.is_empty()) {
        rows.push(("Review".into(), format!("{} · /diff mission", summary(review))));
    }
    let (met, total) = (mission.criteria.iter().filter(|c| c.is_met()).count(), mission.criteria.len());
    if total > 0 {
        let mut text = format!("{met} of {total} criteria (observed)");
        if let Some(checks) = report_line(&mission.outcome, "Checks re-run at the audit: ") {
            let checks = checks.trim_end_matches(" passed").replace('/', " of ");
            text.push_str(&format!(" · {checks} checks passed at the audit"));
        }
        rows.push(("Verified".into(), text));
    }
    let decided = mission.ext.decisions.iter().filter(|d| d.overruled.is_empty()).count();
    if decided > 0 {
        rows.push(("Decided".into(), format!("{decided} without you · /mission decisions")));
    }
    if let Some(next) = report_line(&mission.outcome, "Next: ").map(str::to_string).or_else(|| next_step(&mission.outcome)) {
        rows.push(("Next".into(), format!("{next} (auditor)")));
    }
    let mut out = vec![format!("{} {}", theme::paint_hex(hex, "●", color), theme::paint_bold(theme::TEXT, &head_text, color))];
    for (i, (label, text)) in rows.iter().enumerate() {
        let lead = if i == 0 { format!("  {}  ", theme::paint_hex(theme::SUBTLE, "⎿", color)) } else { "     ".to_string() };
        let label_cell = theme::pad_visible(&theme::paint_hex(theme::MUTED, label, color), 12);
        let text = theme::truncate_visible(text, width.saturating_sub(5 + 12));
        out.push(format!("{lead}{label_cell}{}", theme::paint_hex(theme::TEXT, &text, color)));
    }
    out
}

/// A `Label: value` line of the final report.
fn report_line<'a>(report: &'a str, prefix: &str) -> Option<&'a str> {
    report.lines().find_map(|l| l.strip_prefix(prefix)).map(str::trim)
}

/// The first thing "what more effort would buy" names.
fn next_step(report: &str) -> Option<String> {
    let mut lines = report.lines();
    while let Some(line) = lines.next() {
        if let Some(rest) = line.strip_prefix("What more effort would buy:") {
            let rest = rest.trim();
            if !rest.is_empty() {
                return (!rest.starts_with("the audit named nothing")).then(|| rest.to_string());
            }
            return lines.next().map(|l| l.trim_start_matches(['-', ' ']).trim().to_string()).filter(|l| !l.is_empty());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(path: &str, adds: usize) -> Change {
        Change {
            path: path.into(),
            status: 'M',
            adds,
            dels: 1,
            binary: false,
            body: String::new(),
            protected: crate::evidence::protected_kind(Path::new(path)),
            noise: is_noise(path),
        }
    }

    #[test]
    fn files_group_by_directory_with_tests_flagged_and_locks_collapsed() {
        let review = Review {
            base: "abc".into(),
            label: "the mission's base".into(),
            commits: 3,
            branch: "meccha/perf".into(),
            files: vec![change("src/lexer.rs", 10), change("Cargo.lock", 40), change("tests/lexer_test.rs", 5), change("src/parser.rs", 2), change("Cargo.toml", 1)],
            hidden: 0,
        };
        let names: Vec<String> = groups(&review.files).into_iter().map(|(d, _)| d).collect();
        assert_eq!(names, vec![".", "src", "tests"]);
        let rows: Vec<String> = file_rows(&review, 100, false);
        let text = rows.join("\n");
        assert!(text.contains("src/ · 2 files · +12 −2"), "{text}");
        assert!(text.contains("⚠ test file"), "{text}");
        assert!(text.contains("… 1 lock or generated file collapsed (cargo.lock)") || text.contains("collapsed (Cargo.lock)"), "{text}");
        assert!(!text.lines().any(|l| l.contains("M  Cargo.lock")), "the lock file is collapsed: {text}");
        assert_eq!(summary(&review), "5 files · +58 −5 · 3 commits on meccha/perf · 1 flagged");
    }

    #[test]
    fn noise_is_lock_files_and_generated_output() {
        assert!(is_noise("Cargo.lock"));
        assert!(is_noise("web/package-lock.json"));
        assert!(is_noise("web/dist/app.js"));
        assert!(is_noise("static/app.min.js"));
        assert!(!is_noise("src/lock.rs"));
    }

    #[test]
    fn a_met_mission_opens_with_review_first() {
        let mut mission = Mission::new("Speed up the parser 2x\nmore detail");
        mission.status = "done".into();
        mission.created_at = "2026-12-23T08:00:00Z".into();
        mission.updated_at = "2026-12-23T11:12:00Z".into();
        mission.outcome = "Mission report · goal met\nChecks re-run at the audit: 4/4 passed\nWhat more effort would buy: \n- a SIMD lexer would buy about 30% more\n".into();
        let review = Review { files: vec![change("src/lexer.rs", 10)], commits: 2, branch: "meccha/perf".into(), ..Default::default() };
        let rows = ending_block(&mission, Some(&review), 120, false);
        assert_eq!(rows[0], "● Mission met · Speed up the parser 2x · 3h 12m");
        assert!(rows[1].contains("⎿  Review      1 file · +10 −1 · 2 commits on meccha/perf · /diff mission"), "{}", rows[1]);
        assert!(rows.iter().any(|r| r.contains("Next        a SIMD lexer would buy about 30% more (auditor)")), "{rows:?}");
        // Nothing changed: no Review row.
        let rows = ending_block(&mission, None, 120, false);
        assert!(!rows.iter().any(|r| r.contains("Review")), "{rows:?}");
    }
}
