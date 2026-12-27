//! The daily digest: `digests/YYYY-MM-DD.md`, written when something
//! changed, shown when `meccha` opens (one notice line, then `/digest`).
//! Built only from records the harness wrote (mission records, the ledger's
//! measured record, journals, held actions, notifications), never from the
//! agent's prose: done, blocked, spent, held actions, claimed vs observed,
//! crashes and restarts, model swaps.

use super::mission::{MissionRecord, Status};
use chrono::{DateTime, Local, Utc};
use std::path::{Path, PathBuf};

pub fn digests_dir(state_dir: &Path) -> PathBuf {
    state_dir.join("digests")
}

fn since_ok(at: &str, since: DateTime<Utc>) -> bool {
    DateTime::parse_from_rfc3339(at).map(|t| t.with_timezone(&Utc) > since).unwrap_or(false)
}

/// The digest text for everything since `since`, or `None` when nothing
/// changed.
pub fn build(state_dir: &Path, missions: &[MissionRecord], since: DateTime<Utc>, now: DateTime<Local>) -> Option<String> {
    let touched: Vec<&MissionRecord> = missions
        .iter()
        .filter(|m| since_ok(&m.updated_at, since) || m.events.iter().any(|e| since_ok(&e.at, since)))
        .collect();
    let notes: Vec<super::notify::Notification> = super::read_jsonl::<super::notify::Notification>(&state_dir.join("notifications.jsonl"))
        .into_iter()
        .filter(|n| since_ok(&n.at, since))
        .collect();
    // What changed in the memory of the projects missions ran in: notes the
    // idle check corrected or marked, entries whose record is poor.
    let projects: std::collections::BTreeSet<&Path> = missions.iter().map(|m| m.cwd.as_path()).collect();
    let memory: Vec<(&Path, Vec<String>)> = projects
        .into_iter()
        .map(|cwd| {
            let mut lines = crate::memory::verify::changes_since(cwd, since);
            lines.extend(crate::memory::credit::suggestions(cwd, since));
            (cwd, lines)
        })
        .filter(|(_, lines)| !lines.is_empty())
        .collect();
    if touched.is_empty() && notes.is_empty() && memory.is_empty() {
        return None;
    }
    let mut out = format!("# Meccha digest · {}\n\n", now.format("%Y-%m-%d %H:%M"));
    // Bottom line first: what needs you across every mission, then detail.
    let ledgers: Vec<(String, crate::harness::Mission)> = missions
        .iter()
        .filter_map(|m| m.session_dir.as_deref().and_then(|d| crate::harness::SessionState::load(d).mission).map(|l| (m.id.clone(), l)))
        .collect();
    let usd = super::budget::DayLedger::load(state_dir, now).total.usd;
    out.push_str(&crate::catchup::for_you(missions, &ledgers, usd, Utc::now()).markdown());
    out.push_str("\n## Missions\n\n");
    let count = |s: Status| touched.iter().filter(|m| m.status == s).count();
    out.push_str(&format!(
        "{} mission{} changed · {} done · {} running · {} asleep · {} need you\n",
        touched.len(),
        if touched.len() == 1 { "" } else { "s" },
        count(Status::Done),
        count(Status::Running),
        count(Status::Parked),
        count(Status::NeedsHuman),
    ));
    for m in &touched {
        out.push_str(&format!("\n### {} · {} ({})\n", m.goal.lines().next().unwrap_or(""), m.status.label(), m.short_id()));
        out.push_str(&format!("- Directory: {}\n", meccha_sys::path::shown(&m.cwd)));
        out.push_str(&format!(
            "- Spent: {:.1}h working · {} tokens{}\n",
            m.spend.hours(),
            crate::tools::thousands(m.spend.tokens as usize),
            if m.spend.usd > 0.0 { format!(" · ${:.2}", m.spend.usd) } else { String::new() }
        ));
        if let Some(why) = &m.attention {
            out.push_str(&format!("- Needs you: {why}\n"));
        }
        for wait in &m.waits {
            out.push_str(&format!("- Asleep until {}\n", wait.condition.describe()));
        }
        if let Some(dir) = &m.session_dir {
            claimed_vs_observed(dir, &mut out);
            // An organized mission: its board, cycle, lines and control arm.
            if let Some(mission) = crate::harness::SessionState::load(dir).mission {
                for line in crate::org::digest_lines(&mission) {
                    out.push_str(&format!("- {line}\n"));
                }
            }
            let held = super::held::pending(dir);
            for h in &held {
                out.push_str(&format!("- Held for you: {}({}) · {}\n", h.tool, h.target, h.reason));
            }
            if let Some(line) = crate::talk::digest_line(&m.cwd, since) {
                out.push_str(&format!("- {line}\n"));
            }
            let models = super::journal::models_used(&super::journal::read(dir));
            if models.len() > 1 {
                out.push_str(&format!("- Model swaps: {}\n", models.join(" → ")));
            } else if let Some(model) = models.first() {
                out.push_str(&format!("- Model: {model}\n"));
            }
        }
        let crashes = m.events.iter().filter(|e| e.kind == "crash" && since_ok(&e.at, since)).count();
        if crashes > 0 || m.restarts > 0 {
            out.push_str(&format!("- Crashes: {crashes} since the last digest · {} restarts in all\n", m.restarts));
        }
        let recent: Vec<_> = m.events.iter().filter(|e| since_ok(&e.at, since)).collect();
        if !recent.is_empty() {
            out.push_str("- Timeline:\n");
            for e in recent.iter().rev().take(12).rev() {
                let at = DateTime::parse_from_rfc3339(&e.at).map(|t| t.with_timezone(&Local).format("%m-%d %H:%M").to_string()).unwrap_or_default();
                out.push_str(&format!("  - {at} {}: {}\n", e.kind, e.text.lines().next().unwrap_or("")));
            }
        }
    }
    if !memory.is_empty() {
        out.push_str("\n### Memory\n");
        for (cwd, lines) in &memory {
            for line in lines {
                out.push_str(&format!("- {}: {line}\n", meccha_sys::path::shown(&cwd)));
            }
        }
    }
    if !notes.is_empty() {
        out.push_str("\n### Notifications\n");
        for n in notes.iter().rev().take(20).rev() {
            out.push_str(&format!("- {} · {}: {}\n", n.kind.as_str(), n.title, n.body.lines().next().unwrap_or("")));
        }
    }
    Some(out)
}

