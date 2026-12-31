//! A brain: what one piece of work knows, as a web. It has a name and a goal,
//! belongs to the work and not to a folder, and can be opened again in any
//! later chat. Its entries (an idea, an experiment, a result, a place, a
//! fact of the mission) say how they stand; its links say how they hang
//! together, each in one direction and with a reason.
//!
//! One file per brain, `<config dir>/brains/<id>.jsonl`, only ever appended
//! to: each line is an entry or a link as it stood from then on. Reading it
//! folds the lines, so nothing is lost and "what changed since" is its tail.
//!
//! What is doubtful is never written down. It follows from the links: when
//! something is refuted, everything that rests on it is doubtful through all
//! steps, and when it holds again that has ended by itself.
//!
//! The agent and the person say what is linked. The program links by itself
//! only what it knows for certain: the command, file or page an entry was
//! seen in, and what a fact was derived from.
//!
//! A brain has a home, the folder it was begun in. There it is whole. Seen
//! from any other folder it is without the codes and passwords somebody put
//! down in it ([`seen_from`]), and it says where they stand. A folder where
//! nobody asked for it sees what was learned, not what it was for
//! ([`for_others`]).

use crate::evidence::{Belief, Evidence, Trust};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub mod due;
pub mod facts;
pub mod look;
#[cfg(test)]
mod tests;
pub mod tool;

pub const DIR: &str = "brains";
/// How an entry can stand; empty for one that is neither true nor false (a
/// place, a person).
pub const STATES: [&str; 5] = ["open", "under test", "holds", "refuted", "dormant"];
/// The links the program understands. Any other word is as good, for whoever
/// reads it.
pub const RESTS: &str = "rests on";
pub const SUPPORTS: &str = "supports";
pub const AGAINST: &str = "speaks against";
pub const REPLACES: &str = "replaces";

/// Entries without links, to measure what the links are worth. For tests of
/// Meccha only.
pub fn flat() -> bool {
    #[cfg(test)]
    if tests::FLAT.with(|flat| flat.get()) {
        return true;
    }
    std::env::var("MECCHA_BRAIN").is_ok_and(|v| v == "flat")
}

pub fn root(config_dir: &Path) -> PathBuf {
    config_dir.join(DIR)
}

/// What a brain is about.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct About {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub goal: String,
    #[serde(default)]
    pub begun: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub closed: bool,
    /// Its entries went into this one.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub into: String,
    /// Where it was worked on, its home first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folders: Vec<String>,
    /// The person wants it to stay where it was begun: no other folder finds
    /// it or is offered it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stays: bool,
}

impl About {
    /// The folder it was begun in.
    pub fn home(&self) -> &str {
        self.folders.first().map_or("", String::as_str)
    }

    /// What it is called where its name would tell its goal.
    fn handle(&self) -> String {
        format!("Work {}", self.id.rsplit('-').next().unwrap_or(""))
    }

    /// A mission's brain is named by the first words of its goal.
    fn named_by_goal(&self) -> bool {
        let name = self.name.trim_end_matches('…').trim_end();
        !name.is_empty() && crate::memory::entries::short(&self.goal, usize::MAX).starts_with(name)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub id: String,
    #[serde(default)]
    pub text: String,
    /// Any word: idea, experiment, result, source, place, rule, fact.
    #[serde(default)]
    pub kind: String,
    /// One of [`STATES`], or empty.
    #[serde(default)]
    pub state: String,
    /// Why it stands like that.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub why: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evidence: Vec<Evidence>,
    /// Other things it names as its ground (`ep:…`, `adr:0004`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cites: Vec<String>,
    /// Its own evidence no longer holds: a file it cites changed.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub broken: String,
    #[serde(default)]
    pub trust: Trust,
    /// The page or file it was taken from.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub source: String,
    #[serde(default)]
    pub created: String,
    #[serde(default)]
    pub updated: String,
    /// Who changed it last: `main`, `you`, `subagent …`.
    #[serde(default)]
    pub by: String,
    /// The helper's task it was found in.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub task: String,
    /// Other names it goes by (`<session>:N3`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub also: Vec<String>,
    /// Struck.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub gone: bool,
    /// It says the same as this one and stands in it: not shown by itself,
    /// kept with all it had, and its links count as that one's.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub into: String,
    /// A helper found it, and nobody else has looked at it yet.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unchecked: bool,
}

impl Entry {
    /// Still to be settled.
    pub fn is_open(&self) -> bool {
        matches!(self.state.as_str(), "open" | "under test")
    }

    /// Where it can be seen again; empty for a conclusion.
    pub fn seen_in(&self) -> String {
        Belief { evidence: self.evidence.clone(), source: self.source.clone(), ..Default::default() }.came_from()
    }
}

/// `from` rests on, supports, speaks against … `to`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Link {
    pub from: String,
    pub how: String,
    pub to: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub why: String,
    #[serde(default)]
    pub by: String,
    #[serde(default)]
    pub at: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub gone: bool,
}

