//! The two memory tools. `MemorySearch` only reads (safe in parallel and
//! for read-only agents); `Memory` writes the registers. Keeping all
//! register actions in one tool keeps the schema count low.

use super::episodes::{self, Event};
use super::registers::{self, list_of, Claim, ClaimOutcome, NewDecision, Proposal};
use super::search::{self, Corpus};
use super::{project_root, Trust};
use crate::provider::ToolDef;
use crate::tools::{ToolContext, ToolOutcome};
use serde_json::{json, Value};

pub fn tool_defs() -> Vec<ToolDef> {
    let mut defs = memory_defs();
    defs.push(super::history::tool_def());
    defs.push(super::codemap::tool_def());
    defs
}

fn memory_defs() -> Vec<ToolDef> {
    vec![
        ToolDef::new(
            "MemorySearch",
            "Search durable memory with BM25 ranking: notes, the episode log of past sessions (commands and results, edits, user messages, compactions), open questions, dead ends, decisions, claims (with every earlier value, marked superseded) and conflicts, and the research cache; scope history searches the full session logs. Returns ranked snippets with ids you can cite as evidence (ep:…, note:…, q3, d2, adr:0004, c1, h:…). Dates in the query (2026-11, since 2026-12-01, as of 2026-11-02) or since/until/as_of narrow it in time. Search before redoing work, retrying an approach, or researching again.",
            json!({
                "type": "object",
                "properties": {
                    "query": {"type": "string", "description": "Words to look for."},
                    "scope": {"type": "string", "enum": ["all", "notes", "episodes", "registers", "research", "history"], "description": "Limit the search (default all; history: the full session logs of this project)."},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 30, "description": "Maximum results (default 8)."},
                    "since": {"type": "string", "description": "Only entries from this date or time on (2026-12-01)."},
                    "until": {"type": "string", "description": "Only entries up to this date or time."},
                    "as_of": {"type": "string", "description": "What was true at this date or time: claims show the value then current."}
                },
                "required": ["query"]
            }),
        ),
        ToolDef::new(
            "Memory",
            "Record structured memory that outlives the session. Actions: question (open one with text, or update by id: state open|under_test|supported|refuted|dormant; supported/refuted need evidence ids), dead_end (tried, why, evidence), decide (a decision record: title, context, decision, consequences; supersedes=N replaces decision N), claim (key, value, sources; a different value from a subagent becomes a CONFLICT entry), resolve (id of a conflict, value, evidence), merge_inbox (merge subagent proposals; logged with what it wrote), unmerge (id of a logged merge, ep:…: puts its proposals back in the inbox and withdraws what it wrote), adopt_skill (name of a learned-skill proposal listed by merge_inbox), list. Subagents' writes go to the inbox as proposals; propose (text, sources) suggests a note.",
            json!({
                "type": "object",
                "properties": {
                    "action": {"type": "string", "enum": ["question", "dead_end", "decide", "claim", "resolve", "propose", "merge_inbox", "unmerge", "adopt_skill", "list"]},
                    "id": {"type": "string", "description": "Question or conflict id to update (q3, c1), or the merge to reverse (ep:…)."},
                    "text": {"type": "string", "description": "Question or proposal text."},
                    "state": {"type": "string", "enum": ["open", "under_test", "supported", "refuted", "dormant"]},
                    "evidence": {"type": "array", "items": {"type": "string"}, "description": "Evidence ids: ep:<event>, file:<path>, cmd:<command>#<exit>, a URL, or a register id."},
                    "tried": {"type": "string"},
                    "why": {"type": "string", "description": "Why it failed."},
                    "title": {"type": "string"},
                    "context": {"type": "string"},
                    "decision": {"type": "string"},
                    "consequences": {"type": "string"},
                    "supersedes": {"type": "integer", "minimum": 1},
                    "key": {"type": "string", "description": "Claim key, e.g. db.port."},
                    "name": {"type": "string", "description": "Learned-skill proposal to adopt."},
                    "value": {"type": "string"},
                    "sources": {"type": "array", "items": {"type": "string"}}
                },
                "required": ["action"]
            }),
        ),
    ]
}

