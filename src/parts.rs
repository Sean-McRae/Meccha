//! Parts: a large piece of work made in several places at the same time.
//!
//! One agent alone uses one stream of a server that takes several, and it
//! gives the fifth piece what is left of its attention. Here the lead says
//! what the whole is made of and what the parts share; each part then has a
//! maker with a fresh head and a place of its own. The lead goes on with the
//! whole meanwhile and hears of each part as it is in.
//!
//! - How many work at once is the swarm's business (`crate::swarm`): it adds
//!   agents while the server's total still rises, and lends the lead's slot
//!   while the lead waits.
//! - Everything is in `parts.json` beside the session: a part that is in is
//!   not made again, and one that was cut off by a crash or a restart goes on
//!   from its maker's own conversation at the next turn.
//! - No judge sends a part back before it goes in: measured, that took longer
//!   than the making, and the versions it asked for were no better.

use crate::swarm::AgentReport;
use crate::tools::{ToolContext, ToolOutcome};
use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::Mutex;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Part {
    pub name: String,
    pub make: String,
    /// Where it is written, and nothing else is.
    pub files: Vec<String>,
    pub against: String,
    pub after: Vec<String>,
    pub state: State,
    /// What the lead wants different in a part that was in.
    pub change: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    #[default]
    Making,
    In,
    /// The lead stopped it.
    Dropped,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Plan {
    /// What the person asked for, in their words.
    asked: String,
    whole: String,
    parts: Vec<Part>,
}

/// One writer at a time: parts end at the same moment.
static FILE: Mutex<()> = Mutex::new(());

fn load(dir: &Path) -> Plan {
    std::fs::read_to_string(dir.join("parts.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn change<T>(dir: &Path, with: impl FnOnce(&mut Plan) -> T) -> T {
    let _one = FILE.lock().unwrap_or_else(|p| p.into_inner());
    let mut plan = load(dir);
    let out = with(&mut plan);
    let new = dir.join("parts.json.new");
    if serde_json::to_string_pretty(&plan).is_ok_and(|text| std::fs::write(&new, text).is_ok()) {
        let _ = std::fs::rename(&new, dir.join("parts.json"));
    }
    out
}

fn update(dir: &Path, name: &str, with: impl FnOnce(&mut Part)) {
    change(dir, |plan| {
        if let Some(part) = plan.parts.iter_mut().find(|p| p.name == name) {
            with(part);
        }
    });
}

fn slug(name: &str) -> String {
    let text: String = name.chars().map(|c| if c.is_alphanumeric() { c.to_ascii_lowercase() } else { '-' }).collect();
    let text = text.split('-').filter(|w| !w.is_empty()).collect::<Vec<_>>().join("-");
    if text.is_empty() { "part".into() } else { text }
}

fn id_of(ctx: &ToolContext, name: &str) -> String {
    // Ids name folders: plain letters only.
    let plain: String = slug(name).chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { 'x' }).take(60).collect();
    format!("{}-sub-part-{plain}", ctx.session_id)
}

/// Asked beside the first look at work that is hard: a model that sees how to
/// do a thing begins to do it, piece after piece, and thinks of others only
/// when it is told that there are pieces.
const PIECES: &str = "Somebody is about to do the request below. You say which pieces of it can be made at the same time by different people, each of whom sees only the request and a page of agreements (names, sizes, style, how the pieces meet).

A piece counts only if
- it is real work whose quality shows: somebody could spend an hour on it alone and it would come out better for it;
- it can be made and judged by itself, against something real, before the others exist;
- it does not need what another piece finds out or decides.
One thing that is itself put together from separately made pieces counts by those, as its makers would divide it: a machine, a building, a scene, a game. One surface, one figure or one line of thought does not.
What holds the pieces together (the frame, the page, the order, putting them together, the last look at the whole) is not a piece: whoever leads does that.

Reply with only JSON: {\"divided\": \"in one sentence: how the people who make this for a living divide the work among themselves, or that one person does it\", \"pieces\": [{\"name\": \"a short name\", \"against\": \"what this piece is held against, in a few words\"}]}
\"pieces\": [] when there are fewer than two such pieces, which is so for most requests: questions, talk, advice, letters, fixes, small programs, one text with one line of thought, one drawing of one thing, and work where each step needs the one before.";

/// The pieces of a request that can be made at the same time, as a word to
/// the lead before it makes them one by one.
pub(crate) async fn cut(ctx: &ToolContext, mut request: crate::provider::ChatRequest) -> Option<String> {
    if ctx.depth > 0 || ctx.session_dir.join("parts.json").is_file() {
        return None;
    }
    request.system = PIECES.into();
    let reply = crate::first_look::answered(ctx, request, None).await?;
    pieces(&reply)
}

fn pieces(reply: &str) -> Option<String> {
    let value = crate::first_look::object(reply)?;
    let text = |v: &Value| v.as_str().unwrap_or_default().split_whitespace().collect::<Vec<_>>().join(" ");
    let list: Vec<String> = value["pieces"].as_array()?.iter().map(|p| (text(&p["name"]), text(&p["against"]))).filter(|(name, _)| !name.is_empty()).map(|(name, against)| if against.is_empty() { format!("- {name}") } else { format!("- {name}: held against {against}") }).collect();
    (list.len() > 1).then(|| format!("This request holds pieces that can be made and judged by themselves, at the same time:\n{}\nCorrect the list where you know better. Look at the real thing, settle what they share, then start them with Parts before you make any of them yourself; what holds them together is yours.", list.join("\n")))
}

pub fn tool_def() -> crate::provider::ToolDef {
    crate::provider::ToolDef::new(
        "Parts",
        "Make the parts of a larger piece of work at the same time. Use it as soon as you know what the whole consists of and two or more of its pieces can be made and judged by themselves: the pieces of a model or a picture, the modules of a program, the chapters of a report, the questions of an investigation. Each part gets a maker with a fresh head and a place of its own to write in, who holds it against its target. It returns at once: go on with what holds the parts together (the frame, the whole with stand-ins, what only you can do), and each part arrives as an <agent-report> when it is in. Put it into the whole as it comes, look at it there beside its target, and look at the whole. As many parts as the work really has; how many are worked on at once is seen to. Parts that are in are kept and never made twice; call it again with a part's name and a new `make` to have that one changed.",
        json!({
            "type": "object",
            "properties": {
                "whole": {"type": "string", "description": "What the parts share, settled by you first, so that they fit without the makers talking to each other: what the whole is and how the parts meet (names, sizes, units, formats, interfaces, style), and what you found out already that they need, with the paths."},
                "parts": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "name": {"type": "string", "description": "A short name."},
                            "make": {"type": "string", "description": "What this part is, what it must do or show, and how the whole takes it in. Its maker sees only this, `whole` and the person's request."},
                            "against": {"type": "string", "description": "What it is held against: the real thing (paths of pictures or files, addresses of pages) or the command, cases or facts that show it is right."},
                            "files": {"type": "array", "items": {"type": "string"}, "description": "The files or folders this part writes. Left out, it gets a folder of its own, parts/<name>/."},
                            "after": {"type": "array", "items": {"type": "string"}, "description": "Names of parts that have to be in first. Mostly none."}
                        },
                        "required": ["name", "make", "against"]
                    }
                }
            },
            "required": ["whole", "parts"]
        }),
    )
}

