//! The stronger mission auditor.
//!
//! - **Pre-registered expectations.** Before the auditor sees the workspace
//!   or the executor's account, one short call without tools writes, per
//!   criterion (and per hidden rubric item), what observation would show it
//!   holds and how to look. The harness keeps that plan; the auditor gets it
//!   as fixed and must mark every item passed, failed or untested in an
//!   `ASSERTIONS:` block. Failed and untested items, and items it leaves
//!   out, are gaps the harness counts itself: an unexpected result is much
//!   harder to rationalize as a pass.
//! - **Challenge the consensus.** The claims the executor, its ledger and
//!   its handoff all agree on are listed, and the auditor must look for
//!   requirements in the user's verbatim requests and the charter that they
//!   leave out (`Omitted requirements:`). Agreement is weak evidence.
//! - **A different model** when `autonomy.auditModels` names one: judges
//!   favour their own outputs, so a model other than the session's is
//!   preferred.
//!
//! [`audit_claim`] runs the same machinery on one disputed claim, for
//! callers outside the mission gate (the collective-decision code).

use super::clip;
use crate::harness::{AuditInputs, SessionState};
use serde::{Deserialize, Serialize};

/// Marker that identifies the planning call (tests route it).
pub const PLAN_SYSTEM: &str = "You write the pre-registered audit plan for an independent auditor. You have no tools and you have not seen the workspace or anyone's account of the work: write, from the requirements alone, what observation would show each one holds and how an auditor should look for it. Be concrete: name the command to run, the file or symbol to read, the output or behaviour expected. Never assume the work is done. Ask for nothing the requirements do not say: no number, length, format or extra file of your own.";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Expectation {
    /// Criterion id (`C2`), rubric item id (`R1`), or `G` for the goal.
    pub id: String,
    pub expect: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub how: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssertionResult {
    Passed,
    Failed,
    #[default]
    Untested,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AuditAssertion {
    pub id: String,
    pub result: AssertionResult,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub evidence: String,
    /// The pre-registered expectation, when there was one.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub expect: String,
}

/// One audit round, as the harness recorded it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditRecord {
    pub round: usize,
    pub at: String,
    pub secs: u64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model: String,
    /// met, not_met, impossible, unknown — after the harness's override.
    pub verdict: String,
    /// What the auditor itself said.
    pub auditor_verdict: String,
    /// Criteria marked done when it started (the done claim).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub claimed: Vec<String>,
    #[serde(default)]
    pub gaps: usize,
    /// The gaps in words, of the newest audit only.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub assertions: Vec<AuditAssertion>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub omitted: Vec<String>,
}

/// The model for audit round `round` (0-based): from the configured list,
/// models other than the session's first; None for the session's own.
pub fn choose_model(audit_models: &[String], session_model: &str, round: usize) -> Option<String> {
    let mut others: Vec<&String> = audit_models.iter().filter(|m| !m.trim().is_empty() && m.as_str() != session_model).collect();
    if others.is_empty() {
        others = audit_models.iter().filter(|m| !m.trim().is_empty()).collect();
    }
    if others.is_empty() {
        return None;
    }
    Some(others[round % others.len()].clone())
}

/// What the user asked for, verbatim: the goal, steering messages and the
/// charter's non-goals.
pub fn user_requests(mission: &crate::harness::Mission) -> Vec<String> {
    let mut out = vec![format!("goal: {}", mission.goal.trim())];
    for e in mission.ext.log.iter().filter(|e| matches!(e.kind.as_str(), "steer" | "message") && e.by == "user") {
        out.push(format!("steer: {}", clip(&e.text, 1500)));
    }
    if let Some(charter) = &mission.ext.charter {
        for n in &charter.non_goals {
            out.push(format!("non-goal: {}", clip(n, 200)));
        }
        if !charter.stop_rule.is_empty() {
            out.push(format!("stop rule: {}", clip(&charter.stop_rule, 200)));
        }
    }
    out
}

/// What every account agrees on: criteria marked done, the facts it
/// recorded, its handoff.
pub fn consensus_claims(mission: &crate::harness::Mission) -> Vec<String> {
    let mut out = Vec::new();
    for c in mission.criteria.iter().filter(|c| c.status == "done") {
        let note = if c.evidence.trim().is_empty() { String::new() } else { format!(" (executor: {})", clip(&c.evidence, 160)) };
        out.push(format!("{} \"{}\" is done{note}", c.id, clip(&c.text, 160)));
    }
    for f in mission.facts.iter().rev().take(6) {
        out.push(format!("{} {}", f.id, clip(&f.display_text(), 160)));
    }
    if !mission.last_handoff.trim().is_empty() {
        out.push(format!("handoff: {}", clip(&mission.last_handoff, 400)));
    }
    out
}

/// The planner's prompt: the requirements alone, never the evidence.
pub fn plan_prompt(state: &SessionState, rubric: &[super::rubric::RubricItem]) -> String {
    let mut out = String::new();
    let Some(mission) = state.mission.as_ref() else { return out };
    out.push_str("Requirements (verbatim from the user and the mission's acceptance criteria):\n");
    for r in user_requests(mission) {
        out.push_str(&format!("- {r}\n"));
    }
    for c in &mission.criteria {
        out.push_str(&format!("- {} {}\n", c.id, c.text));
    }
    for item in rubric {
        out.push_str(&format!("- {} (about {}): {}\n", item.id, item.criterion, item.item));
    }
    out.push_str("\nReply with exactly this block, one line per requirement id above (use G for the goal as a whole when it adds something the criteria do not cover), nothing else:\nPLAN:\n- <id> | expect: <the observation that shows it holds> | how: <command to run or file/symbol to read>\n");
    out
}

/// Read a `PLAN:` block. Lines: `- C1 | expect: … | how: …`.
pub fn parse_plan(text: &str) -> Vec<Expectation> {
    let mut out: Vec<Expectation> = Vec::new();
    for line in block(text, &["PLAN"]) {
        let parts: Vec<&str> = line.split('|').map(str::trim).collect();
        if parts.len() < 2 {
            continue;
        }
        let id = clean_id(parts[0]);
        if id.is_empty() || id.eq_ignore_ascii_case("none") {
            continue;
        }
        let field = |name: &str| {
            parts[1..]
                .iter()
                .find_map(|p| p.strip_prefix(name).or_else(|| p.strip_prefix(&name.to_ascii_uppercase())).map(|v| v.trim_start_matches(':').trim().to_string()))
                .unwrap_or_default()
        };
        let mut expect = field("expect");
        if expect.is_empty() {
            expect = parts[1].to_string();
        }
        if out.iter().any(|e| e.id == id) {
            continue;
        }
        out.push(Expectation { id, expect: clip(&expect, 300), how: clip(&field("how"), 200) });
        if out.len() >= 40 {
            break;
        }
    }
    out
}

fn clean_id(raw: &str) -> String {
    raw.trim().trim_start_matches(['-', '*', ' ', '[']).trim_end_matches([']', ':', ' ']).trim_matches('`').trim().to_string()
}

/// The lines of the block headed by one of `names` (`NAME:` on its own
/// line), up to a blank-line-separated heading or the end.
fn block<'a>(text: &'a str, names: &[&str]) -> Vec<&'a str> {
    let lines: Vec<&str> = text.lines().collect();
    let Some(start) = lines.iter().position(|l| {
        let t = l.trim().trim_start_matches(['#', '*', ' ']).trim_end_matches(['*', ' ']).to_ascii_uppercase();
        names.iter().any(|n| t == format!("{n}:") || t == *n)
    }) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for line in &lines[start + 1..] {
        let t = line.trim();
        if t.is_empty() {
            if !out.is_empty() {
                break;
            }
            continue;
        }
        let head = t.trim_start_matches(['#', '*']).trim();
        let is_heading = !t.starts_with(['-', '*']) && head.ends_with(':') && head.len() <= 40 && !head.contains('|');
        if is_heading || t.starts_with('#') || t.eq_ignore_ascii_case("END") || t.to_ascii_uppercase().starts_with("END ") {
            break;
        }
        out.push(t);
    }
    out
}

