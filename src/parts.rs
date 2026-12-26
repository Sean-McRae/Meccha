//! Parts: a large piece of work made in several places at the same time.
//!
//! One agent alone uses one stream of a server that takes several, and it
//! judges its own work. Here the lead says what the whole is made of and
//! what the parts share; each part then has a maker with a place of its own,
//! and somebody who did not make it holds it against the target before it
//! goes in. The lead goes on with the whole meanwhile and hears of each part
//! as it is in.
//!
//! - How many work at once is the swarm's business (`crate::swarm`): it adds
//!   agents while the server's total still rises, and lends the lead's slot
//!   while the lead waits.
//! - A part goes on for as long as the judge finds each version nearer to
//!   the target than the one before. One that is not nearer is taken back,
//!   and the part goes in as it was.
//! - Everything is in `parts.json` beside the session: a part that is in is
//!   not made again, and one that was cut off by a crash or a restart goes on
//!   from its maker's own conversation at the next turn.

use crate::swarm::AgentReport;
use crate::tools::{ToolContext, ToolOutcome};
use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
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
    /// Versions a judge has seen.
    pub judged: usize,
    /// What the last judge found, for the maker's next version.
    pub faults: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    #[default]
    Making,
    Judging,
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
        "Make the parts of a larger piece of work at the same time. Use it as soon as you know what the whole consists of and two or more of its pieces can be made and judged by themselves: the pieces of a model or a picture, the modules of a program, the chapters of a report, the questions of an investigation. Each part gets a maker with a fresh head and a place of its own to write in, and somebody who did not make it holds it against its target and sends it back while it still gets nearer. It returns at once: go on with what holds the parts together (the frame, the whole with stand-ins, what only you can do), and each part arrives as an <agent-report> with its first version, and again when it has been judged. Put it into the whole as it comes and look at the whole. As many parts as the work really has; how many are worked on at once is seen to. Parts that are in are kept and never made twice; call it again with a part's name and a new `make` to have that one changed.",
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
                        *old = Part { name: old.name.clone(), judged: old.judged, faults: vec![format!("The lead wants it changed: {}", new.make)], ..new };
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
            "{}\n\nUp to {} agents work at once here, you included; the rest start by themselves as others finish. Each part arrives as an <agent-report> with its first version, and again once somebody else has judged it. Go on with what holds them together, in files no part writes; when nothing is left to do without them, AgentWait.",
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
    let open: Vec<String> = plan.parts.iter().filter(|p| matches!(p.state, State::Making | State::Judging)).map(|p| p.name.clone()).collect();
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
            && matches!(other.state, State::Making | State::Judging)
            && (part.after.iter().any(|a| slug(a) == slug(&other.name))
                // Named the other way round, the other one waits.
                || (n < at && !other.after.iter().any(|a| slug(a) == slug(&part.name)) && other.files.iter().any(|f| part.files.iter().any(|g| meet(f, g)))))
    })
}

fn copy(from: &Path, to: &Path) {
    if from.is_dir() {
        let _ = std::fs::create_dir_all(to);
        for entry in std::fs::read_dir(from).into_iter().flatten().flatten() {
            copy(&entry.path(), &to.join(entry.file_name()));
        }
    } else if from.is_file() {
        if let Some(parent) = to.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::copy(from, to);
    }
}

/// Where version `n` of a part is kept.
fn kept(ctx: &ToolContext, name: &str, n: usize) -> PathBuf {
    ctx.session_dir.join("parts").join(slug(name)).join(n.to_string())
}

fn keep(ctx: &ToolContext, part: &Part, n: usize) {
    for (i, file) in part.files.iter().enumerate() {
        let from = crate::config::resolve_user_path(file, &ctx.cwd);
        let to = kept(ctx, &part.name, n).join(i.to_string());
        copy(&from, &to.join(from.file_name().unwrap_or_default()));
    }
}

