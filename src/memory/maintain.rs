//! Idle-time memory upkeep, run by the daemon's housekeeping when no
//! mission agent is running (at most once a day per project). It is
//! deterministic (no model calls) and never merges or deletes memory: what
//! would change a belief goes to the inbox as a proposal for an agent or
//! the user to merge, and the rest is reversible bookkeeping.
//!
//! - Notes whose sources changed or vanished: an open question proposed
//!   ("is it still true?"), once per note.
//! - Open questions that read alike (shingle similarity at least 0.8): a
//!   proposal naming the pair, once per pair.
//! - Notes unread and unchanged for `memory.dormantAfterDays` (45), not in
//!   INDEX.md and not feedback: marked `dormant:` so they leave the loaded
//!   view (still on disk and searchable); a dormant note read since is
//!   woken.
//! - Finished months get a `rollups/YYYY-MM.md` digest of their episodes
//!   (fixed failures, learnings, dead ends, decisions, merges), searchable
//!   and kept out of the view's lists.
//! - The code map cache is warmed.
//!
//! Each run that did something is logged as a `maintenance` episode.

use super::episodes::{self, Event};
use super::{notes, registers, usage, Limits, Scope, SessionMemory, Trust};
use chrono::{DateTime, Datelike, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

const MARKER: &str = ".maintained.json";
const SIMILAR: f64 = 0.8;
pub(super) const BY: &str = "memory upkeep";

#[derive(Default, Serialize, Deserialize)]
struct Marker {
    /// Proposals already made (stable keys), so none repeats.
    #[serde(default)]
    proposed: BTreeSet<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Upkeep {
    pub proposals: Vec<String>,
    pub dormant: Vec<String>,
    pub woken: Vec<String>,
    pub rollups: Vec<String>,
    pub mapped_files: usize,
}

impl Upkeep {
    pub fn is_empty(&self) -> bool {
        self.proposals.is_empty() && self.dormant.is_empty() && self.woken.is_empty() && self.rollups.is_empty()
    }

    pub fn summary(&self) -> String {
        let mut parts = Vec::new();
        if !self.proposals.is_empty() {
            parts.push(format!("{} proposals to the inbox", self.proposals.len()));
        }
        if !self.dormant.is_empty() {
            parts.push(format!("{} notes dormant", self.dormant.len()));
        }
        if !self.woken.is_empty() {
            parts.push(format!("{} woken", self.woken.len()));
        }
        if !self.rollups.is_empty() {
            parts.push(format!("rollups {}", self.rollups.join(", ")));
        }
        if parts.is_empty() { "nothing to do".to_string() } else { parts.join(" · ") }
    }
}

/// Set (or with `None` remove) one frontmatter field, keeping the rest.
pub(super) fn set_field(text: &str, key: &str, value: Option<&str>) -> String {
    let (fields, body) = notes::parse_frontmatter(text);
    let mut out = String::from("---\n");
    let mut done = false;
    for (k, v) in &fields {
        if k == key {
            if let Some(value) = value {
                out.push_str(&format!("{key}: {value}\n"));
            }
            done = true;
        } else {
            out.push_str(&format!("{k}: {v}\n"));
        }
    }
    if !done {
        if let Some(value) = value {
            out.push_str(&format!("{key}: {value}\n"));
        }
    }
    out.push_str("---\n");
    out.push_str(body.trim_start_matches('\n'));
    out
}

fn propose(root: &Path, marker: &mut Marker, key: String, action: &str, input: serde_json::Value, now: DateTime<Utc>, out: &mut Upkeep) {
    if !marker.proposed.insert(key.clone()) {
        return;
    }
    let proposal = registers::Proposal { by: BY.into(), ts: now.to_rfc3339_opts(chrono::SecondsFormat::Millis, true), action: action.into(), input, trust: Trust::Trusted };
    if registers::propose(root, &proposal).is_ok() {
        out.proposals.push(key);
    }
}

fn similarity(a: &str, b: &str) -> f64 {
    let (x, y) = (crate::org::discovery::shingles(a), crate::org::discovery::shingles(b));
    let union = x.union(&y).count();
    if union == 0 { 0.0 } else { x.intersection(&y).count() as f64 / union as f64 }
}

/// The digest of one finished month's episodes.
fn rollup(month: &str, events: &[&Event]) -> String {
    let mut kinds: BTreeMap<&str, usize> = BTreeMap::new();
    let mut sessions: BTreeSet<&str> = BTreeSet::new();
    for e in events {
        *kinds.entry(e.kind.as_str()).or_insert(0) += 1;
        sessions.insert(e.session.as_str());
    }
    let counts: Vec<String> = kinds.iter().map(|(k, n)| format!("{n} {}", k.replace('_', " "))).collect();
    let mut out = format!(
        "---\ndescription: What the episode log recorded in {month} (written by memory upkeep)\ntype: rollup\n---\n# {month}\n\n{} events in {} sessions: {}.\n",
        events.len(),
        sessions.len(),
        counts.join(", ")
    );
    let section = |out: &mut String, title: &str, kind: &str, max: usize| {
        let rows: Vec<String> = events
            .iter()
            .filter(|e| e.kind == kind)
            .map(|e| format!("- [ep:{}] {} {}", e.id, e.ts.get(..10).unwrap_or(""), crate::tools::truncate_text(&e.text.split_whitespace().collect::<Vec<_>>().join(" "), 200)))
            .collect();
        if rows.is_empty() {
            return;
        }
        out.push_str(&format!("\n## {title}\n"));
        for row in rows.iter().take(max) {
            out.push_str(row);
            out.push('\n');
        }
        if rows.len() > max {
            out.push_str(&format!("- … {} more (MemorySearch \"{}\")\n", rows.len() - max, kind.replace('_', " ")));
        }
    };
    section(&mut out, "Failures fixed", "fail_to_pass", 40);
    section(&mut out, "Learnings", "learning", 40);
    section(&mut out, "Dead ends", "dead_end", 40);
    section(&mut out, "Decisions", "decision", 40);
    section(&mut out, "Merges", "merge", 20);
    section(&mut out, "User corrections", "user_followup", 20);
    out
}

/// One upkeep pass over a project's store.
pub fn run(cwd: &Path, limits: &Limits, now: DateTime<Utc>) -> Upkeep {
    let root = super::project_root(cwd);
    let mut out = Upkeep::default();
    if !root.is_dir() {
        return out;
    }
    let mut marker: Marker = super::read(&super::own::books(&root).join(MARKER)).and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    let states = notes::note_states(&root, Scope::Project);
    let index = super::read(&root.join("INDEX.md")).unwrap_or_default();
    let used = usage::load(&root);
    let dormant_after = chrono::Duration::days(limits.dormant_after_days);

    for note in states.values() {
        if note.is_rollup() {
            continue;
        }
        // Stale sources: ask whether the note still holds.
        if note.stale && !note.dormant {
            propose(
                &root,
                &mut marker,
                format!("stale:{}:{}", note.rel, note.updated.map(|u| u.to_rfc3339()).unwrap_or_default()),
                "question",
                serde_json::json!({"text": format!("Is {} still true? A source it lists changed or vanished since it was written.", note.rel), "evidence": [format!("note:{}", note.rel)]}),
                now,
                &mut out,
            );
        }
        let last_read = used.get(&note.rel).and_then(|r| r.last()).and_then(|t| DateTime::parse_from_rfc3339(t).ok()).map(|t| t.with_timezone(&Utc));
        let path = root.join(&note.rel);
        if note.dormant {
            let dormant_since = super::read(&path).and_then(|t| notes::parse_frontmatter(&t).0.into_iter().find(|(k, _)| k == "dormant").map(|(_, v)| v));
            let since = dormant_since.and_then(|d| chrono::NaiveDate::parse_from_str(d.trim(), "%Y-%m-%d").ok()).and_then(|d| d.and_hms_opt(0, 0, 0)).map(|d| d.and_utc());
            if let (Some(read), Some(since)) = (last_read, since) {
                if read >= since {
                    if let Some(text) = super::read(&path) {
                        if super::write_atomic(&path, &set_field(&text, "dormant", None)).is_ok() {
                            out.woken.push(note.rel.clone());
                        }
                    }
                }
            }
            continue;
        }
        let listed = index.contains(&note.rel) || index.contains(&format!("{}.md", note.stem()));
        if listed || note.is_feedback() {
            continue;
        }
        let modified = note.updated.or_else(|| std::fs::metadata(&path).and_then(|m| m.modified()).ok().map(DateTime::<Utc>::from));
        let idle_since = last_read.into_iter().chain(modified).max();
        if idle_since.is_some_and(|t| now - t >= dormant_after) {
            if let Some(text) = super::read(&path) {
                if super::write_atomic(&path, &set_field(&text, "dormant", Some(&now.format("%Y-%m-%d").to_string()))).is_ok() {
                    out.dormant.push(note.rel.clone());
                }
            }
        }
    }

    // Open questions that read alike.
    let open: Vec<registers::Question> = registers::questions(&root).into_iter().filter(|q| q.is_open()).collect();
    for (i, a) in open.iter().enumerate() {
        for b in &open[i + 1..] {
            let score = similarity(&a.text, &b.text);
            if score >= SIMILAR {
                propose(
                    &root,
                    &mut marker,
                    format!("duplicate:{}:{}", a.id, b.id),
                    "propose",
                    serde_json::json!({"text": format!("{} and {} may be the same question (similarity {score:.2}): \"{}\" / \"{}\"", a.id, b.id, a.text, b.text)}),
                    now,
                    &mut out,
                );
            }
        }
    }

    // Rollups for finished months.
    let this_month = format!("{:04}-{:02}", now.year(), now.month());
    let all = episodes::read_all(&root);
    let mut months: BTreeMap<String, Vec<&Event>> = BTreeMap::new();
    for e in all.iter().filter(|e| e.kind != "maintenance") {
        if let Some(month) = e.ts.get(..7) {
            if month < this_month.as_str() {
                months.entry(month.to_string()).or_default().push(e);
            }
        }
    }
    for (month, events) in &months {
        let path = root.join("rollups").join(format!("{month}.md"));
        if path.exists() {
            continue;
        }
        if super::write_atomic(&path, &rollup(month, events)).is_ok() {
            out.rollups.push(format!("rollups/{month}.md"));
        }
    }

    out.mapped_files = super::codemap::scan(cwd).len();
    if let Ok(text) = serde_json::to_string_pretty(&marker) {
        let _ = super::write_atomic(&super::own::books(&root).join(MARKER), &text);
    }
    if !out.is_empty() {
        let mut event = Event::new("maintenance", out.summary());
        event.data = serde_json::json!({"proposals": out.proposals, "dormant": out.dormant, "woken": out.woken, "rollups": out.rollups});
        episodes::append_at(&root, "memory-upkeep", &SessionMemory::default(), event);
    }
    out
}

#[derive(Default, Serialize, Deserialize)]
struct Due {
    #[serde(default)]
    last: BTreeMap<String, String>,
}

static RUNNING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// [`run_due`] on a blocking thread, at most one at a time; for the
/// daemon's housekeeping tick, which calls it only while no mission agent
/// is running.
pub fn spawn_due(state_dir: PathBuf, projects: Vec<PathBuf>) {
    use std::sync::atomic::Ordering;
    if RUNNING.swap(true, Ordering::SeqCst) {
        return;
    }
    tokio::task::spawn_blocking(move || {
        let _remembers = super::clear::begins(&crate::config::config_dir());
        for (project, upkeep) in run_due(&state_dir, &projects, Utc::now()) {
            if !upkeep.is_empty() {
                log::info!("memory upkeep {}: {}", project.display(), upkeep.summary());
            }
        }
        RUNNING.store(false, Ordering::SeqCst);
    });
}

/// A project's memory settings, read without a runtime.
pub(super) fn project_limits(project: &Path) -> Limits {
    let options = crate::context::LoadOptions {
        cwd: project.to_path_buf(),
        add_dirs: Vec::new(),
        sources: Default::default(),
        settings_override: None,
        agents_json: None,
        plugin_dirs: Vec::new(),
        mcp_configs: Vec::new(),
        bare: false,
        trust: None,
    };
    // Memory limits are preferences restricted mode keeps, so the folder's
    // settings are read as untrusted: nothing else is needed.
    crate::context::load_settings(&options, false).0.memory.limits()
}

/// Run upkeep for every project not yet maintained today, so it uses spare
/// time, never a mission's.
pub fn run_due(state_dir: &Path, projects: &[PathBuf], now: DateTime<Utc>) -> Vec<(PathBuf, Upkeep)> {
    let path = state_dir.join("memory-upkeep.json");
    let mut due: Due = super::read(&path).and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    let today = now.format("%Y-%m-%d").to_string();
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for project in projects {
        let key = project.display().to_string();
        if !seen.insert(key.clone()) || due.last.get(&key) == Some(&today) || !super::project_root(project).is_dir() {
            continue;
        }
        let limits = project_limits(project);
        out.push((project.clone(), run(project, &limits, now)));
        due.last.insert(key, today.clone());
    }
    if !out.is_empty() {
        if let Ok(text) = serde_json::to_string_pretty(&due) {
            let _ = super::write_atomic(&path, &text);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upkeep_proposes_rather_than_rewrites_and_is_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path();
        let root = super::super::project_root(cwd);
        std::fs::create_dir_all(root.join("notes")).unwrap();
        std::fs::write(cwd.join("lib.rs"), "v1").unwrap();
        let stamp = |body: &str, at: DateTime<Utc>| notes::stamp(body, None, cwd, Trust::Trusted, at);
        let long_ago = Utc::now() - chrono::Duration::days(90);
        std::fs::write(root.join("notes/auth.md"), stamp("---\nsources: [lib.rs]\n---\n# Auth\nTokens rotate hourly.", long_ago + chrono::Duration::days(80))).unwrap();
        std::fs::write(root.join("notes/old.md"), stamp("# Old\nSomething nobody reads.", long_ago)).unwrap();
        std::fs::write(root.join("notes/listed.md"), stamp("# Listed\nIn the index.", long_ago)).unwrap();
        std::fs::write(root.join("INDEX.md"), "- notes/listed.md — curated\n").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(cwd.join("lib.rs"), "v2").unwrap();
        registers::question(&root, None, "Why does the CI cache miss on every run?", None, &[], "", "main", Trust::Trusted).unwrap();
        registers::question(&root, None, "why does the CI cache miss on every run, again?", None, &[], "", "main", Trust::Trusted).unwrap();
        let mem = SessionMemory::default();
        let mut old = Event::new("fail_to_pass", "$ cargo test now passes");
        old.ts = "2026-01-10T10:00:00Z".into();
        episodes::append_at(&root, "s1", &mem, old).unwrap();

        let limits = super::super::MemorySettings::default().limits();
        let now = Utc::now();
        let first = run(cwd, &limits, now);
        assert_eq!(first.proposals.len(), 2, "{first:?}");
        assert_eq!(first.dormant, vec!["notes/old.md".to_string()], "{first:?}");
        assert_eq!(first.rollups, vec!["rollups/2026-01.md".to_string()]);
        // Proposals, not edits: the questions and the note are untouched.
        assert_eq!(registers::pending(&root).len(), 2);
        assert_eq!(registers::questions(&root).len(), 2);
        assert!(std::fs::read_to_string(root.join("notes/auth.md")).unwrap().contains("Tokens rotate hourly."));
        let rollup = std::fs::read_to_string(root.join("rollups/2026-01.md")).unwrap();
        assert!(rollup.contains("## Failures fixed") && rollup.contains("[ep:s1-1]"), "{rollup}");
        // The view drops the dormant note and the rollup; search keeps them.
        let view = crate::memory::view::render(&root, Scope::Project, &limits, now).unwrap();
        assert!(!view.contains("notes/old.md") && !view.contains("rollups/"), "{view}");
        let corpus = crate::memory::search::Corpus::for_project(cwd, &dir.path().join("cfg"));
        assert!(crate::memory::search::search(&corpus, "nobody reads", None, 5).contains("note:notes/old.md"));
        // Nothing repeats.
        let second = run(cwd, &limits, now);
        assert!(second.is_empty(), "{second:?}");
        assert_eq!(registers::pending(&root).len(), 2);
        // Reading a dormant note wakes it at the next pass.
        usage::record_read_at(&root, "notes/old.md", now + chrono::Duration::hours(1));
        let third = run(cwd, &limits, now + chrono::Duration::hours(2));
        assert_eq!(third.woken, vec!["notes/old.md".to_string()]);
        // Once a day per project.
        let state = dir.path().join("state");
        std::fs::create_dir_all(&state).unwrap();
        assert_eq!(run_due(&state, &[cwd.to_path_buf()], now).len(), 1);
        assert!(run_due(&state, &[cwd.to_path_buf()], now).is_empty());
    }
}