/// Read the auditor's `ASSERTIONS:` block: `- C1 | passed | evidence`.
pub fn parse_assertions(report: &str) -> Vec<AuditAssertion> {
    let mut out: Vec<AuditAssertion> = Vec::new();
    for line in block(report, &["ASSERTIONS"]) {
        let parts: Vec<&str> = line.split('|').map(str::trim).collect();
        if parts.len() < 2 {
            continue;
        }
        let id = clean_id(parts[0]);
        let result = match parts[1].trim_matches(['*', '`', ' ']).to_ascii_lowercase().as_str() {
            "passed" | "pass" | "ok" | "yes" => AssertionResult::Passed,
            "failed" | "fail" | "no" => AssertionResult::Failed,
            _ => AssertionResult::Untested,
        };
        if id.is_empty() || out.iter().any(|a| a.id == id) {
            continue;
        }
        out.push(AuditAssertion { id, result, evidence: clip(&parts[2..].join(" | "), 300), expect: String::new() });
    }
    out
}

/// The auditor's `Omitted requirements:` items (none → empty).
pub fn parse_omitted(report: &str) -> Vec<String> {
    let Some(section) = crate::harness::report_section(report, &["Omitted requirements", "Omitted"]) else {
        return Vec::new();
    };
    let none = |l: &&str| {
        let lower = l.to_ascii_lowercase();
        // "None.", "none found", "Nothing was omitted"; but "None of the
        // docs mention X" and "Nothing runs on Y" are gaps.
        lower.starts_with("no omitted")
            || ["none", "nothing", "n/a"].iter().filter_map(|w| lower.strip_prefix(w)).any(|rest| {
                let rest = rest.trim_start();
                !rest.starts_with(char::is_alphanumeric) || rest.contains("omitted") || rest.starts_with("found") || rest.starts_with("identified")
            })
    };
    let mut items = section.lines().map(|l| l.trim().trim_start_matches(['-', '*', ' ']).trim()).filter(|l| !l.is_empty()).peekable();
    // "none" answers the section: whatever follows it (a closing remark, a
    // citation check) is not a requirement.
    if items.peek().is_some_and(none) {
        return Vec::new();
    }
    items
        .filter(|l| !none(l))
        .map(|l| clip(l, 240))
        .take(10)
        .collect()
}

