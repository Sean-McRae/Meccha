//! Persistent long-horizon state: mission ledger, task persistence, and audit helpers.
//!
//! The mission ledger lives outside the conversation so it survives compaction,
//! resume, and process restarts. It records the goal, acceptance criteria with
//! evidence, verified facts, artifacts, blockers, and next steps.

use anyhow::{anyhow, Context as _, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};

pub const STATE_FILE: &str = "state.json";

fn default_mission_status() -> String {
    "active".to_string()
}

fn default_criterion_status() -> String {
    "pending".to_string()
}

fn now_iso() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Criterion {
    pub text: String,
    #[serde(default = "default_criterion_status")]
    pub status: String,
    #[serde(default)]
    pub evidence: String,
}

impl Criterion {
    pub fn new(text: &str) -> Self {
        Self {
            text: text.trim().to_string(),
            status: default_criterion_status(),
            evidence: String::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Mission {
    #[serde(default)]
    pub goal: String,
    #[serde(default = "default_mission_status")]
    pub status: String,
    #[serde(default)]
    pub criteria: Vec<Criterion>,
    #[serde(default)]
    pub facts: Vec<String>,
    #[serde(default)]
    pub artifacts: Vec<String>,
    #[serde(default)]
    pub next_steps: Vec<String>,
    #[serde(default)]
    pub blockers: Vec<String>,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
    #[serde(default)]
    pub revisions: u64,
}

impl Mission {
    pub fn new(goal: &str) -> Self {
        let now = now_iso();
        Self {
            goal: goal.trim().to_string(),
            status: default_mission_status(),
            criteria: Vec::new(),
            facts: Vec::new(),
            artifacts: Vec::new(),
            next_steps: Vec::new(),
            blockers: Vec::new(),
            created_at: now.clone(),
            updated_at: now,
            revisions: 1,
        }
    }

    pub fn touch(&mut self) {
        self.updated_at = now_iso();
        self.revisions += 1;
    }

    pub fn open_criteria(&self) -> Vec<&Criterion> {
        self.criteria
            .iter()
            .filter(|criterion| criterion.status != "done")
            .collect()
    }

    pub fn done_criteria(&self) -> usize {
        self.criteria
            .iter()
            .filter(|criterion| criterion.status == "done")
            .count()
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SessionState {
    #[serde(default)]
    pub mission: Option<Mission>,
    #[serde(default)]
    pub todos: Vec<Value>,
    #[serde(default)]
    pub tasks: Vec<Value>,
    #[serde(default)]
    pub next_task_id: u64,
}

pub fn state_path(session_dir: &Path) -> PathBuf {
    session_dir.join(STATE_FILE)
}

fn backup_path(session_dir: &Path) -> PathBuf {
    session_dir.join(format!("{STATE_FILE}.bak"))
}

fn truncate_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_string()
    } else {
        let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

fn push_unique(target: &mut Vec<String>, items: &[String]) {
    for item in items {
        let trimmed = item.trim();
        if trimmed.is_empty() {
            continue;
        }
        if !target
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(trimmed))
        {
            target.push(trimmed.to_string());
        }
    }
    if target.len() > 200 {
        let skip = target.len() - 200;
        target.drain(0..skip);
    }
}

fn string_array(input: &Value, keys: &[&str], field: &str) -> Result<Option<Vec<String>>> {
    let Some(value) = keys.iter().find_map(|key| input.get(*key)) else {
        return Ok(None);
    };
    if value.is_null() {
        return Ok(None);
    }
    let Some(array) = value.as_array() else {
        return Err(anyhow!("'{field}' must be an array of strings"));
    };
    let mut out = Vec::new();
    for item in array {
        let Some(text) = item.as_str() else {
            return Err(anyhow!("'{field}' must contain only strings"));
        };
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            out.push(trimmed.to_string());
        }
    }
    Ok(Some(out))
}

fn has_any_field(input: &Value, keys: &[&str]) -> bool {
    keys.iter().any(|key| {
        input
            .get(*key)
            .map(|value| !value.is_null())
            .unwrap_or(false)
    })
}

/// Apply a `GoalUpdate` input to the mission ledger and return a concise report.
pub fn apply_goal_update(mission: &mut Option<Mission>, input: &Value) -> Result<String> {
    let Some(object) = input.as_object() else {
        return Err(anyhow!("GoalUpdate requires a JSON object"));
    };
    let _ = object;
    let fields = [
        "goal",
        "status",
        "criteria",
        "facts",
        "artifacts",
        "nextSteps",
        "next_steps",
        "blockers",
    ];
    if !has_any_field(input, &fields) {
        return Err(anyhow!(
            "GoalUpdate needs at least one field: goal, status, criteria, facts, artifacts, nextSteps, or blockers"
        ));
    }

    let goal_input = input
        .get("goal")
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|goal| !goal.is_empty())
        .map(str::to_string);

    if let Some(goal) = goal_input.as_deref() {
        match mission {
            Some(existing) if existing.goal == goal => {
                existing.status = "active".to_string();
                existing.touch();
            }
            _ => {
                *mission = Some(Mission::new(goal));
            }
        }
    }
    let Some(current) = mission.as_mut() else {
        return Err(anyhow!(
            "GoalUpdate requires 'goal' when no mission is active"
        ));
    };

    if input.get("goal").is_some() && goal_input.is_none() {
        return Err(anyhow!("'goal' must not be empty"));
    }

    if let Some(status_value) = input.get("status") {
        let status = status_value
            .as_str()
            .map(str::trim)
            .filter(|status| !status.is_empty())
            .ok_or_else(|| anyhow!("'status' must be active, blocked, or done"))?;
        if !matches!(status, "active" | "blocked" | "done") {
            return Err(anyhow!(
                "Invalid mission status '{status}' (use active, blocked, or done)"
            ));
        }
        current.status = status.to_string();
    }

    if let Some(criteria_value) = input.get("criteria") {
        let array = criteria_value
            .as_array()
            .ok_or_else(|| anyhow!("'criteria' must be an array"))?;
        let mut criteria = Vec::with_capacity(array.len());
        for (index, item) in array.iter().enumerate() {
            let text = item
                .get("text")
                .or_else(|| item.get("criterion"))
                .and_then(|value| value.as_str())
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .ok_or_else(|| anyhow!("criteria[{index}] needs non-empty 'text'"))?;
            let status = item
                .get("status")
                .and_then(|value| value.as_str())
                .unwrap_or("pending")
                .trim();
            if !matches!(status, "pending" | "in_progress" | "done" | "blocked") {
                return Err(anyhow!(
                    "criteria[{index}] has invalid status '{status}' (use pending, in_progress, done, blocked)"
                ));
            }
            let evidence = item
                .get("evidence")
                .and_then(|value| value.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if status == "done" && evidence.is_empty() {
                return Err(anyhow!(
                    "criteria[{index}] is done but has no evidence; record how it was verified"
                ));
            }
            criteria.push(Criterion {
                text: text.to_string(),
                status: status.to_string(),
                evidence,
            });
        }
        current.criteria = criteria;
    }

    if let Some(facts) = string_array(input, &["facts"], "facts")? {
        push_unique(&mut current.facts, &facts);
    }
    if let Some(artifacts) = string_array(input, &["artifacts"], "artifacts")? {
        push_unique(&mut current.artifacts, &artifacts);
    }
    if let Some(next_steps) = string_array(input, &["nextSteps", "next_steps"], "nextSteps")? {
        current.next_steps = next_steps;
    }
    if let Some(blockers) = string_array(input, &["blockers"], "blockers")? {
        current.blockers = blockers;
    }

    if current.status == "done" {
        let open = current.open_criteria().len();
        if open > 0 {
            return Err(anyhow!(
                "Cannot mark mission done while {open} criteria remain open; complete them with evidence or mark the mission blocked"
            ));
        }
    }
    if current.status == "blocked" && current.blockers.is_empty() {
        return Err(anyhow!(
            "Cannot mark mission blocked without recording at least one blocker"
        ));
    }

    current.touch();
    Ok(format_goal_update(current))
}

pub fn format_goal_update(mission: &Mission) -> String {
    let total = mission.criteria.len();
    let done = mission.done_criteria();
    let open = total.saturating_sub(done);
    let mut out = String::new();
    out.push_str(&format!("Mission: {}\n", mission.goal));
    out.push_str(&format!(
        "Status: {} · {}/{} criteria done · {} open\n",
        mission.status, done, total, open
    ));
    if !mission.criteria.is_empty() {
        out.push_str("Criteria:\n");
        for criterion in mission.criteria.iter().take(20) {
            if criterion.evidence.is_empty() {
                out.push_str(&format!(
                    "  [{}] {}\n",
                    criterion.status, criterion.text
                ));
            } else {
                out.push_str(&format!(
                    "  [{}] {} — {}\n",
                    criterion.status, criterion.text, criterion.evidence
                ));
            }
        }
        if mission.criteria.len() > 20 {
            out.push_str(&format!("  … +{} more criteria\n", mission.criteria.len() - 20));
        }
    }
    if !mission.next_steps.is_empty() {
        out.push_str("Next steps:\n");
        for step in mission.next_steps.iter().take(12) {
            out.push_str(&format!("  - {step}\n"));
        }
    }
    if !mission.blockers.is_empty() {
        out.push_str("Blockers:\n");
        for blocker in mission.blockers.iter().take(8) {
            out.push_str(&format!("  - {blocker}\n"));
        }
    }
    if !mission.facts.is_empty() {
        out.push_str(&format!(
            "Facts recorded: {} (latest: {})\n",
            mission.facts.len(),
            truncate_chars(mission.facts.last().map(String::as_str).unwrap_or(""), 160)
        ));
    }
    if !mission.artifacts.is_empty() {
        out.push_str(&format!("Artifacts recorded: {}\n", mission.artifacts.len()));
    }
    out
}

impl SessionState {
    pub fn load(session_dir: &Path) -> Self {
        Self::load_reporting(session_dir).0
    }

    /// Load the ledger, and say so when it had to recover. A file that does
    /// not parse (cut short by a crash or a full disk) is never treated as an
    /// empty ledger: the last good copy is loaded instead, and the damaged
    /// file is kept beside it for inspection rather than overwritten.
    pub fn load_reporting(session_dir: &Path) -> (Self, Option<String>) {
        let path = state_path(session_dir);
        let Ok(text) = fs::read_to_string(&path) else {
            return (Self::default(), None);
        };
        let (mut state, notice) = match serde_json::from_str::<Self>(&text) {
            Ok(state) => (state, None),
            Err(err) => {
                let kept = session_dir.join(format!("{STATE_FILE}.damaged"));
                let _ = fs::rename(&path, &kept);
                let backup = fs::read_to_string(backup_path(session_dir))
                    .ok()
                    .and_then(|text| serde_json::from_str::<Self>(&text).ok());
                let notice = match &backup {
                    Some(_) => format!(
                        "The saved mission and tasks could not be read ({err}); restored the previous good copy. The damaged file is at {}.",
                        kept.display()
                    ),
                    None => format!(
                        "The saved mission and tasks could not be read ({err}) and no good copy exists; starting with an empty ledger. The damaged file is at {}.",
                        kept.display()
                    ),
                };
                (backup.unwrap_or_default(), Some(notice))
            }
        };
        if state.next_task_id == 0 {
            state.next_task_id = 1;
        }
        (state, notice)
    }

    pub fn save(&self, session_dir: &Path) -> Result<()> {
        fs::create_dir_all(session_dir)
            .with_context(|| format!("creating state directory {}", session_dir.display()))?;
        let path = state_path(session_dir);
        let temp = session_dir.join(format!("{STATE_FILE}.tmp"));
        let body = serde_json::to_string_pretty(self)?;
        // Durable replace: the new bytes reach the disk before the rename
        // publishes them, and the rename itself is flushed, so a crash or
        // power cut leaves either the old ledger or the new one, never a
        // truncated file. The previous good copy is kept as a backup.
        {
            use std::io::Write;
            let mut file = fs::File::create(&temp).with_context(|| format!("writing {}", temp.display()))?;
            file.write_all(body.as_bytes()).with_context(|| format!("writing {}", temp.display()))?;
            file.sync_all().with_context(|| format!("flushing {}", temp.display()))?;
        }
        if fs::read_to_string(&path).is_ok_and(|text| serde_json::from_str::<Self>(&text).is_ok()) {
            let _ = fs::copy(&path, backup_path(session_dir));
        }
        fs::rename(&temp, &path)
            .with_context(|| format!("replacing {}", path.display()))?;
        if let Ok(dir) = fs::File::open(session_dir) {
            let _ = dir.sync_all();
        }
        Ok(())
    }

    pub fn open_work_lines(&self) -> Vec<String> {
        let mut lines = Vec::new();
        if let Some(mission) = &self.mission {
            if mission.status == "active"
                && mission.criteria.is_empty()
                && mission.next_steps.is_empty()
            {
                lines.push("acceptance criteria: define concrete criteria and next steps with GoalUpdate".to_string());
            }
            for criterion in mission.open_criteria() {
                lines.push(format!(
                    "criterion [{}]: {}",
                    criterion.status, criterion.text
                ));
            }
            if mission.status == "active" {
                for step in &mission.next_steps {
                    lines.push(format!("next step: {step}"));
                }
                for blocker in &mission.blockers {
                    lines.push(format!("blocker: {blocker}"));
                }
            }
        }
        for todo in &self.todos {
            let status = todo.get("status").and_then(|v| v.as_str()).unwrap_or("pending");
            if status != "completed" {
                let content = todo.get("content").and_then(|v| v.as_str()).unwrap_or("");
                if !content.trim().is_empty() {
                    lines.push(format!("todo [{status}]: {content}"));
                }
            }
        }
        for task in &self.tasks {
            let status = task.get("status").and_then(|v| v.as_str()).unwrap_or("pending");
            if status != "completed" && status != "stopped" {
                let id = task.get("id").and_then(|v| v.as_str()).unwrap_or("?");
                let subject = task.get("subject").and_then(|v| v.as_str()).unwrap_or("");
                lines.push(format!("task [{status}] {id}: {subject}"));
            }
        }
        lines
    }

    /// System-prompt block for the persisted mission and task ledger.
    pub fn prompt_block(&self) -> String {
        let mut out = String::new();
        if let Some(mission) = &self.mission {
            if !mission.goal.trim().is_empty() {
                let done = mission.done_criteria();
                let total = mission.criteria.len();
                out.push_str("# Long-horizon mission (persisted)\n");
                out.push_str("This ledger is stored outside the conversation and survives compaction, resume, and restarts. The conversation summary is lossy; this ledger is the source of truth for the goal, verified criteria, facts, and open work. Keep it current with GoalUpdate.\n");
                out.push_str(&format!("Goal: {}\n", mission.goal.trim()));
                out.push_str(&format!(
                    "Status: {} ({} / {} criteria done, {} open criteria)\n",
                    mission.status,
                    done,
                    total,
                    total.saturating_sub(done)
                ));
                if mission.criteria.is_empty() {
                    out.push_str("Acceptance criteria: none recorded yet. Use GoalUpdate to define concrete, verifiable criteria for this mission.\n");
                } else {
                    out.push_str("Acceptance criteria:\n");
                    for criterion in mission.criteria.iter().take(24) {
                        if criterion.evidence.is_empty() {
                            out.push_str(&format!(
                                "- [{}] {}\n",
                                criterion.status, criterion.text
                            ));
                        } else {
                            out.push_str(&format!(
                                "- [{}] {} — evidence: {}\n",
                                criterion.status, criterion.text, criterion.evidence
                            ));
                        }
                    }
                    if mission.criteria.len() > 24 {
                        out.push_str(&format!(
                            "- … +{} more criteria in the saved ledger\n",
                            mission.criteria.len() - 24
                        ));
                    }
                }
                if !mission.next_steps.is_empty() {
                    out.push_str("Next steps:\n");
                    for step in mission.next_steps.iter().take(16) {
                        out.push_str(&format!("- {step}\n"));
                    }
                }
                if !mission.blockers.is_empty() {
                    out.push_str("Blockers:\n");
                    for blocker in mission.blockers.iter().take(8) {
                        out.push_str(&format!("- {blocker}\n"));
                    }
                }
                if !mission.facts.is_empty() {
                    out.push_str("Verified facts and evidence:\n");
                    for fact in mission.facts.iter().rev().take(16).collect::<Vec<_>>().into_iter().rev() {
                        out.push_str(&format!("- {}\n", truncate_chars(fact, 240)));
                    }
                }
                if !mission.artifacts.is_empty() {
                    out.push_str("Artifacts:\n");
                    for artifact in mission.artifacts.iter().take(16) {
                        out.push_str(&format!("- {}\n", truncate_chars(artifact, 240)));
                    }
                }
                out.push_str("Mission rules:\n");
                out.push_str("- Keep working autonomously while the mission is active and work remains. Do not stop at a plan, a partial finding, or a promise to continue later when you can take the next step now.\n");
                out.push_str("- Mark a criterion done only when you have verified it from the environment or with a real tool result; include that evidence.\n");
                out.push_str("- Use GoalUpdate to record new facts, artifacts, evidence, blockers, and next steps as you learn them. Do not invent evidence.\n");
                out.push_str("- When all criteria are verified, set status done. If the mission is truly blocked or needs user authorization/input, record the blocker and set status blocked.\n");
                out.push_str("- Meccha runs an independent read-only audit before treating an active mission as complete. Address audit gaps instead of repeating a completion claim.\n\n");
            }
        }
        let mut ledger = Vec::new();
        for todo in self.todos.iter().take(24) {
            let status = todo.get("status").and_then(|v| v.as_str()).unwrap_or("pending");
            let content = todo.get("content").and_then(|v| v.as_str()).unwrap_or("");
            if !content.trim().is_empty() {
                ledger.push(format!("- [{}] {}", status, truncate_chars(content, 240)));
            }
        }
        for task in self.tasks.iter().take(24) {
            let status = task.get("status").and_then(|v| v.as_str()).unwrap_or("pending");
            let id = task.get("id").and_then(|v| v.as_str()).unwrap_or("?");
            let subject = task.get("subject").and_then(|v| v.as_str()).unwrap_or("");
            ledger.push(format!(
                "- {} [{}] {}",
                id,
                status,
                truncate_chars(subject, 240)
            ));
        }
        if !ledger.is_empty() {
            out.push_str("# Session task ledger (persisted)\n");
            out.push_str("This list survives compaction and resume. Keep it current.\n");
            out.push_str(&ledger.join("\n"));
            out.push_str("\n\n");
        }
        if out.chars().count() > 14_000 {
            out = truncate_chars(&out, 14_000);
        }
        out
    }

    pub fn continuation_prompt(&self, open: &[String]) -> String {
        let mut body = String::from(
            "<mission_continuation>\nThe active long-horizon mission is not complete yet. Persisted state still shows open work:\n",
        );
        for line in open.iter().take(24) {
            body.push_str(&format!("- {}\n", truncate_chars(line, 240)));
        }
        if open.len() > 24 {
            body.push_str(&format!("- … +{} more open items in the ledger\n", open.len() - 24));
        }
        body.push_str("Continue autonomously with the next concrete step. Use tools to investigate and verify in the real environment instead of only describing what to do. Record verified progress with GoalUpdate. If the mission is actually complete, mark criteria done with evidence and set status done. If it is truly blocked or needs a user decision or authorization, record blockers and set status blocked, then explain exactly what you need.\n</mission_continuation>");
        body
    }
}

pub fn audit_prompt(state: &SessionState, last_message: &str, cwd: &Path) -> String {
    let mission = state.mission.as_ref();
    let mut out = String::new();
    out.push_str("You are an independent read-only auditor for a long-horizon mission. You cannot edit files. Inspect the actual workspace and environment with your read-only tools (files, git status/diff, commands, tests, artifacts). Do not trust the executor's claims; verify from the environment. Do not run mutating commands.\n\n");
    out.push_str(&format!("Working directory: {}\n\n", cwd.display()));
    if let Some(mission) = mission {
        out.push_str(&format!("Original goal: {}\n", mission.goal));
        out.push_str(&format!("Mission status: {}\n", mission.status));
        if mission.criteria.is_empty() {
            out.push_str("Acceptance criteria: none recorded; judge from the goal and the environment.\n");
        } else {
            out.push_str("Acceptance criteria:\n");
            for criterion in &mission.criteria {
                out.push_str(&format!(
                    "- [{}] {} (evidence: {})\n",
                    criterion.status,
                    criterion.text,
                    if criterion.evidence.trim().is_empty() {
                        "none"
                    } else {
                        criterion.evidence.trim()
                    }
                ));
            }
        }
        if !mission.facts.is_empty() {
            out.push_str("Recorded facts:\n");
            for fact in mission.facts.iter().take(12) {
                out.push_str(&format!("- {fact}\n"));
            }
        }
        if !mission.artifacts.is_empty() {
            out.push_str("Recorded artifacts:\n");
            for artifact in mission.artifacts.iter().take(12) {
                out.push_str(&format!("- {artifact}\n"));
            }
        }
    } else {
        out.push_str("Original goal: (no mission ledger found)\n");
    }
    let open = state.open_work_lines();
    if !open.is_empty() {
        out.push_str("Open ledger work:\n");
        for line in open.iter().take(16) {
            out.push_str(&format!("- {line}\n"));
        }
    }
    out.push_str("\nExecutor's last message:\n");
    out.push_str(&truncate_chars(last_message.trim(), 4000));
    out.push_str("\n\nAudit the environment against the original goal, its intent, and the criteria. Check that the outcome matches the real intent, not only the literal criteria. Be strict: do not mark complete from plausible text alone, missing evidence, or an unfinished open requirement. If anything required is missing, unverified, or broken, report INCOMPLETE and give the next concrete steps.\n\nReturn your first line exactly `AUDIT: COMPLETE` or `AUDIT: INCOMPLETE`. Then use short sections: Verified, Missing or unverified, Suggested next steps, Residual risk.\n");
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuditVerdict {
    Complete,
    Incomplete,
    Unknown,
}

pub fn parse_audit_verdict(report: &str) -> AuditVerdict {
    for line in report.lines().take(12) {
        let clean = line
            .trim()
            .trim_start_matches(['#', '*', '`', '>', ' '])
            .trim()
            .to_ascii_uppercase();
        if clean.starts_with("AUDIT: INCOMPLETE") {
            return AuditVerdict::Incomplete;
        }
        if clean.starts_with("AUDIT: COMPLETE") {
            return AuditVerdict::Complete;
        }
    }
    for line in report.lines().take(4) {
        let clean = line.trim().to_ascii_uppercase();
        if clean.starts_with("INCOMPLETE") {
            return AuditVerdict::Incomplete;
        }
        if clean.starts_with("COMPLETE") {
            return AuditVerdict::Complete;
        }
    }
    AuditVerdict::Unknown
}

pub fn audit_feedback_prompt(report: &str) -> String {
    format!(
        "<mission_audit>\nAn independent read-only auditor checked the workspace against the active mission and did not confirm completion. Treat these findings as evidence to act on, not as optional advice.\n\n{}\n\nContinue working on the unmet requirements and verify fixes in the environment. Use GoalUpdate to record newly verified progress, evidence, artifacts, and any real blockers. Do not repeat a completion claim without new evidence.\n</mission_audit>",
        truncate_chars(report.trim(), 6000)
    )
}

pub fn finish_with_open_note(open: &[String]) -> String {
    let mut out = String::from(
        "Long-horizon note: the mission still has open work after the per-turn continuation/audit budget was reached. State is saved; send another prompt or resume this session to continue.\n",
    );
    for line in open.iter().take(8) {
        out.push_str(&format!("- {}\n", truncate_chars(line, 200)));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tempfile::tempdir;

    #[test]
    fn goal_update_requires_goal_to_start_and_evidence_to_complete() {
        let mut mission = None;
        assert!(apply_goal_update(&mut mission, &json!({"status": "active"})).is_err());
        let out = apply_goal_update(
            &mut mission,
            &json!({
                "goal": "Audit the target",
                "criteria": [
                    {"text": "Map the endpoints", "status": "pending"},
                    {"text": "Confirm auth bypass", "status": "in_progress"}
                ]
            }),
        )
        .unwrap();
        assert!(out.contains("Audit the target"));
        assert_eq!(mission.as_ref().unwrap().criteria.len(), 2);

        let err = apply_goal_update(
            &mut mission,
            &json!({"criteria": [{"text": "Map the endpoints", "status": "done"}]}),
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("no evidence"));
        assert!(apply_goal_update(&mut mission, &json!({"status": "done"})).is_err());
    }

    #[test]
    fn goal_update_records_evidence_facts_and_blockers() {
        let mut mission = None;
        apply_goal_update(&mut mission, &json!({"goal": "Find X"})).unwrap();
        apply_goal_update(
            &mut mission,
            &json!({
                "criteria": [
                    {"text": "Confirm X", "status": "done", "evidence": "Ran test x and saw pass"}
                ],
                "facts": ["Service listens on 8080", "service listens on 8080"],
                "artifacts": ["notes.md"],
                "nextSteps": ["Check the second port"],
                "status": "active"
            }),
        )
        .unwrap();
        assert_eq!(mission.as_ref().unwrap().facts.len(), 1);
        assert_eq!(mission.as_ref().unwrap().done_criteria(), 1);
        assert!(apply_goal_update(&mut mission, &json!({"status": "blocked"})).is_err());
        apply_goal_update(
            &mut mission,
            &json!({"status": "blocked", "blockers": ["Need credentials"]}),
        )
        .unwrap();
        assert_eq!(mission.as_ref().unwrap().status, "blocked");
    }

    #[test]
    fn a_damaged_ledger_is_recovered_from_the_last_good_copy_not_reset() {
        let dir = tempdir().unwrap();
        let mut first = SessionState::default();
        apply_goal_update(&mut first.mission, &json!({"goal": "Ship it"})).unwrap();
        first.save(dir.path()).unwrap();
        let mut second = first.clone();
        apply_goal_update(&mut second.mission, &json!({"nextSteps": ["Write the docs"]})).unwrap();
        second.save(dir.path()).unwrap();
        // A crash leaves the live file cut short.
        fs::write(state_path(dir.path()), "{\"mission\": {\"goal\": \"Sh").unwrap();

        let (loaded, notice) = SessionState::load_reporting(dir.path());
        assert_eq!(loaded.mission.as_ref().unwrap().goal, "Ship it");
        let notice = notice.expect("recovery is reported");
        assert!(notice.contains("previous good copy"), "{notice}");
        assert!(dir.path().join(format!("{STATE_FILE}.damaged")).exists());

        // Without any good copy it starts empty, and still says so.
        let other = tempdir().unwrap();
        fs::write(state_path(other.path()), "not json").unwrap();
        let (loaded, notice) = SessionState::load_reporting(other.path());
        assert!(loaded.mission.is_none());
        assert!(notice.unwrap().contains("no good copy"));
        // Once saved again, a clean load reports nothing.
        loaded.save(other.path()).unwrap();
        assert!(SessionState::load_reporting(other.path()).1.is_none());
    }

    #[test]
    fn state_roundtrips_and_reports_open_work() {
        let dir = tempdir().unwrap();
        let mut mission = None;
        apply_goal_update(
            &mut mission,
            &json!({
                "goal": "Long task",
                "criteria": [
                    {"text": "Step one", "status": "done", "evidence": "checked"},
                    {"text": "Step two", "status": "pending"}
                ],
                "nextSteps": ["Do step two"]
            }),
        )
        .unwrap();
        let state = SessionState {
            mission,
            todos: vec![json!({"content": "Write notes", "status": "in_progress"})],
            tasks: vec![json!({"id": "T1", "subject": "Run check", "status": "pending"})],
            next_task_id: 2,
        };
        state.save(dir.path()).unwrap();
        let loaded = SessionState::load(dir.path());
        assert_eq!(loaded.next_task_id, 2);
        assert_eq!(loaded.open_work_lines().len(), 4);
        let block = loaded.prompt_block();
        assert!(block.contains("Long task"));
        assert!(block.contains("Step two"));
        assert!(block.contains("Write notes"));
        assert!(block.contains("T1 [pending] Run check"));
    }

    #[test]
    fn prompt_block_is_empty_without_state() {
        let state = SessionState::default();
        assert!(state.prompt_block().is_empty());
        assert!(state.open_work_lines().is_empty());
    }

    #[test]
    fn done_mission_ignores_stale_next_steps() {
        let mut mission = Mission::new("Done task");
        mission.status = "done".to_string();
        mission.next_steps = vec!["stale step".to_string()];
        let state = SessionState {
            mission: Some(mission),
            ..Default::default()
        };
        assert!(state.open_work_lines().is_empty());
    }

    #[test]
    fn bare_active_mission_requests_criteria() {
        let state = SessionState {
            mission: Some(Mission::new("Explore the target")),
            ..Default::default()
        };
        let open = state.open_work_lines();
        assert_eq!(open.len(), 1);
        assert!(open[0].contains("acceptance criteria"));
    }

    #[test]
    fn audit_verdict_parses_markers() {
        let complete = "```text\nAUDIT: COMPLETE\nVerified: all criteria\n```";
        assert_eq!(parse_audit_verdict(complete), AuditVerdict::Complete);
        assert_eq!(
            parse_audit_verdict("AUDIT: INCOMPLETE\nMissing: test evidence"),
            AuditVerdict::Incomplete
        );
        assert_eq!(parse_audit_verdict("Verified everything."), AuditVerdict::Unknown);
        assert_eq!(
            parse_audit_verdict("## `AUDIT: INCOMPLETE`"),
            AuditVerdict::Incomplete
        );
    }
}
