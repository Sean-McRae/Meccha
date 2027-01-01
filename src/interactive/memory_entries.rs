//! `/memory` for single entries: the picture of it as facts, and everything
//! a person does to an entry or to a brain by hand. Each answer is one
//! sentence that can also be spoken; what is taken away is said back.

use super::*;
use crate::brain::{self, Brain};
use crate::evolve::Lesson;
use crate::memory::clear;
use crate::memory::edit::{self, Act, Did, Place};
use crate::memory::entries::{self, short, Entry};
use crate::memory::graph::{self, Part};
use crate::tools::ToolContext;
use anyhow::{bail, ensure, Context as _};

/// What `/memory undo` takes back: the last thing that was done.
pub(super) enum Back {
    Page(memory_page::Undo),
    Entries(Vec<Did>),
    /// What was drawn together in the quiet.
    Tidy(crate::memory::tidy::Done),
    Brain { path: PathBuf, entries: Vec<(Option<brain::Entry>, brain::Entry)>, links: Vec<brain::Link>, about: Option<brain::About> },
}

/// By the folder of the chat it was done in, with when that was.
static LAST: std::sync::Mutex<Option<(PathBuf, i64, Back)>> = std::sync::Mutex::new(None);

pub(super) fn last(chat: &Path, back: Back) {
    *LAST.lock().unwrap_or_else(|p| p.into_inner()) = Some((chat.to_path_buf(), clear::now(), back));
}

/// Not from before a clearing: that has no way back.
fn take_last(agent: &Agent) -> Option<Back> {
    let mut last = LAST.lock().unwrap_or_else(|p| p.into_inner());
    if last.as_ref().is_none_or(|(of, ..)| *of != agent.session_dir) {
        return None;
    }
    last.take().filter(|(_, at, _)| clear::since(&agent.runtime.config_dir, &agent.runtime.cwd, *at).is_empty()).map(|(.., back)| back)
}

const BACK: &str = "/memory undo takes it back";

/// What a command that changed something answers.
struct Said {
    text: String,
    ids: Vec<String>,
    /// It can be taken back.
    back: bool,
}

impl Said {
    fn new(text: impl Into<String>, ids: Vec<String>) -> Self {
        Self { text: text.into(), ids, back: true }
    }
}

fn answer(done: Result<Said>, color: bool) {
    match done {
        Ok(said) => {
            if said.back { out_ok_hint(&said.text, BACK, color) } else { out_ok(&said.text, color) }
            page::data("memory_changed", json!({"said": said.text, "ids": said.ids, "undo": said.back.then_some("/memory undo")}));
        }
        Err(err) => out_err(&format!("{err:#}"), color),
    }
}

// ── The prompt of the open chat ─────────────────────────────────────────

/// The open chat goes by a lesson from the next turn on. A command that is
/// answered beside a turn has only a copy of the agent at hand.
fn into_prompt(agent: &mut Agent, old: Option<Lesson>, new: Option<Lesson>) {
    if live::beside::told().is_some() {
        agent.state.memory.later(old, new);
    } else {
        edit::in_prompt(&mut agent.system_prompt, old.as_ref(), new.as_ref());
    }
}

// ── Remembering ─────────────────────────────────────────────────────────

/// Keep what the person asks for, at once. Without a word on where it holds
/// it holds in this folder, and a model is asked beside the work whether it
/// is about the person: then it moves, and says so.
pub(super) fn remember(agent: &mut Agent, words: &str, everywhere: Option<bool>) -> Result<()> {
    let _hand = clear::by_hand();
    let words = words.split_whitespace().collect::<Vec<_>>().join(" ");
    ensure!(!words.is_empty(), "There is nothing to remember in that");
    if let Some(known) = crate::memory::tidy::known(&agent.runtime.config_dir, &agent.runtime.cwd, &words) {
        ensure!(everywhere == Some(true) && !known.everywhere, "That is remembered already: “{}”", short(&known.whole, 200));
        let did = edit::run(&Place::of(&agent.runtime.config_dir, &agent.runtime.cwd), &known, &Act::Reach(true))?;
        last(&agent.session_dir, Back::Entries(vec![did]));
        return Ok(());
    }
    let path = match everywhere {
        Some(true) => crate::memory::global_root(&agent.runtime.config_dir).join("notes/feedback.md"),
        _ => evolve::feedback_path(&agent.runtime.cwd),
    };
    let before = std::fs::read(&path).ok();
    let lesson = if everywhere == Some(true) {
        let lesson = Lesson { lesson: words.clone(), created_at: chrono::Utc::now().to_rfc3339() };
        evolve::add_lesson_at(&path, &lesson)?;
        lesson
    } else {
        evolve::record_lesson_in(&agent.runtime.cwd, &words, &agent.session_id, &agent.state.memory)?
    };
    let after = std::fs::read(&path).ok();
    let mut did = Did::new(format!("Remembered “{}”", short(&words, 200)), vec![(path, before, after)]);
    did.lesson = Some((None, Some(lesson.clone())));
    last(&agent.session_dir, Back::Entries(vec![did]));
    into_prompt(agent, None, Some(lesson.clone()));
    if everywhere.is_none() {
        ask_beside(agent.tool_context(), agent.model.clone(), lesson);
    }
    Ok(())
}

