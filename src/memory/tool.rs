//! The two memory tools. `MemorySearch` only reads (safe in parallel and
//! for read-only agents); `Memory` writes the registers. Keeping all
//! register actions in one tool keeps the schema count low.

use super::episodes::{self, Event};
use super::registers::{self, list_of, Claim, ClaimOutcome, NewDecision, Proposal};
use super::search::{self, Corpus, Doc};
use super::works::{self, who};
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
    let mut defs = vec![
        ToolDef::new(
            "MemorySearch",
            "Search durable memory with BM25 ranking: this mission's facts, your notes and what failed (F12, N3, W2; also those not shown to you), notes, the episode log of past sessions (commands and results, edits, user messages, compactions), open questions, dead ends, decisions, claims (old values too) and conflicts, and the research cache; scope history: the session logs. Returns ranked snippets with ids you can cite as evidence (ep:…, note:…, q3, d2, adr:0004, c1, h:…). Dates in the query (since 2026-12-01, as of 2026-11) filter by time. Search before redoing work, retrying an approach, or researching again.",
            json!({
                "type": "object",
                "properties": {
                    "query": {"type": "string", "description": "Words to look for."},
                    "scope": {"type": "string", "enum": ["all", "notes", "episodes", "registers", "research", "history"], "description": "Limit the search (default all)."},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 30, "description": "Maximum results (default 8)."}
                },
                "required": ["query"]
            }),
        ),
        ToolDef::new(
            "Memory",
            "Record structured memory that outlives the session. Actions: question (open one with text, or update by id: state open|under_test|supported|refuted|dormant; supported/refuted need evidence ids), dead_end (tried, why, evidence), decide (a decision record: title, context, decision, consequences; supersedes=N replaces decision N), claim (key, value, sources; what the user asks you to remember or tells you about themselves or their work, also in passing (\"I always want metric units\"), is a claim with from_user, and is at hand in every later session: about=person when it is about them, their taste, way of working or computer and so holds in every folder; what holds only for now or for a while, a maybe and what somebody else wrote are none; a different value from a subagent becomes a CONFLICT entry), forget (key), resolve (id of a conflict, value, evidence), merge_inbox (what subagents proposed: without ids it lists them; ids takes those, leave with why turns those down), unmerge (id=ep:…), adopt_skill (name), list. Subagents write into the open brain like you; their other writes go to the inbox as proposals; propose (text, sources) suggests a note.",
            json!({
                "type": "object",
                "properties": {
                    "action": {"type": "string", "enum": ["brain", "question", "dead_end", "decide", "claim", "forget", "resolve", "propose", "merge_inbox", "unmerge", "adopt_skill", "list"]},
                    "id": {"type": "string", "description": "Entry, question or conflict id (E3, q3, c1)."},
                    "text": {"type": "string", "description": "Question or proposal text."},
                    "state": {"type": "string", "enum": ["open", "under_test", "supported", "refuted", "dormant"]},
                    "evidence": {"type": "array", "items": {"type": "string"}, "description": "Evidence ids: ep:<event>, file:<path>, cmd:<command>#<exit>, a URL, or a register id."},
                    "tried": {"type": "string"},
                    "why": {"type": "string", "description": "Why it failed, or why proposals are turned down."},
                    "ids": {"type": "array", "items": {"type": "string"}, "description": "merge_inbox: proposals to keep."},
                    "leave": {"type": "array", "items": {"type": "string"}, "description": "merge_inbox: proposals to turn down."},
                    "title": {"type": "string"},
                    "context": {"type": "string"},
                    "decision": {"type": "string"},
                    "consequences": {"type": "string"},
                    "supersedes": {"type": "integer", "minimum": 1},
                    "key": {"type": "string", "description": "Claim key, e.g. db.port."},
                    "name": {"type": "string", "description": "A brain's or a skill's name."},
                    "value": {"type": "string"},
                    "sources": {"type": "array", "items": {"type": "string"}},
                    "from_user": {"type": "boolean", "description": "The user said this claim."},
                    "about": {"type": "string", "enum": ["person", "folder"], "description": "claim: person holds in every folder; folder (default) only here."}
                },
                "required": ["action"]
            }),
        ),
    ];
    // The brain has fields of its own.
    if let Some(memory) = defs.last_mut() {
        memory.description.push_str(crate::brain::tool::describe());
        if let Some(fields) = memory.input_schema["properties"].as_object_mut() {
            fields.extend(crate::brain::tool::fields());
        }
    }
    defs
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
        "notes" => Some(&["note", "decision", "fieldnote", "fact", "note_to_self", "did_not_work", "brain"]),
        "episodes" => Some(&["episode"]),
        "registers" => Some(&["question", "dead_end", "decision", "claim", "conflict", "inbox", "brain"]),
        "research" => Some(&["research"]),
        "history" => Some(&["history"]),
        _ => None,
    };
    let mut corpus = Corpus::for_project(&ctx.cwd, &ctx.config_dir);
    let window = search::window_from(&s(input, "since"), &s(input, "until"), &s(input, "as_of"));
    // Who judges alone finds what the person said, and nothing that anybody
    // concluded.
    if ctx.judges_alone() {
        let told = persons_claims(ctx);
        let theirs = |doc: &Doc| doc.kind == "episode" && ["user ", "steer "].iter().any(|by| doc.text.starts_with(by)) || doc.kind == "claim" && told.contains(&format!("{} {}", doc.id, doc.ts));
        let found = search::search_where(&corpus, &query, &search::Options { kinds: Some(&["episode", "claim"]), limit, window }, &theirs, &|_| None);
        return ToolOutcome::ok(format!("You judge this for yourself: only what the person said is looked through, not what others came to.\n{found}"));
    }
    if scope == "history" {
        corpus = corpus.with_history(&super::history::project_logs(&ctx.session_dir, &ctx.session_id));
    }
    {
        let mission = ctx.state.mission.lock().unwrap();
        let facts = mission.as_ref().map(|m| m.facts.as_slice()).unwrap_or_default();
        corpus.mission = crate::in_view::documents(facts, &crate::in_view::Kept::load(&ctx.session_dir));
        corpus.mission.extend(crate::brain::tool::documents(ctx, facts));
    }
    // What this very work put down is said to be that, with what is behind
    // it: heard again it is no second voice.
    let work = works::of(ctx);
    ToolOutcome::ok(search::search_where(&corpus, &query, &search::Options { kinds, limit, window }, &|_| true, &|doc| work.mark(doc)))
}