fn s(input: &Value, key: &str) -> String {
    input.get(key).and_then(Value::as_str).unwrap_or("").trim().to_string()
}

pub fn memory_search(ctx: &ToolContext, input: &Value) -> ToolOutcome {
    let query = s(input, "query");
    if query.is_empty() {
        return ToolOutcome::err("MemorySearch needs a non-empty 'query'.");
    }
    let limit = input.get("limit").and_then(Value::as_u64).unwrap_or(8).clamp(1, 30) as usize;
    let scope = s(input, "scope");
    let kinds: Option<&[&str]> = match scope.as_str() {
        "notes" => Some(&["note", "decision"]),
        "episodes" => Some(&["episode"]),
        "registers" => Some(&["question", "dead_end", "decision", "claim", "conflict", "inbox"]),
        "research" => Some(&["research"]),
        "history" => Some(&["history"]),
        _ => None,
    };
    let mut corpus = Corpus::for_project(&ctx.cwd, &ctx.config_dir);
    if scope == "history" {
        corpus = corpus.with_history(&super::history::project_logs(&ctx.session_dir, &ctx.session_id));
    }
    let window = search::window_from(&s(input, "since"), &s(input, "until"), &s(input, "as_of"));
    ToolOutcome::ok(search::search_with(&corpus, &query, &search::Options { kinds, limit, window }))
}

fn who(ctx: &ToolContext) -> String {
    if ctx.depth == 0 {
        "main".to_string()
    } else {
        format!("subagent {}", ctx.session_id)
    }
}

fn log(ctx: &ToolContext, kind: &str, text: String, evidence: &[String], trust: Trust) {
    let mut event = Event::new(kind, text);
    event.derived_from = evidence.to_vec();
    event.trust = trust;
    episodes::append(ctx, event);
}