fn ask_beside(ctx: ToolContext, model: String, lesson: Lesson) {
    let Ok(runtime) = tokio::runtime::Handle::try_current() else { return };
    runtime.spawn(async move {
        let asked = crate::memory::reach::ask(&ctx.runtime, &ctx.state, &model, std::slice::from_ref(&lesson.lesson)).await;
        if asked != Some(vec![true]) {
            return;
        }
        let here = entries::collect(&ctx.config_dir, &entries::folders(&ctx.config_dir, &ctx.cwd, false));
        // Forgotten, changed or moved in the meantime: then that stands.
        let Some(entry) = here.iter().find(|e| e.kind == "asked" && !e.everywhere && e.whole == lesson.lesson) else { return };
        if let Ok(did) = edit::run(&Place::of(&ctx.config_dir, &ctx.cwd), entry, &Act::Reach(true)) {
            crate::composer::say(&format!("“{}” holds everywhere now, as it is about you · {BACK}", short(&lesson.lesson, 80)));
            last(&ctx.session_dir, Back::Entries(vec![did]));
        }
    });
}

// ── Finding ─────────────────────────────────────────────────────────────

fn is_id(word: &str) -> bool {
    word.len() == 10 && word.bytes().all(|b| b.is_ascii_hexdigit())
}

/// What is remembered here; with an id of another folder, everything.
fn known(agent: &Agent, ids: &[&str]) -> Vec<Entry> {
    let (config, cwd) = (&agent.runtime.config_dir, &agent.runtime.cwd);
    let here = entries::collect(config, &entries::folders(config, cwd, false));
    if ids.iter().all(|id| !is_id(id) || here.iter().any(|e| e.id == *id)) {
        return here;
    }
    entries::collect(config, &entries::folders(config, cwd, true))
}

fn with_id<'a>(all: &'a [Entry], id: &str) -> Result<&'a Entry> {
    all.iter().find(|e| e.id == id).with_context(|| format!("Nothing is remembered under {id}"))
}

/// The one entry that has all these words, as somebody says them.
fn with_words<'a>(all: &'a [Entry], words: &str) -> Result<&'a Entry> {
    let wanted: Vec<String> = words.to_lowercase().split_whitespace().map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()).to_string()).filter(|w| !w.is_empty()).collect();
    ensure!(!wanted.is_empty(), "Say which one: an id of /memory, or words of it");
    let found: Vec<&Entry> = all.iter().filter(|e| e.goes()).filter(|e| { let text = format!("{} {}", e.about, e.whole).to_lowercase(); wanted.iter().all(|w| text.contains(w)) }).collect();
    match found.as_slice() {
        [] => bail!("Nothing that is remembered has the words “{}”", words.trim()),
        [one] => Ok(one),
        many => {
            let some: Vec<String> = many.iter().take(3).map(|e| format!("“{}” ({})", short(&e.text, 80), e.id)).collect();
            bail!("{} things have those words, such as {}. Say more of it, or its id", many.len(), some.join(", "))
        }
    }
}

// ── What is done to an entry ────────────────────────────────────────────

/// Whether the entries know this act. The ids of the older page are left to
/// that page.
pub(super) fn act(agent: &mut Agent, act: &str, rest: &str, color: bool) {
    let _hand = clear::by_hand();
    let first = rest.split_whitespace().next().unwrap_or("");
    if matches!(act, "read" | "forget" | "move" | "change") && memory_page::has(agent, first) {
        return memory_page::memory_act(agent, act, rest, color);
    }
    if act == "read" {
        return read(agent, rest, color);
    }
    if act == "undo" {
        return undo(agent, color);
    }
    answer(changed(agent, act, rest), color);
}