/// One line of the file.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Row {
    #[serde(default)]
    at: String,
    #[serde(default)]
    by: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    about: Option<About>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    entry: Option<Entry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    link: Option<Link>,
}

/// What a line changed.
#[derive(Clone, Debug)]
pub enum Mark {
    /// An entry's place, and how it stood before (`None`: it is new).
    Entry(usize, Option<Box<Entry>>),
    Link(usize),
}

#[derive(Clone, Debug, Default)]
pub struct Brain {
    pub path: PathBuf,
    pub about: About,
    /// In the order they came; struck ones stay, marked.
    pub entries: Vec<Entry>,
    pub links: Vec<Link>,
    /// (time, who, what), oldest first.
    pub history: Vec<(String, String, Mark)>,
    /// Lines read: it grows with every change.
    pub rows: usize,
    pub updated: String,
    /// The highest number any id has.
    pub top: u64,
    index: HashMap<String, usize>,
    also: HashMap<String, usize>,
    /// (from, how, to) → its place in `links`.
    joined: HashMap<(String, String, String), usize>,
    /// Links that lead away from, and to, each entry.
    pub out: Vec<Vec<usize>>,
    pub into: Vec<Vec<usize>>,
    /// The entries that say the same as each and stand in it.
    pub holds: Vec<Vec<usize>>,
    /// Why an entry is doubtful, by its place.
    pub doubt: Vec<Option<String>>,
    /// The entry with text from outside that this one rests on.
    pub outside: Vec<Option<String>>,
    /// Seen from another folder: the entries something was left out of.
    pub left_out: HashSet<usize>,
    /// The folder where all of it stands, when anything was left out.
    pub elsewhere: Option<String>,
    /// Only what was learned is in here, and so many entries stand at home.
    pub learned_only: bool,
    pub rest: usize,
}

/// A link in the words the program understands, or as it was said.
pub fn how(raw: &str) -> String {
    let words = raw.replace(['_', '-'], " ").split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
    match words.as_str() {
        "rests on" | "depends on" | "based on" | "derived from" | "follows from" | "relies on" => RESTS.into(),
        "supports" | "backs" | "confirms" | "proves" => SUPPORTS.into(),
        "speaks against" | "against" | "contradicts" | "refutes" | "disproves" => AGAINST.into(),
        "replaces" | "supersedes" => REPLACES.into(),
        _ => words,
    }
}

/// A state as it is kept, or `None` for a word that is none.
pub fn state(raw: &str) -> Option<&'static str> {
    Some(match raw.trim().to_lowercase().replace(['_', '-'], " ").as_str() {
        "open" | "untested" | "new" => "open",
        "under test" | "testing" => "under test",
        "holds" | "supported" | "proven" | "confirmed" | "true" => "holds",
        "refuted" | "disproven" | "false" | "failed" => "refuted",
        "dormant" | "parked" => "dormant",
        _ => return None,
    })
}

fn number(id: &str) -> u64 {
    id.trim_start_matches(|c: char| c.is_ascii_alphabetic()).parse().unwrap_or(0)
}

impl Brain {
    fn fold(path: &Path, text: &str) -> Self {
        let mut out = Brain { path: path.to_path_buf(), ..Default::default() };
        // A line cut short by a crash is skipped; the others stand.
        for row in text.lines().filter_map(|line| serde_json::from_str::<Row>(line).ok()) {
            out.apply(row);
        }
        out.settle();
        out
    }

    fn apply(&mut self, row: Row) {
        self.rows += 1;
        if row.at > self.updated {
            self.updated.clone_from(&row.at);
        }
        if let Some(about) = row.about {
            self.about = about;
        }
        if let Some(entry) = row.entry {
            self.top = self.top.max(number(&entry.id));
            let place = self.index.get(&entry.id).copied();
            let i = place.unwrap_or(self.entries.len());
            for name in &entry.also {
                self.also.insert(name.clone(), i);
            }
            let before = match place {
                Some(i) => Some(Box::new(std::mem::replace(&mut self.entries[i], entry))),
                None => {
                    self.index.insert(entry.id.clone(), i);
                    self.entries.push(entry);
                    None
                }
            };
            self.history.push((row.at.clone(), row.by.clone(), Mark::Entry(i, before)));
        }
        if let Some(link) = row.link {
            let key = (link.from.clone(), link.how.clone(), link.to.clone());
            let i = match self.joined.get(&key) {
                Some(i) => {
                    self.links[*i] = link;
                    *i
                }
                None => {
                    self.joined.insert(key, self.links.len());
                    self.links.push(link);
                    self.links.len() - 1
                }
            };
            self.history.push((row.at, row.by, Mark::Link(i)));
        }
    }

    /// Work out what follows from the links.
    fn settle(&mut self) {
        let n = self.entries.len();
        (self.out, self.into) = (vec![Vec::new(); n], vec![Vec::new(); n]);
        self.holds = vec![Vec::new(); n];
        for i in (0..n).filter(|i| self.entries[*i].gone && !self.entries[*i].into.is_empty()) {
            if let Some(whole) = self.place(&self.entries[i].id).filter(|whole| *whole != i) {
                self.holds[whole].push(i);
            }
        }
        let mut known: HashSet<(usize, &str, usize)> = HashSet::new();
        for (i, link) in self.links.iter().enumerate().filter(|(_, l)| !l.gone) {
            let Some((from, to)) = self.ends(link) else { continue };
            if known.insert((from, &link.how, to)) {
                self.out[from].push(i);
                self.into[to].push(i);
            }
        }
        self.settle_doubt();
        self.settle_outside();
    }