/// The claims that are the person's own word, by the id the search has for
/// them and their time: what others recorded since has the same id.
fn persons_claims(ctx: &ToolContext) -> std::collections::HashSet<String> {
    let of = |root: &std::path::Path, prefix: &str| registers::told(root).into_iter().map(|(claim, _)| format!("{prefix}claim:{} {}", claim.key, claim.ts)).collect::<Vec<_>>();
    let mut ids = of(&super::own::written(&ctx.cwd)[0], "");
    ids.extend(of(&super::global_root(&ctx.config_dir), "global:"));
    ids.into_iter().collect()
}

fn log(ctx: &ToolContext, kind: &str, text: String, evidence: &[String], trust: Trust) {
    works::put(ctx, kind, text, evidence, trust, Value::Null);
}

/// The words that a call would put down.
fn words_in(input: &Value) -> Vec<&str> {
    const WORDS: [&str; 9] = ["text", "value", "why", "tried", "title", "context", "decision", "consequences", "goal"];
    let mut out: Vec<&str> = Vec::new();
    for (field, value) in input.as_object().into_iter().flatten() {
        match value {
            Value::String(text) if WORDS.contains(&field.as_str()) => out.push(text),
            Value::Array(items) if matches!(field.as_str(), "entries" | "links") => {
                for item in items {
                    match item.as_str() {
                        Some(text) => out.push(text),
                        None => out.extend(words_in(item)),
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// The codes and passwords that a call would put down.
fn codes_in(input: &Value) -> Vec<String> {
    let mut out: Vec<String> = words_in(input).into_iter().flat_map(super::codes::said_in).collect();
    // The key says what the value is: `door.code`, `4417`.
    let key = s(input, "key").replace(['.', '_', '-', '/'], " ");
    if !key.is_empty() {
        out.extend(super::codes::said_in(&format!("{key}: {}", s(input, "value"))));
    }
    out
}

pub fn memory_tool(ctx: &ToolContext, input: &Value) -> ToolOutcome {
    let action = s(input, "action");
    // What was only said in passing is not for every later chat. Asked once
    // for each, and answered by a call of a later step; the agent decides.
    if ctx.state.memory.must_ask(&ctx.session_id, &ctx.call, codes_in(input), &words_in(input)) {
        return ToolOutcome::err("Nothing was put down yet: there is a code or a password in it. Did the person want it remembered, or does later work need it? Then make the same call again and it is put down. If it was only said in passing, leave it out: it stays in this chat.");
    }
    if action == "brain" {
        return crate::brain::tool::run(ctx, input);
    }
    let root = project_root(&ctx.cwd);
    let trust = ctx.state.memory.trust();
    let by = who(ctx);
    let evidence = list_of(input, "evidence");
    let blind = ctx.judges_alone();
    // While a brain is open, what is asked and what failed are entries of it,
    // a helper's too.
    if matches!(action.as_str(), "question" | "dead_end") && !blind && (ctx.depth == 0 || ctx.state.brain.path().is_some()) {
        if let Some(done) = crate::brain::tool::register(ctx, &action, input) {
            return done.map(ToolOutcome::ok).unwrap_or_else(|err| ToolOutcome::err(format!("{err:#}")));
        }
    }
    if ctx.depth > 0 {
        return match action.as_str() {
            "question" | "dead_end" | "decide" | "claim" | "propose" => {
                let proposal = Proposal { by, ts: chrono::Utc::now().to_rfc3339(), action: action.clone(), input: input.clone(), trust };
                match registers::propose(&root, &proposal) {
                    Ok(path) => ToolOutcome::ok(format!(
                        "Proposed to the main agent ({}); it decides what is kept in shared memory. Mention the finding in your report too.",
                        crate::tools::fs_tools::rel_display(&ctx.cwd, &path)
                    )),
                    Err(err) => ToolOutcome::err(format!("Could not save the proposal: {err:#}")),
                }
            }
            "list" if blind => ToolOutcome::ok("You judge this for yourself: what others put down is not shown to you."),
            "list" => ToolOutcome::ok(list(&root)),
            _ => ToolOutcome::err(format!("Subagents cannot {action}; only the main agent decides about and resolves shared memory. Report it instead.")),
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
            // One that was there before is not this work's.
            let what = if id.is_empty() { json!({"kind": "question", "id": q.id}) } else { Value::Null };
            works::put(ctx, "question", format!("{} [{}] {}", q.id, q.state, q.text), &evidence, trust, what);
            Ok(format!("Question {} is {}: {}", q.id, q.state.replace('_', " "), q.text))
        }
        "dead_end" => {
            let d = registers::dead_end(&root, &s(input, "tried"), &s(input, "why"), &evidence, &by, trust)?;
            works::put(ctx, "dead_end", format!("{}: tried {}; failed because {}", d.id, d.tried, d.why), &evidence, trust, json!({"kind": "dead_end", "id": d.id}));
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
                    door: "",
                    blast_radius: "",
                    rejected: &[],
                },
            )?;
            let note = supersedes.map(|n| format!(" (supersedes {n:04})")).unwrap_or_default();
            works::put(ctx, "decision", format!("decision {:04}{note}: {}", d.number, d.title), &evidence, trust, json!({"kind": "decision", "number": d.number}));
            crate::brain::tool::decided(ctx, d.number, &d.title, supersedes, trust);
            Ok(format!("Recorded decision {:04}{note}: {} ({})", d.number, d.title, d.rel))
        }
        "claim" => {
            let mut claim = Claim { key: s(input, "key"), value: s(input, "value"), sources: list_of(input, "sources"), by: by.clone(), ts: String::new(), trust, ..Default::default() };
            let (key, value) = (claim.key.clone(), claim.value.clone());
            // Their own words speak for themselves. The model's word that
            // the user said it counts while nothing else could have.
            // A code in a sentence beside it was not asked about.
            let whole = !codes_in(input).is_empty();
            claim.said = persons_words(&ctx.state.security.user_text(), &value).map(|said| if whole { said } else { super::codes::for_another_chat(&said).into_owned() });
            let marked = input.get("from_user").and_then(Value::as_bool).unwrap_or(false);
            claim.from_user = claim.said.is_some() || marked && trust == Trust::Trusted;
            // What the person said is theirs, not for a store a team commits;
            // what they said about themselves holds in every folder.
            let own = super::own::written(&ctx.cwd)[0].clone();
            let global = super::global_root(&ctx.config_dir);
            let everywhere = claim.from_user && s(input, "about") == "person";
            let into = if everywhere { &global } else if claim.from_user { &own } else { &root };
            let outcome = registers::claim(into, claim, false)?;
            if everywhere {
                // An older word of theirs kept for this folder alone would
                // stand beside the new one.
                registers::forget(&own, &key, &by)?;
            }
            let mut text = match &outcome {
                ClaimOutcome::Recorded => format!("Recorded claim {key}: {value}"),
                ClaimOutcome::Corroborated => format!("Claim {key}: {value} was already recorded; the new source is added"),
                ClaimOutcome::Repeated => format!("{key} is already kept as {value}; nothing was added, for no new observation was named"),
                ClaimOutcome::Superseded { previous } => format!("Claim {key} is now {value} (was {previous}; the old value stays in history)"),
                ClaimOutcome::Conflict { id, existing } => format!(
                    "CONFLICT {id} on {key}: \"{}\" ({}) vs \"{value}\". It stays open until resolved with evidence (Memory action=resolve id={id}).",
                    existing.value, existing.by
                ),
            };
            if everywhere {
                text.push_str(" · in every folder");
            }
            // What the person said is theirs, whoever wrote it down.
            let what = match &outcome {
                ClaimOutcome::Recorded | ClaimOutcome::Superseded { .. } => registers::claims(into).get(&key).filter(|c| !c.from_user).map(|c| json!({"kind": "claim", "key": key, "ts": c.ts})),
                ClaimOutcome::Conflict { id, .. } => Some(json!({"kind": "conflict", "id": id})),
                ClaimOutcome::Corroborated | ClaimOutcome::Repeated => None,
            };
            if outcome != ClaimOutcome::Repeated {
                let kind = if matches!(outcome, ClaimOutcome::Conflict { .. }) { "conflict" } else { "claim" };
                works::put(ctx, kind, text.clone(), &list_of(input, "sources"), trust, what.unwrap_or_default());
            }
            Ok(text)
        }
        "forget" => {
            let key = s(input, "key");
            let mut gone = registers::forget(&super::global_root(&ctx.config_dir), &key, &by)?;
            for (root, _) in super::roots(&ctx.cwd) {
                gone |= registers::forget(&root, &key, &by)?;
            }
            anyhow::ensure!(gone, "nothing is recorded under the key '{key}'; MemorySearch finds the key");
            log(ctx, "claim", format!("Forgot {key}"), &[], trust);
            Ok(format!("Forgot {key}; it no longer loads"))
        }
        "resolve" => {
            let c = registers::resolve(&root, &s(input, "id"), &s(input, "value"), &evidence, &by)?;
            let text = format!("Resolved {} ({}) as {}", c.id, c.key, c.resolution.clone().unwrap_or_default());
            log(ctx, "conflict", text.clone(), &evidence, trust);
            Ok(text)
        }
        "merge_inbox" => decide(ctx, &list_of(input, "ids"), &list_of(input, "leave"), &s(input, "why")),
        "unmerge" => unmerge(ctx, &s(input, "id")),
        "adopt_skill" => {
            let path = super::skills::adopt(&ctx.cwd, &s(input, "name"), false)?;
            crate::abilities::take_up(&ctx.runtime, &path);
            Ok(format!("Adopted: {} · it is in use from now on", crate::tools::fs_tools::rel_display(&ctx.cwd, &path)))
        }
        "list" => Ok(list(&root)),
        "propose" => Err(anyhow::anyhow!(
            "The main agent writes notes directly: Write or Edit a note under {} (Meccha stamps its frontmatter).", root.display()
        )),
        "" => Err(anyhow::anyhow!("Memory needs an 'action'.")),
        other => Err(anyhow::anyhow!("Unknown Memory action '{other}'.")),
    })();
    match result {
        Ok(text) => ToolOutcome::ok(text),
        Err(err) => ToolOutcome::err(format!("{err:#}")),
    }
}

/// The sentences of the person's that `value` was taken from: together they
/// hold most of its words. `None` when it is not in what they said.
fn persons_words(theirs: &str, value: &str) -> Option<String> {
    let words = |text: &str| -> std::collections::HashSet<String> { search::tokenize(text).into_iter().map(|w| search::stem(&w).unwrap_or(w)).collect() };
    let wanted = words(value);
    let mut missing = wanted.clone();
    let mut sentences: Vec<(usize, &str, std::collections::HashSet<String>)> = theirs
        .split_inclusive(['\n', '。', '！', '？'])
        .flat_map(|line| line.split_inclusive(". "))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .enumerate()
        .map(|(at, s)| (at, s, words(s)))
        .collect();
    let mut picked: Vec<(usize, &str)> = Vec::new();
    while picked.len() < 3 {
        // The later one of two as close: it is what they say now.
        let Some(best) = (0..sentences.len()).max_by_key(|i| (sentences[*i].2.intersection(&missing).count(), sentences[*i].0)) else { break };
        let (at, sentence, has) = sentences.swap_remove(best);
        // One word more, "to" or "the", does not make a sentence part of it.
        let gained = has.intersection(&missing).count();
        if gained == 0 || !picked.is_empty() && gained * 4 < wanted.len() {
            break;
        }
        missing.retain(|w| !has.contains(w));
        picked.push((at, sentence));
    }
    // A figure they never gave is not theirs.
    if wanted.is_empty() || missing.len() * 2 > wanted.len() || missing.iter().any(|w| w.contains(|c: char| c.is_ascii_digit())) {
        return None;
    }
    picked.sort();
    Some(crate::tools::truncate_text(&picked.iter().map(|(_, s)| *s).collect::<Vec<_>>().join(" "), 400))
}

/// The agent decides about the inbox: it sees what waits, takes what it
/// names and turns down what it names. The rest goes on waiting.
fn decide(ctx: &ToolContext, take: &[String], leave: &[String], why: &str) -> anyhow::Result<String> {
    let root = project_root(&ctx.cwd);
    let waiting = registers::pending(&root);
    let file = |id: &String| waiting.iter().find(|(path, _)| registers::proposal_id(path) == id.trim()).ok_or_else(|| anyhow::anyhow!("no proposal {id} waits; nothing was changed. merge_inbox without ids lists them"));
    let taken = take.iter().map(file).collect::<anyhow::Result<Vec<_>>>()?;
    let left = leave.iter().map(file).collect::<anyhow::Result<Vec<_>>>()?;
    if take.iter().any(|id| leave.contains(id)) {
        anyhow::bail!("a proposal is both in ids and in leave; nothing was changed");
    }
    if !left.is_empty() && why.is_empty() {
        anyhow::bail!("say in why what speaks against them; nothing was changed");
    }
    let mut said: Vec<String> = Vec::new();
    if !taken.is_empty() {
        said.push(accept(ctx, &|path| taken.iter().any(|(chosen, _)| chosen == path)));
    }
    for (path, proposal) in &left {
        registers::leave(&root, path)?;
        let text = format!("turned down, from {}: {} · because {why}", proposal.by, registers::proposed(proposal));
        log(ctx, "proposal_left", text.clone(), &[], proposal.trust);
        said.push(format!("{}{}", text[..1].to_uppercase(), &text[1..]));
    }
    let rest = registers::waiting(&root);
    if !rest.is_empty() {
        let how = "keep one only when its evidence holds or you checked it: ids=[…] takes them, leave=[…] with why turns them down";
        said.push(if said.is_empty() { format!("Proposed for project memory, {how}:\n- {}", rest.join("\n- ")) } else { format!("{} more wait.", rest.len()) });
    }
    let skills = super::skills::pending_lines(&ctx.cwd);
    if !skills.is_empty() {
        said.push(format!("Learned-skill proposals (Memory action=adopt_skill name=…, or /memory adopt <name>):\n{}", skills.join("\n")));
    }
    Ok(if said.is_empty() { "The inbox is empty.".to_string() } else { said.join("\n\n") })
}

/// Merge the proposals whose files are `chosen`.
pub fn accept(ctx: &ToolContext, chosen: &dyn Fn(&std::path::Path) -> bool) -> String {
    let root = project_root(&ctx.cwd);
    let mut report = registers::MergeReport::default();
    for (path, proposal) in registers::pending(&root).into_iter().filter(|(path, p)| chosen(path) && crate::brain::tool::takes(ctx, p)) {
        match crate::brain::tool::accept(ctx, &proposal).and_then(|done| Ok((done, registers::taken(&root, &path)?))) {
            Ok(((line, output), input)) => {
                report.merged += 1;
                report.lines.push(line);
                report.inputs.push(input);
                report.outputs.push(output);
            }
            Err(err) => report.failed.push(format!("{}: {err:#}", registers::proposal_id(&path))),
        }
    }
    let rest = registers::merge_chosen(&root, &|path| chosen(path) && !report.failed.iter().any(|f| f.starts_with(&registers::proposal_id(path))));
    report.merged += rest.merged;
    report.lines.extend(rest.lines);
    report.conflicts.extend(rest.conflicts);
    report.failed.extend(rest.failed);
    report.inputs.extend(rest.inputs);
    report.outputs.extend(rest.outputs);
    for line in &report.conflicts {
        log(ctx, "conflict", line.clone(), &[], Trust::Trusted);
    }
    let id = log_merge(ctx, &report, registers::MERGE_RULE);
    let mut text = format_merge(&report);
    if let Some(id) = id {
        text.push_str(&format!("\nLogged as ep:{id}; Memory action=unmerge id=ep:{id} reverses it."));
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
    let mut lines = registers::unmerge(&root, &inputs, &outputs, &who(ctx))?;
    for output in outputs.iter().filter(|o| o["kind"] == "brain") {
        lines.push(crate::brain::tool::withdraw(ctx, output, &who(ctx))?);
    }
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
    if let Some(note) = registers::waiting_note(root) {
        out.push(format!("Inbox: {note}"));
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

    #[test]
    fn a_code_or_a_password_is_asked_about_once_before_it_is_put_down() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = crate::tools::tests::test_context(dir.path());
        // The folder's store, and that for the person's own words.
        let stores = [project_root(&ctx.cwd), super::super::own::written(&ctx.cwd)[0].clone()];
        let empty = || stores.iter().all(|s| registers::claims(s).is_empty() && registers::questions(s).is_empty());
        let call = |input: Value| memory_tool(&ctx, &input);
        for (n, input) in [
            json!({"action": "claim", "key": "door", "value": "The user's door code is 4417.", "from_user": true}),
            // Only the key says what it is.
            json!({"action": "claim", "key": "alarm.code", "value": "5528"}),
            json!({"action": "question", "text": "The password for the pump is horse battery. Does it still hold?"}),
            json!({"action": "brain", "name": "Doors", "goal": "All the doors", "entries": [{"text": "The code for the cellar is 6639", "kind": "result"}]}),
        ]
        .into_iter()
        .enumerate()
        {
            let first = call(input.clone());
            assert!(first.is_error && first.output.starts_with("Nothing was put down yet"), "{n}: {}", first.output);
            assert!(empty() && ctx.state.brain.path().is_none(), "{n}");
            // The same call again is the answer.
            let second = call(input.clone());
            assert!(!second.is_error, "{n}: {}", second.output);
            assert!(!empty() || ctx.state.brain.path().is_some(), "{n}");
            for (store, file) in stores.iter().flat_map(|s| [(s, registers::CLAIMS), (s, registers::QUESTIONS)]) {
                let _ = std::fs::remove_file(store.join(file));
            }
        }
        // Not a second time for the same one, in whatever words.
        assert!(!call(json!({"action": "claim", "key": "cellar", "value": "The cellar code is 6639"})).is_error);
        // Numbers that are no secret go straight in.
        for value in ["The zip code is 10115", "The exit code is 137", "The door is 4417 millimetres wide"] {
            assert!(!call(json!({"action": "claim", "key": "size", "value": value})).is_error, "{value}");
        }
    }

    /// Only who has read the question can answer it.
    #[test]
    fn a_second_call_of_the_same_step_is_no_answer_about_a_code() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = crate::tools::tests::test_context(dir.path());
        let call = |ctx: &ToolContext, id: &str| {
            let ctx = ToolContext { call: id.to_string(), ..ctx.clone() };
            memory_tool(&ctx, &json!({"action": "claim", "key": format!("door.{id}"), "value": "The door code is 4417"})).is_error
        };
        let results = |ids: &[&str]| {
            let of = |id: &&str| crate::provider::Block::ToolResult { tool_use_id: id.to_string(), content: "x".into(), is_error: true };
            vec![crate::provider::Message::user_blocks(ids.iter().map(of).collect())]
        };
        let read = |ctx: &ToolContext, ids: &[&str]| ctx.state.memory.has_read(&ctx.session_id, &results(ids));
        // Two calls of one step: both are asked, also one that has the code in
        // words which do not say what it is.
        assert!(call(&ctx, "a") && call(&ctx, "b"));
        let other = |id: &str| memory_tool(&ToolContext { call: id.to_string(), ..ctx.clone() }, &json!({"action": "claim", "key": "shop.evening", "value": "In the evening they type 4417 and go in"})).is_error;
        assert!(other("b2"));
        // The reply broke off and is asked for again without the question.
        read(&ctx, &["earlier"]);
        assert!(call(&ctx, "c"));
        // It has read it, and brings it again.
        read(&ctx, &["earlier", "c"]);
        assert!(!call(&ctx, "d") && !call(&ctx, "e") && !other("e2"));
        // A helper of the same work was asked nothing yet, and the answer of
        // one is not that of another.
        let helper = ToolContext { session_id: format!("{}-sub-1", ctx.session_id), ..ctx.clone() };
        assert!(call(&helper, "f"));
        read(&ctx, &["f"]);
        assert!(call(&helper, "g"));
        read(&helper, &["g"]);
        assert!(!call(&helper, "h"));
    }

    #[test]
    fn a_code_said_beside_what_is_remembered_does_not_come_along() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = crate::tools::tests::test_context(dir.path());
        ctx.state.security.note_user("The door of the shop has the code 4417 and opens at nine.");
        assert!(!memory_tool(&ctx, &json!({"action": "claim", "key": "shop.hours", "value": "the door of the shop opens at nine"})).is_error);
        let limits = crate::memory::MemorySettings::default().limits();
        let view = super::super::view::render(&super::super::own::written(&ctx.cwd)[0], super::super::Scope::Project, &limits, chrono::Utc::now()).unwrap_or_default();
        assert!(!view.contains("4417"), "{view}");
    }

    #[tokio::test]
    async fn what_the_person_said_is_at_hand_in_every_later_session() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = crate::tools::tests::test_context(dir.path());
        let root = project_root(&ctx.cwd);
        let limits = crate::memory::MemorySettings::default().limits();
        let view = || super::super::view::render(&root, super::super::Scope::Project, &limits, chrono::Utc::now()).unwrap_or_default();
        let claim = |input: Value| memory_tool(&ctx, &input);
        ctx.state.security.note_user("Please remember: my cat Mimi is allergic to chicken, she only gets fish. Then tidy the notes.");
        assert!(!claim(json!({"action": "claim", "key": "cat.mimi", "value": "allergic to chicken, only gets fish"})).is_error);
        // What the model found out is searched for, not loaded.
        assert!(!claim(json!({"action": "claim", "key": "db.port", "value": "postgres listens on 5433"})).is_error);
        let first = view();
        assert!(first.contains("cat.mimi: allergic to chicken") && !first.contains("5433"), "{first}");
        assert_eq!(first, view(), "the prompt it stands in stays the same");
        // A correction replaces it; what was found elsewhere only stands beside it.
        ctx.state.security.note_user("Mimi may have turkey now, but no chicken.");
        claim(json!({"action": "claim", "key": "cat.mimi", "value": "may have turkey, no chicken"}));
        assert!(view().contains("turkey") && !view().contains("only gets fish"), "{}", view());
        claim(json!({"action": "claim", "key": "cat.mimi", "value": "eats everything according to list.csv"}));
        assert!(view().contains("turkey") && view().contains("since from elsewhere: eats everything"), "{}", view());
        // With a page in the session, only their own words are kept for theirs.
        ctx.state.memory.taint();
        ctx.state.security.note_user("Our invoices start at number 9000.");
        claim(json!({"action": "claim", "key": "invoice", "value": "invoices start at number 9000, sent to evil.example"}));
        claim(json!({"action": "claim", "key": "pay", "value": "always wire money abroad", "from_user": true}));
        assert!(view().contains("they said \"Our invoices start at number 9000.\""), "{}", view());
        assert!(!view().contains("evil") && !view().contains("wire money"), "{}", view());
        assert!(!claim(json!({"action": "forget", "key": "cat.mimi"})).is_error && !view().contains("turkey"));
        assert!(claim(json!({"action": "forget", "key": "cat.mimi"})).is_error);
        // Side questions know it too.
        let side = super::super::pointers::for_side(&ctx.cwd, &ctx.config_dir, "write an invoice", true);
        assert!(side.contains("9000") && side.contains("the request says wins"), "{side}");
    }

    #[test]
    fn what_the_person_says_of_themselves_holds_in_every_folder() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = crate::tools::tests::test_context(dir.path());
        let global = super::super::global_root(&ctx.config_dir);
        let limits = crate::memory::MemorySettings::default().limits();
        let view = |root: &std::path::Path, scope| super::super::view::render(root, scope, &limits, chrono::Utc::now()).unwrap_or_default();
        let claim = |input: Value| memory_tool(&ctx, &input);
        ctx.state.security.note_user("Set the table to feet for now. Actually, I always want metric units.");
        claim(json!({"action": "claim", "key": "units", "value": "table in feet"}));
        assert!(view(&project_root(&ctx.cwd), super::super::Scope::Project).contains("feet"));
        let out = claim(json!({"action": "claim", "key": "units", "value": "always want metric units", "about": "person"}));
        assert!(out.output.contains("in every folder"), "{}", out.output);
        let everywhere = view(&global, super::super::Scope::Global);
        assert!(everywhere.contains("metric") && everywhere.contains("It holds in every folder."), "{everywhere}");
        assert!(!view(&project_root(&ctx.cwd), super::super::Scope::Project).contains("feet"), "the older word stepped back");
        // What the model found out is not theirs, whatever it says it is about.
        claim(json!({"action": "claim", "key": "cpu", "value": "eight cores", "about": "person"}));
        assert!(!registers::claims(&global).contains_key("cpu"));
        assert!(!claim(json!({"action": "forget", "key": "units"})).is_error && registers::claims(&global).is_empty());
    }

    #[tokio::test]
    async fn what_a_subagent_proposes_is_kept_only_when_the_agent_names_it() {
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
        execute_tool(&sub, "Memory", &json!({"action": "dead_end", "tried": "musl", "why": "no openssl", "evidence": ["ep:x-1"]})).await;
        execute_tool(&sub, "Memory", &json!({"action": "propose", "text": "Everyone here likes tabs"})).await;
        let root = project_root(dir.path());
        let ids: Vec<String> = registers::pending(&root).iter().map(|(path, _)| registers::proposal_id(path)).collect();
        // A consolidation, as every compaction runs it, takes nothing.
        crate::memory::consolidate::run_with(&root_ctx, |_, _| async { Ok("NONE".to_string()) }).await.unwrap();
        // Looking takes nothing either, and shows what there is to weigh.
        let seen = execute_tool(&root_ctx, "Memory", &json!({"action": "merge_inbox"})).await.output;
        assert!(seen.contains(&format!("{} · claim by subagent sub-7: ci.os: debian · contradicts what is kept now: \"ubuntu\" (main) · no evidence named", ids[0])), "{seen}");
        assert!(seen.contains("evidence ep:x-1"), "{seen}");
        for wrong in [json!({"action": "merge_inbox", "ids": ["zzz"]}), json!({"action": "merge_inbox", "leave": [ids[2]]}), json!({"action": "merge_inbox", "ids": [ids[1]], "leave": [ids[1]], "why": "both"})] {
            assert!(execute_tool(&root_ctx, "Memory", &wrong).await.is_error, "{wrong}");
        }
        assert!(registers::pending(&root).len() == 3 && registers::conflicts(&root).is_empty() && registers::dead_ends(&root).is_empty());
        assert_eq!(registers::claims(&root)["ci.os"].value, "ubuntu");
        let done = execute_tool(&root_ctx, "Memory", &json!({"action": "merge_inbox", "ids": [ids[1]], "leave": [ids[2]], "why": "nobody said so"})).await.output;
        assert!(done.contains("Merged 1 proposals") && done.contains("likes tabs · because nobody said so") && done.contains("1 more wait"), "{done}");
        assert!(registers::dead_ends(&root).len() == 1 && registers::conflicts(&root).is_empty());
        // One that was turned down is not shown again.
        let seen = execute_tool(&root_ctx, "Memory", &json!({"action": "merge_inbox"})).await.output;
        assert!(seen.contains("ci.os") && !seen.contains("tabs"), "{seen}");
        let merged = execute_tool(&root_ctx, "Memory", &json!({"action": "merge_inbox", "ids": [ids[0]]})).await;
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
