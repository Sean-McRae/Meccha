//! What "done" means, written before the plan; and a reviewer in every
//! merge gate that finds problems but never fixes them.
//!
//! **The validation contract.** Before an organized mission's first plan
//! runs, one blind agent that sees only the charter (goal, criteria,
//! oracles, non-goals; never the plan or any code written for it) writes
//! what done means as assertions: `ASSERT: <behaviour> | CHECK: \`cmd\``
//! for ones a command can show, `| REVIEW` for ones only reading can.
//! Executable assertions whose command Meccha may run without asking
//! become sealed checks (hidden from every agent, run by Meccha at the
//! final audit); the rest guide the reviewer. `contract.jsonl` in the
//! organization's directory keeps the behaviours, never the commands.
//! (`org.contract`, default on; organized mode.)
//!
//! **The reviewer.** In each writer's merge gate, after the oracles pass
//! and before the merge, one fresh read-only agent gets the task, the diff
//! and the review assertions that bear on the files it touches; it reports
//! findings only (`FINDING: … | HUNK: file:line | ASSERTION: A2 | REPRO:
//! \`cmd\``) and changes nothing. A finding blocks the merge only with
//! evidence: it names a changed file, and either its repro command fails
//! when Meccha re-runs it in the worktree, or it cites a contract assertion
//! at a line the diff changed. Blocking findings send the task back to the
//! same worktree with the findings in the next worker's prompt; the rest
//! go into the handoff as advisory. Reviewers earn a track record from
//! repros that held or did not. (`org.review`, default on.)

use super::board::Task;
use super::track::{self, Outcome, OutcomeKind};
use crate::tools::ToolContext;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

pub const CONTRACT: &str = "contract.jsonl";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Assertion {
    pub id: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scope: Vec<String>,
    /// Checked by a sealed command (named `contract <id>`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sealed: bool,
    /// Why an assertion offered with a command is review-only.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
}

pub fn load(dir: &Path) -> Vec<Assertion> {
    crate::daemon::read_jsonl(&dir.join(CONTRACT))
}

pub fn contract_prompt(goal: &str, criteria: &[String], oracles: &[String], non_goals: &[String]) -> String {
    let mut out = format!("You write the validation contract for an autonomous mission before anyone plans or writes code: what must be true when it is done. You see the charter only.\n\nMission goal: {goal}\n");
    if !criteria.is_empty() {
        out.push_str("Acceptance criteria:\n");
        for c in criteria {
            out.push_str(&format!("- {c}\n"));
        }
    }
    if !oracles.is_empty() {
        out.push_str(&format!("Oracles Meccha already runs: {}\n", oracles.iter().map(|o| format!("`{o}`")).collect::<Vec<_>>().join(", ")));
    }
    if !non_goals.is_empty() {
        out.push_str(&format!("Non-goals: {}\n", non_goals.join("; ")));
    }
    out.push_str("\nLook at the workspace as far as it helps, read-only. Write 3 to 8 assertions about observable behaviour (not about how it is built). Give a shell command for each one a command can check (exit 0 when it holds; it may fail today), REVIEW for the ones only reading the change can judge.\n\nReply with one line per assertion, nothing else:\nASSERT: <behaviour> | CHECK: `<command>` | SCOPE: <paths or globs it concerns>\nASSERT: <behaviour> | REVIEW | SCOPE: <paths or globs>");
    out
}

/// (behaviour, command, scope) per assertion line.
pub fn parse_contract(reply: &str) -> Vec<(String, Option<String>, Vec<String>)> {
    let mut out = Vec::new();
    for line in reply.lines() {
        let t = line.trim().trim_start_matches(['*', '-', ' ']);
        let Some(rest) = t.strip_prefix("ASSERT:").or_else(|| t.strip_prefix("Assert:")) else { continue };
        let mut parts = rest.split('|');
        let text = parts.next().unwrap_or("").trim().to_string();
        let mut check = None;
        let mut scope = Vec::new();
        for p in parts {
            let p = p.trim();
            let (k, v) = p.split_once(':').unwrap_or((p, ""));
            match k.trim().to_ascii_uppercase().as_str() {
                "CHECK" => {
                    let cmd = v.trim().trim_matches('`').trim();
                    if !cmd.is_empty() {
                        check = Some(cmd.to_string());
                    }
                }
                "SCOPE" => scope = v.split(',').map(|x| x.trim().trim_matches('`').to_string()).filter(|x| !x.is_empty() && x != "*").collect(),
                _ => {}
            }
        }
        if !text.is_empty() && out.len() < 8 {
            out.push((crate::tools::truncate_text(&text, 300), check, scope));
        }
    }
    out
}

