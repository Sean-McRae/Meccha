//! Registers: open questions and hypotheses, dead ends, claims, conflicts
//! and decision records. JSONL registers are append-only event logs folded
//! on read (the last event for an id wins), so history is never lost.
//! Subagents never write here directly: their entries go to `inbox/` and
//! the root agent merges them, keeping disagreements as CONFLICT entries.

use super::{append_line, Trust};
use anyhow::{anyhow, bail, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const QUESTIONS: &str = "questions.jsonl";
pub const DEAD_ENDS: &str = "deadends.jsonl";
pub const CLAIMS: &str = "claims.jsonl";
pub const CONFLICTS: &str = "conflicts.jsonl";
pub const STATES: [&str; 5] = ["open", "under_test", "supported", "refuted", "dormant"];

fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

fn is_trusted(t: &Trust) -> bool {
    *t == Trust::Trusted
}

fn read_jsonl<T: for<'de> Deserialize<'de>>(path: &Path) -> Vec<T> {
    super::read(path)
        .map(|text| text.lines().filter_map(|l| serde_json::from_str(l).ok()).collect())
        .unwrap_or_default()
}

fn append_json<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    append_line(path, &serde_json::to_string(value)?)?;
    Ok(())
}

fn clean_list(items: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for item in items.iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
        if !out.contains(&item) {
            out.push(item);
        }
    }
    out
}