    /// The entries at the other end of the links `how` that lead to `i`.
    pub fn from_which(&self, i: usize, how: &str) -> Vec<usize> {
        self.into[i].iter().filter(|l| self.links[**l].how == how).filter_map(|l| self.place(&self.links[*l].from)).collect()
    }

    /// The entries that the links `how` of `i` lead to.
    pub fn to_which(&self, i: usize, how: &str) -> Vec<usize> {
        self.out[i].iter().filter(|l| self.links[**l].how == how).filter_map(|l| self.place(&self.links[*l].to)).collect()
    }

    /// What fell or stood up again after `at`, and all that rests on it or
    /// was carried by it: news to whoever saw it before.
    pub fn turned_since(&self, at: &str) -> HashSet<usize> {
        let stands = |e: &Entry| (!e.gone || !e.into.is_empty()) && e.state != "refuted" && e.broken.is_empty();
        let mut next: Vec<usize> = self
            .history
            .iter()
            .rev()
            .take_while(|(when, ..)| when.as_str() > at)
            .filter_map(|(_, _, mark)| match mark {
                Mark::Entry(i, Some(old)) => (stands(old) != stands(&self.entries[*i])).then_some(*i),
                Mark::Entry(_, None) => None,
                Mark::Link(l) => Some(&self.links[*l]).filter(|l| l.how == REPLACES).and_then(|l| self.place(&l.to)),
            })
            .collect();
        let mut out: HashSet<usize> = next.iter().copied().collect();
        while let Some(i) = next.pop() {
            for j in self.from_which(i, RESTS).into_iter().chain(self.to_which(i, SUPPORTS)) {
                if out.insert(j) {
                    next.push(j);
                }
            }
        }
        out
    }

    fn settle_doubt(&mut self) {
        let n = self.entries.len();
        let mut doubt: Vec<Option<String>> = vec![None; n];
        // What no longer carries what rests on it: why, and where that began.
        let mut fell: Vec<Option<(String, usize)>> = vec![None; n];
        let mut next = VecDeque::new();
        for (i, entry) in self.entries.iter().enumerate() {
            let newer = self.from_which(i, REPLACES).into_iter().map(|j| &self.entries[j]).find(|e| !e.gone && e.state != "refuted");
            // What went into another falls with that one, not by itself.
            if entry.gone && !entry.into.is_empty() {
                continue;
            }
            let why = if entry.gone {
                "struck".to_string()
            } else if entry.state == "refuted" {
                "refuted".to_string()
            } else if let Some(newer) = newer {
                format!("replaced by {}", newer.id)
            } else if !entry.broken.is_empty() {
                entry.broken.clone()
            } else {
                continue;
            };
            if !entry.gone && entry.state != "refuted" {
                doubt[i] = Some(why.clone());
            }
            fell[i] = Some((why, i));
            next.push_back(i);
        }
        while let Some(at) = next.pop_front() {
            let (why, root) = fell[at].clone().unwrap_or_default();
            let id = &self.entries[at].id;
            for i in self.from_which(at, RESTS) {
                if fell[i].is_none() {
                    doubt[i] = Some(if root == at { format!("rests on {id}, {why}") } else { format!("rests on {id}, and that on {}, {why}", self.entries[root].id) });
                    fell[i] = Some((why.clone(), root));
                    next.push_back(i);
                }
            }
            for i in self.to_which(at, SUPPORTS) {
                let left = self.from_which(i, SUPPORTS).into_iter().any(|j| fell[j].is_none());
                if fell[i].is_none() && !left && !self.observed(i) {
                    let why = format!("nothing that still holds supports it ({id} was the last)");
                    doubt[i] = Some(why.clone());
                    fell[i] = Some((why, i));
                    next.push_back(i);
                }
            }
        }
        // A refutation can lose its own ground.
        for (i, entry) in self.entries.iter().enumerate().filter(|(_, e)| e.state == "refuted" && !e.gone && e.evidence.is_empty()) {
            let against = self.from_which(i, AGAINST);
            if !against.is_empty() && against.iter().all(|j| fell[*j].is_some()) {
                let ids: Vec<&str> = against.iter().map(|j| self.entries[*j].id.as_str()).collect();
                doubt[i] = Some(format!("what spoke against {} no longer holds: {}", entry.id, ids.join(", ")));
            }
        }
        self.doubt = doubt;
    }

    fn settle_outside(&mut self) {
        let mut via: Vec<Option<String>> = vec![None; self.entries.len()];
        let mut next: VecDeque<usize> = (0..self.entries.len()).filter(|i| self.entries[*i].trust == Trust::Untrusted).collect();
        while let Some(at) = next.pop_front() {
            let source = via[at].clone().unwrap_or_else(|| self.entries[at].id.clone());
            for i in self.from_which(at, RESTS).into_iter().chain(self.to_which(at, SUPPORTS)) {
                if via[i].is_none() && self.entries[i].trust != Trust::Untrusted {
                    via[i] = Some(source.clone());
                    next.push_back(i);
                }
            }
        }
        self.outside = via;
    }