/// Write the contract once, before the first plan of an organized mission.
/// Returns the line for the steward, when it wrote one now.
pub async fn ensure_contract(ctx: &ToolContext, org: &super::OrgState) -> Option<String> {
    let dir = org.path();
    if ctx.depth != 0 || org.discovery() || !ctx.runtime.loaded.settings.org.contract_on() || dir.join(CONTRACT).exists() {
        return None;
    }
    let (goal, criteria, oracles, non_goals) = {
        let guard = ctx.state.mission.lock().unwrap();
        let m = guard.as_ref()?;
        let c = m.ext.charter.clone().unwrap_or_default();
        (m.goal.clone(), m.criteria.iter().map(|c| c.text.clone()).collect::<Vec<_>>(), c.oracles, c.non_goals)
    };
    let models = super::dispatch::models_for(ctx, track::role::CONTRACT, 1, &[]);
    let reply = super::dispatch::run_blind(ctx, "Contract writer", vec![contract_prompt(&goal, &criteria, &oracles, &non_goals)], 8, &models).await.remove(0);
    let parsed = parse_contract(&reply);
    let mut contract = Vec::new();
    for (i, (text, check, scope)) in parsed.into_iter().enumerate() {
        let id = format!("A{}", i + 1);
        let mut a = Assertion { id: id.clone(), text, scope, ..Default::default() };
        if let Some(cmd) = check {
            match super::readout::safe_to_run(ctx, &ctx.cwd, &cmd).await {
                Ok(()) => a.sealed = crate::harness::add_sealed_named(&ctx.session_dir, &format!("contract {id}"), &cmd).is_ok(),
                Err(why) => a.note = format!("its command was not sealed: {why}"),
            }
        }
        contract.push(a);
    }
    // Written even when empty, so it is asked for once.
    let text: String = contract.iter().filter_map(|a| serde_json::to_string(a).ok()).map(|l| l + "\n").collect();
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::write(dir.join(CONTRACT), text);
    let sealed = contract.iter().filter(|a| a.sealed).count();
    if let Some(m) = ctx.state.mission.lock().unwrap().as_mut() {
        m.sealed_checks = crate::harness::load_sealed(&ctx.session_dir).len();
        m.ext.record("org", "harness", &format!("validation contract: {} assertions, {sealed} checked by sealed commands", contract.len()));
    }
    if contract.is_empty() {
        return Some("Validation contract: the contract writer gave no usable assertion; the charter's criteria and oracles stand alone.".into());
    }
    let mut out = format!("Validation contract written before planning ({} assertions; {sealed} checked by hidden commands Meccha runs at the audit):", contract.len());
    for a in &contract {
        out.push_str(&format!("\n- {} {}{}", a.id, a.text, if a.sealed { " (sealed check)" } else { " (review)" }));
    }
    Some(out)
}

/// Contract lines for a worker whose task touches `scope`.
pub fn for_scope(dir: &Path, scope: &[String]) -> Vec<Assertion> {
    load(dir).into_iter().filter(|a| a.scope.is_empty() || scope.is_empty() || super::board::scopes_overlap(&a.scope, scope, &[]).is_some()).collect()
}

// ───────────────────────────── the reviewer ─────────────────────────────

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ReviewFinding {
    pub text: String,
    pub file: String,
    pub line: Option<usize>,
    pub assertion: Option<String>,
    pub repro: Option<String>,
}

