//! Which brain a session works with, and the mission's facts in it. A fact of
//! the ledger and the entry with its id are one thing: what is recorded,
//! retracted or found broken on one side stands on the other with the next
//! save. The ledger's own file keeps its list too, so that a mission can be
//! read without its brain.

use super::{Brain, Entry, RESTS};
use crate::evidence::{Belief, BeliefStatus, Evidence, Trust};
use crate::harness::Mission;
use crate::tools::ToolContext;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

/// Beside the ledger in the session's folder.
pub const FILE: &str = "brain.json";
/// Starts the note of a belief that is doubtful only through a link.
const THROUGH: &str = "doubtful: ";
/// So many notes and failures are worth a brain of their own.
const WORTH: usize = 3;
/// The kind of the ledger's facts.
pub const FACT: &str = "fact";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Kept {
    #[serde(default)]
    open: Option<PathBuf>,
    /// Read beside it.
    #[serde(default)]
    beside: Vec<PathBuf>,
    /// When the mission began that it was begun for without being asked.
    #[serde(default)]
    mission: String,
}

#[derive(Default)]
struct Held {
    kept: Kept,
    dir: Option<PathBuf>,
    /// The facts as both sides had them last, and the lines the brain had.
    facts: HashMap<String, Belief>,
    rows: usize,
    /// The folder the main agent works in.
    folder: Option<PathBuf>,
}

/// The session's brain, shared by all its agents.
#[derive(Default)]
pub struct Open(Mutex<Held>);

impl Open {
    fn held(&self) -> MutexGuard<'_, Held> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Take up what the session kept in `dir` worked with.
    pub fn restore(&self, dir: &Path) {
        let kept = std::fs::read(dir.join(FILE)).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default();
        *self.held() = Held { kept, dir: Some(dir.to_path_buf()), ..Default::default() };
    }

    /// Keep it in `dir`, the session's folder, from now on.
    pub fn follow(&self, dir: &Path) {
        self.held().dir.get_or_insert_with(|| dir.to_path_buf());
    }

    pub fn path(&self) -> Option<PathBuf> {
        self.held().kept.open.clone().filter(|p| p.is_file())
    }

    pub fn brain(&self) -> Option<Arc<Brain>> {
        super::load(&self.path()?)
    }

    pub fn beside(&self) -> Vec<Arc<Brain>> {
        let paths = self.held().kept.beside.clone();
        paths.iter().filter_map(|p| super::load(p)).collect()
    }

    fn save(&self, dir: &Path, change: impl FnOnce(&mut Kept)) {
        let mut held = self.held();
        change(&mut held.kept);
        let dir = held.dir.get_or_insert_with(|| dir.to_path_buf()).clone();
        if let Ok(bytes) = serde_json::to_vec_pretty(&held.kept) {
            let _ = crate::durable::write_atomic(&dir.join(FILE), &bytes, None);
        }
    }

    /// Work with this brain from now on, or with none.
    pub fn set(&self, dir: &Path, path: Option<PathBuf>, mission: &str) {
        self.save(dir, |kept| {
            kept.beside.retain(|p| Some(p) != path.as_ref());
            (kept.open, kept.mission) = (path, mission.to_string());
        });
        let mut held = self.held();
        held.facts.clear();
        held.rows = 0;
    }

    /// Read this one too.
    pub fn read_beside(&self, dir: &Path, path: PathBuf) {
        self.save(dir, |kept| {
            if kept.open.as_ref() != Some(&path) && !kept.beside.contains(&path) {
                kept.beside.push(path);
            }
        });
    }

    pub fn put_away(&self, dir: &Path, path: &Path) {
        self.save(dir, |kept| kept.beside.retain(|p| p != path));
    }
}

/// The folder this session works in. A helper with a copy of the folder to
/// itself belongs to the same.
pub fn here(ctx: &ToolContext) -> PathBuf {
    let mut held = ctx.state.brain.held();
    if ctx.depth == 0 {
        held.folder = Some(ctx.cwd.clone());
    }
    held.folder.clone().unwrap_or_else(|| ctx.cwd.clone())
}

/// The brain `ctx`'s agent may see, as it sees it: none for one that is to
/// judge blind.
pub fn seen(ctx: &ToolContext) -> Option<Arc<Brain>> {
    if ctx.judges_alone() {
        return None;
    }
    ctx.state.brain.brain().map(|brain| super::seen_from(brain, &here(ctx)))
}

/// The highest number an id of the open brain has: a new fact comes after it.
pub fn taken(ctx: &ToolContext) -> u64 {
    ctx.state.brain.brain().map_or(0, |b| b.top)
}