    /// The place of an entry by its id, as `session` names it (`N3` is that
    /// session's note 3).
    pub fn find(&self, name: &str, session: &str) -> Option<usize> {
        let name = name.trim_matches(|c: char| !c.is_alphanumeric());
        let named = |name: &str| self.index.get(name).or_else(|| self.also.get(&format!("{session}:{name}"))).copied();
        named(name).or_else(|| named(&name.to_uppercase())).and_then(|i| self.place(&self.entries[i].id))
    }

    /// Where `id` stands: its own place, or that of the entry it went into.
    pub fn place(&self, id: &str) -> Option<usize> {
        let mut at = self.at(id)?;
        // Two that were drawn into each other at once end somewhere too.
        for _ in 0..16 {
            let entry = &self.entries[at];
            match self.at(&entry.into) {
                Some(next) if entry.gone && next != at => at = next,
                _ => break,
            }
        }
        Some(at)
    }

    /// The two ends of a link, as they stand now.
    pub fn ends(&self, link: &Link) -> Option<(usize, usize)> {
        self.place(&link.from).zip(self.place(&link.to)).filter(|(from, to)| from != to)
    }

    /// Of two that say the same: which the other goes into, and the other.
    /// The ledger's fact, then the person's word, what was checked, what was
    /// seen, what is no foreign text, and the one that says more.
    pub fn stronger(&self, a: usize, b: usize) -> (usize, usize) {
        let worth = |i: usize| {
            let e = &self.entries[i];
            (e.kind == facts::FACT, e.by == "you", !e.unchecked, self.observed(i), e.trust == Trust::Trusted, e.text.chars().count())
        };
        let (a, b) = (a.min(b), a.max(b));
        if worth(b) > worth(a) { (b, a) } else { (a, b) }
    }

    /// Whether it was seen itself, or one that stands in it was.
    pub fn observed(&self, i: usize) -> bool {
        !self.entries[i].evidence.is_empty() || self.holds.get(i).is_some_and(|of| of.iter().any(|j| !self.entries[*j].evidence.is_empty()))
    }

    pub fn at(&self, id: &str) -> Option<usize> {
        self.index.get(id).copied()
    }

