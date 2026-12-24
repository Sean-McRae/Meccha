//! Confirmed critiques become a few lessons in worker prompts.
//!
//! At each `Board cycle`, Meccha collects what went wrong this cycle from
//! its own records: review findings it confirmed, merges an oracle
//! refused, rebase conflicts, refuted predictions, and the concerns and
//! deviations workers wrote in their handoffs. With at least two such
//! instances, one meta-reviewer call (no tools, short) is asked for the
//! patterns behind them: `LESSON: … | INSTANCES: I1, I3 | PATHS: …`. A
//! lesson must cite at least two of the instances it was shown (a pattern,
//! not an anecdote); others are dropped. At most three per cycle.
//!
//! Lessons live in `lessons.jsonl`; a worker's prompt carries at most three
//! that apply to its file scope. A lesson seen again (a near-duplicate from
//! a later meta-review) stays fresh; one not seen for `org.lessonCycles`
//! cycles (default 3) goes dormant and leaves the prompts.

use super::board::Task;
use crate::provider::{ChatRequest, Message};
use crate::tools::ToolContext;
use serde::{Deserialize, Serialize};
use std::path::Path;

pub const LESSONS: &str = "lessons.jsonl";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Lesson {
    pub id: String,
    pub text: String,
    /// What it was drawn from (instance texts).
    #[serde(default)]
    pub instances: Vec<String>,
    /// Paths it applies to (globs; empty: everywhere).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<String>,
    pub cycle: u64,
    /// The last cycle a meta-review produced it.
    pub seen: u64,
}

/// One thing that went wrong, from Meccha's records.
#[derive(Clone, Debug, PartialEq)]
pub struct Instance {
    pub text: String,
    pub paths: Vec<String>,
}

fn section(text: &str, title: &str) -> String {
    let marker = format!("## {title}\n");
    let Some(start) = text.find(&marker) else { return String::new() };
    let rest = &text[start + marker.len()..];
    let end = rest.find("\n## ").unwrap_or(rest.len());
    let body = rest[..end].trim();
    if body.eq_ignore_ascii_case("none.") || body.eq_ignore_ascii_case("none") { String::new() } else { body.to_string() }
}

/// Instances from this cycle's tasks (their notes, review findings and
/// handoffs) and refuted predictions.
pub fn instances(tasks: &[Task], cycle: u64, since: &str, refuted: &[String]) -> Vec<Instance> {
    let mut out = Vec::new();
    for t in tasks.iter().filter(|t| t.cycle == cycle || t.updated_at.as_str() >= since) {
        let paths = t.scope.clone();
        for f in &t.findings {
            out.push(Instance { text: format!("{} review finding: {f}", t.id), paths: paths.clone() });
        }
        if t.note.starts_with("merge refused") || t.note.starts_with("rebase onto") {
            out.push(Instance { text: format!("{} {}", t.id, crate::tools::truncate_text(&t.note, 300)), paths: paths.clone() });
        }
        if !t.handoff.is_empty() {
            let text = std::fs::read_to_string(&t.handoff).unwrap_or_default();
            for title in ["Concerns", "Deviations"] {
                let body = section(&text, title);
                if !body.is_empty() {
                    out.push(Instance { text: format!("{} {}: {}", t.id, title.to_lowercase(), crate::tools::truncate_text(&body, 300)), paths: paths.clone() });
                }
            }
        }
    }
    for r in refuted {
        out.push(Instance { text: format!("refuted: {}", crate::tools::truncate_text(r, 300)), paths: Vec::new() });
    }
    out.truncate(24);
    out
}

pub fn meta_prompt(goal: &str, instances: &[Instance]) -> String {
    let mut out = format!("Mission goal: {goal}\n\nWhat went wrong this cycle, from Meccha's records:\n");
    for (i, inst) in instances.iter().enumerate() {
        out.push_str(&format!("I{}: {}\n", i + 1, inst.text));
    }
    out.push_str("\nName at most 3 patterns behind several of these: each a short, concrete instruction a future worker can follow. A pattern must cover at least two instances. Reply with one line per lesson, nothing else:\nLESSON: <the instruction> | INSTANCES: I1, I3 | PATHS: <globs it applies to, or *>\nReply NONE when no pattern covers two instances.");
    out
}