impl ReviewFinding {
    pub fn label(&self) -> String {
        let at = match self.line {
            Some(l) => format!("{}:{l}", self.file),
            None => self.file.clone(),
        };
        format!("{} ({at})", self.text)
    }
}

pub fn review_prompt(task: &Task, diff: &str, assertions: &[Assertion]) -> String {
    let mut out = format!(
        "You review one change before Meccha merges it. You find problems; you never fix them, and you change nothing.\n\nThe task: {} {}\n{}\n",
        task.id, task.title, task.detail
    );
    if !assertions.is_empty() {
        out.push_str("\nThe mission's validation contract (what must hold when done), the parts this change bears on:\n");
        for a in assertions {
            out.push_str(&format!("{}: {}\n", a.id, a.text));
        }
    }
    out.push_str(&format!("\nThe diff (your working directory has the change checked out):\n```diff\n{}\n```\n", crate::tools::truncate_text(diff, 16_000)));
    out.push_str("\nReport only real defects in this change: wrong behaviour, a broken contract assertion, a missing case the task asked for. Not style. For each, give a command that fails because of it when you can.\n\nReply with one line per finding, nothing else:\nFINDING: <what is wrong> | HUNK: <file>:<line> | ASSERTION: <A-id, if it breaks one> | REPRO: `<command that fails because of it>`\nReply NO FINDINGS when you found none.");
    out
}

pub fn parse_findings(reply: &str) -> Vec<ReviewFinding> {
    let mut out = Vec::new();
    for line in reply.lines() {
        let t = line.trim().trim_start_matches(['*', '-', ' ']);
        let Some(rest) = t.strip_prefix("FINDING:").or_else(|| t.strip_prefix("Finding:")) else { continue };
        let mut parts = rest.split(" | ");
        let mut f = ReviewFinding { text: parts.next().unwrap_or("").trim().to_string(), ..Default::default() };
        for p in parts {
            let p = p.trim();
            let (k, v) = p.split_once(':').unwrap_or((p, ""));
            let v = v.trim();
            match k.trim().to_ascii_uppercase().as_str() {
                "HUNK" => {
                    let v = v.trim_matches('`');
                    match v.rsplit_once(':').and_then(|(f, l)| l.trim().split(['-', ',']).next()?.parse::<usize>().ok().map(|l| (f, l))) {
                        Some((file, l)) => {
                            f.file = file.trim().trim_start_matches("./").to_string();
                            f.line = Some(l);
                        }
                        None => f.file = v.trim_start_matches("./").to_string(),
                    }
                }
                "ASSERTION" => {
                    let id = v.trim().trim_matches('`').to_ascii_uppercase();
                    if id.starts_with('A') && id.len() > 1 {
                        f.assertion = Some(id);
                    }
                }
                "REPRO" => {
                    let cmd = v.trim_matches('`').trim();
                    if !cmd.is_empty() && !cmd.eq_ignore_ascii_case("none") {
                        f.repro = Some(cmd.to_string());
                    }
                }
                _ => {}
            }
        }
        if !f.text.is_empty() {
            out.push(f);
        }
    }
    out
}

/// The new-side line ranges each file's hunks change, from a unified diff.
pub fn changed_hunks(diff: &str) -> BTreeMap<String, Vec<(usize, usize)>> {
    let mut out: BTreeMap<String, Vec<(usize, usize)>> = BTreeMap::new();
    let mut file = String::new();
    for line in diff.lines() {
        if let Some(path) = line.strip_prefix("+++ ") {
            file = path.trim().trim_start_matches("b/").to_string();
        } else if let Some(rest) = line.strip_prefix("@@ ") {
            let plus = rest.split_whitespace().find(|p| p.starts_with('+')).unwrap_or("+0");
            let mut nums = plus.trim_start_matches('+').split(',');
            let start: usize = nums.next().and_then(|n| n.parse().ok()).unwrap_or(0);
            let len: usize = nums.next().and_then(|n| n.parse().ok()).unwrap_or(1);
            if !file.is_empty() && file != "/dev/null" {
                out.entry(file.clone()).or_default().push((start, len));
            }
        }
    }
    out
}