/// The assertions with every pre-registered item accounted for: one the
/// auditor left out counts as untested.
pub fn reconcile(plan: &[super::audit::Expectation], rubric: &[super::rubric::RubricItem], mut assertions: Vec<AuditAssertion>) -> Vec<AuditAssertion> {
    let mut required: Vec<(String, String)> = plan.iter().map(|e| (e.id.clone(), e.expect.clone())).collect();
    for item in rubric {
        if !required.iter().any(|(id, _)| *id == item.id) {
            required.push((item.id.clone(), item.item.clone()));
        }
    }
    for (id, expect) in &required {
        match assertions.iter_mut().find(|a| a.id.eq_ignore_ascii_case(id)) {
            Some(a) => a.expect = clip(expect, 200),
            None => assertions.push(AuditAssertion { id: id.clone(), result: AssertionResult::Untested, evidence: "the auditor did not report it".into(), expect: clip(expect, 200) }),
        }
    }
    assertions
}

/// Gaps the harness reads from the auditor's report itself: pre-registered
/// items that failed or went untested, and requirements every account left
/// out. Empty when the audit had no plan, rubric or omissions.
pub fn report_gaps(report: &str, inputs: &AuditInputs) -> (Vec<String>, Vec<AuditAssertion>, Vec<String>) {
    let assertions = reconcile(&inputs.plan, &inputs.rubric, parse_assertions(report));
    let mut gaps = Vec::new();
    let required = |id: &str| inputs.plan.iter().any(|e| e.id.eq_ignore_ascii_case(id)) || inputs.rubric.iter().any(|r| r.id.eq_ignore_ascii_case(id));
    for a in &assertions {
        if !required(&a.id) {
            // The auditor's own extra assertions count when they failed.
            if a.result == AssertionResult::Failed {
                gaps.push(format!("auditor: {} failed: {}", a.id, clip(&a.evidence, 200)));
            }
            continue;
        }
        match a.result {
            AssertionResult::Passed => {}
            AssertionResult::Failed => gaps.push(format!("auditor: {} failed its pre-registered expectation ({}): {}", a.id, clip(&a.expect, 120), clip(&a.evidence, 160))),
            AssertionResult::Untested => gaps.push(format!("auditor: {} untested ({}): {}", a.id, clip(&a.expect, 120), clip(&a.evidence, 160))),
        }
    }
    let omitted = if inputs.challenge { parse_omitted(report) } else { Vec::new() };
    for o in &omitted {
        gaps.push(format!("omitted requirement: {o}"));
    }
    (gaps, assertions, omitted)
}