/// The brain of the live mission, begun when there is none yet. `None` when
/// no mission runs and none is open.
pub fn of_mission(ctx: &ToolContext, mission: Option<&Mission>) -> Option<PathBuf> {
    let open = ctx.state.brain.path();
    let Some(mission) = mission.filter(|m| m.is_live() && !m.goal.trim().is_empty()) else { return open };
    let own = ctx.state.brain.held().kept.mission.clone();
    // Other chats read it as well.
    let goal = crate::memory::codes::for_another_chat(&mission.goal);
    // One a person or the agent chose stays; one begun for another mission
    // makes room and can still be read.
    if let Some(path) = open.clone().filter(|_| own.is_empty() || own == mission.created_at) {
        // The goal may have been worded anew.
        if !own.is_empty() && super::load(&path).is_some_and(|b| b.about.goal != goal) {
            let _ = super::change(&path, "Meccha", |draft| {
                let mut about = super::About { goal: goal.to_string(), ..draft.brain.about.clone() };
                // Its name is the goal's first words, until somebody names it.
                if about.name == crate::memory::entries::short(&draft.brain.about.goal, 60) {
                    about.name = crate::memory::entries::short(&goal, 60);
                }
                draft.about(about);
                Ok(())
            });
        }
        return Some(path);
    }
    let name = crate::memory::entries::short(&goal, 60);
    let path = super::begin(&super::root(&ctx.config_dir), &name, &goal, "Meccha", &here(ctx)).ok()?;
    ctx.state.brain.set(&ctx.session_dir, Some(path.clone()), &mission.created_at);
    if let Some(open) = open {
        ctx.state.brain.read_beside(&ctx.session_dir, open);
    }
    Some(path)
}

/// Its own evidence broke, as opposed to what it rests on.
fn broken(belief: &Belief) -> String {
    let through = belief.note.starts_with(THROUGH) || belief.note.starts_with("derived from ");
    match belief.status {
        BeliefStatus::Suspect if !through => if belief.note.is_empty() { "its evidence is in doubt".into() } else { belief.note.clone() },
        _ => String::new(),
    }
}

fn entry(belief: &Belief, id: &str, old: Option<&Entry>) -> Entry {
    let refuted = belief.status == BeliefStatus::Superseded;
    Entry {
        id: id.to_string(),
        text: belief.text.clone(),
        kind: FACT.into(),
        state: if refuted { "refuted" } else { "holds" }.into(),
        why: if refuted { belief.note.clone() } else { String::new() },
        evidence: belief.evidence.clone(),
        broken: broken(belief),
        trust: belief.trust,
        source: belief.source.clone(),
        created: belief.created_at.clone(),
        ..old.cloned().unwrap_or_default()
    }
}

/// What the brain says of a belief, taken over.
fn take(belief: &mut Belief, entry: &Entry, doubt: Option<&String>) {
    if entry.gone || entry.state == "refuted" {
        if belief.status != BeliefStatus::Superseded {
            belief.supersede(if entry.why.is_empty() { "struck from the brain" } else { &entry.why });
        }
        return;
    }
    if belief.status == BeliefStatus::Superseded {
        (belief.status, belief.note) = (BeliefStatus::Current, String::new());
    }
    if belief.text != entry.text {
        belief.text.clone_from(&entry.text);
    }
    match doubt {
        Some(why) if entry.broken.is_empty() => {
            belief.status = BeliefStatus::Suspect;
            belief.note = format!("{THROUGH}{why}");
        }
        Some(why) => belief.mark_suspect(why),
        // Without links nothing follows from them.
        None if super::flat() => {}
        None => (belief.status, belief.note) = (BeliefStatus::Current, String::new()),
    }
}

/// The mission's facts and the brain's, made one: called with every save.
/// Says what became doubtful in the brain by it.
pub fn keep(ctx: &ToolContext) -> Vec<String> {
    let (by, task) = (super::tool::who(ctx), super::tool::task(ctx));
    let trust = if ctx.state.memory.tainted() { Trust::Untrusted } else { Trust::Trusted };
    let mut guard = ctx.state.mission.lock().unwrap();
    let Some(mission) = guard.as_mut() else { return Vec::new() };
    if mission.facts.is_empty() && mission.autonomy.attempts.is_empty() && ctx.state.brain.path().is_none() {
        return Vec::new();
    }
    let Some(path) = of_mission(ctx, Some(&*mission)) else { return Vec::new() };
    attempts(&path, mission, trust);
    match keep_in(&ctx.state.brain, &path, mission, &by, &task, &here(ctx)) {
        Ok(lines) => lines,
        Err(err) => vec![format!("The brain could not be written: {err:#}")],
    }
}