fn changed(agent: &mut Agent, act: &str, rest: &str) -> Result<Said> {
    let tokens: Vec<&str> = rest.split_whitespace().collect();
    let rest_after = |n: usize| -> String { tokens.iter().skip(n).copied().collect::<Vec<_>>().join(" ") };
    if act == "add" {
        let (reach, words) = match tokens.first() {
            Some(&"everywhere") => (Some(true), rest_after(1)),
            Some(&"folder") => (Some(false), rest_after(1)),
            _ => (None, rest_after(0)),
        };
        remember(agent, &words, reach)?;
        let place = if reach == Some(true) { "everywhere" } else { "for this folder" };
        return Ok(Said::new(format!("Remembered {place}: “{}”", short(&words, 200)), Vec::new()));
    }
    if act == "keep" {
        return keep(agent, tokens.first().copied().unwrap_or(""));
    }
    let place = Place::of(&agent.runtime.config_dir, &agent.runtime.cwd);
    let all = known(agent, &tokens);
    let mut dids = Vec::new();
    let mut ids = Vec::new();
    let mut each = |entries: Vec<&Entry>, act: &dyn Fn(&Entry) -> Act<'static>| -> Result<()> {
        for entry in entries {
            match edit::run(&place, entry, &act(entry)) {
                Ok(did) => dids.push(did),
                // What was done to the others before it can be taken back.
                Err(err) if dids.is_empty() => return Err(err),
                Err(err) => {
                    dids.push(Did::new(format!("but {err:#}"), Vec::new()));
                    break;
                }
            }
            ids.push(entry.id.clone());
        }
        Ok(())
    };
    match act {
        "forget" if !tokens.is_empty() && tokens.iter().all(|t| is_id(t)) => each(tokens.iter().map(|id| with_id(&all, id)).collect::<Result<_>>()?, &|_| Act::Forget)?,
        "forget" => each(vec![with_words(&all, rest)?], &|_| Act::Forget)?,
        "apart" => each(vec![with_id(&all, tokens.first().copied().unwrap_or(""))?], &|_| Act::Apart)?,
        "reach" | "move" => {
            let to = match tokens.last() {
                Some(&"everywhere") => Some(true),
                Some(&"folder" | &"here") => Some(false),
                _ => None,
            };
            let ids = &tokens[..tokens.len() - usize::from(to.is_some())];
            ensure!(!ids.is_empty() && (to.is_some() || act == "move"), "/memory reach <id> everywhere, or folder");
            each(ids.iter().map(|id| with_id(&all, id)).collect::<Result<_>>()?, &|entry| Act::Reach(to.unwrap_or(!entry.everywhere)))?;
        }
        _ => {
            let entry = with_id(&all, tokens.first().copied().unwrap_or(""))?;
            let words;
            let act = match act {
                "change" => {
                    // A note keeps its lines.
                    words = rest.trim_start().split_once(char::is_whitespace).map(|(_, w)| w.trim().to_string()).unwrap_or_default();
                    Act::Change(&words)
                }
                _ => {
                    let other = with_id(&all, tokens.get(1).copied().unwrap_or(""))?;
                    match act {
                        "link" => Act::Link(other),
                        "unlink" => Act::Unlink(other),
                        _ => {
                            words = rest_after(2);
                            ids.push(other.id.clone());
                            // Without words of its own, the newer one's.
                            let newer = if other.updated > entry.updated { &other.whole } else { &entry.whole };
                            Act::Join(other, if words.is_empty() { newer } else { &words })
                        }
                    }
                }
            };
            dids.push(edit::run(&place, entry, &act)?);
            ids.push(entry.id.clone());
        }
    }
    let text = match dids.as_slice() {
        [one] => one.said.clone(),
        many => {
            let done = many.iter().filter(|d| !d.said.starts_with("but ")).count();
            let what = if act == "forget" { "Forgot" } else { "Moved" };
            let names: Vec<&str> = many.iter().map(|d| d.said.as_str()).collect();
            if done > 5 { format!("{what} {done} things") } else { names.join(". ") }
        }
    };
    for (old, new) in dids.iter().filter_map(|d| d.lesson.clone()) {
        into_prompt(agent, old, new);
    }
    last(&agent.session_dir, Back::Entries(dids));
    Ok(Said::new(text, ids))
}

fn undo(agent: &mut Agent, color: bool) {
    let Some(back) = take_last(agent) else {
        return out_note("There is nothing to take back", color);
    };
    let done: Result<String> = match back {
        Back::Page(undo) => return memory_page::take_back(agent, undo, color),
        Back::Entries(dids) => dids.iter().rev().try_for_each(Did::back).map(|()| {
            for (old, new) in dids.iter().rev().filter_map(|d| d.lesson.clone()) {
                into_prompt(agent, new, old);
            }
            match dids.as_slice() {
                [one] => format!("Taken back: {}", one.said),
                many => format!("Taken back: {} changes", many.len()),
            }
        }),
        Back::Tidy(done) => done.entries.iter().rev().try_for_each(Did::back).and_then(|()| done.web.iter().try_for_each(|web| web.back())).map(|()| format!("Taken back: {}", done.said().unwrap_or_default())),
        Back::Brain { path, entries, links, about } => brain_back(&path, entries, links, about),
    };
    answer(done.map(|text| Said { text, ids: Vec::new(), back: false }), color);
}

fn read(agent: &mut Agent, rest: &str, color: bool) {
    let first = rest.split_whitespace().next().unwrap_or("");
    if let Some((kind, _, text, at)) = chat_items(agent).into_iter().find(|(_, id, _, _)| id == first) {
        out_heading("Only in this chat", color);
        out_memory(&text, color);
        return page::data("memory_entry", json!({"id": first, "kind": kind, "reach": "chat", "whole": text, "created": at}));
    }
    let all = known(agent, &[first]);
    let found = if is_id(first) { with_id(&all, first) } else { with_words(&all, rest) };
    let entry = match found {
        Ok(entry) => entry,
        Err(err) => return out_err(&format!("{err:#}"), color),
    };
    let from = match entry.trust {
        "person" => "you said it",
        "own" => "Meccha noted it",
        _ => "from a page or file, not from you",
    };
    let holds = if entry.everywhere { "holds everywhere" } else { "holds in its folder" };
    out_heading(if entry.about.is_empty() { "Remembered" } else { &entry.about }, color);
    out_memory(&entry.whole, color);
    out_note(&[holds, from, entry.updated.get(..10).unwrap_or(""), &entry.doubtful].iter().filter(|p| !p.is_empty()).copied().collect::<Vec<_>>().join(" · "), color);
    page::data(
        "memory_entry",
        json!({
            "id": entry.id, "kind": entry.kind, "reach": if entry.everywhere { "everywhere" } else { "folder" }, "whole": entry.whole, "about": entry.about, "trust": entry.trust,
            "file": entry.file, "sources": entry.sources, "created": entry.created, "updated": entry.updated, "doubtful": entry.doubtful,
            "learned": entry.learned.as_ref().map(|l| json!({"session": l.session, "at": l.at, "event": l.event})),
            "before": entry.before.iter().map(|(text, at)| json!({"text": text, "at": at})).collect::<Vec<_>>(),
            "drawn": entry.drawn.iter().map(|row| json!({"text": row.text, "at": row.created, "how": row.how, "sources": row.sources})).collect::<Vec<_>>(),
        }),
    );
}