pub fn memory_tool(ctx: &ToolContext, input: &Value) -> ToolOutcome {
    let action = s(input, "action");
    let root = project_root(&ctx.cwd);
    let trust = ctx.state.memory.trust();
    let by = who(ctx);
    let evidence = list_of(input, "evidence");
    if ctx.depth > 0 {
        return match action.as_str() {
            "question" | "dead_end" | "decide" | "claim" | "propose" => {
                let proposal = Proposal { by, ts: chrono::Utc::now().to_rfc3339(), action: action.clone(), input: input.clone(), trust };
                match registers::propose(&root, &proposal) {
                    Ok(path) => ToolOutcome::ok(format!(
                        "Proposed to the main agent ({}); it merges inbox proposals into shared memory. Mention the finding in your report too.",
                        crate::tools::fs_tools::rel_display(&ctx.cwd, &path)
                    )),
                    Err(err) => ToolOutcome::err(format!("Could not save the proposal: {err:#}")),
                }
            }
            "list" => ToolOutcome::ok(list(&root)),
            _ => ToolOutcome::err(format!("Subagents cannot {action}; only the main agent merges and resolves shared memory. Report it instead.")),
        };
    }
    let result: anyhow::Result<String> = (|| match action.as_str() {
        "question" => {
            let id = s(input, "id");
            let state = s(input, "state");
            let q = registers::question(
                &root,
                Some(id.as_str()).filter(|i| !i.is_empty()),
                &s(input, "text"),
                Some(state.as_str()).filter(|v| !v.is_empty()),
                &evidence,
                "",
                &by,
                trust,
            )?;
            log(ctx, "question", format!("{} [{}] {}", q.id, q.state, q.text), &evidence, trust);
            Ok(format!("Question {} is {}: {}", q.id, q.state.replace('_', " "), q.text))
        }
        "dead_end" => {
            let d = registers::dead_end(&root, &s(input, "tried"), &s(input, "why"), &evidence, &by, trust)?;
            log(ctx, "dead_end", format!("{}: tried {}; failed because {}", d.id, d.tried, d.why), &evidence, trust);
            Ok(format!("Recorded dead end {}: {}", d.id, d.tried))
        }
        "decide" => {
            let supersedes = input.get("supersedes").and_then(Value::as_u64).map(|n| n as u32);
            let d = registers::decide(
                &root,
                NewDecision {
                    title: &s(input, "title"),
                    context: &s(input, "context"),
                    decision: &s(input, "decision"),
                    consequences: &s(input, "consequences"),
                    supersedes,
                    status: "accepted",
                    by: &by,
                    trust,
                },
            )?;
            let note = supersedes.map(|n| format!(" (supersedes {n:04})")).unwrap_or_default();
            log(ctx, "decision", format!("decision {:04}{note}: {}", d.number, d.title), &evidence, trust);
            Ok(format!("Recorded decision {:04}{note}: {} ({})", d.number, d.title, d.rel))
        }
        "claim" => {
            let claim = Claim { key: s(input, "key"), value: s(input, "value"), sources: list_of(input, "sources"), by: by.clone(), ts: String::new(), trust, ..Default::default() };
            let (key, value) = (claim.key.clone(), claim.value.clone());
            let outcome = registers::claim(&root, claim, false)?;
            let text = match &outcome {
                ClaimOutcome::Recorded => format!("Recorded claim {key}: {value}"),
                ClaimOutcome::Corroborated => format!("Claim {key}: {value} was already recorded; sources added"),
                ClaimOutcome::Superseded { previous } => format!("Claim {key} is now {value} (was {previous}; the old value stays in history)"),
                ClaimOutcome::Conflict { id, existing } => format!(
                    "CONFLICT {id} on {key}: \"{}\" ({}) vs \"{value}\". It stays open until resolved with evidence (Memory action=resolve id={id}).",
                    existing.value, existing.by
                ),
            };
            log(ctx, if matches!(outcome, ClaimOutcome::Conflict { .. }) { "conflict" } else { "claim" }, text.clone(), &list_of(input, "sources"), trust);
            Ok(text)
        }
        "resolve" => {
            let c = registers::resolve(&root, &s(input, "id"), &s(input, "value"), &evidence, &by)?;
            let text = format!("Resolved {} ({}) as {}", c.id, c.key, c.resolution.clone().unwrap_or_default());
            log(ctx, "conflict", text.clone(), &evidence, trust);
            Ok(text)
        }
        "merge_inbox" => Ok(merge(ctx)),
        "unmerge" => unmerge(ctx, &s(input, "id")),
        "adopt_skill" => {
            let path = super::skills::adopt(&ctx.cwd, &s(input, "name"), false)?;
            Ok(format!("Adopted: {} · it loads from the next session", crate::tools::fs_tools::rel_display(&ctx.cwd, &path)))
        }
        "list" => Ok(list(&root)),
        "propose" => Err(anyhow::anyhow!(
            "The main agent writes notes directly: Write or Edit a note under .meccha/memory/ (Meccha stamps its frontmatter)."
        )),
        "" => Err(anyhow::anyhow!("Memory needs an 'action'.")),
        other => Err(anyhow::anyhow!("Unknown Memory action '{other}'.")),
    })();
    match result {
        Ok(text) => ToolOutcome::ok(text),
        Err(err) => ToolOutcome::err(format!("{err:#}")),
    }
}

