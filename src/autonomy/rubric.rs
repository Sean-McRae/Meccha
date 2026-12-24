//! Hidden repo-grounded rubrics for criteria no command can check.
//!
//! Research, docs, refactors and UI work often have no complete test. When
//! a live mission has criteria without a `check`, a read-only subagent
//! explores the repository and writes concrete, checkable rubric items,
//! each naming the file, symbol or behaviour it is about. The items are
//! **sealed**: stored hex-encoded in the session's sealed directory (which
//! the permission layer keeps every agent's tools out of) and never put in
//! the worker's context. The auditor gets them as pre-registered
//! assertions; failed or untested items are gaps. The rubric is rewritten
//! when the set of uncheckable criteria changes.

use super::{clip, now_iso};
use crate::harness::Mission;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Marker that identifies the rubric writer's prompt (tests route it).
pub const MARKER: &str = "You write a hidden rubric";

const FILE: &str = "rubric.json";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RubricItem {
    /// `R1`, `R2`, …
    pub id: String,
    /// The criterion id it is for.
    pub criterion: String,
    pub item: String,
    /// The file, symbol or behaviour it is about.
    #[serde(default)]
    pub about: String,
}

/// What the ledger keeps about the rubric (the items themselves stay sealed).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RubricState {
    pub count: usize,
    /// Which criteria it was written for.
    pub signature: String,
    pub at: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
}

/// Criteria a rubric is for: live, not met, without a check command.
pub fn uncheckable(mission: &Mission) -> Vec<(String, String)> {
    mission
        .criteria
        .iter()
        .filter(|c| c.check.as_deref().is_none_or(|ch| ch.trim().is_empty()))
        .map(|c| (c.id.clone(), c.text.clone()))
        .collect()
}

fn signature(criteria: &[(String, String)]) -> String {
    let text: Vec<String> = criteria.iter().map(|(id, t)| format!("{id}:{}", t.trim().to_ascii_lowercase())).collect();
    crate::evidence::sha256_hex(text.join("\n").as_bytes())[..16].to_string()
}

/// The criteria to write a rubric for now, or None when the current rubric
/// already covers them (or there is nothing to cover).
pub fn needed(mission: &Mission) -> Option<(String, Vec<(String, String)>)> {
    if !mission.is_live() {
        return None;
    }
    let criteria = uncheckable(mission);
    if criteria.is_empty() {
        return None;
    }
    let sig = signature(&criteria);
    if mission.autonomy.rubric.as_ref().is_some_and(|r| r.signature == sig) {
        return None;
    }
    Some((sig, criteria))
}

/// The rubric writer's prompt (a read-only subagent).
pub fn prompt(mission: &Mission, criteria: &[(String, String)]) -> String {
    let mut out = format!(
        "{MARKER} for an independent auditor of an autonomous mission. Explore the repository with your read-only tools first (the files, symbols, docs and tests involved), then write 2–4 concrete items per criterion below that an auditor can check without trusting anyone's account: each names the file, symbol, command or behaviour it is about and what must be true of it. Ground every item in what you found in the repository, not in generic advice. When a criterion asks for a quality (how the result should look, feel, perform or hold up), check it the way a demanding professional of that field would: items for the stages of the field's standard pipeline that the result involves, fundamentals first, each stated as something checkable in this artifact. Change nothing.\n\nGoal (verbatim): {}\nCriteria without a check command:\n",
        mission.goal.trim()
    );
    for (id, text) in criteria {
        out.push_str(&format!("- {id} {text}\n"));
    }
    out.push_str("\nEnd your reply with exactly this block:\nRUBRIC:\n- <criterion id> | <what must be true> | <file, symbol or behaviour it is about>\n");
    out
}

/// Read the `RUBRIC:` block; only items for known criteria count.
pub fn parse(text: &str, criteria: &[(String, String)]) -> Vec<RubricItem> {
    let lines: Vec<&str> = text.lines().collect();
    let Some(start) = lines.iter().rposition(|l| l.trim().trim_matches(['*', '#', ' ']).eq_ignore_ascii_case("RUBRIC:") || l.trim().eq_ignore_ascii_case("RUBRIC")) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for line in &lines[start + 1..] {
        let t = line.trim();
        if t.is_empty() {
            if out.is_empty() {
                continue;
            }
            break;
        }
        let parts: Vec<&str> = t.trim_start_matches(['-', '*', ' ']).split('|').map(str::trim).collect();
        if parts.len() < 2 {
            continue;
        }
        let criterion = parts[0].trim_matches(['[', ']', '`', ' ']).to_string();
        if !criteria.iter().any(|(id, _)| id.eq_ignore_ascii_case(&criterion)) || parts[1].is_empty() {
            continue;
        }
        out.push(RubricItem {
            id: format!("R{}", out.len() + 1),
            criterion,
            item: clip(parts[1], 300),
            about: parts.get(2).map(|a| clip(a, 160)).unwrap_or_default(),
        });
        if out.len() >= 24 {
            break;
        }
    }
    out
}

fn path(session_dir: &Path) -> PathBuf {
    crate::harness::sealed_dir(session_dir).join(FILE)
}