fn out_memory(text: &str, color: bool) {
    commands::out_memory_text(text, color);
}

// ── This chat's memory ──────────────────────────────────────────────────

/// What only this chat knows: kind, id, text, when.
pub(super) fn chat_items(agent: &Agent) -> Vec<(&'static str, String, String, String)> {
    let mut out: Vec<(&'static str, String, String)> = agent.state.rules.all().into_iter().map(|r| ("rule", r.text, r.since)).collect();
    if let Some(mission) = agent.state.mission.lock().unwrap().as_ref() {
        let holds = |f: &&crate::evidence::Belief| f.status != crate::evidence::BeliefStatus::Superseded;
        out.extend(mission.facts.iter().filter(holds).map(|f| ("chat_fact", f.text.clone(), f.created_at.clone())));
    }
    let kept = crate::in_view::Kept::load(&agent.session_dir);
    out.extend(kept.notes.into_iter().map(|(_, text)| ("to_self", text, String::new())));
    out.extend(kept.failed.into_iter().map(|(_, text)| ("failed", text, String::new())));
    out.extend(agent.messages.iter().find(|m| crate::compaction::is_summary(m)).map(|m| ("summary", m.text(), String::new())));
    out.into_iter().map(|(kind, text, at)| (kind, page::id(&[kind, &text]), text, at)).collect()
}

/// What only this chat knew is remembered for good, because the person says
/// so. Their own words stay theirs; what Meccha found stays Meccha's note,
/// with how far it can be trusted.
fn keep(agent: &mut Agent, id: &str) -> Result<Said> {
    let (kind, _, text, _) = chat_items(agent).into_iter().find(|(_, own, _, _)| own == id).with_context(|| format!("This chat knows nothing under {id}"))?;
    if kind == "rule" {
        remember(agent, &text, None)?;
    } else {
        ensure!(kind != "summary", "The summary is about this chat only");
        let doubted = agent.state.mission.lock().unwrap().as_ref().is_some_and(|m| m.facts.iter().any(|f| f.text == text && f.trust == crate::evidence::Trust::Untrusted));
        let trust = if doubted { crate::memory::Trust::Untrusted } else { agent.state.memory.trust() };
        let cwd = &agent.runtime.cwd;
        let root = crate::memory::project_root(cwd);
        let slug: String = crate::fieldnotes::slug(&short(&text, 48)).chars().take(48).collect();
        let path = root.join(format!("notes/{}-{}.md", slug.trim_matches('-'), &crate::memory::content_hash(text.as_bytes())[..4]));
        ensure!(!path.exists(), "That is remembered already: “{}”", short(&text, 200));
        let note = crate::memory::notes::stamp(&format!("# {}\n", text.trim()), None, cwd, trust, chrono::Utc::now());
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&path, &note)?;
        let mut event = crate::memory::episodes::Event::new("edit", "the person had this chat's note kept for good");
        event.data = json!({"path": path.display().to_string()});
        crate::memory::episodes::append_at(&root, &agent.session_id, &agent.state.memory, event);
        last(&agent.session_dir, Back::Entries(vec![Did::new(format!("Remembered “{}”", short(&text, 200)), vec![(path, None, Some(note.into_bytes()))])]));
    }
    Ok(Said::new(format!("Remembered for good: “{}”", short(&text, 200)), vec![id.to_string()]))
}

// ── Clearing ────────────────────────────────────────────────────────────