fn texts(value: &Value) -> Vec<String> {
    match value {
        Value::Array(all) => all.iter().filter_map(Value::as_str).map(str::trim).filter(|t| !t.is_empty()).map(str::to_string).collect(),
        Value::String(one) if !one.trim().is_empty() => vec![one.trim().to_string()],
        _ => Vec::new(),
    }
}

pub fn tool<'a>(ctx: &'a ToolContext, input: &'a Value) -> BoxFuture<'a, ToolOutcome> {
    Box::pin(async move {
        let text = |v: &Value| v.as_str().unwrap_or_default().trim().to_string();
        let mut wanted: Vec<Part> = Vec::new();
        for given in input["parts"].as_array().into_iter().flatten() {
            let (name, make) = (text(&given["name"]), text(&given["make"]));
            if name.is_empty() || make.is_empty() {
                return ToolOutcome::err("Every part needs a name and what to make.");
            }
            if wanted.iter().any(|p| slug(&p.name) == slug(&name)) {
                return ToolOutcome::err(format!("Two parts are called '{name}': give each a name of its own."));
            }
            let mut files = texts(&given["files"]);
            if files.is_empty() {
                files.push(format!("parts/{}/", slug(&name)));
            }
            wanted.push(Part { name, make, files, against: texts(&given["against"]).join("\n"), after: texts(&given["after"]), ..Part::default() });
        }
        if wanted.is_empty() {
            return ToolOutcome::err("Parts needs `parts`: a list of {name, make, against}.");
        }
        let asked = ctx.state.org.fork(&ctx.session_id).map(|fork| crate::compaction::Said::in_messages(&fork.messages).requests.join("\n\n")).unwrap_or_default();
        let background = &ctx.state.background_agents;
        let mut lines = Vec::new();
        let start = change(&ctx.session_dir, |plan| {
            if !asked.is_empty() {
                plan.asked = asked;
            }
            plan.whole = text(&input["whole"]);
            let mut start = Vec::new();
            for new in wanted {
                match plan.parts.iter_mut().find(|p| slug(&p.name) == slug(&new.name)) {
                    Some(old) if background.is_running(&id_of(ctx, &old.name)) => lines.push(format!("- {}: is being made already", old.name)),
                    Some(old) if old.state == State::In && old.make == new.make => lines.push(format!("- {}: is in already ({})", old.name, old.files.join(", "))),
                    // A change to one that is in: its maker goes on with it.
                    Some(old) => {
                        *old = Part { name: old.name.clone(), change: new.make.clone(), ..new };
                        start.push(old.name.clone());
                    }
                    None => {
                        start.push(new.name.clone());
                        plan.parts.push(new);
                    }
                }
            }
            start
        });
        for name in &start {
            begin(ctx, name);
        }
        let stats = crate::swarm::pool().stats();
        lines.extend(start.iter().map(|name| format!("- {name}: started [{}]", id_of(ctx, name))));
        ToolOutcome::ok(format!(
            "{}\n\nUp to {} agents work at once here, you included; the rest start by themselves as others finish. Each part arrives as an <agent-report> when it is in. Go on with what holds them together, in files no part writes; when nothing is left to do without them, AgentWait.",
            lines.join("\n"),
            stats.capacity
        ))
    })
}