    pub fn live(&self) -> impl Iterator<Item = usize> + '_ {
        (0..self.entries.len()).filter(|i| !self.entries[*i].gone)
    }

    /// As another folder may see it.
    fn without_codes(&self) -> Self {
        use crate::memory::codes::for_another_chat;
        /// Whether something was left out of `text` by this.
        fn clean(text: &mut String) -> bool {
            let new = match for_another_chat(text) {
                std::borrow::Cow::Borrowed(_) => return false,
                std::borrow::Cow::Owned(new) => new,
            };
            let left = new != *text;
            *text = new;
            left
        }
        fn clean_entry(e: &mut Entry) -> bool {
            let mut texts = vec![&mut e.text, &mut e.why, &mut e.source, &mut e.task, &mut e.broken];
            texts.extend(e.cites.iter_mut());
            for one in &mut e.evidence {
                match one {
                    Evidence::ToolResult { excerpt, .. } => texts.push(excerpt),
                    Evidence::File { .. } => {}
                    Evidence::Command { command, excerpt, .. } => texts.extend([command, excerpt]),
                    Evidence::Url { url, quote } => texts.extend([url, quote]),
                }
            }
            texts.into_iter().fold(false, |left, text| clean(text) || left)
        }
        let mut out = self.clone();
        let mut left = clean(&mut out.about.name);
        left |= clean(&mut out.about.goal);
        for (i, entry) in out.entries.iter_mut().enumerate() {
            if clean_entry(entry) {
                out.left_out.insert(i);
            }
        }
        for link in &mut out.links {
            left |= clean(&mut link.why);
        }
        for (_, _, mark) in &mut out.history {
            if let Mark::Entry(_, Some(old)) = mark {
                left |= clean_entry(old);
            }
        }
        out.elsewhere = (left || !out.left_out.is_empty()).then(|| self.about.home().to_string());
        // Why something is doubtful may repeat what was left out.
        out.settle();
        out
    }

    /// Only what was learned, without what the work was for. What the rest
    /// made doubtful stays so.
    fn only_learned(&self) -> Self {
        let whole = |i: usize| self.place(&self.entries[i].id).unwrap_or(i);
        let goes = |i: &usize| !self.entries[whole(*i)].gone && tool::learned(&self.entries[whole(*i)]) && tool::learned(&self.entries[*i]);
        let kept: Vec<usize> = (0..self.entries.len()).filter(goes).collect();
        let place: HashMap<usize, usize> = kept.iter().enumerate().map(|(new, old)| (*old, new)).collect();
        // The task it came up in is as much the person's request as the goal.
        let without_task = |entry: &Entry| Entry { task: String::new(), ..entry.clone() };
        let mut out = Brain { path: self.path.clone(), about: self.about.clone(), rows: self.rows, updated: self.updated.clone(), top: self.top, elsewhere: self.elsewhere.clone(), learned_only: true, ..Default::default() };
        if out.about.named_by_goal() {
            out.about.name = out.about.handle();
        }
        out.about.goal.clear();
        out.entries = kept.iter().map(|i| without_task(&self.entries[*i])).collect();
        out.index = out.entries.iter().enumerate().map(|(i, e)| (e.id.clone(), i)).collect();
        out.also = self.also.iter().filter_map(|(name, i)| Some((name.clone(), *place.get(i)?))).collect();
        let mut links: HashMap<usize, usize> = HashMap::new();
        for (i, link) in self.links.iter().enumerate() {
            if out.index.contains_key(&link.from) && out.index.contains_key(&link.to) {
                links.insert(i, out.links.len());
                out.links.push(link.clone());
            }
        }
        for (at, by, mark) in &self.history {
            let mark = match mark {
                Mark::Entry(i, old) => place.get(i).map(|i| Mark::Entry(*i, old.as_ref().filter(|old| tool::learned(old)).map(|old| Box::new(without_task(old))))),
                Mark::Link(i) => links.get(i).map(|i| Mark::Link(*i)),
            };
            out.history.extend(mark.map(|mark| (at.clone(), by.clone(), mark)));
        }
        out.settle();
        out.doubt = kept.iter().map(|i| self.doubt[*i].clone()).collect();
        out.outside = kept.iter().map(|i| self.outside[*i].clone()).collect();
        out.rest = self.live().count() - out.live().count();
        out
    }

    /// How much more there is at home, for an answer that shows what was
    /// learned.
    pub fn where_the_rest_is(&self) -> String {
        if self.rest == 0 {
            return String::new();
        }
        let home = if self.about.home().is_empty() { "the folder it was begun in" } else { self.about.home() };
        format!("\n{} more {} in “{}” at its home, {home}. all=true shows that too, without codes: for when the person asked for this brain.", self.rest, if self.rest == 1 { "entry stands" } else { "entries stand" }, self.about.name)
    }

    /// Where the rest stands, for an answer in which something is left out.
    pub fn where_it_stands(&self, said: &str) -> String {
        match &self.elsewhere {
            Some(home) if said.contains(crate::memory::codes::LEFT_OUT) => format!(
                "\n{}: a code or a password. It is shown only in {}, where “{}” was begun; the person can look there, or say it.",
                crate::memory::codes::LEFT_OUT,
                if home.is_empty() { "the folder" } else { home },
                self.about.name
            ),
            _ => String::new(),
        }
    }
}

/// By file and which view: what it was made of, and what was made.
type Shown = HashMap<(PathBuf, bool), (Arc<Brain>, Arc<Brain>)>;
static SHOWN: Mutex<Option<Shown>> = Mutex::new(None);

/// The view of `brain` that `make` makes, once for each state of it.
fn view(brain: Arc<Brain>, learned: bool, make: fn(&Brain) -> Brain) -> Arc<Brain> {
    let mut shown = SHOWN.lock().unwrap_or_else(|p| p.into_inner());
    let shown = shown.get_or_insert_with(HashMap::new);
    let key = (brain.path.clone(), learned);
    if let Some((_, copy)) = shown.get(&key).filter(|(of, _)| Arc::ptr_eq(of, &brain)) {
        return copy.clone();
    }
    let copy = Arc::new(make(&brain));
    shown.insert(key, (brain, copy.clone()));
    copy
}

/// What a folder where nobody asked for `brain` may know of it: what was
/// learned, by its name, and not its goal, which is often the person's own
/// request. `brain` as [`seen_from`] gives it.
pub fn for_others(brain: &Arc<Brain>) -> Arc<Brain> {
    if brain.learned_only { brain.clone() } else { view(brain.clone(), true, Brain::only_learned) }
}

/// `brain` as an agent in the folder `here` sees it: whole at home, without
/// codes and passwords everywhere else, also where it was opened. Every way
/// to an agent goes through this; only the person's own view does not.
pub fn seen_from(brain: Arc<Brain>, here: &Path) -> Arc<Brain> {
    if brain.about.home() == here.display().to_string() {
        return brain;
    }
    view(brain, false, Brain::without_codes)
}

// ── Reading and writing ─────────────────────────────────────────────────

type Known = (u64, Option<std::time::SystemTime>, Arc<Brain>);
static READ: Mutex<Option<HashMap<PathBuf, Known>>> = Mutex::new(None);

/// The brain in this file; read again only when the file changed.
pub fn load(path: &Path) -> Option<Arc<Brain>> {
    let meta = std::fs::metadata(path).ok()?;
    let (len, time) = (meta.len(), meta.modified().ok());
    let known = READ.lock().unwrap_or_else(|p| p.into_inner()).as_ref().and_then(|all| all.get(path)).filter(|k| k.0 == len && k.1 == time).map(|k| k.2.clone());
    if known.is_some() {
        return known;
    }
    let bytes = std::fs::read(path).ok()?;
    let brain = Arc::new(Brain::fold(path, &String::from_utf8_lossy(&bytes)));
    READ.lock().unwrap_or_else(|p| p.into_inner()).get_or_insert_with(HashMap::new).insert(path.to_path_buf(), (len, time, brain.clone()));
    Some(brain)
}