pub const META_SYSTEM: &str = "You are the organization's meta-reviewer. You find recurring causes of failure across instances and turn them into short instructions. You answer once, in the requested format.";

/// Lessons from a reply: each must cite ≥2 valid instance ids.
pub fn parse_lessons(reply: &str, instances: &[Instance]) -> Vec<(String, Vec<usize>, Vec<String>)> {
    let mut out = Vec::new();
    for line in reply.lines() {
        let t = line.trim().trim_start_matches(['*', '-', ' ']);
        let Some(rest) = t.strip_prefix("LESSON:").or_else(|| t.strip_prefix("Lesson:")) else { continue };
        let mut parts = rest.split('|');
        let text = parts.next().unwrap_or("").trim().to_string();
        let mut ids = Vec::new();
        let mut paths = Vec::new();
        for p in parts {
            let p = p.trim();
            let (k, v) = p.split_once(':').unwrap_or((p, ""));
            match k.trim().to_ascii_uppercase().as_str() {
                "INSTANCES" => {
                    for id in v.split([',', ' ']).map(str::trim).filter(|x| !x.is_empty()) {
                        if let Some(n) = id.trim_start_matches(['I', 'i']).parse::<usize>().ok().filter(|n| (1..=instances.len()).contains(n)) {
                            if !ids.contains(&(n - 1)) {
                                ids.push(n - 1);
                            }
                        }
                    }
                }
                "PATHS" => paths = v.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty() && x != "*").collect(),
                _ => {}
            }
        }
        if !text.is_empty() && ids.len() >= 2 && out.len() < 3 {
            out.push((crate::tools::truncate_text(&text, 240), ids, paths));
        }
    }
    out
}

pub fn load(dir: &Path) -> Vec<Lesson> {
    crate::daemon::read_jsonl(&dir.join(LESSONS))
}

fn save(dir: &Path, lessons: &[Lesson]) {
    let text: String = lessons.iter().filter_map(|l| serde_json::to_string(l).ok()).map(|l| l + "\n").collect();
    let _ = crate::daemon::write_durable(&dir.join(LESSONS), text.as_bytes());
}

/// Add lessons (a near-duplicate of a stored one refreshes it instead).
pub fn add(dir: &Path, cycle: u64, new: Vec<(String, Vec<String>, Vec<String>)>) -> Vec<Lesson> {
    let mut all = load(dir);
    let mut added = Vec::new();
    for (text, instances, paths) in new {
        let sig = super::discovery::signature(&text);
        if let Some(l) = all.iter_mut().find(|l| super::discovery::similarity(&sig, &super::discovery::signature(&l.text)) >= 0.5) {
            l.seen = cycle;
            l.instances.extend(instances);
            continue;
        }
        let lesson = Lesson { id: format!("L{}", all.len() + 1), text, instances, paths, cycle, seen: cycle };
        added.push(lesson.clone());
        all.push(lesson);
    }
    save(dir, &all);
    added
}

/// Up to three live lessons for a task with this file scope.
pub fn for_scope(dir: &Path, cycle: u64, life: u64, scope: &[String]) -> Vec<Lesson> {
    let mut live: Vec<Lesson> = load(dir).into_iter().filter(|l| cycle.saturating_sub(l.seen) < life).filter(|l| l.paths.is_empty() || scope.is_empty() || super::board::scopes_overlap(&l.paths, scope, &[]).is_some()).collect();
    live.sort_by(|a, b| b.seen.cmp(&a.seen).then(b.instances.len().cmp(&a.instances.len())));
    live.truncate(3);
    live
}