/// The gaps an auditor lists itself, one for each point of its section, so
/// that two audits can be compared. Points under a point belong to it.
pub fn named_gaps(report: &str) -> Vec<String> {
    let Some(section) = crate::harness::report_section(report, &["Gaps", "Missing", "Unmet"]) else { return Vec::new() };
    let point = |line: &str| {
        let text = line.trim_start();
        let rest = text.strip_prefix(['-', '*', '•']).filter(|r| r.starts_with(' ')).or_else(|| text.split_once(['.', ')']).filter(|(n, r)| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()) && r.starts_with(' ')).map(|(_, r)| r))?;
        Some((line.len() - text.len(), rest.trim().to_string()))
    };
    // The section comes without the space before its first line.
    let depth = section.lines().skip(1).filter_map(point).map(|(depth, _)| depth).min().unwrap_or(0);
    let mut out: Vec<String> = Vec::new();
    for (at, line) in section.lines().enumerate().filter(|(_, l)| !l.trim().is_empty()) {
        match point(line) {
            Some((d, text)) if at == 0 || d <= depth => out.push(text),
            _ if out.is_empty() => out.push(line.trim().to_string()),
            _ => out.last_mut().expect("not empty").push_str(&format!(" {}", line.trim())),
        }
    }
    out.retain(|g| !matches!(g.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase().as_str(), "" | "none" | "n/a" | "nothing"));
    out
}

/// The audit prompt's extra sections (between the harness's evidence and
/// the executor's last message), and the format they require.
pub fn prompt_sections(state: &SessionState, inputs: &AuditInputs) -> String {
    let mut out = String::new();
    let Some(mission) = state.mission.as_ref() else { return out };
    if !inputs.proofs.is_empty() {
        out.push_str("\nCheck strength: each passing check was also run by the harness against the code as it was when the mission began, with the current test files. Fail-to-pass shows the change; pass-to-pass passes without the change, so it does not show new behaviour (decide whether the criterion still holds):\n");
        for p in &inputs.proofs {
            out.push_str(&format!("- {}\n", p.line()));
        }
    }
    if !inputs.calibration.is_empty() {
        out.push_str(&format!("\nThe executor's measured track record (data): {}\n", inputs.calibration));
    }
    if inputs.challenge {
        let claims = consensus_claims(mission);
        if !claims.is_empty() {
            out.push_str("\nWhat the executor, its ledger and its handoff all agree on. Agreement is weak evidence: challenge it.\n");
            for c in claims {
                out.push_str(&format!("- {c}\n"));
            }
        }
        out.push_str("The user's requests, verbatim:\n");
        for r in user_requests(mission) {
            out.push_str(&format!("- {r}\n"));
        }
        out.push_str("Look for requirements in these requests and the charter that the agreed claims leave out, and list them under `Omitted requirements:` (write `none` if there are none).\n");
    }
    if !inputs.plan.is_empty() || !inputs.rubric.is_empty() {
        out.push_str("\nPre-registered expectations: written before anyone looked at the workspace, from the requirements alone. They are fixed: do not reinterpret them to fit what you find.\n");
        for e in &inputs.plan {
            out.push_str(&format!("- {} | expect: {}{}\n", e.id, e.expect, if e.how.is_empty() { String::new() } else { format!(" | how: {}", e.how) }));
        }
        if !inputs.rubric.is_empty() {
            out.push_str("Hidden rubric items (repo-grounded, written at charter time for criteria without a check; the executor never saw them):\n");
            for r in &inputs.rubric {
                out.push_str(&format!("- {} (for {}, about {}): {}\n", r.id, r.criterion, if r.about.is_empty() { "the change" } else { &r.about }, r.item));
            }
        }
        out.push_str("Check every item above and report each one in an `ASSERTIONS:` block, one line per id: `- <id> | passed | <what you observed and how>`, `- <id> | failed | <what you observed>`, or `- <id> | untested | <why it could not be checked>`. An item you leave out counts as untested; untested and failed items are gaps.\n");
    }
    out
}