/// Every brain there is, the one worked on last first.
pub fn all(root: &Path) -> Vec<Arc<Brain>> {
    let files = std::fs::read_dir(root).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "jsonl"));
    let mut out: Vec<Arc<Brain>> = files.filter_map(|p| load(&p)).filter(|b| !b.about.id.is_empty()).collect();
    out.sort_by(|a, b| b.updated.cmp(&a.updated).then_with(|| a.about.id.cmp(&b.about.id)));
    out
}

/// Those an agent in the folder `here` may know of, as it sees them.
pub fn all_from(root: &Path, here: &Path) -> Vec<Arc<Brain>> {
    let at_home = here.display().to_string();
    all(root).into_iter().filter(|b| !b.about.stays || b.about.home() == at_home).map(|b| seen_from(b, here)).collect()
}

/// One of `all` by its name or id.
fn pick(all: &[Arc<Brain>], name: &str) -> Option<Arc<Brain>> {
    // From another folder it has the name without what was left out.
    let short = crate::memory::codes::for_another_chat(name.trim()).to_lowercase();
    let name = name.trim().to_lowercase();
    let is = |b: &&Arc<Brain>| b.about.into.is_empty() && (b.about.id == name || b.about.handle().to_lowercase() == name || [&name, &short].contains(&&b.about.name.to_lowercase()));
    all.iter().find(|b| is(b) && !b.about.closed).or_else(|| all.iter().find(is)).cloned()
}

/// One by its name or id, whole: for the person.
pub fn named(root: &Path, name: &str) -> Option<Arc<Brain>> {
    pick(&all(root), name)
}

/// The same for an agent in the folder `here`.
pub fn named_from(root: &Path, name: &str, here: &Path) -> Option<Arc<Brain>> {
    pick(&all_from(root, here), name)
}

pub fn begin(root: &Path, name: &str, goal: &str, by: &str, cwd: &Path) -> Result<PathBuf> {
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    if name.is_empty() {
        bail!("a brain needs a name");
    }
    let slug: String = crate::fieldnotes::slug(&name).chars().take(40).collect();
    let id = format!("{}-{}", slug.trim_matches('-'), &uuid::Uuid::new_v4().simple().to_string()[..6]);
    let at = crate::evidence::now_iso();
    let about = About { id: id.clone(), name, goal: goal.trim().to_string(), begun: at.clone(), folders: vec![cwd.display().to_string()], ..Default::default() };
    let path = root.join(format!("{id}.jsonl"));
    crate::memory::clear::barred(&path)?;
    crate::daemon::append_jsonl_synced(&path, &Row { at, by: by.to_string(), about: Some(about), ..Default::default() })?;
    Ok(path)
}

/// Changes to a brain that are written together.
pub struct Draft {
    pub brain: Brain,
    rows: Vec<Row>,
    by: String,
    at: String,
}

impl Draft {
    fn row(&mut self, row: Row) {
        let row = Row { at: self.at.clone(), by: self.by.clone(), ..row };
        self.brain.apply(row.clone());
        self.rows.push(row);
    }

    /// The entry `id` stands in `whole` from now on. Nothing of it is lost:
    /// [`Draft::apart`] has it back as it was. Its own row says who found it
    /// and when, and that stays.
    pub fn draw(&mut self, id: &str, whole: &str) -> bool {
        let (Some(i), Some(to)) = (self.brain.at(id), self.brain.place(whole)) else { return false };
        // A fact of the ledger is not a line of its own to put away.
        if i == to || self.brain.entries[i].gone || self.brain.entries[i].kind == facts::FACT {
            return false;
        }
        let into = self.brain.entries[to].id.clone();
        self.row(Row { entry: Some(Entry { gone: true, into, ..self.brain.entries[i].clone() }), ..Default::default() });
        true
    }