/// The meta-review of a cycle: one call without tools, only with two or
/// more instances. Returns the lessons it added.
pub async fn review_cycle(ctx: &ToolContext, dir: &Path, cycle: u64, goal: &str, instances: &[Instance]) -> Vec<Lesson> {
    if instances.len() < 2 {
        return Vec::new();
    }
    let request = ChatRequest {
        model: ctx.runtime.model.clone(),
        system: META_SYSTEM.to_string(),
        messages: vec![Message::user_text(meta_prompt(goal, instances))],
        tools: Vec::new(),
        max_tokens: ctx.runtime.max_tokens.min(1200),
        temperature: None,
    };
    let Ok(resp) = ctx.runtime.provider.complete(&request).await else { return Vec::new() };
    ctx.state.add_usage(&resp.usage);
    if let Some(m) = ctx.state.mission.lock().unwrap().as_mut().filter(|m| m.is_live()) {
        m.ext.tokens_used += resp.usage.total();
    }
    let parsed = parse_lessons(&resp.text(), instances);
    let new = parsed.into_iter().map(|(text, ids, paths)| (text, ids.iter().map(|&i| instances[i].text.clone()).collect(), paths)).collect();
    add(dir, cycle, new)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inst(t: &str) -> Instance {
        Instance { text: t.into(), paths: Vec::new() }
    }

    #[test]
    fn a_lesson_needs_two_instances_and_goes_dormant_when_not_seen() {
        let insts = vec![inst("T1 merge refused: oracle `cargo test` failed"), inst("T3 review finding: unwrap on user input"), inst("T4 merge refused: oracle `cargo test` failed")];
        let reply = "LESSON: Run cargo test in your worktree before the handoff | INSTANCES: I1, I3 | PATHS: src/**\nLESSON: anecdote | INSTANCES: I2\nLESSON: bad ids | INSTANCES: I7, I9\n- LESSON: Never unwrap input | INSTANCES: I2, I2, I3 | PATHS: *";
        let parsed = parse_lessons(reply, &insts);
        assert_eq!(parsed.len(), 2, "{parsed:?}");
        assert_eq!(parsed[0].1, vec![0, 2]);
        assert_eq!(parsed[0].2, vec!["src/**".to_string()]);
        assert!(parsed[1].2.is_empty(), "* means everywhere");
        let dir = tempfile::tempdir().unwrap();
        let added = add(dir.path(), 1, parsed.into_iter().map(|(t, _, p)| (t, vec!["x".into(), "y".into()], p)).collect());
        assert_eq!(added.len(), 2);
        // A near-duplicate refreshes instead of adding.
        assert!(add(dir.path(), 3, vec![("Run cargo test in your worktree before the handoff!".into(), vec![], vec![])]).is_empty());
        assert_eq!(for_scope(dir.path(), 3, 3, &["src/a.rs".into()]).len(), 2);
        assert_eq!(for_scope(dir.path(), 3, 3, &["docs/".into()]).len(), 1, "a src/** lesson is not for docs");
        let late = for_scope(dir.path(), 5, 3, &[]);
        assert_eq!(late.len(), 1, "the unrefreshed lesson went dormant: {late:?}");
        assert!(late[0].text.starts_with("Run cargo test"));
        let p = meta_prompt("goal", &insts);
        assert!(p.contains("I3: T4 merge refused") && p.contains("at least two instances"));
    }

    #[test]
    fn instances_come_from_notes_findings_and_handoffs() {
        let dir = tempfile::tempdir().unwrap();
        let h = dir.path().join("T2.md");
        std::fs::write(&h, "# Handoff\n\n## Did\nx\n\n## Concerns\nThe API is undocumented\n\n## Deviations\nNone.\n\n").unwrap();
        let tasks = vec![
            Task { id: "T1".into(), cycle: 2, note: "merge refused: oracle `make` failed".into(), findings: vec!["off by one at src/a.rs:3".into()], ..Default::default() },
            Task { id: "T2".into(), cycle: 2, handoff: h.to_string_lossy().to_string(), ..Default::default() },
            Task { id: "T0".into(), cycle: 1, note: "merge refused: old".into(), updated_at: "2000".into(), ..Default::default() },
        ];
        let found = instances(&tasks, 2, "2999", &["H1 the cache is cold".into()]);
        let texts: Vec<&str> = found.iter().map(|i| i.text.as_str()).collect();
        assert_eq!(texts, ["T1 review finding: off by one at src/a.rs:3", "T1 merge refused: oracle `make` failed", "T2 concerns: The API is undocumented", "refuted: H1 the cache is cold"]);
    }
}