fn normalize(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

// ---------------------------------------------------------------- questions

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct QuestionEvent {
    pub id: String,
    pub ts: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
    pub state: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evidence: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
    #[serde(default)]
    pub by: String,
    #[serde(default, skip_serializing_if = "is_trusted")]
    pub trust: Trust,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Question {
    pub id: String,
    pub text: String,
    pub state: String,
    pub evidence: Vec<String>,
    pub by: String,
    pub trust: Trust,
    pub updated: String,
    /// `(time, state)` for every change, oldest first.
    pub history: Vec<(String, String)>,
}

impl Question {
    /// Open, under test, or dormant: still pinned in the index.
    pub fn is_open(&self) -> bool {
        matches!(self.state.as_str(), "open" | "under_test" | "dormant")
    }
}

pub fn questions(root: &Path) -> Vec<Question> {
    let mut folded: BTreeMap<String, Question> = BTreeMap::new();
    let mut order: Vec<String> = Vec::new();
    for event in read_jsonl::<QuestionEvent>(&root.join(QUESTIONS)) {
        let entry = folded.entry(event.id.clone()).or_insert_with(|| {
            order.push(event.id.clone());
            Question { id: event.id.clone(), ..Default::default() }
        });
        if !event.text.is_empty() {
            entry.text = event.text.clone();
        }
        entry.state = event.state.clone();
        for ev in event.evidence {
            if !entry.evidence.contains(&ev) {
                entry.evidence.push(ev);
            }
        }
        if entry.by.is_empty() {
            entry.by = event.by.clone();
        }
        if event.trust == Trust::Untrusted {
            entry.trust = Trust::Untrusted;
        }
        entry.updated = event.ts.clone();
        entry.history.push((event.ts, event.state));
    }
    order.into_iter().filter_map(|id| folded.remove(&id)).collect()
}

/// Open a question (no `id`) or move an existing one. Moving to
/// `supported` or `refuted` needs evidence: belief moves only on evidence.
#[allow(clippy::too_many_arguments)]
pub fn question(root: &Path, id: Option<&str>, text: &str, state: Option<&str>, evidence: &[String], note: &str, by: &str, trust: Trust) -> Result<Question> {
    let state = state.map(|s| s.trim().to_ascii_lowercase().replace(' ', "_"));
    if let Some(state) = &state {
        if !STATES.contains(&state.as_str()) {
            bail!("unknown question state '{state}'; use one of {}", STATES.join(", "));
        }
    }
    let evidence = clean_list(evidence);
    let existing = questions(root);
    let (id, state) = match id.map(str::trim).filter(|s| !s.is_empty()) {
        Some(id) => {
            let Some(current) = existing.iter().find(|q| q.id == id) else {
                bail!("no question with id '{id}'; leave id out to open a new one");
            };
            (id.to_string(), state.unwrap_or_else(|| current.state.clone()))
        }
        None => {
            if text.trim().is_empty() {
                bail!("a new question needs text");
            }
            if let Some(same) = existing.iter().find(|q| normalize(&q.text) == normalize(text)) {
                bail!("this question is already recorded as {} [{}]; pass id={} to update it", same.id, same.state, same.id);
            }
            (format!("q{}", existing.len() + 1), state.unwrap_or_else(|| "open".to_string()))
        }
    };
    if matches!(state.as_str(), "supported" | "refuted") && evidence.is_empty() {
        bail!("marking a question {state} needs evidence (episode ids like ep:…, files, commands, or URLs)");
    }
    let event = QuestionEvent {
        id: id.clone(),
        ts: now(),
        text: text.trim().to_string(),
        state,
        evidence,
        note: note.trim().to_string(),
        by: by.to_string(),
        trust,
    };
    append_json(&root.join(QUESTIONS), &event)?;
    questions(root).into_iter().find(|q| q.id == id).ok_or_else(|| anyhow!("question vanished after writing"))
}

// ---------------------------------------------------------------- dead ends

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct DeadEnd {
    pub id: String,
    pub ts: String,
    pub tried: String,
    pub why: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evidence: Vec<String>,
    #[serde(default)]
    pub by: String,
    #[serde(default, skip_serializing_if = "is_trusted")]
    pub trust: Trust,
}

pub fn dead_ends(root: &Path) -> Vec<DeadEnd> {
    read_jsonl(&root.join(DEAD_ENDS))
}

pub fn dead_end(root: &Path, tried: &str, why: &str, evidence: &[String], by: &str, trust: Trust) -> Result<DeadEnd> {
    if tried.trim().is_empty() || why.trim().is_empty() {
        bail!("a dead end needs `tried` (what was attempted) and `why` (why it failed)");
    }
    let entry = DeadEnd {
        id: format!("d{}", dead_ends(root).len() + 1),
        ts: now(),
        tried: tried.trim().to_string(),
        why: why.trim().to_string(),
        evidence: clean_list(evidence),
        by: by.to_string(),
        trust,
    };
    append_json(&root.join(DEAD_ENDS), &entry)?;
    Ok(entry)
}

// ---------------------------------------------------------------- claims and conflicts

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Claim {
    pub key: String,
    pub value: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<String>,
    #[serde(default)]
    pub by: String,
    #[serde(default)]
    pub ts: String,
    #[serde(default, skip_serializing_if = "is_trusted")]
    pub trust: Trust,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct ConflictEvent {
    pub id: String,
    pub ts: String,
    pub key: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sides: Vec<Claim>,
    /// `open` or `resolved`.
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evidence: Vec<String>,
}

/// Current value per key (the latest claim), with older values kept in
/// the file as superseded history.
pub fn claims(root: &Path) -> BTreeMap<String, Claim> {
    let mut out = BTreeMap::new();
    for claim in read_jsonl::<Claim>(&root.join(CLAIMS)) {
        out.insert(claim.key.clone(), claim);
    }
    out
}

pub fn conflicts(root: &Path) -> Vec<ConflictEvent> {
    let mut folded: BTreeMap<String, ConflictEvent> = BTreeMap::new();
    let mut order = Vec::new();
    for event in read_jsonl::<ConflictEvent>(&root.join(CONFLICTS)) {
        match folded.get_mut(&event.id) {
            Some(existing) => {
                existing.state = event.state;
                existing.ts = event.ts;
                if event.resolution.is_some() {
                    existing.resolution = event.resolution;
                }
                existing.evidence.extend(event.evidence);
            }
            None => {
                order.push(event.id.clone());
                folded.insert(event.id.clone(), event);
            }
        }
    }
    order.into_iter().filter_map(|id| folded.remove(&id)).collect()
}

#[derive(Debug, PartialEq)]
pub enum ClaimOutcome {
    Recorded,
    Corroborated,
    Superseded { previous: String },
    Conflict { id: String, existing: Claim },
}

/// Record a claim (`key: value`). From the root agent a new value
/// supersedes the old one; from a merged proposal (`contest`) a different
/// value becomes an explicit CONFLICT entry and both sides are kept.
pub fn claim(root: &Path, mut new: Claim, contest: bool) -> Result<ClaimOutcome> {
    new.key = new.key.trim().to_string();
    new.value = new.value.trim().to_string();
    new.sources = clean_list(&new.sources);
    if new.key.is_empty() || new.value.is_empty() {
        bail!("a claim needs a key and a value");
    }
    if new.ts.is_empty() {
        new.ts = now();
    }
    let current = claims(root).remove(&new.key);
    let open_conflict = conflicts(root).into_iter().find(|c| c.key == new.key && c.state == "open");
    let outcome = match current {
        None => ClaimOutcome::Recorded,
        Some(existing) if normalize(&existing.value) == normalize(&new.value) => ClaimOutcome::Corroborated,
        Some(existing) if contest || open_conflict.is_some() => {
            // Disagreement is kept, never settled by the last writer.
            let id = match &open_conflict {
                Some(conflict) => conflict.id.clone(),
                None => format!("c{}", conflicts(root).len() + 1),
            };
            let event = ConflictEvent {
                id: id.clone(),
                ts: now(),
                key: new.key.clone(),
                sides: vec![existing.clone(), new.clone()],
                state: "open".to_string(),
                resolution: None,
                evidence: Vec::new(),
            };
            append_json(&root.join(CONFLICTS), &event)?;
            return Ok(ClaimOutcome::Conflict { id, existing });
        }
        Some(existing) => ClaimOutcome::Superseded { previous: existing.value },
    };
    append_json(&root.join(CLAIMS), &new)?;
    Ok(outcome)
}

/// Settle a conflict with evidence; the chosen value becomes the claim.
pub fn resolve(root: &Path, id: &str, value: &str, evidence: &[String], by: &str) -> Result<ConflictEvent> {
    let evidence = clean_list(evidence);
    if evidence.is_empty() {
        bail!("resolving a conflict needs evidence (episode ids, files, commands, or URLs)");
    }
    let Some(conflict) = conflicts(root).into_iter().find(|c| c.id == id.trim()) else {
        bail!("no conflict with id '{id}'");
    };
    if value.trim().is_empty() {
        bail!("give the value that the evidence supports");
    }
    let event = ConflictEvent {
        id: conflict.id.clone(),
        ts: now(),
        key: conflict.key.clone(),
        sides: Vec::new(),
        state: "resolved".to_string(),
        resolution: Some(value.trim().to_string()),
        evidence: evidence.clone(),
    };
    append_json(&root.join(CONFLICTS), &event)?;
    let claim = Claim { key: conflict.key.clone(), value: value.trim().to_string(), sources: evidence, by: by.to_string(), ts: now(), trust: Trust::Trusted };
    append_json(&root.join(CLAIMS), &claim)?;
    conflicts(root).into_iter().find(|c| c.id == conflict.id).ok_or_else(|| anyhow!("conflict vanished"))
}

// ---------------------------------------------------------------- decisions

#[derive(Clone, Debug, PartialEq)]
pub struct Decision {
    pub number: u32,
    pub title: String,
    pub status: String,
    pub rel: String,
    pub untrusted: bool,
}

pub fn decisions_dir(root: &Path) -> PathBuf {
    root.join("decisions")
}

fn slug(title: &str) -> String {
    let slug = crate::evolve::sanitize_skill_name(title);
    if slug.is_empty() {
        "decision".to_string()
    } else {
        slug
    }
}

pub fn decisions(root: &Path) -> Vec<Decision> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(decisions_dir(root)) else {
        return out;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let Some(number) = name.get(..4).and_then(|n| n.parse::<u32>().ok()) else { continue };
        if !name.ends_with(".md") {
            continue;
        }
        let text = std::fs::read_to_string(entry.path()).unwrap_or_default();
        let title = text
            .lines()
            .find_map(|l| l.strip_prefix("# "))
            .map(|t| t.split_once(". ").map(|(_, t)| t).unwrap_or(t).trim().to_string())
            .unwrap_or_else(|| name.trim_end_matches(".md").to_string());
        let field = |key: &str| text.lines().find_map(|l| l.trim().strip_prefix(&format!("- {key}:")).map(|v| v.trim().to_string()));
        out.push(Decision {
            number,
            title,
            status: field("Status").unwrap_or_else(|| "accepted".to_string()),
            rel: format!("decisions/{name}"),
            untrusted: field("Trust").map(|t| t == "untrusted").unwrap_or(false),
        });
    }
    out.sort_by_key(|d| d.number);
    out
}

pub struct NewDecision<'a> {
    pub title: &'a str,
    pub context: &'a str,
    pub decision: &'a str,
    pub consequences: &'a str,
    pub supersedes: Option<u32>,
    /// `accepted` from the root agent, `proposed` from a subagent's inbox.
    pub status: &'a str,
    pub by: &'a str,
    pub trust: Trust,
    /// `one-way` or `two-way` (empty: not recorded).
    pub door: &'a str,
    /// What a wrong call touches.
    pub blast_radius: &'a str,
    /// The options not chosen, and why.
    pub rejected: &'a [crate::talk::Rejected],
}

/// Write `decisions/NNNN-title.md` (Nygard format). A superseded record
/// keeps its text and gets `Status: superseded by NNNN`.
pub fn decide(root: &Path, new: NewDecision<'_>) -> Result<Decision> {
    if new.title.trim().is_empty() || new.decision.trim().is_empty() {
        bail!("a decision needs a title and the decision itself");
    }
    let existing = decisions(root);
    if let Some(old) = new.supersedes {
        if !existing.iter().any(|d| d.number == old) {
            bail!("there is no decision {old:04} to supersede");
        }
    }
    let number = existing.iter().map(|d| d.number).max().unwrap_or(0) + 1;
    let name = format!("{number:04}-{}.md", slug(new.title));
    let mut text = format!("# {number:04}. {}\n\n- Status: {}\n- Date: {}\n", new.title.trim(), new.status, &now()[..10]);
    if !new.by.is_empty() {
        text.push_str(&format!("- By: {}\n", new.by));
    }
    if let Some(old) = new.supersedes {
        text.push_str(&format!("- Supersedes: {old:04}\n"));
    }
    if new.trust == Trust::Untrusted {
        text.push_str("- Trust: untrusted\n");
    }
    if !new.door.is_empty() {
        text.push_str(&format!("- Door: {}\n", new.door));
    }
    if !new.blast_radius.is_empty() {
        text.push_str(&format!("- Blast radius: {}\n", new.blast_radius));
    }
    for (heading, body) in [("Context", new.context), ("Decision", new.decision)] {
        if !body.trim().is_empty() {
            text.push_str(&format!("\n## {heading}\n\n{}\n", body.trim()));
        }
    }
    if !new.rejected.is_empty() {
        text.push_str("\n## Rejected\n\n");
        for r in new.rejected {
            text.push_str(&format!("- {}: {}\n", r.option, r.why));
        }
    }
    if !new.consequences.trim().is_empty() {
        text.push_str(&format!("\n## Consequences\n\n{}\n", new.consequences.trim()));
    }
    let dir = decisions_dir(root);
    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join(&name), text)?;
    if let Some(old) = new.supersedes {
        if let Some(decision) = existing.iter().find(|d| d.number == old) {
            let path = root.join(&decision.rel);
            let body = std::fs::read_to_string(&path)?;
            let updated: Vec<String> = body
                .lines()
                .map(|l| if l.trim().starts_with("- Status:") { format!("- Status: superseded by {number:04}") } else { l.to_string() })
                .collect();
            std::fs::write(&path, updated.join("\n") + "\n")?;
        }
    }
    decisions(root).into_iter().find(|d| d.number == number).ok_or_else(|| anyhow!("decision vanished after writing"))
}

