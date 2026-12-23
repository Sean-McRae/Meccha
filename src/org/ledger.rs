//! The organization's ledger: typed entries (fact, hypothesis, rejected,
//! decision, question) with evidence pointers.
//!
//! Single writer. Workers never write the ledger: they *propose* entries,
//! each proposal one file in `inbox/` (created whole, so concurrent workers
//! never interleave). Only the steward (the root agent) promotes or
//! dismisses a proposal, and only it appends to `ledger.jsonl`, so a false
//! belief from one worker cannot spread to the others until the steward has
//! looked at its evidence. A promoted fact must carry observed evidence
//! (`evidence::Belief`); promoted entries are mirrored where the rest of
//! Meccha already keeps them: facts into the mission's facts, questions and
//! hypotheses into the memory question register, rejected ideas into the
//! dead-end register, decisions into the decision register.

use crate::evidence::{Belief, BeliefKind};
use anyhow::{anyhow, bail, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};

pub const LEDGER: &str = "ledger.jsonl";
pub const INBOX: &str = "inbox";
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
    /// The file stem (`P-<stamp>-<rand>`), used to promote or dismiss it.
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

pub fn inbox(dir: &Path) -> PathBuf {
    dir.join(INBOX)
}

pub fn propose(dir: &Path, mut proposal: Proposal) -> Result<Proposal> {
    let inbox = inbox(dir);
    std::fs::create_dir_all(&inbox)?;
    let stamp = chrono::Utc::now().format("%Y%m%dT%H%M%S%3f");
    proposal.id = format!("P-{stamp}-{}", &uuid::Uuid::new_v4().simple().to_string()[..4]);
    proposal.at = crate::daemon::now_iso();
    let path = inbox.join(format!("{}.json", proposal.id));
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&path)?;
    std::io::Write::write_all(&mut file, serde_json::to_string_pretty(&proposal)?.as_bytes())?;
    Ok(proposal)
}

/// Proposals waiting for the steward, oldest first.
pub fn pending(dir: &Path) -> Vec<Proposal> {
    let mut out: Vec<Proposal> = std::fs::read_dir(inbox(dir))
        .map(|entries| {
            entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_file() && p.extension().is_some_and(|x| x == "json"))
                .filter_map(|p| serde_json::from_str::<Proposal>(&std::fs::read_to_string(&p).ok()?).ok())
                .collect()
        })
        .unwrap_or_default();
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

pub fn entries(dir: &Path) -> Vec<Entry> {
    crate::daemon::read_jsonl(&dir.join(LEDGER))
}

fn take(dir: &Path, id: &str) -> Result<Proposal> {
    let id = id.trim();
    let path = inbox(dir).join(format!("{id}.json"));
    let text = std::fs::read_to_string(&path).map_err(|_| {
        let waiting: Vec<String> = pending(dir).into_iter().map(|p| p.id).collect();
        anyhow!("no proposal {id} waiting{}", if waiting.is_empty() { String::new() } else { format!(" (waiting: {})", waiting.join(", ")) })
    })?;
    serde_json::from_str(&text).map_err(|e| anyhow!("proposal {id} is unreadable: {e}"))
}

fn archive(dir: &Path, id: &str, sub: &str) {
    let from = inbox(dir).join(format!("{id}.json"));
    let to = inbox(dir).join(sub);
    let _ = std::fs::create_dir_all(&to);
    let _ = std::fs::rename(&from, to.join(format!("{id}.json")));
}

/// Promote proposal `id` with confirmed `evidence` (resolved by the caller
/// from the proposal's and the steward's proof). A fact needs observed
/// evidence. `kind` overrides the proposed kind. Returns the entry, not yet
/// mirrored (the caller mirrors it and records where).
pub fn promote(dir: &Path, id: &str, kind: Option<&str>, evidence: Vec<crate::evidence::Evidence>, untrusted: bool) -> Result<Entry> {
    let proposal = take(dir, id)?;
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
    let entry = Entry {
        id: entry_id,
        kind,
        belief,
        by: proposal.by.clone(),
        task: proposal.task.clone(),
        promoted_at: crate::daemon::now_iso(),
        mirror: String::new(),
    };
    Ok(entry)
}

/// Append a promoted entry (the steward is the only caller) and retire its
/// proposal.
pub fn commit(dir: &Path, proposal_id: &str, entry: &Entry) -> Result<()> {
    crate::daemon::append_jsonl_synced(&dir.join(LEDGER), entry)?;
    archive(dir, proposal_id, "promoted");
    Ok(())
}

pub fn dismiss(dir: &Path, id: &str) -> Result<Proposal> {
    let proposal = take(dir, id)?;
    archive(dir, id, "dismissed");
    Ok(proposal)
}

/// The proposal's proof as the worker sent it.
pub fn proof_of(dir: &Path, id: &str) -> Value {
    take(dir, id).map(|p| p.proof).unwrap_or(Value::Null)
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
    fn workers_propose_and_only_promotion_writes_the_ledger() {
        let dir = tempfile::tempdir().unwrap();
        let p = propose(dir.path(), Proposal { kind: "fact".into(), text: "the parser is the hot path".into(), by: "w1".into(), ..Default::default() }).unwrap();
        let q = propose(dir.path(), Proposal { kind: "hypothesis".into(), text: "caching ASTs halves runtime".into(), by: "w2".into(), ..Default::default() }).unwrap();
        assert_eq!(pending(dir.path()).len(), 2);
        assert!(entries(dir.path()).is_empty(), "proposals never write the ledger");
        // A fact without evidence is refused; as a hypothesis it is fine.
        assert!(promote(dir.path(), &p.id, None, Vec::new(), false).unwrap_err().to_string().contains("observed evidence"));
        let e = promote(dir.path(), &q.id, None, Vec::new(), false).unwrap();
        commit(dir.path(), &q.id, &e).unwrap();
        let file = crate::evidence::Evidence::File { path: "Cargo.toml".into(), sha256: "x".into() };
        let f = promote(dir.path(), &p.id, None, vec![file], false).unwrap();
        commit(dir.path(), &p.id, &f).unwrap();
        let all = entries(dir.path());
        assert_eq!(all.iter().map(|e| (e.id.as_str(), e.kind.as_str())).collect::<Vec<_>>(), [("L1", "hypothesis"), ("L2", "fact")]);
        assert_eq!(all[1].belief.kind, BeliefKind::Observed);
        assert!(pending(dir.path()).is_empty());
        let r = propose(dir.path(), Proposal { kind: "question".into(), text: "is x needed".into(), by: "w3".into(), ..Default::default() }).unwrap();
        dismiss(dir.path(), &r.id).unwrap();
        assert!(pending(dir.path()).is_empty() && entries(dir.path()).len() == 2);
    }
}