fn hex(text: &str) -> String {
    text.bytes().map(|b| format!("{b:02x}")).collect()
}

fn unhex(text: &str) -> Option<String> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    let bytes: Option<Vec<u8>> = (0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).ok()).collect();
    String::from_utf8(bytes?).ok()
}

/// Seal the items in the session's sealed directory (hex-encoded, so a
/// recursive text search never matches them).
pub fn save(session_dir: &Path, items: &[RubricItem]) -> Result<()> {
    let dir = crate::harness::sealed_dir(session_dir);
    std::fs::create_dir_all(&dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    }
    let body = hex(&serde_json::to_string(items)?);
    let temp = dir.join(format!("{FILE}.tmp"));
    std::fs::write(&temp, body)?;
    std::fs::rename(&temp, path(session_dir))?;
    Ok(())
}

pub fn load(session_dir: &Path) -> Vec<RubricItem> {
    std::fs::read_to_string(path(session_dir))
        .ok()
        .and_then(|t| unhex(t.trim()))
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

/// Record a written rubric (sealed items, ledger bookkeeping).
pub fn store(mission: &mut Mission, session_dir: &Path, signature: String, items: &[RubricItem], note: &str) -> Result<()> {
    save(session_dir, items)?;
    mission.autonomy.rubric = Some(RubricState { count: items.len(), signature, at: now_iso(), note: note.to_string() });
    Ok(())
}

/// `rubric: 3 of 5 items passed at the last audit` for reports.
pub fn summary(mission: &Mission) -> Option<String> {
    let state = mission.autonomy.rubric.as_ref().filter(|r| r.count > 0)?;
    let last = mission.autonomy.audits.last();
    let passed = last
        .map(|a| a.assertions.iter().filter(|x| x.id.starts_with('R') && x.result == super::audit::AssertionResult::Passed).count())
        .unwrap_or(0);
    Some(match last {
        Some(_) => format!("hidden rubric: {passed} of {} items passed at the last audit (observed by the auditor)", state.count),
        None => format!("hidden rubric: {} items, not audited yet", state.count),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::Criterion;

    fn mission() -> Mission {
        let mut m = Mission::new("Document the cache");
        let mut a = Criterion::new("README explains the cache flags");
        a.id = "C1".into();
        let mut b = Criterion::new("tests pass");
        b.id = "C2".into();
        b.check = Some("make test".into());
        m.criteria = vec![a, b];
        m
    }

    #[test]
    fn a_rubric_is_needed_for_uncheckable_criteria_until_written_and_again_when_they_change() {
        let mut m = mission();
        let (sig, criteria) = needed(&m).unwrap();
        assert_eq!(criteria, vec![("C1".to_string(), "README explains the cache flags".to_string())]);
        let text = prompt(&m, &criteria);
        assert!(text.starts_with(MARKER) && text.contains("- C1 README explains") && !text.contains("C2"), "{text}");
        // Quality criteria get the field's professional checks, still
        // grounded in the artifact.
        assert!(text.contains("the way a demanding professional of that field would") && text.contains("checkable in this artifact"), "{text}");
        let items = parse("I read README.md and src/cache.rs.\n\nRUBRIC:\n- C1 | README lists --cache-dir and --no-cache | README.md\n- C9 | unknown | x\n- C1 | the flags match clap in src/cli.rs | src/cli.rs::Cli\n", &criteria);
        assert_eq!(items.len(), 2);
        assert_eq!((items[1].id.as_str(), items[1].about.as_str()), ("R2", "src/cli.rs::Cli"));
        let session = tempfile::tempdir().unwrap();
        store(&mut m, session.path(), sig, &items, "").unwrap();
        assert!(needed(&m).is_none());
        // Sealed: hex on disk, readable only through the harness.
        let raw = std::fs::read_to_string(crate::harness::sealed_dir(session.path()).join(FILE)).unwrap();
        assert!(!raw.contains("README"));
        assert_eq!(load(session.path()), items);
        // A new uncheckable criterion needs a new rubric.
        let mut c = Criterion::new("CHANGELOG mentions it");
        c.id = "C3".into();
        m.criteria.push(c);
        assert!(needed(&m).is_some());
        assert_eq!(summary(&m).unwrap(), "hidden rubric: 2 items, not audited yet");
        // A finished mission needs none.
        m.status = "done".into();
        assert!(needed(&m).is_none());
    }

    #[test]
    fn the_rubric_never_reaches_the_workers_context() {
        let mut m = mission();
        let session = tempfile::tempdir().unwrap();
        let items = vec![RubricItem { id: "R1".into(), criterion: "C1".into(), item: "SECRET-RUBRIC-ITEM".into(), about: String::new() }];
        store(&mut m, session.path(), "sig".into(), &items, "").unwrap();
        let state = crate::harness::SessionState { mission: Some(m), ..Default::default() };
        assert!(!state.prompt_block().contains("SECRET-RUBRIC-ITEM"));
        assert!(!serde_json::to_string(&state).unwrap().contains("SECRET-RUBRIC-ITEM"));
    }
}