// ---------------------------------------------------------------- inbox

pub fn inbox_dir(root: &Path) -> PathBuf {
    root.join("inbox")
}

/// One subagent proposal: the Memory call it made, kept for the root.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Proposal {
    pub by: String,
    pub ts: String,
    pub action: String,
    pub input: Value,
    #[serde(default, skip_serializing_if = "is_trusted")]
    pub trust: Trust,
}

pub fn propose(root: &Path, proposal: &Proposal) -> Result<PathBuf> {
    let dir = inbox_dir(root);
    std::fs::create_dir_all(&dir)?;
    let stamp = chrono::Utc::now().format("%Y%m%dT%H%M%S%3f");
    let rand = &uuid::Uuid::new_v4().simple().to_string()[..6];
    let path = dir.join(format!("{}-{stamp}-{rand}.json", slug(&proposal.by)));
    std::fs::write(&path, serde_json::to_string_pretty(proposal)?)?;
    Ok(path)
}

pub fn pending(root: &Path) -> Vec<(PathBuf, Proposal)> {
    let mut out: Vec<(PathBuf, Proposal)> = std::fs::read_dir(inbox_dir(root))
        .map(|entries| {
            entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_file() && p.extension().map(|x| x == "json").unwrap_or(false))
                .filter_map(|p| {
                    let proposal = serde_json::from_str::<Proposal>(&std::fs::read_to_string(&p).ok()?).ok()?;
                    Some((p, proposal))
                })
                .collect()
        })
        .unwrap_or_default();
    out.sort_by(|a, b| a.1.ts.cmp(&b.1.ts).then(a.0.cmp(&b.0)));
    out
}