/// The parts a crash, a restart or an interruption cut off go on. Returns
/// what the lead is told, when there were any.
pub fn go_on(ctx: &ToolContext) -> Option<String> {
    if !ctx.session_dir.join("parts.json").is_file() {
        return None;
    }
    let plan = load(&ctx.session_dir);
    let open: Vec<String> = plan.parts.iter().filter(|p| p.state == State::Making).map(|p| p.name.clone()).collect();
    let open: Vec<String> = open.into_iter().filter(|name| !ctx.state.background_agents.is_running(&id_of(ctx, name))).collect();
    if open.is_empty() {
        return None;
    }
    for name in &open {
        begin(ctx, name);
    }
    let list = open.iter().map(|name| format!("- {name} [{}]", id_of(ctx, name))).collect::<Vec<_>>().join("\n");
    // A report may have been cut off with the turn it came into.
    let there: Vec<String> = plan.parts.iter().filter(|p| p.state == State::In).map(|p| format!("- {}: {}", p.name, p.files.join(", "))).collect();
    let there = if there.is_empty() { String::new() } else { format!("In already:\n{}\n", there.join("\n")) };
    Some(format!("<parts_go_on>\nThese parts were cut off when the last turn stopped and go on from where they were; each arrives as an <agent-report>:\n{list}\n{there}One that is no longer wanted ends with TaskStop.\n</parts_go_on>"))
}

/// The lead stopped background agent `id`: a part stays stopped.
pub fn dropped(ctx: &ToolContext, id: &str) {
    if ctx.session_dir.join("parts.json").is_file() {
        change(&ctx.session_dir, |plan| {
            for part in plan.parts.iter_mut().filter(|p| id_of(ctx, &p.name) == id && p.state != State::In) {
                part.state = State::Dropped;
            }
        });
    }
}

fn begin(ctx: &ToolContext, name: &str) {
    let id = id_of(ctx, name);
    let background = &ctx.state.background_agents;
    background.register(&id, &ctx.session_id, name);
    // The lead waits for reports, not for these calls.
    let ctx2 = ToolContext { long_goes_on: false, ..ctx.clone() };
    let (id2, name2) = (id.clone(), name.to_string());
    let handle = tokio::spawn(async move {
        let (status, text) = match make(&ctx2, &name2, &id2).await {
            Ok(text) => ("done", text),
            Err(why) => ("error", format!("The part is not in: {why:#}. Its place holds what there is; call Parts with its name to go on with it, or make it yourself.")),
        };
        ctx2.state.background_agents.complete(AgentReport { id: id2, parent: ctx2.session_id.clone(), description: name2, status: status.into(), text });
    });
    background.set_abort(&id, handle.abort_handle());
}

/// Two places that hold the same file.
fn meet(a: &str, b: &str) -> bool {
    let plain = |p: &str| p.trim_start_matches("./").trim_end_matches('/').to_string();
    let (a, b) = (plain(a), plain(b));
    Path::new(&a).starts_with(&b) || Path::new(&b).starts_with(&a)
}

/// Whether `part` still waits: for one it names, or for an earlier one that
/// writes the same files.
fn waits(plan: &Plan, part: &Part) -> bool {
    let at = plan.parts.iter().position(|p| p.name == part.name).unwrap_or(0);
    plan.parts.iter().enumerate().any(|(n, other)| {
        other.name != part.name
            && other.state == State::Making
            && (part.after.iter().any(|a| slug(a) == slug(&other.name))
                // Named the other way round, the other one waits.
                || (n < at && !other.after.iter().any(|a| slug(a) == slug(&part.name)) && other.files.iter().any(|f| part.files.iter().any(|g| meet(f, g)))))
    })
}