/// `/memory clear [now] [WHAT … [here]]`: what would go, and with a yes, or
/// `now`, it goes. Only the person does this.
pub(super) fn clear(agent: &mut Agent, rest: &str, color: bool) {
    let (config, cwd) = (agent.runtime.config_dir.clone(), agent.runtime.cwd.clone());
    let chat = agent.session.as_ref().map(|session| session.path.clone());
    let (now, words) = match rest.split_once(char::is_whitespace).unwrap_or((rest, "")) {
        ("now", words) => (true, words),
        _ => (false, rest),
    };
    let wish = match clear::Wish::of(words) {
        Ok(wish) => wish,
        Err(err) => return out_err(&format!("Nothing was cleared: {err:#}"), color),
    };
    if !now {
        let look = clear::look(&config, &cwd, chat.as_deref());
        if live::on() {
            return page::data("memory_clear", look);
        }
        out_heading("Clear memory", color);
        out_small(&clear::told(&look, &wish), color);
        out_small(&look["stays"].as_array().into_iter().flatten().filter_map(|s| s["text"].as_str().map(str::to_string)).collect::<Vec<_>>(), color);
        if wish.is_empty() {
            return out_note(&format!("/memory clear and what: {}", clear::WORDS), color);
        }
        let rows = [("Clear it".to_string(), "It cannot be undone".to_string()), ("Leave it".to_string(), String::new())];
        if !matches!(pick_or_leave("Clear memory", if wish.here { "In this folder only?" } else { "In every folder?" }, &rows, color), Picked::Chosen(0)) {
            return out_note("Nothing was cleared", color);
        }
    }
    let done = crate::security::daemon_guard::refuse_from_agent("clear the memory").map_err(anyhow::Error::msg).and_then(|()| clear::run(&config, &cwd, &wish, chat.as_deref()));
    let done = match done {
        Ok(done) => done,
        Err(err) => return out_err(&format!("Nothing was cleared: {err:#}"), color),
    };
    // Beside a turn there is only a copy of the agent: the chat takes it in
    // when the turn is over.
    if live::beside::told().is_none() {
        agent.take_in_clearing();
    }
    if done.left.iter().all(|left| left.later) { out_ok(&done.said(), color) } else { out_note(&done.said(), color) }
    out_small(&done.lines(), color);
    page::data("memory_cleared", done.facts(&wish));
    if live::on() {
        live::emit(json!({"type": "memory_cleared", "what": wish.names(), "here": wish.here}));
    }
}

// ── The picture ─────────────────────────────────────────────────────────

/// `/memory graph [all|chat|brain <id>]`.
pub(super) fn show(agent: &mut Agent, rest: &str, color: bool) {
    let (config, cwd) = (agent.runtime.config_dir.clone(), agent.runtime.cwd.clone());
    let mut words = rest.split_whitespace();
    let facts = match words.next() {
        Some("chat") => {
            let items = chat_items(agent);
            out_note(&format!("This chat knows {} of its own; it ends with the chat", pluralize(items.len(), "thing")), color);
            graph::of_chat(&items, &agent.session_id)
        }
        Some("brain") => return brain_act(agent, words.next().unwrap_or(""), color),
        part => {
            let part = if part == Some("all") { Part::All } else { Part::Folder };
            let _ = evolve::migrate_lessons(&cwd);
            let facts = graph::long_term(&config, &cwd, part, &agent.session_id);
            let count = |of: &dyn Fn(&Value) -> bool| facts["nodes"].as_array().map_or(0, |n| n.iter().filter(|n| n["reach"].is_string() && of(n)).count());
            let all = count(&|_| true);
            out_note(&format!("{} remembered for good, {} of them everywhere", pluralize(all, "thing"), count(&|n| n["reach"] == "everywhere")), color);
            facts
        }
    };
    page::data("memory_graph", facts);
}

/// `/memory sort`: which of the folder's own entries are about the person.
/// Nothing is moved; each is offered.
pub(super) async fn sort(agent: &mut Agent, color: bool) {
    let all = known(agent, &[]);
    let here: Vec<&Entry> = all.iter().filter(|e| e.moves() && !e.everywhere && matches!(e.kind, "asked" | "told")).collect();
    if here.is_empty() {
        return out_note("Nothing you said is kept for this folder alone", color);
    }
    let texts: Vec<String> = here.iter().map(|e| e.whole.clone()).collect();
    let ctx = agent.tool_context();
    let model = agent.model.clone();
    let Some(answers) = with_live_row("Looking through what you said", crate::memory::reach::ask(&ctx.runtime, &ctx.state, &model, &texts)).await.flatten() else {
        return out_note("No model could look through them now, so all stays as it is", color);
    };
    let about_you: Vec<&&Entry> = here.iter().zip(answers).filter(|(_, everywhere)| *everywhere).map(|(e, _)| e).collect();
    if about_you.is_empty() {
        return out_note("All of it is about this folder, so all stays as it is", color);
    }
    let ids: Vec<&str> = about_you.iter().map(|e| e.id.as_str()).collect();
    out_small(&about_you.iter().map(|e| short(&e.text, 200)).collect::<Vec<_>>(), color);
    let line = format!("/memory reach {} everywhere", ids.join(" "));
    out_note(&format!("{} about you and not about this folder · {line} lets them hold everywhere", if ids.len() == 1 { "This one is".to_string() } else { format!("These {} are", ids.len()) }), color);
    page::data("memory_sort", json!({"ids": ids, "actions": [page::action("Let them hold everywhere", line)]}));
}

/// Go through what was put down twice now, without waiting for a quiet
/// moment.
pub(super) async fn tidy(agent: &mut Agent, color: bool) {
    agent.state.review.pause().await;
    agent.state.tidy.pause();
    let (ctx, model) = (agent.tool_context(), agent.model.clone());
    let Some(done) = with_live_row("Comparing what is remembered", crate::memory::tidy::now(&ctx, &model, crate::memory::tidy::May { remember: true, merge: true })).await else {
        return out_note("Stopped · what was done so far stays", color);
    };
    let facts = json!({"kept": done.kept, "same": done.same, "against": done.against, "rows": done.rows, "compared": done.compared});
    match done.said() {
        Some(said) => {
            out_ok_hint(&said, BACK, color);
            tidied(&ctx, done);
        }
        None => out_note("Nothing is there twice", color),
    }
    page::data("memory_tidy", facts);
}

