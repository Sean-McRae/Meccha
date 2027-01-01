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
    /// Taken back: it is a question no more.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub retracted: bool,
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
    retracted: bool,
}

impl Question {
    /// Open, under test, or dormant: still pinned in the index.
    pub fn is_open(&self) -> bool {
        matches!(self.state.as_str(), "open" | "under_test" | "dormant")
    }
}

pub fn questions(root: &Path) -> Vec<Question> {
    every_question(root).into_iter().filter(|q| !q.retracted).collect()
}

fn every_question(root: &Path) -> Vec<Question> {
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
        entry.retracted = event.retracted;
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
            (format!("q{}", every_question(root).len() + 1), state.unwrap_or_else(|| "open".to_string()))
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
        retracted: false,
    };
    append_json(&root.join(QUESTIONS), &event)?;
    questions(root).into_iter().find(|q| q.id == id).ok_or_else(|| anyhow!("question vanished after writing"))
}

/// Take a question back: it leaves the list, its lines stay.
pub fn drop_question(root: &Path, id: &str, by: &str) -> Result<()> {
    if !questions(root).iter().any(|q| q.id == id) {
        bail!("no question with id '{id}'");
    }
    append_json(&root.join(QUESTIONS), &QuestionEvent { id: id.to_string(), ts: now(), text: String::new(), state: "dormant".into(), evidence: Vec::new(), note: String::new(), by: by.to_string(), trust: Trust::Trusted, retracted: true })
}

// ---------------------------------------------------------------- dead ends

/// Take a dead end back, saying why. False when there is none.
pub fn drop_dead_end(root: &Path, id: &str, why: &str) -> Result<bool> {
    let Some(d) = dead_ends(root).into_iter().find(|d| d.id == id) else { return Ok(false) };
    append_json(&root.join(DEAD_ENDS), &DeadEnd { retracted: why.to_string(), ts: now(), ..d })?;
    Ok(true)
}

/// Mark a decision record as taken back. False when there is none.
pub fn retract_decision(root: &Path, number: u32, why: &str) -> Result<bool> {
    let Some(d) = decisions(root).into_iter().find(|d| d.number == number) else { return Ok(false) };
    let path = root.join(&d.rel);
    super::clear::barred(&path)?;
    let body = std::fs::read_to_string(&path)?;
    let updated: Vec<String> = body.lines().map(|l| if l.trim().starts_with("- Status:") { format!("- Status: retracted ({why})") } else { l.to_string() }).collect();
    std::fs::write(&path, updated.join("\n") + "\n")?;
    Ok(true)
}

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
    /// Set on a later line with the same id when a merge that created it
    /// was reversed (the entry then drops out; the line stays).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub retracted: String,
}

/// Dead ends in order, without retracted ones.
pub fn dead_ends(root: &Path) -> Vec<DeadEnd> {
    let lines: Vec<DeadEnd> = read_jsonl(&root.join(DEAD_ENDS));
    let retracted: Vec<String> = lines.iter().filter(|d| !d.retracted.is_empty()).map(|d| d.id.clone()).collect();
    lines.into_iter().filter(|d| d.retracted.is_empty() && !retracted.contains(&d.id)).collect()
}

fn next_dead_end_number(root: &Path) -> usize {
    read_jsonl::<DeadEnd>(&root.join(DEAD_ENDS))
        .iter()
        .filter_map(|d| d.id.strip_prefix('d').and_then(|n| n.parse::<usize>().ok()))
        .max()
        .unwrap_or(0)
        + 1
}