async fn make(ctx: &ToolContext, name: &str, id: &str) -> anyhow::Result<String> {
    let dir = &ctx.session_dir;
    let find = |plan: &Plan| plan.parts.iter().find(|p| p.name == name).cloned();
    ctx.state
        .background_agents
        .wait_until(|_| {
            let plan = load(dir);
            find(&plan).is_none_or(|part| !waits(&plan, &part))
        })
        .await;
    let plan = load(dir);
    let Some(part) = find(&plan) else { anyhow::bail!("it was taken off the list") };
    // Its conversation is on disk from the first step on.
    let known = dir.join("subagents").join(id).join(crate::sessions::SUBAGENT_LOG).is_file();
    let mut input = json!({"description": name, "prompt": maker(&plan, &part, known), "subagent_type": "general-purpose"});
    if known {
        input["resume"] = json!(id);
    }
    let (text, failed) = crate::agent::run_worker_boxed(ctx, &input, (!known).then(|| id.to_string())).await?;
    if failed {
        anyhow::bail!("{text}");
    }
    update(dir, name, |p| (p.state, p.change) = (State::In, String::new()));
    let said = text.split("\n\n[agent_id: ").next().unwrap_or_default().trim();
    Ok(format!("In: {}\n\nIts maker says:\n{said}", part.files.join(", ")))
}

fn setting(plan: &Plan) -> String {
    let asked = if plan.asked.is_empty() { String::new() } else { format!("What the person asked for, in their words:\n<request>\n{}\n</request>\n\n", plan.asked) };
    format!("{asked}The whole, and what its parts share:\n{}\n\n", plan.whole)
}

fn maker(plan: &Plan, part: &Part, known: bool) -> String {
    if known && !part.change.is_empty() {
        return format!("Your part is to be changed: {}\n\nKeep what is good, look at it beside its target again, and end with your report as before.", part.change);
    }
    if known {
        return "You were cut off in the middle. Look at what your files hold now, go on from there and finish your part.".into();
    }
    let others: Vec<&str> = plan.parts.iter().filter(|p| p.name != part.name).map(|p| p.name.as_str()).collect();
    format!(
        "You make one part of a larger piece of work. Others make the other parts at the same time.\n\n{}Your part: {}\n{}\n\nIt is held against:\n{}\n\nWrite only here: {}. {}Make it so that it can be seen or tested by itself, and do that: open the target, open yours, compare the two, put right what differs most. End with a short report for whoever puts the whole together: what to take from where, the names, sizes and calls that matter, and what is not done.",
        setting(plan),
        part.name,
        part.make,
        part.against,
        part.files.join(", "),
        if others.is_empty() { String::new() } else { format!("Others make: {}; leave those to them. ", others.join(", ")) },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(name: &str, files: &[&str], after: &[&str], state: State) -> Part {
        let own = |all: &[&str]| all.iter().map(|t| t.to_string()).collect();
        Part { name: name.into(), files: own(files), after: own(after), state, ..Part::default() }
    }

    #[test]
    fn a_request_is_cut_only_where_there_are_several_pieces() {
        let two = pieces(r#"Sure: {"divided": "a", "pieces": [{"name": "Wheels", "against": "photos"}, {"name": "Lamps"}]}"#).unwrap();
        assert!(two.contains("- Wheels: held against photos\n- Lamps\n") && two.contains("Parts"), "{two}");
        assert!(pieces(r#"{"divided": "one person", "pieces": []}"#).is_none() && pieces(r#"{"pieces": [{"name": "Robin"}]}"#).is_none() && pieces("no").is_none());
    }

    #[test]
    fn a_part_waits_for_what_it_needs_and_never_shares_a_file() {
        let plan = |parts: Vec<Part>| Plan { parts, ..Plan::default() };
        let all = plan(vec![part("body", &["body/"], &[], State::Making), part("wheels", &["wheels.py"], &[], State::Making), part("paint", &["./body/paint.py"], &[], State::Making), part("Drive", &["d"], &["Wheels"], State::Making)]);
        let w = |plan: &Plan, n: usize| waits(plan, &plan.parts[n]);
        assert_eq!([w(&all, 0), w(&all, 1), w(&all, 2), w(&all, 3)], [false, false, true, true]);
        let later = plan(vec![part("body", &["body/"], &[], State::In), part("wheels", &["wheels.py"], &[], State::Dropped), all.parts[2].clone(), all.parts[3].clone()]);
        assert!(!w(&later, 2) && !w(&later, 3), "what is in or given up holds nobody back");
        // Two that name each other's files and an order: only one waits.
        let named = plan(vec![part("a", &["x"], &["b"], State::Making), part("b", &["x"], &[], State::Making)]);
        assert_eq!([w(&named, 0), w(&named, 1)], [true, false]);
        assert!(!meet("wheel", "wheels") && meet("a/", "a/b/c.js"));
    }
}