    /// Two entries that are said to be the same become one: the stronger
    /// stays. Its id and the other's, or what forbids it, which is asked of
    /// all that stand in either of them too.
    pub fn make_one(&mut self, a: usize, b: usize) -> std::result::Result<(String, String), &'static str> {
        use crate::memory::same::{apart, Said};
        let brain = &self.brain;
        let all = |i: usize| std::iter::once(i).chain(brain.holds[i].iter().copied()).map(|i| Said::read(&brain.entries[i].text)).collect::<Vec<_>>();
        let (ones, others) = (all(a), all(b));
        if let Some(why) = ones.iter().find_map(|x| others.iter().find_map(|y| apart(x, y))) {
            return Err(why);
        }
        let (whole, part) = brain.stronger(a, b);
        let (whole, part) = (brain.entries[whole].id.clone(), brain.entries[part].id.clone());
        if !self.draw(&part, &whole) {
            return Err("both are facts of the ledger");
        }
        self.brain.settle();
        Ok((whole, part))
    }

    /// An entry that went into another stands by itself again.
    pub fn apart(&mut self, id: &str) -> bool {
        let Some(old) = self.brain.at(id).map(|i| self.brain.entries[i].clone()).filter(|e| e.gone && !e.into.is_empty()) else { return false };
        self.row(Row { entry: Some(Entry { gone: false, into: String::new(), ..old }), ..Default::default() });
        true
    }

    pub fn free_id(&self, letter: char) -> String {
        format!("{letter}{}", self.brain.top + 1)
    }

    /// Put an entry down, or change the one with its id. Its id.
    pub fn put(&mut self, mut entry: Entry) -> String {
        if entry.id.is_empty() {
            entry.id = self.free_id('E');
        }
        let id = entry.id.clone();
        if entry.created.is_empty() {
            entry.created.clone_from(&self.at);
        }
        // Nothing new: no line.
        let same = |old: &Entry| *old == Entry { updated: old.updated.clone(), by: old.by.clone(), ..entry.clone() };
        if self.brain.at(&id).is_some_and(|i| same(&self.brain.entries[i])) {
            return id;
        }
        entry.updated.clone_from(&self.at);
        entry.by.clone_from(&self.by);
        self.row(Row { entry: Some(entry), ..Default::default() });
        id
    }

    /// Link two entries, or with `gone` take the link away. Whether that
    /// changed anything.
    pub fn link(&mut self, from: &str, how: &str, to: &str, why: &str, gone: bool) -> bool {
        if flat() {
            return false;
        }
        let key = (from.to_string(), self::how(how), to.to_string());
        if gone {
            // Also the one that came with an entry that stands in one of them.
            let ends = self.brain.place(from).zip(self.brain.place(to));
            let all: Vec<Link> = self.brain.links.iter().filter(|l| !l.gone && l.how == key.1 && ends.is_some() && self.brain.ends(l) == ends).cloned().collect();
            for link in &all {
                self.row(Row { link: Some(Link { gone: true, by: self.by.clone(), at: self.at.clone(), ..link.clone() }), ..Default::default() });
            }
            return !all.is_empty();
        }
        let known = self.brain.joined.get(&key).map(|i| &self.brain.links[*i]);
        let news = match known {
            Some(link) => link.gone || !why.is_empty() && link.why != why,
            None => true,
        };
        if !news || from == to || key.1.is_empty() || self.brain.at(from).is_none() || self.brain.at(to).is_none() {
            return false;
        }
        let why = if why.is_empty() { known.map(|l| l.why.clone()).unwrap_or_default() } else { why.to_string() };
        let link = Link { from: key.0, how: key.1, to: key.2, why, by: self.by.clone(), at: self.at.clone(), gone: false };
        self.row(Row { link: Some(link), ..Default::default() });
        true
    }

    pub fn about(&mut self, about: About) {
        if about != self.brain.about {
            self.row(Row { about: Some(about), ..Default::default() });
        }
    }
}

/// What a change did to what rests on it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Moved {
    /// Now doubtful, each with the reason.
    pub doubtful: Vec<(String, String)>,
    /// Doubtful before, and no longer.
    pub clear: Vec<String>,
}

impl Moved {
    fn between(old: &Brain, new: &Brain) -> Self {
        let mut out = Moved::default();
        for i in new.live() {
            let id = &new.entries[i].id;
            let before = old.at(id).is_some_and(|i| old.doubt[i].is_some());
            match &new.doubt[i] {
                Some(why) if !before => out.doubtful.push((id.clone(), why.clone())),
                None if before && new.entries[i].state != "refuted" => out.clear.push(id.clone()),
                _ => {}
            }
        }
        out
    }

    /// For whoever made the change; without those in `told`.
    pub fn lines(&self, told: &dyn Fn(&str) -> bool) -> Vec<String> {
        let mut out = Vec::new();
        let doubtful: Vec<String> = self.doubtful.iter().filter(|(id, _)| !told(id)).map(|(id, why)| format!("{id} ({})", crate::memory::codes::for_another_chat(why))).collect();
        if !doubtful.is_empty() {
            out.push(format!("Now doubtful: {}", doubtful.join("; ")));
        }
        let clear: Vec<&str> = self.clear.iter().filter(|id| !told(id)).map(String::as_str).collect();
        if !clear.is_empty() {
            out.push(format!("No longer doubtful: {}", clear.join(", ")));
        }
        out
    }
}

/// Change the brain in `path`. Others may write to it at the same time: it is
/// read afresh under a lock, and only lines are added.
pub fn change<T>(path: &Path, by: &str, work: impl FnOnce(&mut Draft) -> Result<T>) -> Result<(T, Moved)> {
    crate::memory::clear::barred(path)?;
    let _lock = crate::config::lock_beside(path)?;
    let old = load(path).with_context(|| format!("no brain in {}", path.display()))?;
    let mut draft = Draft { brain: (*old).clone(), rows: Vec::new(), by: by.to_string(), at: crate::evidence::now_iso() };
    let out = work(&mut draft)?;
    if draft.rows.is_empty() {
        return Ok((out, Moved::default()));
    }
    let lines = draft.rows.iter().map(|row| Ok(crate::security::secrets::redact_persisted(&serde_json::to_string(row)?).into_owned())).collect::<Result<Vec<_>>>()?;
    crate::durable::append_line(path, &lines.join("\n"), true).with_context(|| format!("writing {}", path.display()))?;
    draft.brain.settle();
    Ok((out, Moved::between(&old, &draft.brain)))
}