/// Merge the inbox and log what happened. Shared with `/memory inbox` and
/// consolidation.
pub fn merge(ctx: &ToolContext) -> String {
    let root = project_root(&ctx.cwd);
    let report = registers::merge_inbox(&root);
    for line in &report.conflicts {
        log(ctx, "conflict", line.clone(), &[], Trust::Trusted);
    }
    let id = log_merge(ctx, &report, registers::MERGE_RULE);
    let mut text = format_merge(&report);
    if let Some(id) = id {
        text.push_str(&format!("\nLogged as ep:{id}; Memory action=unmerge id=ep:{id} reverses it."));
    }
    let skills = super::skills::pending_lines(&ctx.cwd);
    if !skills.is_empty() {
        if text.starts_with("The inbox is empty") {
            text = String::from("No memory proposals to merge.");
        }
        text.push_str(&format!("\n\nLearned-skill proposals (Memory action=adopt_skill name=…, or /memory adopt <name>):\n{}", skills.join("\n")));
    }
    text
}

/// Record a merge in the episode log with its inputs, outputs and the rule
/// that decided it, so it can be audited and reversed. `None` when nothing
/// merged.
pub fn log_merge(ctx: &ToolContext, report: &registers::MergeReport, rule: &str) -> Option<String> {
    if report.merged == 0 {
        return None;
    }
    let mut event = Event::new("merge", format!("merged {} inbox proposals: {}", report.merged, report.lines.join("; ")));
    event.data = json!({"inputs": report.inputs, "outputs": report.outputs, "rule": rule});
    episodes::append(ctx, event)
}

/// Reverse a merge logged as `id` (`ep:<id>`).
fn unmerge(ctx: &ToolContext, id: &str) -> anyhow::Result<String> {
    let root = project_root(&ctx.cwd);
    let id = id.trim().trim_start_matches("ep:");
    let Some(event) = episodes::read_all(&root).into_iter().find(|e| e.id == id && e.kind == "merge") else {
        anyhow::bail!("no merge logged as ep:{id}; MemorySearch \"merged\" (scope episodes) lists them");
    };
    let inputs: Vec<String> = event.data.get("inputs").and_then(Value::as_array).map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect()).unwrap_or_default();
    let outputs: Vec<Value> = event.data.get("outputs").and_then(Value::as_array).cloned().unwrap_or_default();
    let lines = registers::unmerge(&root, &inputs, &outputs, &who(ctx))?;
    let mut done = Event::new("unmerge", format!("reversed ep:{id}: {}", lines.join("; ")));
    done.derived_from = vec![format!("ep:{id}")];
    episodes::append(ctx, done);
    Ok(format!("Reversed ep:{id}:\n- {}", lines.join("\n- ")))
}

pub fn format_merge(report: &registers::MergeReport) -> String {
    if report.merged == 0 && report.failed.is_empty() {
        return "The inbox is empty.".to_string();
    }
    let mut out = format!("Merged {} proposals.", report.merged);
    for line in &report.lines {
        out.push_str(&format!("\n- {line}"));
    }
    for line in &report.failed {
        out.push_str(&format!("\n- not merged: {line}"));
    }
    if !report.conflicts.is_empty() {
        out.push_str("\nConflicts stay open until settled with evidence (Memory action=resolve).");
    }
    out
}