#[derive(Debug, Default)]
pub struct MergeReport {
    pub merged: usize,
    pub lines: Vec<String>,
    pub conflicts: Vec<String>,
    pub failed: Vec<String>,
}

fn str_of(input: &Value, key: &str) -> String {
    input.get(key).and_then(Value::as_str).unwrap_or("").to_string()
}

pub fn list_of(input: &Value, key: &str) -> Vec<String> {
    match input.get(key) {
        Some(Value::Array(items)) => items.iter().filter_map(|v| v.as_str().map(str::to_string)).collect(),
        Some(Value::String(s)) if !s.trim().is_empty() => s.split(',').map(|p| p.trim().to_string()).collect(),
        _ => Vec::new(),
    }
}

/// Merge every pending proposal (oldest first). Claims that disagree with
/// what is recorded become CONFLICT entries; free-text proposals are
/// appended to `notes/proposals.md`. Merged files move to `inbox/merged/`.
pub fn merge_inbox(root: &Path) -> MergeReport {
    let mut report = MergeReport::default();
    for (path, p) in pending(root) {
        let by = format!("{} (proposal)", p.by);
        let input = &p.input;
        let result: Result<String> = match p.action.as_str() {
            "question" => question(root, None, &str_of(input, "text"), Some(&str_of(input, "state")).filter(|s| !s.is_empty()).map(|s| s.as_str()), &list_of(input, "evidence"), &str_of(input, "note"), &by, p.trust)
                .map(|q| format!("{} {} [{}]", q.id, q.text, q.state)),
            "dead_end" => dead_end(root, &str_of(input, "tried"), &str_of(input, "why"), &list_of(input, "evidence"), &by, p.trust)
                .map(|d| format!("{} dead end: {}", d.id, d.tried)),
            "decide" => decide(
                root,
                NewDecision {
                    title: &str_of(input, "title"),
                    context: &str_of(input, "context"),
                    decision: &str_of(input, "decision"),
                    consequences: &str_of(input, "consequences"),
                    supersedes: None,
                    status: "proposed",
                    by: &by,
                    trust: p.trust,
                    door: "",
                    blast_radius: "",
                    rejected: &[],
                },
            )
            .map(|d| format!("decision {:04} proposed: {}", d.number, d.title)),
            "claim" => {
                let new = Claim { key: str_of(input, "key"), value: str_of(input, "value"), sources: list_of(input, "sources"), by: by.clone(), ts: p.ts.clone(), trust: p.trust };
                claim(root, new, true).map(|outcome| match outcome {
                    ClaimOutcome::Conflict { id, existing } => {
                        let line = format!(
                            "CONFLICT {id} ({}): \"{}\" ({}) vs \"{}\" ({by})",
                            str_of(input, "key"),
                            existing.value,
                            existing.by,
                            str_of(input, "value")
                        );
                        report.conflicts.push(line.clone());
                        line
                    }
                    ClaimOutcome::Corroborated => format!("claim {} corroborated", str_of(input, "key")),
                    _ => format!("claim {}: {}", str_of(input, "key"), str_of(input, "value")),
                })
            }
            _ => append_proposal_note(root, &p).map(|_| format!("note from {}: {}", p.by, crate::tools::truncate_text(&str_of(input, "text"), 80))),
        };
        match result {
            Ok(line) => {
                report.merged += 1;
                report.lines.push(line);
                let done = inbox_dir(root).join("merged");
                let _ = std::fs::create_dir_all(&done);
                if let Some(name) = path.file_name() {
                    let _ = std::fs::rename(&path, done.join(name));
                }
            }
            Err(err) => report.failed.push(format!("{}: {err:#}", path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default())),
        }
    }
    report
}