/// Everything in `other` goes into the brain in `path`; `other` is closed and
/// says where it went. How many entries came.
pub fn merge(path: &Path, other: &Path, by: &str) -> Result<usize> {
    if path == other {
        bail!("that is the same brain");
    }
    let theirs = load(other).context("the other brain is gone")?;
    let ours = load(path).context("the brain is gone")?;
    // What stands only in one folder would be whole in another.
    if ours.about.home() != theirs.about.home() {
        let seen = theirs.without_codes();
        if theirs.about.stays {
            bail!("“{}” is to stay in its folder; do=beside reads it beside this one there", seen.about.name);
        }
        if seen.elsewhere.is_some() {
            bail!("“{}” has a code or a password that stands only in {}; do=beside reads it beside this one", seen.about.name, theirs.about.home());
        }
    }
    let mut came = 0;
    let (into, _) = change(path, by, |draft| {
        let mut names: HashMap<String, String> = HashMap::new();
        // Those that stand in another come after it, and stay in it.
        let drawn = (0..theirs.entries.len()).filter(|i| theirs.entries[*i].gone && !theirs.entries[*i].into.is_empty());
        for entry in theirs.live().chain(drawn).map(|i| &theirs.entries[i]) {
            let mut entry = entry.clone();
            if entry.gone {
                let Some(whole) = theirs.place(&entry.id).and_then(|i| names.get(&theirs.entries[i].id)) else { continue };
                entry.into.clone_from(whole);
            }
            let same = draft.brain.live().find(|i| draft.brain.entries[*i].text == entry.text).filter(|_| !entry.gone).map(|i| draft.brain.entries[i].id.clone());
            let id = match same {
                Some(id) => id,
                None => {
                    let letter = entry.id.chars().next().filter(char::is_ascii_alphabetic).unwrap_or('E');
                    let id = if draft.brain.at(&entry.id).is_none() { entry.id.clone() } else { draft.free_id(letter) };
                    came += usize::from(!entry.gone);
                    draft.put(Entry { id, ..entry.clone() })
                }
            };
            names.insert(entry.id, id);
        }
        for link in theirs.links.iter().filter(|l| !l.gone) {
            if let (Some(from), Some(to)) = (names.get(&link.from), names.get(&link.to)) {
                draft.link(from, &link.how, to, &link.why, false);
            }
        }
        let mut about = draft.brain.about.clone();
        about.stays |= theirs.about.stays;
        for folder in &theirs.about.folders {
            if !about.folders.contains(folder) {
                about.folders.push(folder.clone());
            }
        }
        draft.about(about);
        Ok(draft.brain.about.id.clone())
    })?;
    change(other, by, |draft| {
        let about = About { closed: true, into, ..draft.brain.about.clone() };
        draft.about(about);
        Ok(())
    })?;
    Ok(came)
}

/// Look again at the files entries were seen in: one that changed since makes
/// its entry doubtful, one that is back as it was ends that.
pub fn recheck(path: &Path, cwd: &Path) -> Vec<String> {
    let Some(brain) = load(path) else { return Vec::new() };
    let mut probe = crate::evidence::FsProbe { cwd: cwd.to_path_buf() };
    let mut news: Vec<(String, String)> = Vec::new();
    for entry in brain.live().map(|i| &brain.entries[i]).filter(|e| e.evidence.iter().any(|x| matches!(x, Evidence::File { .. }))) {
        let mut belief = Belief { id: entry.id.clone(), evidence: entry.evidence.clone(), ..Default::default() };
        let broken = match crate::evidence::recheck(&mut belief, &mut probe) {
            crate::evidence::Recheck::Failed(why) => why,
            crate::evidence::Recheck::Confirmed => String::new(),
            crate::evidence::Recheck::Unverifiable => continue,
        };
        if broken != entry.broken {
            news.push((entry.id.clone(), broken));
        }
    }
    if news.is_empty() {
        return Vec::new();
    }
    let changed: HashSet<String> = news.iter().map(|(id, _)| id.clone()).collect();
    let done = change(path, "Meccha", |draft| {
        for (id, broken) in &news {
            if let Some(i) = draft.brain.at(id) {
                let entry = Entry { broken: broken.clone(), ..draft.brain.entries[i].clone() };
                draft.put(entry);
            }
        }
        Ok(())
    });
    let mut out: Vec<String> = news.iter().map(|(id, why)| if why.is_empty() { format!("{id} stands again: its file is as it was") } else { format!("{id} is doubtful: {why}") }).collect();
    out.extend(done.map(|(_, moved)| moved.lines(&|id| changed.contains(id))).unwrap_or_default());
    out
}