/// Every register, open items first. Used by `Memory list` and `/memory open`.
pub fn list(root: &std::path::Path) -> String {
    let mut out: Vec<String> = Vec::new();
    let questions = registers::questions(root);
    let (open, settled): (Vec<_>, Vec<_>) = questions.iter().partition(|q| q.is_open());
    if !open.is_empty() {
        out.push("Open questions:".to_string());
        out.extend(open.iter().map(|q| format!("- {} [{}] {}", q.id, q.state.replace('_', " "), q.text)));
    }
    if !settled.is_empty() {
        out.push("Settled questions:".to_string());
        out.extend(settled.iter().map(|q| format!("- {} [{}] {} · evidence {}", q.id, q.state, q.text, q.evidence.join(", "))));
    }
    let conflicts: Vec<_> = registers::conflicts(root).into_iter().filter(|c| c.state == "open").collect();
    if !conflicts.is_empty() {
        out.push("Open conflicts:".to_string());
        for c in conflicts {
            let sides: Vec<String> = c.sides.iter().map(|s| format!("\"{}\" ({})", s.value, s.by)).collect();
            out.push(format!("- CONFLICT {} {}: {}", c.id, c.key, sides.join(" vs ")));
        }
    }
    let dead = registers::dead_ends(root);
    if !dead.is_empty() {
        out.push("Dead ends:".to_string());
        out.extend(dead.iter().rev().take(20).map(|d| format!("- {} tried {} · failed because {}", d.id, d.tried, d.why)));
    }
    let decisions = registers::decisions(root);
    if !decisions.is_empty() {
        out.push("Decisions:".to_string());
        out.extend(decisions.iter().map(|d| format!("- {:04} {} [{}]", d.number, d.title, d.status)));
    }
    let claims = registers::claims(root);
    if !claims.is_empty() {
        out.push(format!("Claims: {} keys (MemorySearch claim:<key>)", claims.len()));
    }
    let inbox = registers::pending(root).len();
    if inbox > 0 {
        out.push(format!("Inbox: {inbox} proposals to merge (Memory action=merge_inbox)"));
    }
    if out.is_empty() {
        "No questions, dead ends, decisions or claims recorded yet.".to_string()
    } else {
        out.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::execute_tool;

    #[tokio::test]
    async fn subagent_memory_writes_become_inbox_proposals_the_root_merges() {
        let dir = tempfile::tempdir().unwrap();
        let mut sub = crate::tools::tests::test_context(dir.path());
        sub.depth = 1;
        sub.session_id = "sub-7".into();
        let out = execute_tool(&sub, "Memory", &json!({"action": "claim", "key": "ci.os", "value": "debian"})).await;
        assert!(!out.is_error && out.output.contains("Proposed"), "{}", out.output);
        let refused = execute_tool(&sub, "Memory", &json!({"action": "merge_inbox"})).await;
        assert!(refused.is_error);
        let root_ctx = crate::tools::tests::test_context(dir.path());
        let own = execute_tool(&root_ctx, "Memory", &json!({"action": "claim", "key": "ci.os", "value": "ubuntu"})).await;
        assert!(own.output.contains("Recorded claim"), "{}", own.output);
        let merged = execute_tool(&root_ctx, "Memory", &json!({"action": "merge_inbox"})).await;
        assert!(merged.output.contains("CONFLICT c1 (ci.os)"), "{}", merged.output);
        let listed = execute_tool(&root_ctx, "Memory", &json!({"action": "list"})).await;
        assert!(listed.output.contains("Open conflicts:"), "{}", listed.output);
        let found = execute_tool(&root_ctx, "MemorySearch", &json!({"query": "ci.os debian"})).await;
        assert!(found.output.contains("[c1] conflict"), "{}", found.output);
    }

    #[tokio::test]
    async fn register_actions_log_episodes_and_web_taint_marks_untrusted() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = crate::tools::tests::test_context(dir.path());
        let q = execute_tool(&ctx, "Memory", &json!({"action": "question", "text": "Does LTO help startup?"})).await;
        assert!(q.output.contains("Question q1 is open"), "{}", q.output);
        let bad = execute_tool(&ctx, "Memory", &json!({"action": "question", "id": "q1", "state": "supported"})).await;
        assert!(bad.is_error && bad.output.contains("needs evidence"));
        ctx.state.memory.taint();
        let d = execute_tool(&ctx, "Memory", &json!({"action": "dead_end", "tried": "mold linker", "why": "not installed in CI"})).await;
        assert!(!d.is_error, "{}", d.output);
        assert_eq!(registers::dead_ends(&project_root(dir.path()))[0].trust, Trust::Untrusted);
        let events = episodes::read_all(&project_root(dir.path()));
        assert!(events.iter().any(|e| e.kind == "question"));
        assert!(events.iter().any(|e| e.kind == "dead_end" && e.trust == Trust::Untrusted));
    }
}