fn append_proposal_note(root: &Path, p: &Proposal) -> Result<()> {
    let text = str_of(&p.input, "text");
    if text.trim().is_empty() {
        bail!("the proposal has no text");
    }
    let path = root.join("notes/proposals.md");
    let old = super::read(&path);
    let mut body = old.as_deref().map(|t| super::notes::parse_frontmatter(t).1).unwrap_or_else(|| "# Proposals merged from subagents\n".to_string());
    if !body.ends_with('\n') {
        body.push('\n');
    }
    let tag = if p.trust == Trust::Untrusted { " · untrusted" } else { "" };
    let sources = list_of(&p.input, "sources");
    let sources = if sources.is_empty() { String::new() } else { format!(" · sources: {}", sources.join(", ")) };
    body.push_str(&format!("\n- ({} · {}{tag}{sources}) {}\n", p.by, &p.ts[..p.ts.len().min(10)], text.trim()));
    let base = super::store_base(root, super::Scope::Project);
    let stamped = super::notes::stamp(&body, old.as_deref(), &base, p.trust, chrono::Utc::now());
    super::write_atomic(&path, &stamped)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn questions_fold_events_and_need_evidence_to_settle() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let q = question(root, None, "Does caching help?", None, &[], "", "main", Trust::Trusted).unwrap();
        assert_eq!((q.id.as_str(), q.state.as_str()), ("q1", "open"));
        assert!(question(root, None, "does  caching help?", None, &[], "", "main", Trust::Trusted).is_err(), "duplicate");
        assert!(question(root, Some("q1"), "", Some("supported"), &[], "", "main", Trust::Trusted).is_err());
        question(root, Some("q1"), "", Some("under test"), &[], "", "main", Trust::Trusted).unwrap();
        let settled = question(root, Some("q1"), "", Some("refuted"), &["ep:abc-3".into()], "", "main", Trust::Trusted).unwrap();
        assert_eq!(settled.state, "refuted");
        assert_eq!(settled.text, "Does caching help?");
        assert_eq!(settled.history.len(), 3);
        assert!(!settled.is_open());
        assert!(question(root, Some("q9"), "", Some("open"), &[], "", "main", Trust::Trusted).is_err());
        assert!(question(root, None, "x", Some("maybe"), &[], "", "main", Trust::Trusted).is_err());
    }

    #[test]
    fn dead_ends_and_decisions_with_supersession() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let d = dead_end(root, "SIMD parser", "slower on short inputs", &["ep:x-1".into()], "main", Trust::Trusted).unwrap();
        assert_eq!(d.id, "d1");
        assert!(dead_end(root, "", "why", &[], "main", Trust::Trusted).is_err());
        let first = decide(root, NewDecision { title: "Use SQLite", context: "need storage", decision: "SQLite via rusqlite", consequences: "", supersedes: None, status: "accepted", by: "main", trust: Trust::Trusted, door: "", blast_radius: "", rejected: &[] }).unwrap();
        assert_eq!(first.number, 1);
        assert_eq!(first.rel, "decisions/0001-use-sqlite.md");
        let second = decide(root, NewDecision { title: "Use Postgres", context: "", decision: "Postgres", consequences: "", supersedes: Some(1), status: "accepted", by: "main", trust: Trust::Trusted, door: "", blast_radius: "", rejected: &[] }).unwrap();
        let all = decisions(root);
        assert_eq!(all[0].status, "superseded by 0002");
        assert_eq!(all[1].status, "accepted");
        assert_eq!(second.title, "Use Postgres");
        assert!(std::fs::read_to_string(root.join("decisions/0001-use-sqlite.md")).unwrap().contains("SQLite via rusqlite"), "history kept");
        assert!(decide(root, NewDecision { title: "x", context: "", decision: "y", consequences: "", supersedes: Some(7), status: "accepted", by: "", trust: Trust::Trusted, door: "", blast_radius: "", rejected: &[] }).is_err());
    }

    #[test]
    fn inbox_claims_that_disagree_become_conflicts_not_last_write_wins() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let c = |v: &str, by: &str| Claim { key: "db.port".into(), value: v.into(), by: by.into(), ..Default::default() };
        assert_eq!(claim(root, c("5432", "main"), false).unwrap(), ClaimOutcome::Recorded);
        for (by, value) in [("explorer", "5433"), ("tester", "5432")] {
            propose(root, &Proposal { by: by.into(), ts: now(), action: "claim".into(), input: serde_json::json!({"key": "db.port", "value": value}), trust: Trust::Trusted }).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        propose(root, &Proposal { by: "explorer".into(), ts: now(), action: "propose".into(), input: serde_json::json!({"text": "The CI runs on Debian"}), trust: Trust::Untrusted }).unwrap();
        let report = merge_inbox(root);
        assert_eq!(report.merged, 3, "{report:?}");
        assert_eq!(report.conflicts.len(), 1, "{report:?}");
        assert!(report.conflicts[0].starts_with("CONFLICT c1 (db.port)"), "{report:?}");
        // The recorded value did not silently change.
        assert_eq!(claims(root)["db.port"].value, "5432");
        let open = conflicts(root);
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].sides.len(), 2);
        assert!(pending(root).is_empty());
        assert!(inbox_dir(root).join("merged").read_dir().unwrap().count() == 3);
        let note = std::fs::read_to_string(root.join("notes/proposals.md")).unwrap();
        assert!(note.contains("CI runs on Debian") && note.contains("trust: untrusted"), "{note}");
        // The root agent changing its own claim supersedes; with an open
        // conflict on the key it is recorded as another side instead.
        assert!(matches!(claim(root, c("6000", "main"), false).unwrap(), ClaimOutcome::Conflict { .. }));
        assert!(resolve(root, "c1", "5432", &[], "main").is_err(), "needs evidence");
        let done = resolve(root, "c1", "5432", &["cmd:pg_lsclusters#0".into()], "main").unwrap();
        assert_eq!(done.state, "resolved");
        assert!(matches!(claim(root, c("6000", "main"), false).unwrap(), ClaimOutcome::Superseded { .. }));
    }
}