/// `/memory undo` takes it back.
pub(crate) fn tidied(ctx: &ToolContext, done: crate::memory::tidy::Done) {
    if done.said().is_some() {
        last(&ctx.session_dir, Back::Tidy(done));
    }
}

// ── Brains, by hand ─────────────────────────────────────────────────────

/// `/memory brain [<id> [act …]]`.
pub(super) fn brain_act(agent: &mut Agent, rest: &str, color: bool) {
    let _hand = clear::by_hand();
    let root = brain::root(&agent.runtime.config_dir);
    let ctx = agent.tool_context();
    let open = ctx.state.brain.brain().map(|b| b.about.id.clone());
    let (id, rest) = rest.trim().split_once(char::is_whitespace).map(|(a, b)| (a, b.trim())).unwrap_or((rest.trim(), ""));
    if id.is_empty() {
        let brains = graph::brains(&agent.runtime.config_dir, open.as_deref());
        let names: Vec<String> = brains.iter().map(|b| format!("{} ({}, {} open)", b["name"].as_str().unwrap_or(""), pluralize(b["entries"].as_u64().unwrap_or(0) as usize, "thing"), b["ends"])).collect();
        if names.is_empty() { out_note("No work has a brain yet; Meccha begins one for long work", color) } else { out_small(&names, color) }
        return page::data("memory_brains", json!({"brains": brains, "open": open}));
    }
    if id == "begin" {
        let (name, goal) = rest.split_once(':').unwrap_or((rest, rest));
        return answer(brain::tool::open(&ctx, name.trim(), goal.trim(), "you").map(|_| Said { text: format!("Begun: the brain “{}”", name.trim()), ids: Vec::new(), back: false }), color);
    }
    let Some(known) = brain::named(&root, id) else {
        return out_err(&format!("There is no brain {id}"), color);
    };
    let is_open = open.as_deref() == Some(known.about.id.as_str());
    let (act, rest) = rest.split_once(char::is_whitespace).map(|(a, b)| (a, b.trim())).unwrap_or((rest, ""));
    match act {
        "" => {
            let doubtful = known.live().filter(|i| known.doubt[*i].is_some()).count();
            let more = if doubtful > 0 { format!(", {doubtful} of them doubtful") } else { String::new() };
            out_note(&format!("“{}” knows {}{more}", known.about.name, pluralize(known.live().count(), "thing")), color);
            page::data("memory_graph", graph::of_brain(&known, is_open));
        }
        "read" => match known.find(rest, &agent.session_id) {
            Some(i) => {
                let entry = &known.entries[i];
                out_memory(&brain::look::line(&known, i, usize::MAX), color);
                let before: Vec<Value> = known.history.iter().rev().filter_map(|(at, by, mark)| match mark {
                    brain::Mark::Entry(j, Some(old)) if *j == i && (old.text != entry.text || old.state != entry.state) => Some(json!({"text": old.text, "state": old.state, "until": at, "by": by})),
                    _ => None,
                }).collect();
                page::data("memory_entry", json!({"id": entry.id, "kind": entry.kind, "reach": "brain", "whole": entry.text, "state": entry.state, "why": entry.why, "created": entry.created, "updated": entry.updated, "by": entry.by, "doubtful": known.doubt[i], "before": before, "sources": brain::facts::sources(entry)}));
            }
            None => out_err(&format!("There is no {rest} in “{}”", known.about.name), color),
        },
        _ => answer(brain_changed(&ctx, &known, is_open, act, rest), color),
    }
}