pub fn dead_end(root: &Path, tried: &str, why: &str, evidence: &[String], by: &str, trust: Trust) -> Result<DeadEnd> {
    if tried.trim().is_empty() || why.trim().is_empty() {
        bail!("a dead end needs `tried` (what was attempted) and `why` (why it failed)");
    }
    let entry = DeadEnd {
        id: format!("d{}", next_dead_end_number(root)),
        ts: now(),
        tried: tried.trim().to_string(),
        why: why.trim().to_string(),
        evidence: clean_list(evidence),
        by: by.to_string(),
        trust,
        retracted: String::new(),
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
    /// When the value was observed true (the newest evidence time: an
    /// episode's timestamp, a source file's modification time), set by the
    /// harness; `ts` is when it was recorded. Both are kept so the claims
    /// register is bitemporal. None: nothing it names was observed, it was
    /// only said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_at: Option<String>,
    /// The value this line replaced and when that one was recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supersedes: Option<String>,
    /// The key was withdrawn (forgotten, or a reversed merge): no current
    /// value.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub retracted: bool,
    /// The person said it: it is at hand in every later session.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub from_user: bool,
    /// Their own words for it, where they were found.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub said: Option<String>,
}

/// One line of the claims register with the line that replaced it, if any.
#[derive(Clone, Debug, PartialEq)]
pub struct ClaimLine {
    pub claim: Claim,
    pub superseded_by: Option<Claim>,
}

/// Every claim ever recorded, oldest first: the current value of a key is
/// its last line, older lines are superseded history.
pub fn claim_history(root: &Path) -> Vec<ClaimLine> {
    let lines: Vec<Claim> = read_jsonl(&root.join(CLAIMS));
    (0..lines.len())
        .map(|i| ClaimLine { claim: lines[i].clone(), superseded_by: lines[i + 1..].iter().find(|c| c.key == lines[i].key).cloned() })
        .collect()
}

/// Those of `sources` that name something observed, each with its time: an
/// episode in which something was run or changed or the person spoke, a file
/// that is there, a command, a page (these two without a time of their own).
/// Another entry, a helper's report and free words are what somebody said.
fn observed(root: &Path, sources: &[String]) -> Vec<(String, Option<String>)> {
    use super::EvidenceRef;
    let base = super::store_base(root, super::Scope::Project);
    // Also as it is often written: `src/main.rs:12`.
    let modified = |path: &str| {
        let line = path.rsplit_once(':').filter(|(_, n)| n.chars().all(|c| c.is_ascii_digit() || c == '-')).map(|(file, _)| file);
        let there = |path: &str| std::fs::metadata(crate::config::resolve_user_path(path, &base)).ok().filter(|m| m.is_file());
        let file = there(path).or_else(|| there(line?))?;
        let time = file.modified().ok()?;
        Some(chrono::DateTime::<chrono::Utc>::from(time).to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
    };
    let episodes = if sources.iter().any(|s| s.starts_with("ep:")) { super::episodes::read_all(root) } else { Vec::new() };
    let time_of = |source: &str| match EvidenceRef::parse(source) {
        EvidenceRef::Episode(id) => episodes.iter().find(|e| e.id == id && e.is_observation()).map(|e| Some(e.ts.clone())),
        EvidenceRef::File { path, .. } => modified(&path).map(Some),
        EvidenceRef::Command { .. } | EvidenceRef::Url(_) => Some(None),
        EvidenceRef::Other(words) => modified(&words).map(Some),
        EvidenceRef::Note(_) => None,
    };
    sources.iter().filter_map(|s| time_of(s).map(|time| (s.clone(), time))).collect()
}

/// `more` after `sources`, each once.
fn joined(sources: &[String], more: &[String]) -> Vec<String> {
    clean_list(&[sources, more].concat())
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
        if claim.retracted {
            out.remove(&claim.key);
        } else {
            out.insert(claim.key.clone(), claim);
        }
    }
    out
}

/// What the person said about each key, newest first, with what was
/// recorded since from another source where that differs.
pub fn told(root: &Path) -> Vec<(Claim, Option<Claim>)> {
    let mut out: BTreeMap<String, (Claim, Option<Claim>)> = BTreeMap::new();
    for claim in read_jsonl::<Claim>(&root.join(CLAIMS)) {
        if claim.retracted {
            out.remove(&claim.key);
        } else if claim.from_user {
            out.insert(claim.key.clone(), (claim, None));
        } else if let Some((said, since)) = out.get_mut(&claim.key) {
            *since = Some(claim).filter(|c| c.trust == Trust::Trusted && normalize(&c.value) != normalize(&said.value));
        }
    }
    let mut out: Vec<_> = out.into_values().collect();
    out.sort_by(|a, b| b.0.ts.cmp(&a.0.ts).then_with(|| a.0.key.cmp(&b.0.key)));
    out
}

/// Withdraw `key`; its values stay in the history. False when it has none.
pub fn forget(root: &Path, key: &str, by: &str) -> Result<bool> {
    let Some(current) = claims(root).remove(key.trim()) else { return Ok(false) };
    let gone = Claim { key: current.key, by: by.to_string(), ts: now(), retracted: true, supersedes: Some(format!("{} ({})", current.value, current.ts)), ..Default::default() };
    append_json(&root.join(CLAIMS), &gone)?;
    Ok(true)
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
                // A third value is a third side; one said again is none.
                for side in event.sides {
                    match existing.sides.iter_mut().find(|s| normalize(&s.value) == normalize(&side.value)) {
                        Some(same) => same.sources = joined(&same.sources, &side.sources),
                        None => existing.sides.push(side),
                    }
                }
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
    /// Seen once more, by something it did not name before.
    Corroborated,
    /// Said once more, and nothing new seen: nothing is written.
    Repeated,
    Superseded { previous: String },
    Conflict { id: String, existing: Claim },
}

/// Record a claim (`key: value`). From the root agent a new value
/// supersedes the old one; from a merged proposal (`contest`) a different
/// value becomes an explicit CONFLICT entry and both sides are kept. The
/// same value again counts only with a new observation behind it: whoever
/// says it, and however often, it is no better known for that.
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
    let seen = observed(root, &new.sources);
    if new.observed_at.is_none() {
        let time = seen.iter().filter_map(|(_, time)| time.clone()).max();
        new.observed_at = time.or_else(|| (new.from_user || !seen.is_empty()).then(|| new.ts.clone()));
    }
    let current = claims(root).remove(&new.key);
    let open_conflict = conflicts(root).into_iter().find(|c| c.key == new.key && c.state == "open");
    let outcome = match current {
        None => ClaimOutcome::Recorded,
        Some(existing) if normalize(&existing.value) == normalize(&new.value) => {
            let their_word = new.from_user && !existing.from_user || new.said.is_some() && existing.said.is_none();
            if !their_word && seen.iter().all(|(source, _)| existing.sources.contains(source)) {
                return Ok(ClaimOutcome::Repeated);
            }
            new.sources = joined(&existing.sources, &new.sources);
            new.from_user |= existing.from_user;
            new.said = new.said.or(existing.said);
            ClaimOutcome::Corroborated
        }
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
        Some(existing) => {
            new.supersedes = Some(format!("{} ({})", existing.value, existing.ts));
            ClaimOutcome::Superseded { previous: existing.value }
        }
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
    let claim = Claim { key: conflict.key.clone(), value: value.trim().to_string(), sources: evidence, by: by.to_string(), ts: now(), trust: Trust::Trusted, ..Default::default() };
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
    super::clear::barred(&dir)?;
    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join(&name), crate::security::secrets::redact(&text).as_ref())?;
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
    super::clear::barred(&dir)?;
    std::fs::create_dir_all(&dir)?;
    let stamp = chrono::Utc::now().format("%Y%m%dT%H%M%S%3f");
    let rand = &uuid::Uuid::new_v4().simple().to_string()[..6];
    let path = dir.join(format!("{}-{stamp}-{rand}.json", slug(&proposal.by)));
    std::fs::write(&path, crate::security::secrets::redact_persisted(&serde_json::to_string_pretty(proposal)?).as_ref())?;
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
    /// Proposal files merged (now under `inbox/merged/`).
    pub inputs: Vec<String>,
    /// What each merge wrote, enough to reverse it (see [`unmerge`]).
    pub outputs: Vec<Value>,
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

/// Merge the pending proposals whose files are `chosen`, by the agent or the
/// person (oldest first). Claims that disagree with what is recorded become
/// CONFLICT entries; free-text proposals are appended to
/// `notes/proposals.md`. Merged files move to `inbox/merged/`.
pub fn merge_chosen(root: &Path, chosen: &dyn Fn(&Path) -> bool) -> MergeReport {
    let mut report = MergeReport::default();
    for (path, p) in pending(root).into_iter().filter(|(path, _)| chosen(path)) {
        let by = format!("{} (proposal)", p.by);
        let input = &p.input;
        let mut output = Value::Null;
        let result: Result<String> = match p.action.as_str() {
            "question" => question(root, None, &str_of(input, "text"), Some(&str_of(input, "state")).filter(|s| !s.is_empty()).map(|s| s.as_str()), &list_of(input, "evidence"), &str_of(input, "note"), &by, p.trust)
                .map(|q| {
                    output = serde_json::json!({"kind": "question", "id": q.id});
                    format!("{} {} [{}]", q.id, q.text, q.state)
                }),
            "dead_end" => dead_end(root, &str_of(input, "tried"), &str_of(input, "why"), &list_of(input, "evidence"), &by, p.trust).map(|d| {
                output = serde_json::json!({"kind": "dead_end", "id": d.id});
                format!("{} dead end: {}", d.id, d.tried)
            }),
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
            .map(|d| {
                output = serde_json::json!({"kind": "decision", "number": d.number});
                format!("decision {:04} proposed: {}", d.number, d.title)
            }),
            "claim" => {
                let key = str_of(input, "key");
                let previous = claims(root).get(key.trim()).map(|c| c.value.clone());
                let new = Claim { key: key.clone(), value: str_of(input, "value"), sources: list_of(input, "sources"), by: by.clone(), ts: p.ts.clone(), trust: p.trust, ..Default::default() };
                claim(root, new, true).map(|outcome| match outcome {
                    ClaimOutcome::Conflict { id, existing } => {
                        output = serde_json::json!({"kind": "conflict", "id": id});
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
                    ClaimOutcome::Corroborated => {
                        output = serde_json::json!({"kind": "claim", "key": key.trim(), "previous": previous, "again": true});
                        format!("claim {} corroborated", str_of(input, "key"))
                    }
                    ClaimOutcome::Repeated => format!("claim {}: already kept, and nothing new was seen", str_of(input, "key")),
                    _ => {
                        output = serde_json::json!({"kind": "claim", "key": key.trim(), "ts": p.ts, "previous": previous});
                        format!("claim {}: {}", str_of(input, "key"), str_of(input, "value"))
                    }
                })
            }
            _ => append_proposal_note(root, &p).map(|_| {
                output = serde_json::json!({"kind": "note", "file": "notes/proposals.md"});
                format!("note from {}: {}", p.by, crate::tools::truncate_text(&str_of(input, "text"), 80))
            }),
        };
        match result {
            Ok(line) => {
                report.merged += 1;
                report.lines.push(line);
                let done = inbox_dir(root).join("merged");
                let _ = std::fs::create_dir_all(&done);
                if let Some(name) = path.file_name() {
                    let _ = std::fs::rename(&path, done.join(name));
                    report.inputs.push(name.to_string_lossy().to_string());
                }
                report.outputs.push(super::works::from(output, &p.by, &joined(&list_of(input, "evidence"), &list_of(input, "sources"))));
            }
            Err(err) => report.failed.push(format!("{}: {err:#}", path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default())),
        }
    }
    report
}

/// A proposal was taken: it goes to `inbox/merged/`. Its file's name.
pub fn taken(root: &Path, proposal: &Path) -> Result<String> {
    let done = inbox_dir(root).join("merged");
    std::fs::create_dir_all(&done)?;
    let name = proposal.file_name().unwrap_or_default();
    std::fs::rename(proposal, done.join(name))?;
    Ok(name.to_string_lossy().to_string())
}

/// Set a proposal aside, unmerged: it goes to `inbox/left/`.
pub fn leave(root: &Path, proposal: &Path) -> Result<()> {
    let left = inbox_dir(root).join("left");
    std::fs::create_dir_all(&left)?;
    std::fs::rename(proposal, left.join(proposal.file_name().unwrap_or_default()))?;
    Ok(())
}

/// The name of a proposal in a call or a command line.
pub fn proposal_id(path: &Path) -> String {
    super::content_hash(path.file_name().unwrap_or_default().to_string_lossy().as_bytes()).chars().filter(char::is_ascii_hexdigit).take(6).collect()
}

/// What waits in the inbox, for the agent that decides about it: each with
/// who proposes it, on what evidence, and what it would contradict.
pub fn waiting(root: &Path) -> Vec<String> {
    let known = claims(root);
    let line = |(path, p): &(PathBuf, Proposal)| {
        let mut line = format!("{} · {} by {}: {}", proposal_id(path), if p.action == "propose" { "note".to_string() } else { p.action.replace('_', " ") }, p.by, proposed(p));
        if let Some(now) = (p.action == "claim").then(|| known.get(str_of(&p.input, "key").trim())).flatten() {
            if normalize(&now.value) != normalize(&str_of(&p.input, "value")) {
                line.push_str(&format!(" · contradicts what is kept now: \"{}\" ({})", now.value, now.by));
            }
        }
        let mut evidence: Vec<String> = ["evidence", "sources"].iter().flat_map(|key| list_of(&p.input, key)).collect();
        let entries = p.input["ask"]["entries"].as_array().into_iter().flatten();
        evidence.extend(entries.flat_map(|e| e["evidence"].as_array().cloned().unwrap_or_default()).filter_map(|e| serde_json::from_value::<crate::evidence::Evidence>(e).ok()).map(|e| e.label()));
        line.push_str(&if evidence.is_empty() { " · no evidence named".to_string() } else { format!(" · evidence {}", evidence.join(", ")) });
        if p.trust == Trust::Untrusted {
            line.push_str(" · from something not trusted");
        }
        line
    };
    pending(root).iter().map(line).collect()
}

/// How many proposals wait, for the agent. `None` when none does.
pub fn waiting_note(root: &Path) -> Option<String> {
    let (count, them) = match pending(root).len() {
        0 => return None,
        1 => ("1 proposal of a helper waits".to_string(), "it"),
        n => (format!("{n} proposals of helpers wait"), "them"),
    };
    Some(format!("{count} for project memory: look at {them} when it suits the work (Memory action=merge_inbox)"))
}

/// What a proposal would record, in a line.
pub fn proposed(p: &Proposal) -> String {
    let said = |key: &str| str_of(&p.input, key);
    let line = match p.action.as_str() {
        "dead_end" => format!("{} · failed because {}", said("tried"), said("why")),
        "decide" => format!("{}: {}", said("title"), said("decision")),
        "claim" => format!("{}: {}", said("key"), said("value")),
        _ => said("text"),
    };
    line.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// How an inbox merge decides: stated so every merge in the log names its
/// rule (claims are compared exactly after normalizing whitespace and
/// case; a different value is never merged, it becomes a CONFLICT).
pub const MERGE_RULE: &str = "inbox: exact-normalized claim comparison; differing values kept as CONFLICT";

/// Reverse a logged merge: its proposal files go back to the inbox, and
/// what it wrote is withdrawn by appending compensating entries (registers
/// stay append-only; nothing is deleted). Returns one line per step.
pub fn unmerge(root: &Path, inputs: &[String], outputs: &[Value], by: &str) -> Result<Vec<String>> {
    let mut lines = Vec::new();
    let merged = inbox_dir(root).join("merged");
    for name in inputs {
        let from = merged.join(name);
        if from.is_file() {
            std::fs::rename(&from, inbox_dir(root).join(name))?;
            lines.push(format!("{name} is pending in the inbox again"));
        }
    }
    let note = format!("retracted by unmerge ({by})");
    for output in outputs {
        let kind = output.get("kind").and_then(Value::as_str).unwrap_or("");
        match kind {
            "claim" => {
                let key = str_of(output, "key");
                match output.get("previous").and_then(Value::as_str) {
                    Some(previous) => {
                        let back = Claim { key: key.clone(), value: previous.to_string(), by: by.to_string(), ts: now(), supersedes: Some(note.clone()), ..Default::default() };
                        append_json(&root.join(CLAIMS), &back)?;
                        lines.push(format!("claim {key} is {previous} again"));
                    }
                    None => {
                        let gone = Claim { key: key.clone(), value: String::new(), by: by.to_string(), ts: now(), retracted: true, supersedes: Some(note.clone()), ..Default::default() };
                        append_json(&root.join(CLAIMS), &gone)?;
                        lines.push(format!("claim {key} withdrawn"));
                    }
                }
            }
            "conflict" => {
                let id = str_of(output, "id");
                if let Some(c) = conflicts(root).into_iter().find(|c| c.id == id && c.state == "open") {
                    let event = ConflictEvent { id: c.id.clone(), ts: now(), key: c.key.clone(), sides: Vec::new(), state: "resolved".into(), resolution: Some(note.clone()), evidence: Vec::new() };
                    append_json(&root.join(CONFLICTS), &event)?;
                    lines.push(format!("conflict {id} closed"));
                }
            }
            "question" => {
                let id = str_of(output, "id");
                question(root, Some(&id), "", Some("dormant"), &[], &note, by, Trust::Trusted)?;
                lines.push(format!("question {id} set dormant"));
            }
            "dead_end" => {
                let id = str_of(output, "id");
                if drop_dead_end(root, &id, &note)? {
                    lines.push(format!("dead end {id} withdrawn"));
                }
            }
            "decision" => {
                let number = output.get("number").and_then(Value::as_u64).unwrap_or(0) as u32;
                if retract_decision(root, number, &note)? {
                    lines.push(format!("decision {number:04} retracted"));
                }
            }
            "note" => lines.push(format!("the note line in {} stays (edit it out if it should go)", str_of(output, "file"))),
            _ => {}
        }
    }
    Ok(lines)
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

    fn merge_inbox(root: &Path) -> MergeReport {
        merge_chosen(root, &|_| true)
    }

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

    #[test]
    fn a_claim_that_was_only_said_is_not_observed() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::write(root.join("pool.toml"), "size = 20").unwrap();
        let mem = crate::memory::SessionMemory::default();
        let ep = |kind: &str| format!("ep:{}", crate::memory::episodes::append_at(root, "s1", &mem, crate::memory::episodes::Event::new(kind, "x")).unwrap());
        let when = |sources: &[&str], from_user: bool| {
            let key = format!("k{}", claims(root).len());
            claim(root, Claim { key: key.clone(), value: "20".into(), sources: sources.iter().map(|s| s.to_string()).collect(), by: "main".into(), from_user, ..Default::default() }, false).unwrap();
            claims(root)[&key].observed_at.clone()
        };
        // Its own word, a helper's report and an entry about it are no look
        // at the thing.
        for said in [vec![], vec!["I am sure"], vec!["note:notes/db.md"], vec![ep("claim").as_str()], vec![ep("agent_report").as_str()], vec!["file:gone.toml"], vec!["2026"], vec!["ep:s1-99"]] {
            assert_eq!(when(&said, false), None, "{said:?}");
        }
        for seen in [vec![ep("command").as_str()], vec!["cmd:psql -c 'show max_connections'#0"], vec!["https://example.com/pool"], vec!["file:pool.toml"], vec!["pool.toml:1"]] {
            assert!(when(&seen, false).is_some(), "{seen:?}");
        }
        assert!(when(&["the person said so"], true).is_some(), "the person knows what they say");
    }

    #[test]
    fn the_same_claim_again_adds_nothing_until_something_new_was_seen() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mem = crate::memory::SessionMemory::default();
        let run = |text: &str| format!("ep:{}", crate::memory::episodes::append_at(root, "s1", &mem, crate::memory::episodes::Event::new("command", text)).unwrap());
        let c = |by: &str, sources: &[&str]| Claim { key: "pool.size".into(), value: "20".into(), sources: sources.iter().map(|s| s.to_string()).collect(), by: by.into(), ..Default::default() };
        let first = run("$ psql -c 'show max_connections'");
        claim(root, c("main", &[&first]), false).unwrap();
        let kept = claims(root)["pool.size"].clone();
        // The same agent, a helper of it, a later session: only words, or
        // the look it already names.
        for (by, sources) in [("main", vec![]), ("subagent s1-sub-2", vec![first.as_str()]), ("main", vec!["everyone agrees", "note:notes/db.md"])] {
            assert_eq!(claim(root, c(by, &sources), by != "main").unwrap(), ClaimOutcome::Repeated, "{by} {sources:?}");
        }
        assert_eq!(claims(root)["pool.size"], kept, "nothing is written");
        assert_eq!(claim_history(root).len(), 1);
        // A second look counts, and the first is still named.
        let second = run("$ grep -r max_connections /etc/postgresql");
        assert_eq!(claim(root, c("main", &[&second]), false).unwrap(), ClaimOutcome::Corroborated);
        assert_eq!(claims(root)["pool.size"].sources, [first, second]);
        // So does the person's word for what the agent only found.
        assert_eq!(claim(root, Claim { from_user: true, ..c("main", &[]) }, false).unwrap(), ClaimOutcome::Corroborated);
        assert!(claims(root)["pool.size"].from_user && claims(root)["pool.size"].sources.len() == 2);
        // In an open contradiction one side does not grow by being said
        // again, and a third value is not lost.
        for value in ["5", "5", "7"] {
            assert!(matches!(claim(root, Claim { value: value.into(), ..c("subagent s1-sub-3", &[]) }, true).unwrap(), ClaimOutcome::Conflict { .. }));
        }
        let open = conflicts(root);
        assert_eq!((open.len(), open[0].sides.iter().map(|s| s.value.as_str()).collect::<Vec<_>>()), (1, vec!["20", "5", "7"]));
    }

    #[test]
    fn claims_are_bitemporal_and_merges_reverse() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let c = |v: &str| Claim { key: "ci.image".into(), value: v.into(), sources: vec![format!("cmd:docker image inspect {v}#0")], by: "main".into(), ..Default::default() };
        claim(root, c("debian:12"), false).unwrap();
        claim(root, c("debian:13"), false).unwrap();
        let history = claim_history(root);
        assert_eq!(history.len(), 2);
        assert!(history[0].claim.observed_at.is_some());
        assert_eq!(history[0].superseded_by.as_ref().unwrap().value, "debian:13");
        assert!(history[1].claim.supersedes.as_deref().unwrap().starts_with("debian:12 ("), "{:?}", history[1]);
        assert!(history[1].superseded_by.is_none());
        // A merge records what it wrote; reversing it restores the old
        // value, closes its conflicts, withdraws its dead ends and puts the
        // proposals back, all by appending.
        let proposal = |action: &str, input: serde_json::Value| Proposal { by: "explorer".into(), ts: now(), action: action.into(), input, trust: Trust::Trusted };
        propose(root, &proposal("claim", serde_json::json!({"key": "ci.runner", "value": "self-hosted"}))).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(5));
        propose(root, &proposal("dead_end", serde_json::json!({"tried": "musl build", "why": "openssl"}))).unwrap();
        let report = merge_inbox(root);
        assert_eq!((report.merged, report.inputs.len(), report.outputs.len()), (2, 2, 2), "{report:?}");
        assert_eq!(claims(root)["ci.runner"].value, "self-hosted");
        assert_eq!(dead_ends(root).len(), 1);
        let lines = unmerge(root, &report.inputs, &report.outputs, "main").unwrap();
        assert!(lines.iter().any(|l| l == "claim ci.runner withdrawn"), "{lines:?}");
        assert!(!claims(root).contains_key("ci.runner"));
        assert!(dead_ends(root).is_empty());
        assert_eq!(pending(root).len(), 2, "proposals are pending again");
        // Merging again works, and new dead ends never reuse a number.
        merge_inbox(root);
        assert_eq!(dead_ends(root)[0].id, "d2");
    }
}
