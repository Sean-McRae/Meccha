//! What a person does to long-term memory by hand: forget, say anew, let hold
//! everywhere or in one folder, link, join. Every change says in one sentence
//! what it did, short enough to be spoken, and can be taken back.

use super::entries::{self, Drawn, Entry};
use super::{credit, notes, registers, Scope, Trust};
use crate::evolve::{self, Lesson};
use anyhow::{bail, ensure, Context, Result};
use std::path::{Path, PathBuf};

/// Files as they were before a change and after it.
pub struct Did {
    pub said: String,
    files: Vec<(PathBuf, Option<Vec<u8>>, Option<Vec<u8>>)>,
    /// A lesson that is in the open chat's prompt, before and after.
    pub lesson: Option<(Option<Lesson>, Option<Lesson>)>,
}

pub enum Act<'a> {
    Forget,
    /// Everywhere, or only in the open folder.
    Reach(bool),
    Change(&'a str),
    Link(&'a Entry),
    Unlink(&'a Entry),
    /// The other goes into this one, which says these words from then on.
    Join(&'a Entry, &'a str),
    /// The other goes into this one, which stays as it is; how, as in
    /// [`entries::Drawn`]. With `against` both stay.
    Draw(&'a Entry, &'a str),
    /// What went into it stands by itself again.
    Apart,
}

/// Where memory is written: Meccha's own store of the open folder, the store
/// lessons go to, and the one that holds everywhere.
pub struct Place {
    own: PathBuf,
    lessons: PathBuf,
    global: PathBuf,
}

const LESSONS: &str = "notes/feedback.md";

impl Place {
    pub fn of(config_dir: &Path, cwd: &Path) -> Self {
        Self { own: super::own::written(cwd)[0].clone(), lessons: evolve::feedback_path(cwd), global: super::global_root(config_dir) }
    }

    /// The store something goes to when it is to hold there.
    fn store(&self, everywhere: bool) -> &Path {
        if everywhere { &self.global } else { &self.own }
    }
}

fn quoted(entry: &Entry) -> String {
    format!("“{}”", entries::short(&entry.text, 200))
}

/// Do it. Nothing is changed when it fails.
pub fn run(place: &Place, entry: &Entry, act: &Act<'_>) -> Result<Did> {
    if entry.carried {
        bail!("{} came with its folder; it is changed in {}", quoted(entry), entry.file.display());
    }
    super::clear::barred(&entry.file)?;
    let said = match act {
        Act::Forget => format!("Forgot {}", quoted(entry)),
        Act::Reach(true) => format!("{} holds everywhere now", quoted(entry)),
        Act::Reach(false) => format!("{} holds only in this folder now", quoted(entry)),
        Act::Change(words) => format!("It says “{}” now", entries::short(words, 200)),
        Act::Link(to) => format!("Linked {} with {}", quoted(entry), quoted(to)),
        Act::Unlink(to) => format!("{} and {} are no longer linked", quoted(entry), quoted(to)),
        Act::Join(_, words) => format!("The two are one now: “{}”", entries::short(words, 200)),
        Act::Draw(other, "against") => format!("{} and {} disagree", quoted(entry), quoted(other)),
        Act::Draw(other, _) => format!("{} stands in {} now", quoted(other), quoted(entry)),
        Act::Apart => format!("What went into {} stands by itself again", quoted(entry)),
    };
    let paths = touched(place, entry, act);
    let before: Vec<Option<Vec<u8>>> = paths.iter().map(|p| std::fs::read(p).ok()).collect();
    let done = match act {
        Act::Forget => forget(entry),
        Act::Reach(everywhere) => reach(place, entry, *everywhere),
        Act::Change(words) => change(entry, words),
        Act::Link(to) => links(entry, to, true),
        Act::Unlink(to) => links(entry, to, false),
        Act::Join(other, words) => change(entry, words).and_then(|()| draw(&Entry { name: name_of(entry, words), ..entry.clone() }, other, "same")),
        Act::Draw(other, how) => draw(entry, other, how),
        Act::Apart => parted(entry),
    };
    // Under new words it has a new name, and what went into it goes along.
    let done = done.and_then(|()| match act {
        Act::Change(words) | Act::Join(_, words) => renamed(entry, &name_of(entry, words)),
        _ => Ok(()),
    });
    if let Err(err) = done {
        for (path, before) in paths.iter().zip(&before) {
            restore(path, before.as_deref())?;
        }
        return Err(err);
    }
    let files = paths.into_iter().zip(before).map(|(path, before)| { let after = std::fs::read(&path).ok(); (path, before, after) }).filter(|(_, before, after)| before != after).collect::<Vec<_>>();
    let old = || Lesson { lesson: entry.whole.clone(), created_at: entry.created.clone() };
    let lesson = (entry.kind == "asked").then(|| match act {
        Act::Forget => Some((Some(old()), None)),
        Act::Change(words) | Act::Join(_, words) => Some((Some(old()), Some(Lesson { lesson: line(words), created_at: chrono::Utc::now().to_rfc3339() }))),
        _ => None,
    });
    Ok(Did { said, files, lesson: lesson.flatten() })
}

impl Did {
    /// Something that changed files itself, to be taken back like the rest.
    pub fn new(said: String, files: Vec<(PathBuf, Option<Vec<u8>>, Option<Vec<u8>>)>) -> Self {
        Self { said, files, lesson: None }
    }

    /// Everything as it was; refused when it changed again since.
    pub fn back(&self) -> Result<()> {
        self.files.iter().try_for_each(|(path, _, _)| super::clear::barred(path))?;
        ensure!(self.files.iter().all(|(path, _, after)| std::fs::read(path).ok() == *after), "It has changed since, so it was left as it is");
        self.files.iter().try_for_each(|(path, before, _)| restore(path, before.as_deref()))
    }
}

/// The lesson `old` in a chat's prompt becomes `new`, or leaves it. Ones
/// loaded at the start are `- text (day)` rows; ones added since are
/// `- Learned lesson: text`.
pub fn in_prompt(prompt: &mut String, old: Option<&Lesson>, new: Option<&Lesson>) {
    let added = new.map(|n| format!("- Learned lesson: {}\n", n.lesson)).unwrap_or_default();
    if let Some(old) = old {
        let (text, day) = (old.lesson.trim(), old.created_at.get(..10).unwrap_or(""));
        for row in [format!("\n- Learned lesson: {text}\n"), format!("\n- {text} ({day})\n"), format!("\n- {text}\n")] {
            if prompt.contains(&row) {
                *prompt = prompt.replacen(&row, &format!("\n{added}"), 1);
                return;
            }
        }
    }
    if !added.is_empty() {
        prompt.push_str(&format!("\n{added}"));
    }
}

fn restore(path: &Path, bytes: Option<&[u8]>) -> Result<()> {
    match bytes {
        Some(bytes) if std::fs::read(path).ok().as_deref() != Some(bytes) => {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            crate::durable::write_atomic(path, bytes, None)?;
        }
        None if path.exists() => std::fs::remove_file(path)?,
        _ => {}
    }
    Ok(())
}

/// Every file the act may change.
fn touched(place: &Place, entry: &Entry, act: &Act<'_>) -> Vec<PathBuf> {
    let mut out = vec![entry.file.clone(), entry.store.join("INDEX.md"), entry.store.join(LESSONS), entry.store.join(registers::CONFLICTS)];
    match act {
        Act::Reach(everywhere) => out.extend(target(place, entry, *everywhere).ok().into_iter().chain([place.store(*everywhere).join(registers::CONFLICTS)])),
        Act::Link(to) | Act::Unlink(to) => out.extend([to.file.clone(), to.store.join(LESSONS)]),
        Act::Join(to, _) | Act::Draw(to, _) => out.extend([to.file.clone(), to.store.join("INDEX.md")]),
        Act::Apart => out.extend(entry.drawn.iter().map(|row| row.file.clone())),
        _ => {}
    }
    out.push(super::own::books(&entry.store).join(entries::DRAWN));
    out.sort();
    out.dedup();
    out
}

/// The file an entry stands in when it holds there.
fn target(place: &Place, entry: &Entry, everywhere: bool) -> Result<PathBuf> {
    let store = place.store(everywhere);
    Ok(match entry.kind {
        "asked" if everywhere => store.join(LESSONS),
        "asked" => place.lessons.clone(),
        "told" | "fact" => store.join(registers::CLAIMS),
        "learned" => store.join(super::consolidate::LEARNINGS),
        "note" => {
            let rel = if entry.about.contains('/') { entry.about.clone() } else { format!("notes/{}", entry.about) };
            let stem = rel.trim_end_matches(".md");
            // Another note may have the name there.
            (1..).map(|n| store.join(if n == 1 { rel.clone() } else { format!("{stem}-{n}.md") })).find(|p| !p.exists()).unwrap_or_default()
        }
        _ => bail!("{} belongs to its folder", quoted(entry)),
    })
}

fn line(words: &str) -> String {
    words.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The name an entry has once it says `words`.
fn name_of(entry: &Entry, words: &str) -> String {
    match entry.kind {
        "asked" => credit::lesson_id(&line(words)),
        "learned" => credit::learning_row(&format!("- {}", line(words))).map(|(name, ..)| name).unwrap_or_default(),
        _ => entry.name.clone(),
    }
}

fn renamed(entry: &Entry, name: &str) -> Result<()> {
    let rows = entries::drawn(&entry.store);
    if name == entry.name || !rows.iter().any(|row| row.into == entry.name) {
        return Ok(());
    }
    keep_drawn(&entry.store, rows.into_iter().map(|row| if row.into == entry.name { Drawn { into: name.to_string(), ..row } } else { row }))
}

fn keep_drawn(store: &Path, rows: impl Iterator<Item = Drawn>) -> Result<()> {
    let text = rows.map(|row| Ok(format!("{}\n", serde_json::to_string(&row)?))).collect::<Result<String>>()?;
    crate::durable::write_atomic(&super::own::books(store).join(entries::DRAWN), text.as_bytes(), None)?;
    Ok(())
}

/// `other` goes into `entry` with all it had.
fn draw(entry: &Entry, other: &Entry, how: &str) -> Result<()> {
    ensure!(!other.carried, "{} came with its folder and stays there", quoted(other));
    let raw = match other.kind {
        "told" | "fact" => registers::claim_history(&other.store).into_iter().rev().map(|l| l.claim).find(|c| c.key == other.about && !c.retracted).map(|c| serde_json::to_string(&c)).transpose()?.unwrap_or_default(),
        "learned" => std::fs::read_to_string(&other.file)?.lines().find(|row| credit::learning_row(row).is_some_and(|(name, ..)| name == other.name)).unwrap_or_default().to_string(),
        "note" => std::fs::read_to_string(&other.file)?,
        _ => String::new(),
    };
    let row = Drawn {
        at: chrono::Utc::now().to_rfc3339(),
        how: how.to_string(),
        into: entry.name.clone(),
        kind: other.kind.to_string(),
        name: other.name.clone(),
        text: other.whole.clone(),
        about: other.about.clone(),
        created: other.created.clone(),
        trust: other.trust.to_string(),
        sources: other.sources.clone(),
        file: other.file.clone(),
        raw,
    };
    // What stood in the other comes along.
    let mut rows = entries::drawn(&entry.store);
    let came: Vec<Drawn> = if how == "against" { Vec::new() } else { entries::drawn(&other.store).into_iter().filter(|r| r.into == other.name).map(|r| Drawn { into: entry.name.clone(), ..r }).collect() };
    if entry.store == other.store && !came.is_empty() {
        rows.retain(|r| r.into != other.name);
    }
    rows.push(row);
    rows.extend(came);
    keep_drawn(&entry.store, rows.into_iter())?;
    if how == "against" { Ok(()) } else { forget(other) }
}

/// Everything that went into `entry` is put back where it stood.
fn parted(entry: &Entry) -> Result<()> {
    let (mine, others): (Vec<Drawn>, Vec<Drawn>) = entries::drawn(&entry.store).into_iter().partition(|row| row.into == entry.name && row.how != "against");
    ensure!(!mine.is_empty(), "Nothing went into {}", quoted(entry));
    for row in &mine {
        match row.kind.as_str() {
            "asked" => evolve::add_lesson_at(&row.file, &Lesson { lesson: row.text.clone(), created_at: row.created.clone() })?,
            "told" | "fact" => {
                let store = row.file.parent().context("its store is gone")?;
                let _ = registers::claim(store, serde_json::from_str(&row.raw)?, false)?;
            }
            "learned" => {
                let there = std::fs::read_to_string(&row.file).unwrap_or_else(|_| "# Learnings\n\n".into());
                crate::durable::write_atomic(&row.file, format!("{}\n{}\n", there.trim_end_matches('\n'), row.raw).as_bytes(), None)?;
            }
            _ => write_new(&row.file, &row.raw)?,
        }
    }
    keep_drawn(&entry.store, others.into_iter())
}

fn as_lesson(entry: &Entry) -> Lesson {
    Lesson { lesson: entry.whole.clone(), created_at: entry.created.clone() }
}

fn forget(entry: &Entry) -> Result<()> {
    let gone = || format!("{} was already gone", quoted(entry));
    match entry.kind {
        "asked" => ensure!(evolve::replace_lesson_at(&entry.file, &as_lesson(entry), None)?, gone()),
        "told" | "fact" => ensure!(registers::forget(&entry.store, &entry.about, "you")?, gone()),
        "learned" => ensure!(rows(&entry.file, &entry.name, None)?, gone()),
        "note" | "research" => {
            std::fs::remove_file(&entry.file).with_context(gone)?;
            out_of_index(&entry.store, &entry.about)?;
        }
        "method" => std::fs::remove_file(&entry.file).with_context(gone)?,
        "decision" => {
            let number = entry.name.trim_start_matches("adr:").parse().unwrap_or(0);
            ensure!(registers::retract_decision(&entry.store, number, "taken back by you")?, gone());
        }
        "question" => registers::drop_question(&entry.store, &entry.name, "you")?,
        "dead_end" => ensure!(registers::drop_dead_end(&entry.store, &entry.name, "taken back by you")?, gone()),
        _ => bail!("{} is kept in {}", quoted(entry), entry.file.display()),
    }
    Ok(())
}

/// Its line in the index would point nowhere.
fn out_of_index(store: &Path, rel: &str) -> Result<()> {
    let index = store.join("INDEX.md");
    let Ok(text) = std::fs::read_to_string(&index) else { return Ok(()) };
    let note = notes::NoteInfo { rel: rel.to_string(), ..Default::default() };
    let kept: String = text.lines().filter(|l| !super::view::line_mentions(l, &note)).map(|l| format!("{l}\n")).collect();
    if kept.lines().count() < text.lines().count() {
        std::fs::write(&index, kept)?;
    }
    Ok(())
}

/// Put `new` in the place of the learning `name`, or take it out. The row
/// that was there, or false.
fn rows(file: &Path, name: &str, new: Option<&dyn Fn(&str) -> String>) -> Result<bool> {
    let text = std::fs::read_to_string(file)?;
    let mut found = false;
    let mut kept = String::new();
    for row in text.lines() {
        if !found && credit::learning_row(row).is_some_and(|(id, _, _)| id == name) {
            found = true;
            if let Some(new) = new {
                kept.push_str(&format!("{}\n", new(row)));
            }
        } else {
            kept.push_str(&format!("{row}\n"));
        }
    }
    if found {
        std::fs::write(file, kept)?;
    }
    Ok(found)
}

fn change(entry: &Entry, words: &str) -> Result<()> {
    ensure!(!words.trim().is_empty(), "It needs words");
    let gone = || format!("{} is not there any more", quoted(entry));
    match entry.kind {
        "asked" => {
            let new = Lesson { lesson: line(words), created_at: chrono::Utc::now().to_rfc3339() };
            ensure!(evolve::replace_lesson_at(&entry.file, &as_lesson(entry), Some(&new))?, gone());
        }
        // In their words now; what it said before stays with its date.
        "told" | "fact" => {
            let claim = registers::Claim { key: entry.about.clone(), value: line(words), by: "you".into(), from_user: true, said: Some(line(words)), ..Default::default() };
            settled(registers::claim(&entry.store, claim, false)?, entry)?;
        }
        "learned" => {
            let new = |row: &str| {
                let text = credit::learning_row(row).map(|(_, text, _)| text).unwrap_or_default();
                row.replacen(&text, &line(words), 1)
            };
            ensure!(rows(&entry.file, &entry.name, Some(&new))?, gone());
        }
        "note" => {
            let old = std::fs::read_to_string(&entry.file).with_context(gone)?;
            let (fields, _) = notes::parse_frontmatter(&old);
            // Read and written by the person: theirs to vouch for.
            let head: String = fields.iter().filter(|(k, _)| k != "trust" && k != "status").map(|(k, v)| format!("{k}: {v}\n")).collect();
            let scope = if entry.everywhere { Scope::Global } else { Scope::Project };
            let text = notes::stamp(&format!("---\n{head}---\n{}\n", words.trim()), None, &super::store_base(&entry.store, scope), Trust::Trusted, chrono::Utc::now());
            std::fs::write(&entry.file, text)?;
        }
        _ => bail!("{} cannot be put differently here", quoted(entry)),
    }
    Ok(())
}

fn reach(place: &Place, entry: &Entry, everywhere: bool) -> Result<()> {
    ensure!(entry.moves(), "{} belongs to its folder", quoted(entry));
    ensure!(entry.everywhere != everywhere, "It does already");
    let to = target(place, entry, everywhere)?;
    match entry.kind {
        "asked" => evolve::add_lesson_at(&to, &as_lesson(entry))?,
        "told" | "fact" => {
            let kept = registers::claim_history(&entry.store).into_iter().rev().map(|l| l.claim).find(|c| c.key == entry.about && !c.retracted && c.from_user == (entry.kind == "told"));
            let claim = kept.with_context(|| format!("{} is not there any more", quoted(entry)))?;
            settled(registers::claim(place.store(everywhere), claim, false)?, entry)?;
        }
        "learned" => {
            let text = std::fs::read_to_string(&entry.file)?;
            let row = text.lines().find(|row| credit::learning_row(row).is_some_and(|(id, _, _)| id == entry.name)).context("It is not there any more")?;
            let there = std::fs::read_to_string(&to).unwrap_or_else(|_| format!("---\ntrust: {}\n---\n# Learnings\n\n", if entry.trusted() { "trusted" } else { "untrusted" }));
            write_new(&to, &format!("{}\n{row}\n", there.trim_end_matches('\n')))?;
        }
        _ => {
            let text = std::fs::read_to_string(&entry.file)?;
            write_new(&to, &with_whole_paths(&text, &entry.store, entry.everywhere))?;
        }
    }
    forget(entry)
}

/// While two sources disagree about it, nothing is kept by just saying it
/// again: then the old one must not go either.
fn settled(outcome: registers::ClaimOutcome, entry: &Entry) -> Result<()> {
    if let registers::ClaimOutcome::Conflict { .. } = outcome {
        bail!("Two sources disagree about {}; that has to be settled first", entry.about);
    }
    Ok(())
}

fn write_new(path: &Path, text: &str) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    Ok(std::fs::write(path, text)?)
}

/// A note's sources are named from its folder; elsewhere they need their
/// whole path.
fn with_whole_paths(text: &str, store: &Path, everywhere: bool) -> String {
    let base = super::store_base(store, if everywhere { Scope::Global } else { Scope::Project });
    let (fields, body) = notes::parse_frontmatter(text);
    if fields.is_empty() {
        return text.to_string();
    }
    let whole = |list: &str| {
        let of: Vec<String> = notes::parse_list(list).into_iter().map(|source| if notes::is_url(&source) { source } else { meccha_sys::path::shown(notes::resolve_source(&base, &source)) }).collect();
        format!("[{}]", of.join(", "))
    };
    let head: String = fields.iter().map(|(k, v)| format!("{k}: {}\n", if k == "sources" { whole(v) } else { v.clone() })).collect();
    format!("---\n{head}---\n{body}")
}

/// A link the person draws stands in the note it starts from, or, where
/// neither end is a note, as a pair beside the lessons of its store.
fn links(from: &Entry, to: &Entry, add: bool) -> Result<()> {
    ensure!(from.id != to.id, "It is the same entry");
    let is_note = |e: &Entry| matches!(e.kind, "note" | "research") && !e.carried;
    let mut changed = false;
    for (a, b) in [(from, to), (to, from)] {
        if is_note(a) && (!add || !changed) {
            changed |= in_list(&a.file, &entries::coded(&entries::name_for(a, b)), add)?;
        }
    }
    if add && changed || add && (is_note(from) || is_note(to)) {
        return Ok(());
    }
    let ends = [(from, to), (to, from)];
    for (a, b) in ends.into_iter().filter(|(a, _)| !a.carried && a.kind != "skill") {
        let file = a.store.join(LESSONS);
        if add && !file.exists() {
            write_new(&file, evolve::FEEDBACK_HEADER)?;
        }
        if file.exists() {
            changed |= in_list(&file, &format!("{} + {}", entries::coded(&a.name), entries::coded(&entries::name_for(a, b))), add)?;
        }
        if add {
            break;
        }
    }
    ensure!(add || changed, "You have not linked these two; what links them is in what they say");
    Ok(())
}

/// Add an item to the `links` of a file, or take it out.
fn in_list(file: &Path, item: &str, add: bool) -> Result<bool> {
    let text = std::fs::read_to_string(file)?;
    let (mut fields, body) = notes::parse_frontmatter(&text);
    let mut list = fields.iter().find(|(k, _)| k == "links").map(|(_, v)| notes::parse_list(v)).unwrap_or_default();
    if list.iter().any(|l| l == item) == add {
        return Ok(false);
    }
    if add {
        list.push(item.to_string());
    } else {
        list.retain(|l| l != item);
    }
    fields.retain(|(k, _)| k != "links");
    if !list.is_empty() {
        fields.push(("links".into(), format!("[{}]", list.join(", "))));
    }
    let head: String = fields.iter().map(|(k, v)| format!("{k}: {v}\n")).collect();
    std::fs::write(file, format!("---\n{head}---\n{body}"))?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::entries::{collect, folders};

    struct Home {
        _dir: tempfile::TempDir,
        config: PathBuf,
        cwd: PathBuf,
    }

    impl Home {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let (config, cwd) = (dir.path().join("config"), dir.path().join("work"));
            std::fs::create_dir_all(&cwd).unwrap();
            Self { _dir: dir, config, cwd }
        }

        fn all(&self) -> Vec<Entry> {
            collect(&self.config, &folders(&self.config, &self.cwd, false))
        }

        fn of(&self, text: &str) -> Entry {
            let all = self.all();
            all.iter().find(|e| e.text.contains(text)).cloned().unwrap_or_else(|| panic!("no {text} in {all:?}"))
        }

        fn act(&self, text: &str, act: Act<'_>) -> Did {
            run(&Place::of(&self.config, &self.cwd), &self.of(text), &act).unwrap()
        }
    }

    #[test]
    fn each_kind_goes_everywhere_back_and_away_and_all_of_it_can_be_taken_back() {
        let home = Home::new();
        let root = super::super::project_root(&home.cwd);
        std::fs::create_dir_all(root.join("notes")).unwrap();
        std::fs::write(home.cwd.join("lib.rs"), "one").unwrap();
        evolve::record_lesson(&home.cwd, "Short answers please").unwrap();
        registers::claim(&root, registers::Claim { key: "units".into(), value: "metric".into(), from_user: true, ..Default::default() }, false).unwrap();
        std::fs::write(root.join("notes/lib.md"), notes::stamp("---\nsources: [lib.rs]\n---\n# How lib works\n", None, &home.cwd, Trust::Trusted, chrono::Utc::now())).unwrap();
        std::fs::write(root.join("INDEX.md"), "- notes/lib.md: lib\n- other\n").unwrap();
        std::fs::write(root.join(super::super::consolidate::LEARNINGS), "---\ntrust: trusted\n---\n# Learnings\n\n- L1: Build before testing (ep:abc-1; 2026-12-01)\n").unwrap();
        for text in ["Short answers", "metric", "How lib works", "Build before"] {
            let did = home.act(text, Act::Reach(true));
            assert!(did.said.contains("holds everywhere now") && did.said.contains(text), "{}", did.said);
            let moved = home.of(text);
            assert!(moved.everywhere && moved.doubtful.is_empty(), "{moved:?}");
            did.back().unwrap();
            assert!(!home.of(text).everywhere, "{text}");
            home.act(text, Act::Reach(true));
            home.act(text, Act::Reach(false));
            assert!(!home.of(text).everywhere, "{text}");
            let did = home.act(text, Act::Forget);
            assert!(did.said.starts_with("Forgot “") && home.all().iter().all(|e| !e.text.contains(text)), "{text}");
            did.back().unwrap();
            home.of(text);
        }
    }

    #[test]
    fn put_differently_it_keeps_what_it_said_before_and_an_undo_over_a_newer_change_is_refused() {
        let home = Home::new();
        let root = super::super::project_root(&home.cwd);
        registers::claim(&root, registers::Claim { key: "port".into(), value: "5432".into(), by: "main".into(), ..Default::default() }, false).unwrap();
        let did = home.act("5432", Act::Change("it is 6000 since May"));
        let now = home.of("6000");
        assert_eq!((now.kind, now.trust, now.before[0].0.as_str()), ("told", "person", "5432"));
        home.act("6000", Act::Change("7000"));
        assert!(did.back().is_err());
        assert!(run(&Place::of(&home.config, &home.cwd), &home.of("7000"), &Act::Change("  ")).is_err());
        home.of("7000");
    }

    #[test]
    fn links_are_drawn_between_any_two_and_two_become_one() {
        let home = Home::new();
        let root = super::super::project_root(&home.cwd);
        std::fs::create_dir_all(root.join("notes")).unwrap();
        std::fs::write(root.join("notes/a.md"), "# A note\n").unwrap();
        evolve::record_lesson(&home.cwd, "First, wish").unwrap();
        evolve::record_lesson(&home.cwd, "Second wish").unwrap();
        let linked = |a: &str, b: &str| {
            let all = home.all();
            let names = entries::Names::of(&all);
            let (a, b) = (home.of(a), home.of(b));
            let points = |x: &Entry, y: &Entry| x.refs.iter().any(|(kind, name)| *kind == "linked" && names.find(x, name).is_some_and(|i| all[i].id == y.id));
            points(&a, &b) || points(&b, &a)
        };
        for (a, b) in [("A note", "First, wish"), ("First, wish", "Second wish")] {
            home.act(a, Act::Link(&home.of(b)));
            assert!(linked(a, b), "{a} and {b}");
            home.act(b, Act::Unlink(&home.of(a)));
            assert!(!linked(a, b), "{a} and {b}");
        }
        assert!(run(&Place::of(&home.config, &home.cwd), &home.of("A note"), &Act::Unlink(&home.of("Second"))).is_err());
        let did = home.act("First, wish", Act::Join(&home.of("Second"), "Both wishes"));
        assert!(home.all().iter().filter(|e| e.kind == "asked").count() == 1 && did.lesson.is_some());
        did.back().unwrap();
        assert_eq!(home.all().iter().filter(|e| e.kind == "asked").count(), 2);
    }
}