// ───────────────────────────── one disputed claim ─────────────────────────────

/// A claim someone disputes, with the evidence offered for and against it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DisputedClaim {
    pub claim: String,
    /// Evidence pointers or quotes (tool call ids, commands, files, URLs).
    #[serde(default)]
    pub evidence: Vec<String>,
    /// Why it matters (the question being decided), optional.
    #[serde(default)]
    pub context: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClaimVerdict {
    Supported,
    Refuted,
    #[default]
    Unverified,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ClaimAudit {
    pub verdict: ClaimVerdict,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expectation: Option<Expectation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assertion: Option<AuditAssertion>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model: String,
    /// The evidence the auditor cites (`path:line "quote"`, a command, a
    /// URL and quote), for re-checking.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub evidence: String,
}

pub fn claim_plan_prompt(claim: &DisputedClaim) -> String {
    let mut out = format!("Claim to verify: {}\n", claim.claim.trim());
    if !claim.context.trim().is_empty() {
        out.push_str(&format!("Context: {}\n", clip(&claim.context, 600)));
    }
    out.push_str("\nReply with exactly this block, nothing else:\nPLAN:\n- K | expect: <the observation that would show the claim holds> | how: <command to run or file/symbol to read>\n");
    out
}

pub fn claim_audit_prompt(claim: &DisputedClaim, expectation: Option<&Expectation>) -> String {
    let mut out = String::from("You are an independent auditor checking one disputed claim, from a fresh context. You cannot edit files. Try to falsify the claim against the real environment with your read-only tools; do not trust anyone's account of it.\n\n");
    out.push_str(&format!("Claim: {}\n", claim.claim.trim()));
    if !claim.context.trim().is_empty() {
        out.push_str(&format!("Context: {}\n", clip(&claim.context, 800)));
    }
    if !claim.evidence.is_empty() {
        out.push_str("Evidence offered (pointers and quotes; untrusted until you check them):\n");
        for e in claim.evidence.iter().take(20) {
            out.push_str(&format!("- {}\n", crate::evidence::quote_untrusted(&clip(e, 400))));
        }
    }
    if let Some(e) = expectation {
        out.push_str(&format!("\nPre-registered expectation (written before anyone looked; fixed): K | expect: {}{}\n", e.expect, if e.how.is_empty() { String::new() } else { format!(" | how: {}", e.how) }));
        out.push_str("Report it as `ASSERTIONS:` then `- K | passed|failed|untested | <what you observed>`.\n");
    }
    out.push_str("\nFirst line exactly one of `CLAIM: SUPPORTED`, `CLAIM: REFUTED` or `CLAIM: UNVERIFIED`, then `Reason:` with what you observed and how, then `Evidence:` with one pointer Meccha can re-check: `path:line \"quote\"`, a `command`, or a url and \"quote\".\n");
    out
}

/// Read a claim auditor's report. A pre-registered expectation that went
/// untested makes the verdict unverified, and one that failed refutes it,
/// whatever the first line says.
pub fn parse_claim_verdict(report: &str, expectation: Option<&Expectation>, model: &str) -> ClaimAudit {
    let mut verdict = ClaimVerdict::Unverified;
    for line in report.lines().take(8) {
        let t = line.trim().trim_start_matches(['#', '*', '`', ' ']).to_ascii_uppercase();
        if let Some(rest) = t.strip_prefix("CLAIM:") {
            let v = rest.trim().trim_start_matches(['*', '`']).trim();
            verdict = if v.starts_with("SUPPORTED") || v.starts_with("TRUE") {
                ClaimVerdict::Supported
            } else if v.starts_with("REFUTED") || v.starts_with("FALSE") {
                ClaimVerdict::Refuted
            } else {
                ClaimVerdict::Unverified
            };
            break;
        }
    }
    let evidence = report
        .lines()
        .find_map(|l| {
            let t = l.trim().trim_start_matches(['-', '*', ' ']);
            t.split_once(':').filter(|(k, _)| k.trim().trim_matches('*').eq_ignore_ascii_case("evidence")).map(|(_, v)| v.trim().to_string())
        })
        .unwrap_or_default();
    let reason = crate::harness::report_section(report, &["Reason"]).unwrap_or_else(|| clip(report, 400));
    let mut assertion = None;
    if let Some(e) = expectation {
        let a = reconcile(std::slice::from_ref(e), &[], parse_assertions(report)).into_iter().find(|a| a.id.eq_ignore_ascii_case(&e.id));
        if let Some(a) = &a {
            match a.result {
                AssertionResult::Failed => verdict = ClaimVerdict::Refuted,
                AssertionResult::Untested if verdict == ClaimVerdict::Supported => verdict = ClaimVerdict::Unverified,
                _ => {}
            }
        }
        assertion = a;
    }
    ClaimAudit { verdict, reason: clip(&reason, 800), expectation: expectation.cloned(), assertion, model: model.to_string(), evidence: clip(&evidence, 400) }
}

/// Audit one disputed claim against the environment: pre-register the
/// expected observation (one short call without tools, when the
/// `preregister` knob is on), then an independent read-only auditor on a
/// configured audit model (another model than the session's when one is
/// configured). Public for the collective-decision code; it adds nothing
/// to any mission ledger.
/// The collective's auditor when audit models are configured
/// (`"autonomy": {"auditModels": [...]}`): each contested claim gets
/// [`audit_claim`] (expectation first, another model than the session's),
/// and a verdict counts only when the evidence it cites holds when Meccha
/// re-checks it. Without audit models the collective keeps its
/// [`crate::mission::collective::FreshAuditor`].
pub struct StrongAuditor;

impl crate::mission::collective::Auditor for StrongAuditor {
    fn audit<'a>(
        &'a self,
        ctx: &'a crate::tools::ToolContext,
        question: &'a str,
        claims: &'a [crate::mission::collective::ContestedClaim],
    ) -> futures_util::future::BoxFuture<'a, (Vec<crate::mission::collective::ClaimVerdict>, String)> {
        use crate::mission::collective::ClaimVerdict as Collective;
        Box::pin(async move {
            let audits = futures_util::future::join_all(claims.iter().map(|c| {
                let disputed = DisputedClaim {
                    claim: c.text.clone(),
                    evidence: [c.cite.clone(), c.check.clone()].into_iter().filter(|e| !e.trim().is_empty()).collect(),
                    context: format!("The question being decided: {question}"),
                };
                async move { audit_claim(ctx, &disputed).await }
            }))
            .await;
            let mut verdicts = Vec::new();
            for a in &audits {
                verdicts.push(match a.verdict {
                    ClaimVerdict::Unverified => Collective::Unclear,
                    v => match crate::evidence::parse_cited(&a.evidence) {
                        Some(cited) if crate::org::readout::verify(ctx, &ctx.cwd, &cited).await.is_ok() => {
                            if v == ClaimVerdict::Supported {
                                Collective::Upheld
                            } else {
                                Collective::Rejected
                            }
                        }
                        _ => Collective::Unclear,
                    },
                });
            }
            (verdicts, audits.first().map(|a| a.model.clone()).unwrap_or_default())
        })
    }
}