fn keep_in(open: &Open, path: &Path, mission: &mut Mission, by: &str, task: &str, here: &Path) -> anyhow::Result<Vec<String>> {
    let Some(brain) = super::load(path) else { return Ok(Vec::new()) };
    let (last, rows) = {
        let held = open.held();
        (held.facts.clone(), held.rows)
    };
    let settled = |f: &Belief| last.get(&f.id) == Some(f);
    if brain.rows == rows && mission.facts.iter().all(settled) {
        return Ok(Vec::new());
    }
    // What this side has to say. Of a fact both sides have and nobody
    // compared yet, the brain knows better, but for a retraction.
    let news: Vec<Belief> = mission
        .facts
        .iter()
        .filter(|f| !f.id.is_empty() && !settled(f))
        .filter(|f| match brain.at(&f.id).map(|i| &brain.entries[i]) {
            Some(e) if !last.contains_key(&f.id) && e.created == f.created_at => f.status == BeliefStatus::Superseded && e.state != "refuted",
            _ => true,
        })
        .cloned()
        .collect();
    let mut lines = Vec::new();
    if !news.is_empty() {
        let (names, moved) = super::change(path, by, |draft| {
            // Another session may have used a number in the meantime. What has
            // which number is asked before any is given, and a new one comes
            // after those that this mission's own facts bring along.
            let olds: Vec<Option<Entry>> = news.iter().map(|f| draft.brain.at(&f.id).map(|i| draft.brain.entries[i].clone())).collect();
            let mut top = news.iter().map(|f| super::number(&f.id)).fold(draft.brain.top, u64::max);
            let mut names: HashMap<String, String> = HashMap::new();
            for (fact, old) in news.iter().zip(olds) {
                let same = old.as_ref().is_none_or(|old| old.created == fact.created_at || old.text == fact.text);
                let id = if same {
                    fact.id.clone()
                } else {
                    top += 1;
                    format!("F{top}")
                };
                let mut entry = entry(fact, &id, old.as_ref().filter(|_| same));
                // From another folder a fact is known with a gap: the gap is
                // not written over what stands there.
                if let Some(old) = old.as_ref().filter(|_| same) {
                    for (new, old) in [(&mut entry.text, &old.text), (&mut entry.why, &old.why)] {
                        if new.contains(crate::memory::codes::LEFT_OUT) {
                            new.clone_from(old);
                        }
                    }
                }
                if entry.task.is_empty() && old.is_none() {
                    entry.task = crate::memory::codes::for_another_chat(task).into_owned();
                }
                draft.put(entry);
                names.insert(fact.id.clone(), id);
            }
            for fact in &news {
                let id = &names[&fact.id];
                for ground in &fact.derived_from {
                    draft.link(id, RESTS, names.get(ground).unwrap_or(ground), "", false);
                }
            }
            Ok(names)
        })?;
        for name in mission.facts.iter_mut().map(|f| &mut f.id) {
            if let Some(new) = names.get(&*name) {
                name.clone_from(new);
            }
        }
        let grounds = mission.facts.iter_mut().map(|f| &mut f.derived_from).chain(mission.criteria.iter_mut().map(|c| &mut c.belief.derived_from));
        for ground in grounds.flatten() {
            if let Some(new) = names.get(&*ground) {
                ground.clone_from(new);
            }
        }
        lines = moved.lines(&|id| names.contains_key(id));
    }
    let Some(whole) = super::load(path) else { return Ok(lines) };
    let brain = super::seen_from(whole.clone(), here);
    for fact in &mut mission.facts {
        if let Some(i) = brain.at(&fact.id) {
            let mut entry = brain.entries[i].clone();
            // What this chat knows itself, it knows.
            if whole.entries[i].text == fact.text {
                entry.text.clone_from(&fact.text);
            }
            take(fact, &entry, brain.doubt[i].as_ref());
        }
    }
    for criterion in &mut mission.criteria {
        let belief = &mut criterion.belief;
        let weak = belief.derived_from.iter().filter_map(|id| brain.place(id)).find(|i| brain.entries[*i].gone || brain.entries[*i].state == "refuted" || brain.doubt[*i].is_some());
        match weak {
            Some(i) if belief.status == BeliefStatus::Current => belief.mark_suspect(&format!("{THROUGH}rests on {}, which no longer holds", brain.entries[i].id)),
            None if belief.status == BeliefStatus::Suspect && belief.note.starts_with(THROUGH) => (belief.status, belief.note) = (BeliefStatus::Current, String::new()),
            _ => {}
        }
    }
    let mut held = open.held();
    held.facts = mission.facts.iter().map(|f| (f.id.clone(), f.clone())).collect();
    held.rows = brain.rows;
    Ok(lines)
}