fn take_back(ctx: &ToolContext, part: &Part, n: usize) {
    for (i, file) in part.files.iter().enumerate() {
        let to = crate::config::resolve_user_path(file, &ctx.cwd);
        let from = kept(ctx, &part.name, n).join(i.to_string()).join(to.file_name().unwrap_or_default());
        if from.exists() {
            copy(&from, &to);
        }
    }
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
    let mut last = String::new();
    loop {
        let plan = load(dir);
        let Some(part) = find(&plan) else { anyhow::bail!("it was taken off the list") };
        if part.state == State::Making {
            // Its conversation is on disk from the first step on.
            let known = dir.join("subagents").join(id).join(crate::sessions::SUBAGENT_LOG).is_file();
            let prompt = maker(&plan, &part, known);
            let mut input = json!({"description": name, "prompt": prompt, "subagent_type": "general-purpose"});
            if known {
                input["resume"] = json!(id);
            }
            let (text, failed) = crate::agent::run_worker_boxed(ctx, &input, (!known).then(|| id.to_string())).await?;
            if failed {
                anyhow::bail!("{text}");
            }
            last = text;
            keep(ctx, &part, part.judged + 1);
            update(dir, name, |p| p.state = State::Judging);
            if part.judged == 0 {
                // The whole does not wait for the judge: most first versions
                // are good, and the others are exchanged in the same place.
                let text = format!("Its first version can be used now: {} (a copy that stays as it is: {}). Put it into the whole. Somebody else judges it meanwhile; you hear how that ends, and a better version comes in the same place.\n\nIts maker says:\n{}", part.files.join(", "), meccha_sys::path::shown(&kept(ctx, name, 1)), said(&last));
                ctx.state.background_agents.tell(AgentReport { id: id.into(), parent: ctx.session_id.clone(), description: name.into(), status: "first version".into(), text });
            }
            continue;
        }
        let n = part.judged + 1;
        let input = json!({
            "description": format!("Judge {name}"),
            "prompt": judge(ctx, &plan, &part),
            "subagent_type": "critic",
            "output_schema": {
                "type": "object",
                "properties": {
                    "nearer": {"type": "string", "enum": ["this", "before", "same", "first"]},
                    "good": {"type": "boolean"},
                    "faults": {"type": "array", "items": {"type": "string"}}
                },
                "required": ["nearer", "good", "faults"]
            },
        });
        // A judge that fails does not hold the part back.
        let verdict = match crate::agent::run_worker_boxed(ctx, &input, None).await {
            Ok((text, false)) => serde_json::Deserializer::from_str(text.get(text.find('{').unwrap_or(0)..).unwrap_or_default()).into_iter::<Value>().next().and_then(Result::ok),
            _ => None,
        };
        let faults = verdict.as_ref().map(|v| texts(&v["faults"])).unwrap_or_default();
        let good = verdict.as_ref().is_none_or(|v| v["good"].as_bool().unwrap_or(false)) || faults.is_empty();
        let nearer = part.judged == 0 || verdict.as_ref().is_some_and(|v| v["nearer"] == "this");
        crate::agent::notice(ctx, format!("{name}, version {n}: {}", if good { "good".into() } else if nearer { format!("{} to put right", crate::interactive::pluralize(faults.len(), "thing")) } else { "no nearer than the one before".into() }));
        if good || !nearer {
            let back = !good && verdict.as_ref().is_some_and(|v| v["nearer"] == "before");
            if back {
                take_back(ctx, &part, part.judged);
            }
            // Of one taken back, what was wrong with it stands.
            let left = if back { part.faults.clone() } else { faults };
            update(dir, name, |p| (p.state, p.judged, p.faults) = (State::In, n, left.clone()));
            let how = match (&verdict, good, back) {
                (None, ..) => "nobody could judge it: look at it yourself".to_string(),
                (_, true, _) => format!("judged good against its target in version {n}"),
                (.., true) => format!("version {n} was further from the target than version {}, which is back in place", part.judged),
                _ => format!("version {n} was no nearer to the target than the one before, so it goes in as it is"),
            };
            let left = if left.is_empty() { String::new() } else { format!("\nStill different from its target:\n{}", left.iter().map(|f| format!("- {f}")).collect::<Vec<_>>().join("\n")) };
            // Said already with the first version.
            let own = if n == 1 { "" } else { said(&last) };
            return Ok(format!("In: {} ({how}).{left}{}", part.files.join(", "), if own.is_empty() { String::new() } else { format!("\n\nIts maker says:\n{own}") }));
        }
        update(dir, name, |p| (p.state, p.judged, p.faults) = (State::Making, n, faults));
    }
}

/// A maker's report without what Meccha put under it.
fn said(report: &str) -> &str {
    report.split("\n\n[agent_id: ").next().unwrap_or_default().trim()
}

fn setting(plan: &Plan) -> String {
    let asked = if plan.asked.is_empty() { String::new() } else { format!("What the person asked for, in their words:\n<request>\n{}\n</request>\n\n", plan.asked) };
    format!("{asked}The whole, and what its parts share:\n{}\n\n", plan.whole)
}

fn maker(plan: &Plan, part: &Part, known: bool) -> String {
    if known && !part.faults.is_empty() {
        return format!(
            "Somebody who did not make it held your part against its target. What it still differs in, biggest first:\n{}\n\nLook at each beside the target, put right what is so, and keep what is good. The version before is kept: if this one is not nearer, it is dropped. End with your report as before.",
            part.faults.iter().map(|f| format!("- {f}")).collect::<Vec<_>>().join("\n")
        );
    }
    if known {
        return "You were cut off in the middle. Look at what your files hold now, go on from there and finish your part.".into();
    }
    let others: Vec<&str> = plan.parts.iter().filter(|p| p.name != part.name).map(|p| p.name.as_str()).collect();
    format!(
        "You make one part of a larger piece of work. Others make the other parts at the same time.\n\n{}Your part: {}\n{}\n\nIt is held against:\n{}\n\nWrite only here: {}. {}Make it so that it can be seen or tested by itself, and do that: open the target, open yours, compare the two, put right what differs most. Somebody who did not make it judges it next. End with a short report for whoever puts the whole together: what to take from where, the names, sizes and calls that matter, and what is not done.",
        setting(plan),
        part.name,
        part.make,
        part.against,
        part.files.join(", "),
        if others.is_empty() { String::new() } else { format!("Others make: {}; leave those to them. ", others.join(", ")) },
    )
}

fn judge(ctx: &ToolContext, plan: &Plan, part: &Part) -> String {
    let before = if part.judged == 0 {
        "This is its first version: \"nearer\" is \"first\".".to_string()
    } else {
        format!(
            "The version before it is in {}. What was found wrong with that one:\n{}\nLook at both, and say in \"nearer\" which is nearer to the target as a whole: \"this\", \"before\" or \"same\".",
            meccha_sys::path::shown(&kept(ctx, &part.name, part.judged)),
            part.faults.iter().map(|f| format!("- {f}")).collect::<Vec<_>>().join("\n")
        )
    };
    format!(
        "Judge one part of a larger piece of work. Its other parts are made elsewhere and are not your concern.\n\n{}The part: {}\n{}\n\nHold it against:\n{}\n\nIt is here: {}\n{before}\n\n\"good\": true when the person who asked would take this part as it is beside its target. \"faults\": otherwise what it differs in, biggest first, at most five, each with what the target has, what this has and the change that closes it. Only what you saw or ran yourself.",
        setting(plan),
        part.name,
        part.make,
        part.against,
        part.files.join(", "),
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