fn brain_changed(ctx: &ToolContext, known: &Brain, is_open: bool, act: &str, rest: &str) -> Result<Said> {
    let path = known.path.clone();
    let plain = |text: String| Ok(Said { text, ids: Vec::new(), back: false });
    let about = |change: &dyn Fn(&mut brain::About)| -> Result<()> {
        brain::change(&path, "you", |draft| {
            let mut about = draft.brain.about.clone();
            change(&mut about);
            draft.about(about);
            Ok(())
        })?;
        last(&ctx.session_dir, Back::Brain { path: path.clone(), entries: Vec::new(), links: Vec::new(), about: Some(known.about.clone()) });
        Ok(())
    };
    match act {
        "open" => {
            ensure!(!known.about.stays || known.about.home() == ctx.cwd.display().to_string(), "“{}” stays in {}: open it there, or let other folders find it first", known.about.name, known.about.home());
            brain::tool::open(ctx, &known.about.id, "", "you")?;
            return plain(format!("This chat works with the brain “{}” now", known.about.name));
        }
        "close" => {
            about(&|a| a.closed = true)?;
            if is_open {
                ctx.state.brain.set(&ctx.session_dir, None, "");
            }
            return Ok(Said::new(format!("Closed the brain “{}”; it stays readable", known.about.name), Vec::new()));
        }
        "here" => {
            about(&|a| a.stays = true)?;
            return Ok(Said::new(format!("“{}” stays in {} now: no other folder finds it or is offered it", known.about.name, known.about.home()), Vec::new()));
        }
        "everywhere" => {
            about(&|a| a.stays = false)?;
            return Ok(Said::new(format!("Other folders can find what “{}” learned", known.about.name), Vec::new()));
        }
        "rename" => {
            ensure!(!rest.is_empty(), "It needs a name");
            about(&|a| a.name = rest.to_string())?;
            return Ok(Said::new(format!("“{}” is called “{rest}” now", known.about.name), Vec::new()));
        }
        _ => {}
    }
    let mut words = rest.splitn(3, char::is_whitespace);
    let (one, two, three) = (words.next().unwrap_or(""), words.next().unwrap_or(""), words.next().unwrap_or("").trim());
    let place = |id: &str| known.find(id, &ctx.session_id).with_context(|| format!("There is no {id} in “{}”", known.about.name));
    let quoted = |i: usize| format!("“{}”", short(&known.entries[i].text, 160));
    if matches!(act, "link" | "unlink") {
        let (from, to) = (place(one)?, place(two)?);
        let (a, b) = (known.entries[from].id.clone(), known.entries[to].id.clone());
        let (how, why) = three.split_once(':').map(|(h, w)| (h.trim(), w.trim())).unwrap_or((three, ""));
        let gone = act == "unlink";
        let hows: Vec<String> = if gone && how.is_empty() { known.links.iter().filter(|l| !l.gone && known.ends(l) == Some((from, to))).map(|l| l.how.clone()).collect::<std::collections::BTreeSet<_>>().into_iter().collect() } else { vec![brain::how(how)] };
        ensure!(gone || !how.is_empty(), "Say how they hang together, such as: rests on, supports, speaks against");
        let mut before: Vec<brain::Link> = hows.iter().map(|how| known.links.iter().find(|l| l.from == a && l.to == b && l.how == *how).cloned().unwrap_or(brain::Link { from: a.clone(), how: how.clone(), to: b.clone(), gone: true, ..Default::default() })).collect();
        if gone {
            // Also those that came with an entry that stands in one of them.
            before.extend(known.links.iter().filter(|l| !l.gone && known.ends(l) == Some((from, to)) && !(l.from == a && l.to == b) && hows.contains(&l.how)).cloned());
        }
        let why = if why.is_empty() && !gone { "linked by the person" } else { why };
        let (news, moved) = brain::change(&path, "you", |draft| Ok(hows.iter().filter(|how| draft.link(&a, how, &b, why, gone)).count()))?;
        ensure!(news > 0, if gone { "They are not linked like that" } else { "They are linked like that already" });
        last(&ctx.session_dir, Back::Brain { path, entries: Vec::new(), links: before, about: None });
        let text = if gone { format!("{} and {} are no longer linked", quoted(from), quoted(to)) } else { format!("Linked: {} {} {}", quoted(from), brain::how(how), quoted(to)) };
        return Ok(Said::new(with_moved(text, &moved), vec![a, b]));
    }
    if matches!(act, "same" | "apart") {
        let known = &known;
        let (ids, moved) = brain::change(&path, "you", |draft| {
            if act == "same" {
                let (a, b) = (place(one)?, place(two)?);
                ensure!(a != b, "They are one entry already");
                let (whole, part) = draft.make_one(a, b).map_err(|why| anyhow::anyhow!("They are not the same: {why}"))?;
                return Ok(vec![part, whole]);
            }
            let i = known.at(&one.to_uppercase()).with_context(|| format!("There is no {one} in “{}”", known.about.name))?;
            let of = if known.entries[i].gone { vec![i] } else { known.holds[i].clone() };
            Ok(of.into_iter().map(|i| known.entries[i].id.clone()).filter(|id| draft.apart(id)).collect())
        })?;
        ensure!(!ids.is_empty(), "Nothing stands in it");
        let before = |id: &String| known.at(id).map(|i| known.entries[i].clone());
        let now = brain::load(&path).context("the brain is gone")?;
        let part = if act == "same" { &ids[..1] } else { &ids[..] };
        let entries = part.iter().filter_map(|id| Some((before(id), now.entries[now.at(id)?].clone()))).collect();
        last(&ctx.session_dir, Back::Brain { path, entries, links: Vec::new(), about: None });
        let text = if act == "same" { format!("One now: {} stands in {}", ids[0], ids[1]) } else { format!("By themselves again: {}", ids.join(", ")) };
        return Ok(Said::new(with_moved(text, &moved), ids));
    }
    let (new, text) = if act == "add" {
        ensure!(!rest.is_empty(), "It needs words");
        (brain::Entry { text: rest.to_string(), trust: crate::evidence::Trust::Trusted, ..Default::default() }, format!("Put down: “{}”", short(rest, 200)))
    } else {
        // What stands in another is brought back by its own name.
        let i = known.at(&one.to_uppercase()).filter(|_| act == "restore").map_or_else(|| place(one), Ok)?;
        let old = known.entries[i].clone();
        let words = rest.split_once(char::is_whitespace).map(|(_, w)| w.trim()).unwrap_or("");
        match act {
            "change" => {
                ensure!(!words.is_empty(), "It needs words");
                (brain::Entry { text: words.to_string(), ..old }, format!("{} says “{}” now", known.entries[i].id, short(words, 200)))
            }
            "state" => {
                let (state, why) = words.split_once(':').map(|(s, w)| (s.trim(), w.trim())).unwrap_or((words, ""));
                let state = brain::state(state).with_context(|| format!("It can be {}", brain::STATES.join(", ")))?;
                (brain::Entry { state: state.to_string(), why: why.to_string(), ..old }, format!("{} is {state} now", quoted(i)))
            }
            "strike" => (brain::Entry { gone: true, ..old }, format!("Struck {}", quoted(i))),
            "restore" => (brain::Entry { gone: false, into: String::new(), ..old }, format!("Brought back {}", quoted(i))),
            _ => bail!("A brain knows: open, close, here, everywhere, rename, add, read, change, state, strike, restore, link, unlink, same, apart"),
        }
    };
    let ((id, before, after), moved) = brain::change(&path, "you", |draft| {
        let before = draft.brain.at(&new.id).map(|i| draft.brain.entries[i].clone());
        // What went through the person's hands is checked.
        let id = draft.put(brain::Entry { unchecked: false, ..new });
        let after = draft.brain.at(&id).map(|i| draft.brain.entries[i].clone()).context("it was not kept")?;
        Ok((id, before, after))
    })?;
    ensure!(before.as_ref() != Some(&after), "It stands like that already");
    last(&ctx.session_dir, Back::Brain { path, entries: vec![(before, after)], links: Vec::new(), about: None });
    Ok(Said::new(with_moved(text, &moved), vec![id]))
}