/// What the gate does with the reviewer's findings.
#[derive(Clone, Debug, Default)]
pub struct Verdict {
    pub blocking: Vec<String>,
    pub advisory: Vec<String>,
    pub outcomes: Vec<Outcome>,
    pub reviewer: String,
}

/// Sort findings into blocking (evidence Meccha confirmed) and advisory.
#[allow(clippy::too_many_arguments)]
pub async fn judge(ctx: &ToolContext, wt: &Path, findings: Vec<ReviewFinding>, files: &[String], hunks: &BTreeMap<String, Vec<(usize, usize)>>, contract: &[Assertion], reviewer: &str, task: &str) -> Verdict {
    let mut v = Verdict { reviewer: reviewer.to_string(), ..Default::default() };
    for f in findings.into_iter().take(10) {
        if !files.contains(&f.file) {
            v.advisory.push(format!("{} — names no file this change touched", f.label()));
            continue;
        }
        if let Some(cmd) = &f.repro {
            let (cell, evidence) = super::readout::check(ctx, wt, cmd, &super::readout::Expect::ExitNonZero).await;
            match cell {
                super::readout::Cell::Pass => {
                    let label = evidence.map(|e| e.label()).unwrap_or_default();
                    v.blocking.push(format!("{} — repro `{}` fails when Meccha runs it ({label})", f.label(), crate::tools::truncate_text(cmd, 120)));
                    v.outcomes.push(Outcome::new(reviewer, track::role::REVIEWER, OutcomeKind::ReviewFindingConfirmed).evidence(vec![format!("{task}: `{cmd}`")]));
                    continue;
                }
                super::readout::Cell::Fail { .. } => {
                    v.outcomes.push(Outcome::new(reviewer, track::role::REVIEWER, OutcomeKind::ReviewFindingRefuted).evidence(vec![format!("{task}: `{cmd}` passed")]));
                    v.advisory.push(format!("{} — its repro `{}` passed when Meccha ran it", f.label(), crate::tools::truncate_text(cmd, 120)));
                    continue;
                }
                _ => {}
            }
        }
        let in_hunk = f.line.is_some_and(|l| hunks.get(&f.file).is_some_and(|hs| hs.iter().any(|(s, n)| l + 3 >= *s && l <= s + n + 3)));
        let assertion = f.assertion.as_ref().and_then(|id| contract.iter().find(|a| a.id.eq_ignore_ascii_case(id)));
        match assertion {
            Some(a) if in_hunk => v.blocking.push(format!("{} — breaks contract assertion {} ({}) at a line this change made", f.label(), a.id, crate::tools::truncate_text(&a.text, 120))),
            _ => v.advisory.push(f.label()),
        }
    }
    v
}