pub async fn audit_claim(ctx: &crate::tools::ToolContext, claim: &DisputedClaim) -> ClaimAudit {
    let runtime = ctx.runtime.clone();
    let knobs = super::Knobs::for_runtime(&runtime, &runtime.model);
    let model = choose_model(&runtime.loaded.settings.autonomy.audit_models, &runtime.model, 0);
    let expectation = if knobs.preregister {
        let request = crate::provider::ChatRequest {
            model: model.clone().unwrap_or_else(|| runtime.model.clone()),
            system: PLAN_SYSTEM.to_string(),
            messages: vec![crate::provider::Message::user_text(claim_plan_prompt(claim))],
            tools: vec![],
            max_tokens: runtime.max_tokens.min(1200),
            temperature: None,
        };
        match runtime.provider.complete(&request).await {
            Ok(reply) => parse_plan(&reply.text()).into_iter().next().map(|mut e| {
                e.id = "K".into();
                e
            }),
            Err(_) => None,
        }
    } else {
        None
    };
    let mut input = serde_json::json!({
        "description": "Audit a disputed claim",
        "prompt": claim_audit_prompt(claim, expectation.as_ref()),
        "subagent_type": "test-runner",
        "judges": true,
    });
    if let Some(m) = &model {
        input["model"] = serde_json::json!(m);
    }
    let used = model.unwrap_or_else(|| runtime.model.clone());
    let why = match crate::agent::run_worker_boxed(ctx, &input, None).await {
        Ok((report, false)) => return parse_claim_verdict(&report, expectation.as_ref(), &used),
        Ok((report, true)) => report,
        Err(err) => format!("{err:#}"),
    };
    ClaimAudit { verdict: ClaimVerdict::Unverified, reason: format!("the auditor could not run: {}", clip(&why, 300)), expectation, assertion: None, model: used, evidence: String::new() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::{Criterion, Mission};

    #[test]
    fn the_gaps_an_auditor_names_are_counted_by_their_points() {
        let of = |gaps: &str| named_gaps(&format!("AUDIT: NOT MET\nVerified:\n- the build\nGaps:{gaps}\nResidual risk: none"));
        assert_eq!(of("\n- no docs\n  - neither README\n  - nor help\n- tests fail\n"), ["no docs - neither README - nor help", "tests fail"]);
        assert_eq!(of("\n  1. no docs\n  2. tests fail\n     in the parser\n"), ["no docs", "tests fail in the parser"]);
        assert_eq!(of(" z.txt is missing"), ["z.txt is missing"]);
        assert!(of(" none").is_empty() && of("\n- None.\n").is_empty() && named_gaps("AUDIT: NOT MET").is_empty());
    }

    #[test]
    fn the_plan_and_the_assertions_parse_and_reconcile() {
        let plan = parse_plan("PLAN:\n- C1 | expect: `cargo test` exits 0 with 3 new tests | how: cargo test parser\n- [R1] | expect: README documents --fast | how: read README.md\n- none | expect: x\n\nSomething after");
        assert_eq!(plan.len(), 2);
        assert_eq!((plan[0].id.as_str(), plan[0].how.as_str()), ("C1", "cargo test parser"));
        assert_eq!(plan[1].id, "R1");
        let report = "AUDIT: MET\nVerified: all\nASSERTIONS:\n- C1 | passed | ran cargo test, 3 passed\n- C9 | failed | the CLI crashes on empty input\n\nOmitted requirements:\n- the user asked for Windows support (steer at 14:02)\n";
        let rubric = vec![super::super::rubric::RubricItem { id: "R2".into(), criterion: "C2".into(), item: "docs mention the flag".into(), about: "README.md".into() }];
        let inputs = AuditInputs { plan: plan.clone(), rubric, challenge: true, ..Default::default() };
        let (gaps, assertions, omitted) = report_gaps(report, &inputs);
        assert_eq!(assertions.iter().map(|a| (a.id.as_str(), a.result)).collect::<Vec<_>>(), vec![("C1", AssertionResult::Passed), ("C9", AssertionResult::Failed), ("R1", AssertionResult::Untested), ("R2", AssertionResult::Untested)]);
        assert_eq!(omitted, vec!["the user asked for Windows support (steer at 14:02)".to_string()]);
        assert_eq!(gaps.len(), 4, "{gaps:?}");
        assert!(gaps.iter().any(|g| g.starts_with("auditor: R1 untested (README documents --fast)")), "{gaps:?}");
        assert!(gaps.iter().any(|g| g.starts_with("auditor: C9 failed")), "{gaps:?}");
        // Without a plan, a rubric or omissions, nothing is added.
        let (gaps, _, _) = report_gaps("AUDIT: MET\nVerified: all\nOmitted requirements: none", &AuditInputs { challenge: true, ..Default::default() });
        assert!(gaps.is_empty(), "{gaps:?}");
        // What follows "none" is not a requirement; what follows an item is.
        assert!(parse_omitted("Omitted requirements: none\n\nCitation check: 1 source cited; 0 of 0 quotes found.").is_empty());
        assert_eq!(parse_omitted("Omitted requirements:\n- Windows support\n- a changelog").len(), 2);
        assert_eq!(parse_omitted("Omitted requirements:\n- None of the docs mention the flag\n- a changelog").len(), 2);
        for clear in ["None.", "none found", "**None**", "N/A", "Nothing was omitted.", "No omitted requirements"] {
            assert!(parse_omitted(&format!("Omitted requirements: {clear}\nA closing remark.")).is_empty(), "{clear}");
        }
    }

    #[test]
    fn audit_models_prefer_one_other_than_the_sessions() {
        assert_eq!(choose_model(&[], "m", 0), None);
        let models = vec!["m".to_string(), "judge-a".to_string(), "judge-b".to_string()];
        assert_eq!(choose_model(&models, "m", 0).as_deref(), Some("judge-a"));
        assert_eq!(choose_model(&models, "m", 1).as_deref(), Some("judge-b"));
        assert_eq!(choose_model(&["m".to_string()], "m", 0).as_deref(), Some("m"));
    }

    #[test]
    fn the_prompt_names_consensus_requests_strength_and_the_assertion_format() {
        let mut m = Mission::new("Speed up the parser 2x");
        let mut c = Criterion::new("benchmark is 2x faster");
        c.id = "C1".into();
        c.status = "done".into();
        c.evidence = "bench shows 2.1x".into();
        m.criteria.push(c);
        m.ext.record("steer", "user", "keep the public API unchanged");
        let state = SessionState { mission: Some(m), ..Default::default() };
        let inputs = AuditInputs {
            plan: vec![Expectation { id: "C1".into(), expect: "bench median halves".into(), how: "make bench".into() }],
            proofs: vec![super::super::proof::ProofRecord { label: "C1".into(), command: "make bench".into(), head_passed: true, strength: super::super::proof::Strength::PassToPass, base_exit: Some(0), ..Default::default() }],
            challenge: true,
            calibration: "your last 3 estimates ran 2.0x long".into(),
            ..Default::default()
        };
        let text = prompt_sections(&state, &inputs);
        for needle in ["C1 \"benchmark is 2x faster\" is done (executor: bench shows 2.1x)", "steer: keep the public API unchanged", "Omitted requirements:", "pass-to-pass", "- C1 | expect: bench median halves | how: make bench", "ASSERTIONS:", "ran 2.0x long"] {
            assert!(text.contains(needle), "{needle} missing in {text}");
        }
        let plan = plan_prompt(&state, &[]);
        assert!(plan.contains("- C1 benchmark is 2x faster") && plan.contains("steer: keep the public API unchanged"), "{plan}");
        assert!(!plan.contains("2.1x"), "the planner never sees the executor's account");
    }

    #[test]
    fn a_claim_verdict_follows_the_pre_registered_expectation() {
        let e = Expectation { id: "K".into(), expect: "the lock file pins 1.2".into(), how: "read Cargo.lock".into() };
        let supported = parse_claim_verdict("CLAIM: SUPPORTED\nReason: Cargo.lock pins 1.2\nASSERTIONS:\n- K | passed | line 40", Some(&e), "judge");
        assert_eq!((supported.verdict, supported.model.as_str()), (ClaimVerdict::Supported, "judge"));
        assert_eq!(supported.reason, "Cargo.lock pins 1.2");
        // Said supported, but never checked the expectation: unverified.
        let unchecked = parse_claim_verdict("CLAIM: SUPPORTED\nReason: looks right", Some(&e), "judge");
        assert_eq!(unchecked.verdict, ClaimVerdict::Unverified);
        let failed = parse_claim_verdict("CLAIM: SUPPORTED\nASSERTIONS:\n- K | failed | pins 1.1", Some(&e), "judge");
        assert_eq!(failed.verdict, ClaimVerdict::Refuted);
        assert_eq!(parse_claim_verdict("CLAIM: REFUTED\nReason: no", None, "m").verdict, ClaimVerdict::Refuted);
        let prompt = claim_audit_prompt(&DisputedClaim { claim: "the lock file pins 1.2".into(), evidence: vec!["toolu_3".into()], context: "which version to ship".into() }, Some(&e));
        assert!(prompt.contains("Pre-registered expectation") && prompt.contains("CLAIM: SUPPORTED") && prompt.contains("Evidence:"), "{prompt}");
        // The cited evidence comes back for re-checking.
        let cited = parse_claim_verdict("CLAIM: REFUTED\nReason: it pins 1.1\nEvidence: Cargo.lock:40 \"version = \\\"1.1\\\"\"", None, "m");
        assert_eq!(cited.evidence, "Cargo.lock:40 \"version = \\\"1.1\\\"\"");
        assert_eq!(cited.reason, "it pins 1.1");
    }
}
