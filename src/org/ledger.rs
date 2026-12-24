//! The organization's ledger: typed entries (fact, hypothesis, rejected,
//! decision, question) with evidence pointers.
//!
//! Single writer. Workers never write the ledger: they *propose* entries
//! on Talk (a `Proposal` message to the steward with promote and dismiss
//! actions only the steward can press). Only the steward promotes or
//! dismisses a proposal, and only it appends to `ledger.jsonl`, so a false
//! belief from one worker cannot spread to the others until the steward has
//! looked at its evidence. A promoted fact must carry observed evidence
//! (`evidence::Belief`); promoted entries are mirrored where the rest of
//! Meccha already keeps them: facts into the mission's facts, questions and
//! hypotheses into the memory question register, rejected ideas into the
//! dead-end register, decisions into the decision register.

use crate::evidence::{Belief, BeliefKind};
use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::Path;

pub const LEDGER: &str = "ledger.jsonl";
pub const KINDS: &[&str] = &["fact", "hypothesis", "rejected", "decision", "question"];

pub fn parse_kind(raw: &str) -> Result<String> {
    let k = raw.trim().to_ascii_lowercase();
    if KINDS.contains(&k.as_str()) {
        Ok(k)
    } else {
        bail!("ledger kind '{raw}' (use fact, hypothesis, rejected, decision or question)")
    }
}

/// A worker's proposal, waiting for the steward.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Proposal {
    /// The Talk message it came in (`m12`).
    #[serde(default)]
    pub id: String,
    pub kind: String,
    pub text: String,
    /// The evidence references as the worker cited them (`{"call": id}` …).
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub proof: Value,
    pub by: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub task: String,
    pub at: String,
}

/// A promoted entry.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub id: String,
    pub kind: String,
    pub belief: Belief,
    /// Who proposed it, and the task it came from.
    pub by: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub task: String,
    pub promoted_at: String,
    /// Where it was mirrored (`F3`, `Q2`, `D1`, `decisions/0004-…`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub mirror: String,
}

pub fn entries(dir: &Path) -> Vec<Entry> {
    crate::daemon::read_jsonl(&dir.join(LEDGER))
}

/// Promote `proposal` with confirmed `evidence` (resolved by the caller
/// from the proposal's and the steward's proof). A fact needs observed
/// evidence. `kind` overrides the proposed kind. Returns the entry, not yet
/// mirrored (the caller mirrors it and records where).
pub fn promote(dir: &Path, proposal: &Proposal, kind: Option<&str>, evidence: Vec<crate::evidence::Evidence>, untrusted: bool) -> Result<Entry> {
    let id = &proposal.id;
    let kind = match kind {
        Some(k) if !k.trim().is_empty() => parse_kind(k)?,
        _ => parse_kind(&proposal.kind)?,
    };
    if kind == "fact" && evidence.is_empty() {
        bail!(
            "{id} cannot become a fact without observed evidence (none of its proof could be confirmed). Cite proof (a call id, command, file or fetched quote), or promote it as a hypothesis or question"
        );
    }
    let n = entries(dir).len() + 1;
    let entry_id = format!("L{n}");
    let belief = if evidence.is_empty() { Belief::inferred(&entry_id, &proposal.text) } else { Belief::with_evidence(&entry_id, &proposal.text, evidence, untrusted) };
    Ok(Entry {
        id: entry_id,
        kind,
        belief,
        by: proposal.by.clone(),
        task: proposal.task.clone(),
        promoted_at: crate::daemon::now_iso(),
        mirror: String::new(),
    })
}

/// Append a promoted entry (the steward is the only caller).
pub fn commit(dir: &Path, entry: &Entry) -> Result<()> {
    crate::daemon::append_jsonl_synced(&dir.join(LEDGER), entry)
}

/// `L3 fact (observed): text` rows for views.
pub fn entry_line(e: &Entry) -> String {
    let kind = match e.belief.kind {
        BeliefKind::Observed => "observed",
        BeliefKind::Inferred => "inferred",
    };
    format!("{} {} ({kind}): {}", e.id, e.kind, crate::tools::truncate_text(&e.belief.text, 160))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_promotion_writes_the_ledger_and_a_fact_needs_evidence() {
        let dir = tempfile::tempdir().unwrap();
        let p = Proposal { id: "m3".into(), kind: "fact".into(), text: "the parser is the hot path".into(), by: "w-T1".into(), ..Default::default() };
        let q = Proposal { id: "m4".into(), kind: "hypothesis".into(), text: "caching ASTs halves runtime".into(), by: "w-T2".into(), ..Default::default() };
        assert!(entries(dir.path()).is_empty(), "proposals never write the ledger");
        // A fact without evidence is refused; as a hypothesis it is fine.
        assert!(promote(dir.path(), &p, None, Vec::new(), false).unwrap_err().to_string().contains("observed evidence"));
        let e = promote(dir.path(), &q, None, Vec::new(), false).unwrap();
        commit(dir.path(), &e).unwrap();
        let file = crate::evidence::Evidence::File { path: "Cargo.toml".into(), sha256: "x".into() };
        let f = promote(dir.path(), &p, None, vec![file], false).unwrap();
        commit(dir.path(), &f).unwrap();
        let all = entries(dir.path());
        assert_eq!(all.iter().map(|e| (e.id.as_str(), e.kind.as_str())).collect::<Vec<_>>(), [("L1", "hypothesis"), ("L2", "fact")]);
        assert_eq!(all[1].belief.kind, BeliefKind::Observed);
    }
}