/// What the agent claimed (criteria it marked done) beside what the
/// harness observed (criteria with current evidence, and its own measured
/// record).
fn claimed_vs_observed(session_dir: &Path, out: &mut String) {
    let state = crate::harness::SessionState::load(session_dir);
    let Some(mission) = state.mission else { return };
    let claimed = mission.criteria.iter().filter(|c| c.status == "done").count();
    let observed = mission.criteria.iter().filter(|c| c.is_met()).count();
    out.push_str(&format!(
        "- Criteria: {claimed} of {} claimed done · {observed} observed with current evidence\n",
        mission.criteria.len()
    ));
    let m = &mission.measured;
    out.push_str(&format!(
        "- Measured: {} tool calls · {} commands ({} failed) · {} files changed · {} checks run\n",
        m.tool_calls,
        m.commands_run,
        m.commands_failed,
        m.files_changed.len(),
        m.checks.len()
    ));
}

fn last_path(state_dir: &Path) -> PathBuf {
    digests_dir(state_dir).join(".last")
}

/// When the last digest was written (missing: a day ago).
pub fn last_written(state_dir: &Path) -> DateTime<Utc> {
    std::fs::read_to_string(last_path(state_dir))
        .ok()
        .and_then(|t| DateTime::parse_from_rfc3339(t.trim()).ok())
        .map(|t| t.with_timezone(&Utc))
        .unwrap_or_else(|| Utc::now() - chrono::Duration::days(1))
}

/// Write today's digest if anything changed since the last one.
pub fn write(state_dir: &Path, missions: &[MissionRecord], now: DateTime<Local>) -> Option<PathBuf> {
    let since = last_written(state_dir);
    let text = build(state_dir, missions, since, now)?;
    let path = digests_dir(state_dir).join(format!("{}.md", now.format("%Y-%m-%d")));
    // A second digest the same day extends the first.
    let body = match std::fs::read_to_string(&path) {
        Ok(existing) if !existing.trim().is_empty() => format!("{existing}\n---\n\n{text}"),
        _ => text,
    };
    super::write_durable(&path, body.as_bytes()).ok()?;
    let _ = super::write_durable(&last_path(state_dir), Utc::now().to_rfc3339().as_bytes());
    Some(path)
}

/// The newest digest not yet shown in `meccha`.
pub fn unseen(state_dir: &Path) -> Option<PathBuf> {
    let latest = latest(state_dir)?;
    let seen = std::fs::read_to_string(digests_dir(state_dir).join(".seen")).unwrap_or_default();
    let name = latest.file_name()?.to_string_lossy().to_string();
    let modified = std::fs::metadata(&latest).and_then(|m| m.modified()).ok()?;
    let stamp = format!("{name} {}", modified.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs());
    (seen.trim() != stamp).then_some(latest)
}

pub fn mark_seen(state_dir: &Path, path: &Path) {
    let Some(name) = path.file_name() else { return };
    let Ok(modified) = std::fs::metadata(path).and_then(|m| m.modified()) else { return };
    let secs = modified.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let _ = std::fs::write(digests_dir(state_dir).join(".seen"), format!("{} {secs}", name.to_string_lossy()));
}

pub fn latest(state_dir: &Path) -> Option<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(digests_dir(state_dir))
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|x| x.to_str()) == Some("md"))
        .collect();
    files.sort();
    files.pop()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon::mission::MissionSpec;

    #[test]
    fn a_digest_is_written_only_when_something_changed_and_shown_once() {
        let dir = tempfile::tempdir().unwrap();
        let now = Local::now();
        assert!(write(dir.path(), &[], now).is_none());
        let mut m = MissionRecord::new(&MissionSpec { goal: "Port the renderer".into(), cwd: dir.path().into(), ledger: false, ..Default::default() });
        m.set_status(Status::Running, "");
        m.event("crash", "panicked");
        m.restarts = 1;
        m.set_status(Status::NeedsHuman, "crashed three times");
        m.attention = Some("crashed three times".into());
        let path = write(dir.path(), &[m.clone()], now).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("Port the renderer") && text.contains("Needs you: crashed three times"), "{text}");
        assert!(text.contains("Crashes: 1"), "{text}");
        assert_eq!(unseen(dir.path()).as_deref(), Some(path.as_path()));
        mark_seen(dir.path(), &path);
        assert!(unseen(dir.path()).is_none());
        // Nothing new since: no new digest.
        assert!(build(dir.path(), &[], last_written(dir.path()), now).is_none());
    }
}