/// What else changed with it, in the same breath.
fn with_moved(text: String, moved: &brain::Moved) -> String {
    let of = |n: usize| if n == 1 { "one entry that rests on it is".to_string() } else { format!("{n} entries that rest on it are") };
    match (moved.doubtful.len(), moved.clear.len()) {
        (0, 0) => text,
        (0, n) => format!("{text}; {} no longer doubtful", of(n)),
        (n, _) => format!("{text}; {} doubtful now", of(n)),
    }
}

fn brain_back(path: &Path, entries: Vec<(Option<brain::Entry>, brain::Entry)>, links: Vec<brain::Link>, about: Option<brain::About>) -> Result<String> {
    brain::change(path, "you", |draft| {
        for (before, after) in &entries {
            let now = draft.brain.at(&after.id).map(|i| draft.brain.entries[i].clone());
            ensure!(now.as_ref() == Some(after), "It has changed since, so it was left as it is");
            draft.put(before.clone().unwrap_or(brain::Entry { gone: true, ..after.clone() }));
        }
        for link in &links {
            draft.link(&link.from, &link.how, &link.to, &link.why, link.gone);
        }
        if let Some(about) = about {
            draft.about(about);
        }
        Ok(())
    })?;
    Ok("Taken back: the last change to the brain".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(dir: &Path) -> Agent {
        crate::agent::tests::mock_agent(dir, "http://127.0.0.1:9", 100_000)
    }

    #[test]
    fn one_is_found_by_its_words_and_said_back_when_it_goes() {
        let dir = tempfile::tempdir().unwrap();
        let mut agent = agent(dir.path());
        remember(&mut agent, "Tabs, never spaces", Some(false)).unwrap();
        remember(&mut agent, "Tabs open in the front window", Some(true)).unwrap();
        assert!(agent.system_prompt.contains("- Learned lesson: Tabs, never spaces"));
        let many = changed(&mut agent, "forget", "tabs").err().unwrap().to_string();
        assert!(many.starts_with("2 things have those words"), "{many}");
        let said = changed(&mut agent, "forget", "tabs spaces").unwrap();
        assert_eq!(said.text, "Forgot “Tabs, never spaces”");
        assert!(!agent.system_prompt.contains("never spaces"));
        undo(&mut agent, false);
        assert!(agent.system_prompt.contains("never spaces") && known(&agent, &[]).iter().any(|e| e.text == "Tabs, never spaces"));
        assert!(changed(&mut agent, "forget", "").is_err());
    }

    #[test]
    fn a_brain_is_handled_by_hand_and_each_step_can_be_taken_back() {
        let dir = tempfile::tempdir().unwrap();
        let mut agent = agent(dir.path());
        let ctx = agent.tool_context();
        let path = brain::begin(&brain::root(&ctx.config_dir), "Bridge", "what it carries", "main", &ctx.cwd).unwrap();
        let act = |act: &str, rest: &str| brain_changed(&ctx, &brain::load(&path).unwrap(), false, act, rest).unwrap().text;
        act("add", "The arch carries it");
        act("add", "The deck may be thin");
        assert_eq!(act("link", "E2 E1 rests on: it hangs on the arch"), "Linked: “The deck may be thin” rests on “The arch carries it”");
        assert_eq!(act("state", "E1 refuted: it cracked"), "“The arch carries it” is refuted now; one entry that rests on it is doubtful now");
        undo(&mut agent, false);
        let now = brain::load(&path).unwrap();
        assert!(now.entries[0].state.is_empty() && now.doubt[1].is_none());
        assert_eq!(act("strike", "E2"), "Struck “The deck may be thin”");
        assert_eq!(act("restore", "E2"), "Brought back “The deck may be thin”");
        assert!(brain_changed(&ctx, &brain::load(&path).unwrap(), false, "change", "E9 x").is_err());
    }
}