/// Attempts that a check or a standstill ended are entries: refuted, with
/// what failed, and laid aside once what they were about is proven.
fn attempts(path: &Path, mission: &Mission, trust: Trust) {
    let Some(brain) = super::load(path) else { return };
    let proven = |ids: &[String]| !ids.is_empty() && ids.iter().all(|id| mission.criteria.iter().any(|c| c.id == *id && c.is_met()));
    let changed: Vec<Entry> = mission.autonomy.attempts.iter().filter_map(|a| {
        let name = format!("{}:{}", mission.created_at, a.id);
        let (state, why) = if proven(&a.criteria) { ("dormant", format!("{} was proven later", a.criteria.join(", "))) } else { ("refuted", if a.untried.is_empty() { a.failure.clone() } else { format!("{} · untried: {}", a.failure, a.untried.join("; ")) }) };
        let old = brain.entries.iter().find(|e| e.also.contains(&name));
        // What somebody said of it since stands.
        if old.is_some_and(|e| e.gone || e.state != "refuted" || e.state == state) {
            return None;
        }
        let text = [&a.approach, &a.hypothesis].into_iter().find(|t| !t.is_empty()).cloned().unwrap_or_else(|| format!("attempt at {}", a.criteria.join(", ")));
        let new = || Entry { text, kind: "attempt".into(), trust, also: vec![name], created: a.ended.clone(), ..Default::default() };
        Some(Entry { state: state.into(), why, ..old.cloned().unwrap_or_else(new) })
    }).collect();
    if !changed.is_empty() {
        let _ = super::change(path, "Meccha", |draft| {
            changed.into_iter().for_each(|entry| { draft.put(entry); });
            Ok(())
        });
    }
}

/// What a brain is for that is begun for `asked`.
pub fn goal_of(asked: &str) -> String {
    crate::memory::entries::short(&crate::memory::codes::for_another_chat(asked), 600)
}

/// The notes to self and what failed, as a compaction leaves them: entries
/// too, so that a later chat or a helper has them. Work that is summed up has
/// grown: it gets its brain here when it has none, for `asked`, what the
/// person asked for first.
pub fn take_notes(ctx: &ToolContext, kept: &crate::in_view::Kept, asked: &str) {
    if ctx.depth > 0 {
        return;
    }
    let begun = || {
        if kept.notes.len() + kept.failed.len() < WORTH || asked.trim().is_empty() {
            return None;
        }
        let name = crate::memory::entries::short(&crate::memory::codes::for_another_chat(asked), 60);
        let path = super::begin(&super::root(&ctx.config_dir), &name, &goal_of(asked), "Meccha", &ctx.cwd).ok()?;
        ctx.state.brain.set(&ctx.session_dir, Some(path.clone()), "");
        Some(path)
    };
    let Some(path) = ctx.state.brain.path().or_else(begun) else { return };
    let session = &ctx.session_id;
    let untrusted = ctx.state.memory.tainted();
    let _ = super::change(&path, "main", |draft| {
        // What a summary told in passing is no finding for others.
        let all = kept.notes.iter().filter(|(_, text)| !text.starts_with(crate::told::LOOSE)).map(|(n, text)| ('N', *n, text, "note", "")).chain(kept.failed.iter().map(|(n, text)| ('W', *n, text, "did not work", "refuted")));
        let mut there = Vec::new();
        for (letter, n, text, kind, state) in all {
            let name = format!("{session}:{letter}{n}");
            let old = draft.brain.find(&format!("{letter}{n}"), session).map(|i| draft.brain.entries[i].clone());
            let trust = if untrusted { Trust::Untrusted } else { Trust::Trusted };
            let mut entry = old.unwrap_or_else(|| Entry { kind: kind.into(), state: state.into(), trust, also: vec![name.clone()], ..Default::default() });
            entry.text = crate::memory::codes::for_another_chat(text).into_owned();
            draft.put(entry);
            there.push(name);
        }
        // A note that is settled is no longer carried along.
        let mine = |e: &Entry| e.also.iter().any(|name| name.starts_with(&format!("{session}:N")) && !there.contains(name));
        let settled: Vec<Entry> = draft.brain.live().map(|i| &draft.brain.entries[i]).filter(|e| e.state.is_empty() && mine(e)).cloned().collect();
        for entry in settled {
            draft.put(Entry { state: "dormant".into(), why: "settled".into(), ..entry });
        }
        Ok(())
    });
}

/// The files, commands and pages an entry was seen in.
pub fn sources(entry: &Entry) -> Vec<String> {
    let mut out: Vec<String> = entry
        .evidence
        .iter()
        .filter_map(|e| match e {
            Evidence::File { path, .. } => Some(meccha_sys::path::shown(path)),
            Evidence::Command { command, .. } => Some(format!("`{command}`")),
            Evidence::Url { url, .. } => Some(url.clone()),
            Evidence::ToolResult { .. } => None,
        })
        .collect();
    if out.is_empty() && !entry.source.is_empty() {
        out.push(entry.source.clone());
    }
    out.dedup();
    out
}