/// Review a writer's change in its worktree (after its oracles passed).
pub async fn review(ctx: &ToolContext, org: &super::OrgState, task: &Task, wt: &Path, files: &[String]) -> Verdict {
    let diff = super::worktree::diff(wt, &org.branch).unwrap_or_default();
    if diff.trim().is_empty() {
        return Verdict::default();
    }
    let contract = load(&org.path());
    let bearing: Vec<Assertion> = contract.iter().filter(|a| !a.sealed).filter(|a| a.scope.is_empty() || super::board::scopes_overlap(&a.scope, files, &[]).is_some()).cloned().collect();
    let model = super::dispatch::model_for_role(ctx, track::role::REVIEWER, &[]);
    let (reply, failed) = super::dispatch::run_one_in(ctx, wt, &format!("Reviewer of {}", task.id), review_prompt(task, &diff, &bearing), 12, &model).await;
    if failed {
        return Verdict { advisory: vec![format!("the reviewer could not run: {}", crate::tools::truncate_text(&reply, 200))], ..Default::default() };
    }
    let reviewer = super::dispatch::resolved_model(ctx, &model);
    let verdict = judge(ctx, wt, parse_findings(&reply), files, &changed_hunks(&diff), &bearing, &reviewer, &task.id).await;
    track::record_all(&ctx.cwd, verdict.outcomes.clone());
    verdict
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_contract_keeps_behaviours_and_separates_checks_from_review() {
        let reply = "Some preamble.\nASSERT: `meccha --version` prints the version | CHECK: `./target/debug/meccha --version` | SCOPE: src/main.rs\n- ASSERT: errors name the file | REVIEW | SCOPE: src/errors/**, *\nASSERT: | CHECK: `true`";
        let c = parse_contract(reply);
        assert_eq!(c.len(), 2);
        assert_eq!(c[0].1.as_deref(), Some("./target/debug/meccha --version"));
        assert_eq!(c[0].2, vec!["src/main.rs".to_string()]);
        assert!(c[1].1.is_none());
        assert_eq!(c[1].2, vec!["src/errors/**".to_string()]);
        let p = contract_prompt("ship it", &["prints version".into()], &["cargo test".into()], &["no UI".into()]);
        assert!(p.contains("charter only") && p.contains("`cargo test`") && p.contains("no UI") && p.contains("ASSERT:"));
    }

    #[test]
    fn findings_are_read_with_their_hunk_assertion_and_repro() {
        let f = parse_findings("FINDING: off by one in the loop | HUNK: src/a.rs:12 | ASSERTION: a2 | REPRO: `cargo test loop`\nFINDING: unclear naming | HUNK: ./src/b.rs\nNO FINDINGS");
        assert_eq!(f.len(), 2);
        assert_eq!((f[0].file.as_str(), f[0].line, f[0].assertion.as_deref(), f[0].repro.as_deref()), ("src/a.rs", Some(12), Some("A2"), Some("cargo test loop")));
        assert_eq!((f[1].file.as_str(), f[1].line), ("src/b.rs", None));
        let diff = "diff --git a/src/a.rs b/src/a.rs\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -10,3 +10,4 @@ fn x() {\n+ y\n@@ -40 +41,2 @@\n";
        let h = changed_hunks(diff);
        assert_eq!(h["src/a.rs"], vec![(10, 4), (41, 2)]);
    }

    #[tokio::test]
    async fn only_findings_with_confirmed_evidence_block_the_merge() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = crate::tools::tests::test_context(dir.path());
        let files = vec!["src/a.rs".to_string()];
        let mut hunks = BTreeMap::new();
        hunks.insert("src/a.rs".to_string(), vec![(10usize, 4usize)]);
        let contract = vec![Assertion { id: "A2".into(), text: "loops cover every item".into(), ..Default::default() }];
        let f = |text: &str, file: &str, line: Option<usize>, assertion: Option<&str>, repro: Option<&str>| ReviewFinding { text: text.into(), file: file.into(), line, assertion: assertion.map(str::to_string), repro: repro.map(str::to_string) };
        let findings = vec![
            f("repro fails", "src/a.rs", Some(11), None, Some("exit 3")),
            f("repro passes", "src/a.rs", Some(11), None, Some("true")),
            f("breaks A2 at a changed line", "src/a.rs", Some(12), Some("A2"), None),
            f("breaks A2 far from the change", "src/a.rs", Some(90), Some("A2"), None),
            f("opinion only", "src/a.rs", Some(11), None, None),
            f("another file", "src/z.rs", Some(1), Some("A2"), Some("exit 1")),
        ];
        let v = judge(&ctx, dir.path(), findings, &files, &hunks, &contract, "rev-model", "T1").await;
        assert_eq!(v.blocking.len(), 2, "{:?}", v.blocking);
        assert!(v.blocking[0].starts_with("repro fails") && v.blocking[1].starts_with("breaks A2 at a changed line"));
        assert_eq!(v.advisory.len(), 4, "{:?}", v.advisory);
        let kinds: Vec<OutcomeKind> = v.outcomes.iter().map(|o| o.kind).collect();
        assert_eq!(kinds, vec![OutcomeKind::ReviewFindingConfirmed, OutcomeKind::ReviewFindingRefuted]);
    }
}
