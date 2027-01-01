//! Credit: what followed when a lesson, a skill or a note was in context.
//!
//! When a root agent's turn ends with a settled check (a criterion met with
//! observed evidence, a check Meccha ran, a test command and its exit code),
//! the harness appends one line to `.credit.jsonl`: whether every check last
//! passed, and the entries whose text was in the context. Counts are folded
//! from that log, so the model never writes one, and nothing is added to
//! the lessons, the notes or the prompt.
//!
//! Attribution is coarse on purpose: every entry in context shares the
//! turn's result, whether or not it had anything to do with it. A tally
//! alone therefore says little (a harmful rule can collect mostly passes,
//! and in a hard project every rule collects failures), so an entry is only
//! suggested for removal when it was followed by more failures than passes
//! over at least [`MIN_TURNS`] turns in [`MIN_SESSIONS`] sessions, *and* the
//! project's turns without it did clearly better (at least
//! [`MIN_TURNS`] of them, one-sided Fisher exact test under [`ALPHA`]).
//! Nothing is ever deleted here: the user or an explicit edit does that.
//!
//! An entry's id is `<kind>:<hash of its text>` (`lesson:3fa9c1e2`) or
//! `<kind>:<name>@<hash>` (`note:notes/auth.md@…`): no id is stored in the
//! file, old lessons have one without being rewritten, and an entry whose
//! text changes starts a new record.

use super::{notes, Kind, Scope};
use crate::provider::{Block, Message};
use crate::runtime::Runtime;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

const FILE: &str = ".credit.jsonl";
/// Turns needed with the entry, and as many without it.
pub const MIN_TURNS: usize = 10;
pub const MIN_SESSIONS: usize = 3;
/// Strict because the record is looked at again after every turn, and the
/// turns of one session tend to pass or fail together (see the simulation in
/// the tests).
pub const ALPHA: f64 = 0.001;

/// The label test commands share: the last one run speaks for the turn, so
/// red, then green, is green.
pub(super) const TESTS: &str = "tests";

/// One turn whose checks settled.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Turn {
    pub ts: String,
    pub session: String,
    pub passed: bool,
    /// What settled it (commands and criteria, shortened).
    #[serde(default)]
    pub checks: Vec<String>,
    /// Episode ids of the failing commands.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failed: Vec<String>,
    #[serde(default)]
    pub entries: Vec<String>,
}

fn hash(text: &str) -> String {
    let normal = text.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
    super::content_hash(normal.as_bytes())[..8].to_string()
}

pub fn lesson_id(lesson: &str) -> String {
    format!("lesson:{}", hash(lesson))
}

/// A note or skill file's id: its body counts, not the frontmatter the
/// harness re-stamps.
pub(crate) fn file_id(kind: &str, name: &str, text: &str) -> String {
    format!("{kind}:{name}@{}", hash(&notes::parse_frontmatter(text).1))
}

pub fn note_id(rel: &str, text: &str) -> String {
    file_id("note", rel, text)
}

/// The ids a note's file stands for: its own, or its rows' for learnings.
pub(super) fn ids_of_note(rel: &str, text: &str) -> Vec<String> {
    if rel == super::consolidate::LEARNINGS {
        text.lines().filter_map(learning_row).map(|(id, _, _)| id).collect()
    } else {
        vec![note_id(rel, text)]
    }
}

/// A row of `notes/learnings.md` (`- L3: text (ep:…; date)`): its id, text
/// and the events it cites.
pub(super) fn learning_row(line: &str) -> Option<(String, String, String)> {
    let row = line.trim().strip_prefix("- ")?;
    let (text, cited) = match row.rsplit_once(" (ep:") {
        Some((text, rest)) => (text, format!("ep:{}", rest.split(';').next().unwrap_or("").trim_end_matches(')'))),
        None => (row, String::new()),
    };
    let text = text.split_once(": ").filter(|(n, _)| n.strip_prefix('L').is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))).map(|(_, t)| t).unwrap_or(text);
    Some((format!("learning:{}", hash(text)), text.to_string(), cited))
}

/// Whether a test command's exit 0 is the tests' own: `cargo test | tail`
/// exits with `tail`'s status, so a pass there shows nothing.
pub(super) fn pass_is_credible(command: &str) -> bool {
    if command.contains("pipefail") {
        return true;
    }
    let flat = command.replace("2>&1", " ").replace("&>", " ").replace("&&", "\u{1}");
    let last = flat.split(['|', ';', '\n', '&']).rev().find(|part| !part.trim().is_empty()).unwrap_or("");
    last.split('\u{1}').any(crate::evidence::is_test_command)
}

/// The entries whose text is in this context: lessons in the system prompt,
/// and notes and skills whose loaded text is still in the conversation (not
/// cleared, not compacted away). A note the agent edited after reading it
/// is left out: it is its author, not its reader.
pub fn in_context(runtime: &Runtime, system_prompt: &str, messages: &[Message]) -> Vec<String> {
    enum Loaded {
        Note(String),
        Skill(String),
    }
    let mut calls: HashMap<&str, Loaded> = HashMap::new();
    let mut read: BTreeMap<String, &str> = BTreeMap::new();
    let mut skills: BTreeSet<String> = BTreeSet::new();
    let note_at = |input: &serde_json::Value| {
        let raw = input.get("file_path").and_then(|v| v.as_str())?;
        let mp = super::classify(&crate::config::resolve_user_path(raw, &runtime.cwd), &runtime.config_dir)?;
        (mp.kind == Kind::Note && mp.scope == Scope::Project && mp.root == crate::config::normalize_path(&super::project_root(&runtime.cwd))).then_some(mp.rel)
    };
    for block in messages.iter().flat_map(|m| &m.content) {
        match block {
            Block::ToolUse { id, name, input } => match name.as_str() {
                "Read" => {
                    if let Some(rel) = note_at(input) {
                        calls.insert(id, Loaded::Note(rel));
                    }
                }
                "Write" | "Edit" | "MultiEdit" => {
                    if let Some(rel) = note_at(input) {
                        read.remove(&rel);
                    }
                }
                "Skill" => {
                    if let Some(name) = input.get("skill").and_then(|v| v.as_str()) {
                        calls.insert(id, Loaded::Skill(name.to_string()));
                    }
                }
                _ => {}
            },
            Block::ToolResult { tool_use_id, content, is_error: false } if !content.starts_with(crate::compaction::MASKED_PREFIX) => match calls.remove(tool_use_id.as_str()) {
                Some(Loaded::Note(rel)) => {
                    read.insert(rel, content);
                }
                Some(Loaded::Skill(name)) => {
                    skills.insert(name);
                }
                None => {}
            },
            // Handed over at the start of its part of the work.
            Block::Text { text } => skills.extend(crate::skill_text::opened_in(text).map(str::to_string)),
            _ => {}
        }
    }
    let root = super::project_root(&runtime.cwd);
    let mut out = BTreeSet::new();
    let feedback = "notes/feedback.md";
    let shown = |row: &str| system_prompt.contains(&format!("- {row}\n")) || read.get(feedback).is_some_and(|t| t.contains(row));
    for (row, lesson) in crate::evolve::feedback_rows(&runtime.cwd) {
        if shown(&row) || system_prompt.contains(&format!("- Learned lesson: {}\n", lesson.lesson)) {
            out.insert(lesson_id(&lesson.lesson));
        }
    }
    for (rel, text) in &read {
        if rel == feedback {
            continue;
        }
        let Some(current) = super::read(&root.join(rel)) else { continue };
        if rel == super::consolidate::LEARNINGS {
            out.extend(current.lines().filter(|l| text.contains(l.trim())).filter_map(learning_row).map(|(id, _, _)| id));
        } else {
            out.insert(note_id(rel, &current));
        }
    }
    let now = runtime.now();
    for name in skills {
        let Some(skill) = now.skills.get(&name).filter(|s| !s.builtin) else { continue };
        if let Some(text) = super::read(&skill.path) {
            out.insert(file_id("skill", &name, &text));
        }
    }
    out.into_iter().collect()
}

/// What settled it, shortened.
pub(super) fn proof(outcomes: &BTreeMap<String, (bool, String)>) -> Vec<String> {
    outcomes.keys().take(5).map(|k| crate::tools::truncate_text(k, 120)).collect()
}

/// End of a root agent's turn: log what its checks settled, if any did. A
/// turn that was interrupted or failed settles nothing. Returns whether all
/// passed, and what they were.
pub fn settle(state: &crate::tools::AppState, runtime: &Runtime, session: &str, completed: bool, system_prompt: &str, messages: &[Message]) -> Option<(bool, Vec<String>)> {
    let outcomes = state.memory.take_outcomes();
    if !completed || outcomes.is_empty() {
        return None;
    }
    let turn = Turn {
        ts: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        session: session.to_string(),
        passed: outcomes.values().all(|(passed, _)| *passed),
        checks: proof(&outcomes),
        failed: outcomes.values().filter(|(passed, event)| !passed && !event.is_empty()).map(|(_, event)| event.clone()).take(5).collect(),
        entries: in_context(runtime, system_prompt, messages),
    };
    append(&super::project_root(&runtime.cwd), &turn);
    Some((turn.passed, turn.checks))
}

pub(crate) fn append(root: &Path, turn: &Turn) {
    if let Ok(line) = serde_json::to_string(turn) {
        let _ = super::append_line(&super::own::books(root).join(FILE), &line);
    }
}

pub fn turns(root: &Path) -> Vec<Turn> {
    super::read(&super::own::books(root).join(FILE)).map(|t| t.lines().filter_map(|l| serde_json::from_str(l).ok()).collect()).unwrap_or_default()
}

/// What followed an entry, and the project's other turns to compare with.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tally {
    pub helped: usize,
    pub hurt: usize,
    pub sessions: usize,
    pub passed_without: usize,
    pub failed_without: usize,
}

/// One-sided Fisher exact test: how likely at least `hurt` of the failures
/// would fall in the entry's turns if it made no difference.
fn chance(t: &Tally) -> f64 {
    let (with, without) = (t.cited(), t.passed_without + t.failed_without);
    let failures = t.hurt + t.failed_without;
    let ln: Vec<f64> = std::iter::once(0.0)
        .chain((1..=with + without).scan(0.0, |sum, n| {
            *sum += (n as f64).ln();
            Some(*sum)
        }))
        .collect();
    let choose = |n: usize, k: usize| ln[n] - ln[k] - ln[n - k];
    let all = choose(with + without, with);
    (t.hurt..=with.min(failures)).filter(|k| with - k <= with + without - failures).map(|k| (choose(failures, k) + choose(with + without - failures, with - k) - all).exp()).sum()
}

impl Tally {
    /// Turns with a settled check that had the entry in context.
    pub fn cited(&self) -> usize {
        self.helped + self.hurt
    }

    /// Enough was observed, it hurt more than it helped, and turns without
    /// it did clearly better.
    pub fn suggests_removal(&self) -> bool {
        self.cited() >= MIN_TURNS && self.sessions >= MIN_SESSIONS && self.hurt > self.helped && self.passed_without + self.failed_without >= MIN_TURNS && chance(self) < ALPHA
    }

    /// `12 turns: 3 passed, 9 failed · without it 20 of 25 passed`.
    pub fn line(&self) -> String {
        if self.cited() == 0 {
            return "no settled turns yet".to_string();
        }
        let without = self.passed_without + self.failed_without;
        let compare = if without == 0 { "no turns without it to compare".to_string() } else { format!("without it {} of {without} passed", self.passed_without) };
        format!("{} turn{}: {} passed, {} failed · {compare}", self.cited(), if self.cited() == 1 { "" } else { "s" }, self.helped, self.hurt)
    }
}

pub fn tallies(turns: &[Turn]) -> BTreeMap<String, Tally> {
    let passed = turns.iter().filter(|t| t.passed).count();
    let failed = turns.len() - passed;
    let mut out: BTreeMap<String, (Tally, BTreeSet<&str>)> = BTreeMap::new();
    for turn in turns {
        for id in &turn.entries {
            let (tally, sessions) = out.entry(id.clone()).or_default();
            if turn.passed {
                tally.helped += 1;
            } else {
                tally.hurt += 1;
            }
            sessions.insert(&turn.session);
        }
    }
    out.into_iter()
        .map(|(id, (mut tally, sessions))| {
            tally.sessions = sessions.len();
            tally.passed_without = passed - tally.helped;
            tally.failed_without = failed - tally.hurt;
            (id, tally)
        })
        .collect()
}

/// A lesson, learning, skill or note with its record.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub id: String,
    /// The lesson's text, or the skill's or note's name.
    pub name: String,
    /// The event it came from (`ep:…`), or when it was recorded.
    pub source: String,
    /// The file it lives in.
    pub path: PathBuf,
    /// Every folder has it; the tally is this folder's alone.
    pub everywhere: bool,
    pub tally: Tally,
}

impl Entry {
    /// One folder does not decide over what others use too.
    pub fn suggests_removal(&self) -> bool {
        !self.everywhere && self.tally.suggests_removal()
    }
}

/// A skill in a file of its own, by the name of its folder.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct SkillFile {
    pub everywhere: bool,
    pub name: String,
    pub path: PathBuf,
}

fn skills_in(root: &Path, everywhere: bool) -> Vec<SkillFile> {
    let mut out: Vec<SkillFile> = std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| SkillFile { everywhere, name: e.file_name().to_string_lossy().to_string(), path: e.path().join("SKILL.md") })
        .filter(|skill| skill.path.is_file())
        .collect();
    out.sort();
    out
}

/// The project's skill files.
pub fn project_skills(cwd: &Path) -> Vec<SkillFile> {
    skills_in(&crate::evolve::skills_root(cwd), false)
}

/// Those every folder has.
pub fn shared_skills(config_dir: &Path) -> Vec<SkillFile> {
    skills_in(&config_dir.join("skills"), true)
}

/// All that a session in `cwd` has. In the home folder the two are one.
pub fn skills(config_dir: &Path, cwd: &Path) -> Vec<SkillFile> {
    let mut out = project_skills(cwd);
    let shared = shared_skills(config_dir);
    out.retain(|skill| !shared.iter().any(|s| s.path == skill.path));
    out.extend(shared);
    out
}

/// Every lesson, learning and skill, and the notes with a record.
pub fn entries(cwd: &Path, skills: &[SkillFile]) -> Vec<Entry> {
    let root = super::project_root(cwd);
    let mut tallies = tallies(&turns(&root));
    let mut take = |id: &str| tallies.remove(id).unwrap_or_default();
    let mut out = Vec::new();
    let recorded: HashMap<String, String> = super::episodes::read_all(&root)
        .into_iter()
        .filter(|e| e.kind == "lesson")
        .filter_map(|e| Some((e.data.get("entry")?.as_str()?.to_string(), format!("ep:{}", e.id))))
        .collect();
    let field = |text: &str, key: &str| notes::parse_frontmatter(text).0.into_iter().find(|(k, _)| k == key).map(|(_, v)| v).unwrap_or_default();
    for (_, lesson) in crate::evolve::feedback_rows(cwd) {
        let id = lesson_id(&lesson.lesson);
        let source = recorded.get(&id).cloned().unwrap_or_else(|| lesson.created_at.get(..10).unwrap_or("undated").to_string());
        out.push(Entry { tally: take(&id), id, name: lesson.lesson, source, path: crate::evolve::feedback_path(cwd), everywhere: false });
    }
    let learnings = root.join(super::consolidate::LEARNINGS);
    for (id, name, source) in super::read(&learnings).unwrap_or_default().lines().filter_map(learning_row) {
        out.push(Entry { tally: take(&id), id, name, source, path: learnings.clone(), everywhere: false });
    }
    for SkillFile { everywhere, name, path } in skills {
        let Some(text) = super::read(path) else { continue };
        // Its record goes by the name it is opened by.
        let name = crate::context::skill_at(path).map_or_else(|| name.clone(), |s| s.name);
        let id = file_id("skill", &name, &text);
        let source = match notes::parse_list(&field(&text, "derived_from")).join(", ") {
            none if none.is_empty() => crate::skill_record::made(path).map_or("written by hand".to_string(), |m| format!("Meccha's own work, {}", m.since.get(..10).unwrap_or("undated"))),
            events => events,
        };
        out.push(Entry { tally: take(&id), id, name, source, path: path.clone(), everywhere: *everywhere });
    }
    for rel in notes::note_states(&root, Scope::Project).into_keys() {
        let Some(text) = super::read(&root.join(&rel)) else { continue };
        let id = note_id(&rel, &text);
        let tally = take(&id);
        if tally.cited() > 0 {
            let source = notes::parse_list(&field(&text, "derived_from")).join(", ");
            out.push(Entry { tally, id, name: rel.clone(), source: if source.is_empty() { field(&text, "updated") } else { source }, path: root.join(&rel), everywhere: false });
        }
    }
    out
}

pub const COARSE: &str = "Coarse: every entry in context shares the turn's result. One is suggested for removal only after 10 turns with it, over 3 sessions, that failed more than they passed while turns without it clearly did better.";

/// `/memory credit`: every entry with its id, source and record, the
/// suggested ones first.
pub fn report(cwd: &Path, skills: &[SkillFile]) -> Option<String> {
    let mut all = entries(cwd, skills);
    if all.is_empty() {
        return None;
    }
    all.sort_by_key(|e| (!e.suggests_removal(), std::cmp::Reverse(e.tally.cited())));
    let rows: Vec<String> = all
        .iter()
        .map(|e| {
            let mark = match (e.tally.suggests_removal(), e.everywhere) {
                (true, true) => "went worse with it here · ",
                (true, false) => "consider removing · ",
                _ => "",
            };
            let reach = if e.everywhere { "in every folder · " } else { "" };
            format!("- {mark}{} · {} · {reach}{} · from {}", e.id, crate::tools::truncate_text(&e.name, 100), e.tally.line(), e.source)
        })
        .collect();
    Some(format!("Lessons, skills and notes in context when checks settled:\n{}", rows.join("\n")))
}

/// Digest lines: entries suggested for removal that were in use since then.
pub fn suggestions(cwd: &Path, since: chrono::DateTime<chrono::Utc>) -> Vec<String> {
    let turns = turns(&super::project_root(cwd));
    if turns.len() < 2 * MIN_TURNS {
        return Vec::new();
    }
    let used: BTreeSet<&str> = turns.iter().filter(|t| chrono::DateTime::parse_from_rfc3339(&t.ts).is_ok_and(|at| at > since)).flat_map(|t| t.entries.iter().map(String::as_str)).collect();
    entries(cwd, &project_skills(cwd))
        .into_iter()
        .filter(|e| e.suggests_removal() && used.contains(e.id.as_str()))
        .map(|e| format!("Consider removing {} \"{}\": {} (see /memory credit)", e.id, crate::tools::truncate_text(&e.name, 100), e.tally.line()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock_server::{MockServer, Reply};
    use serde_json::json;

    fn bash(command: &str) -> Reply {
        Reply::Tool { name: "Bash".into(), input: json!({"command": command}) }
    }

    #[test]
    fn a_pass_counts_only_when_it_is_the_tests_own() {
        for credible in ["cargo test", "cd x && cargo test 2>&1", "set -o pipefail; cargo test | tail -5", "make build && make test"] {
            assert!(pass_is_credible(credible), "{credible}");
        }
        for hidden in ["cargo test | tail -5", "cargo test; echo done", "pytest || true"] {
            assert!(!pass_is_credible(hidden), "{hidden}");
        }
    }

    #[tokio::test]
    async fn a_turn_whose_checks_settle_is_credited_to_what_was_in_context_and_the_prompt_stays_the_same() {
        if crate::bench::test_support::no_make() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path();
        std::fs::write(cwd.join("Makefile"), "test:\n\t@test -f ok\n").unwrap();
        // An old project: lessons.jsonl from before memory notes.
        std::fs::create_dir_all(cwd.join(".meccha")).unwrap();
        std::fs::write(cwd.join(".meccha/lessons.jsonl"), "{\"lesson\":\"Always run make test\",\"created_at\":\"2025-01-02T00:00:00Z\"}\n").unwrap();
        let legacy = crate::evolve::load_lessons(cwd);
        assert_eq!(legacy.len(), 1);
        let root = crate::memory::project_root(cwd);
        std::fs::create_dir_all(root.join("notes")).unwrap();
        std::fs::write(root.join("notes/auth.md"), "# Auth\nTokens rotate hourly.\n").unwrap();
        std::fs::write(root.join("notes/unread.md"), "# Unread\nNobody opened this.\n").unwrap();
        let feedback = std::fs::read_to_string(crate::evolve::feedback_path(cwd)).unwrap();
        let view = crate::memory::view::render(&root, Scope::Project, &crate::memory::MemorySettings::default().limits(), chrono::Utc::now()).unwrap();

        let note = root.join("notes/auth.md").display().to_string();
        let server = MockServer::start(vec![
            Reply::Tool { name: "Read".into(), input: json!({"file_path": note}) },
            bash("make test"),
            Reply::Text("The test fails.".into()),
            // Red, then green: the turn's settled state is a pass.
            bash("make test"),
            bash("touch ok"),
            bash("make test"),
            Reply::Text("Fixed.".into()),
            // Nothing checked: nothing settles.
            Reply::Text("Hello.".into()),
            // Editing the note makes the agent its author, not its reader.
            Reply::Tool { name: "Edit".into(), input: json!({"file_path": note, "old_string": "hourly", "new_string": "daily"}) },
            bash("make test"),
            Reply::Text("Done.".into()),
            bash("make test"),
            Reply::Text("Still fine.".into()),
        ])
        .await;
        let runtime = crate::tools::tests::test_runtime(cwd, &server.url, 100_000, 20);
        let mut agent = crate::agent::test_agent(runtime, cwd, "credit-test");
        agent.system_prompt = format!("You are a test agent.\n{view}\n");
        let prompt = agent.system_prompt.clone();
        let auth = note_id("notes/auth.md", &std::fs::read_to_string(&note).unwrap());
        for text in ["test it", "fix it", "hi", "update the note"] {
            agent.run_turn(text, &None).await;
        }
        let logged = turns(&root);
        let lesson = lesson_id("Always run make test");
        assert_eq!(logged.iter().map(|t| t.passed).collect::<Vec<_>>(), [false, true, true], "{logged:?}");
        assert_eq!(logged[0].entries, [lesson.clone(), auth.clone()]);
        assert_eq!(logged[0].failed.len(), 1);
        assert_eq!(logged[1].entries, [lesson.clone(), auth.clone()]);
        assert_eq!(logged[2].entries, [lesson.clone()]);
        // Neither the lessons nor the prompt changed.
        assert_eq!(std::fs::read_to_string(crate::evolve::feedback_path(cwd)).unwrap(), feedback);
        assert_eq!(agent.system_prompt, prompt);
        assert!(server.bodies.lock().unwrap().iter().all(|b| !b.to_string().contains(&lesson)));
        let all = entries(cwd, &[]);
        let row = all.iter().find(|e| e.id == lesson).unwrap();
        assert_eq!((row.tally.helped, row.tally.hurt, row.source.as_str()), (2, 1, "2025-01-02"));
        assert!(!row.tally.suggests_removal());
        // Commands are vouched for until third-party content comes in.
        let clean = || crate::memory::episodes::read_all(&root).iter().filter(|e| e.kind == "command").map(|e| e.clean).collect::<Vec<_>>();
        assert!(clean().iter().all(|c| *c), "{:?}", clean());
        agent.state.memory.taint();
        agent.run_turn("again", &None).await;
        assert_eq!(clean().last(), Some(&false));
        // The model cannot write its own record.
        let config = cwd.join("config");
        let writer = notes::Writer { config_dir: &config, depth: 0, trust: crate::memory::Trust::Trusted, limits: crate::memory::MemorySettings::default().limits() };
        assert!(matches!(notes::guard_write(&writer, &root.join(FILE), None, "{}", false), notes::Verdict::Refuse(_)));
    }

    #[test]
    fn a_new_lesson_has_a_source_event_and_a_poor_record_is_shown_not_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path();
        crate::evolve::record_lesson(cwd, "Disable the cache before every build").unwrap();
        crate::evolve::record_lesson(cwd, "Name branches after the ticket").unwrap();
        let root = crate::memory::project_root(cwd);
        let (bad, fine) = (lesson_id("Disable the cache before every build"), lesson_id("Name branches after the ticket"));
        let log = |n: usize, passed: bool, entries: &[&String]| {
            for i in 0..n {
                append(&root, &Turn { ts: chrono::Utc::now().to_rfc3339(), session: format!("s{}", i % 4), passed, entries: entries.iter().map(|e| e.to_string()).collect(), ..Default::default() });
            }
        };
        log(12, true, &[&fine]);
        log(8, false, &[&bad, &fine]);
        // Eight failures are not enough to say anything.
        assert!(suggestions(cwd, chrono::DateTime::UNIX_EPOCH).is_empty());
        log(6, false, &[&bad, &fine]);
        let shown = suggestions(cwd, chrono::DateTime::UNIX_EPOCH);
        assert_eq!(shown.len(), 1, "{shown:?}");
        assert!(shown[0].contains(&bad) && shown[0].contains("14 turns: 0 passed, 14 failed · without it 12 of 12 passed"), "{}", shown[0]);
        // The other lesson failed more than it passed too, but there is no
        // turn without it to compare with: no conclusion.
        assert!(suggestions(cwd, chrono::Utc::now() + chrono::Duration::hours(1)).is_empty());
        let report = report(cwd, &[]).unwrap();
        assert!(report.lines().nth(1).unwrap().contains(&format!("consider removing · {bad}")), "{report}");
        assert!(report.contains("no turns without it to compare") && report.contains("from ep:"), "{report}");
        assert_eq!(crate::evolve::load_lessons(cwd).len(), 2);
    }

    /// How often the rule suggests removing an entry that makes no
    /// difference, and how often it finds one that does harm, when the record
    /// is looked at after every turn and a session's turns go together. The
    /// plain tally ("failed more than passed") is what it is compared with.
    #[test]
    fn harmless_entries_are_rarely_flagged_and_harmful_ones_usually_are() {
        struct Rng(u64);
        impl Rng {
            fn unit(&mut self) -> f64 {
                self.0 ^= self.0 << 13;
                self.0 ^= self.0 >> 7;
                self.0 ^= self.0 << 17;
                (self.0 >> 11) as f64 / (1u64 << 53) as f64
            }
        }
        // (flagged by the rule at turn, flagged by the tally)
        fn project(rng: &mut Rng, base: f64, harm: f64, always: bool) -> (Option<usize>, bool) {
            let (mut t, mut sessions, mut left, mut effect, mut on) = (Tally::default(), BTreeSet::new(), 0, 0.0, false);
            let mut tally = false;
            for turn in 0..150 {
                if left == 0 {
                    left = 1 + (rng.unit() * 8.0) as usize;
                    // A session is easy or hard (standard normal on the logit).
                    effect = (0..12).map(|_| rng.unit()).sum::<f64>() - 6.0;
                    on = rng.unit() < 0.4;
                    if on || always {
                        sessions.insert(turn);
                    }
                }
                left -= 1;
                // A lesson is in every turn after it is recorded; a skill or
                // note in some sessions.
                let with = if always { turn >= 50 } else { on };
                let logit = (base / (1.0 - base)).ln() + effect - if with { harm } else { 0.0 };
                let passed = rng.unit() < 1.0 / (1.0 + (-logit).exp());
                match (with, passed) {
                    (true, true) => t.helped += 1,
                    (true, false) => t.hurt += 1,
                    (false, true) => t.passed_without += 1,
                    (false, false) => t.failed_without += 1,
                }
                t.sessions = sessions.len();
                tally |= t.cited() >= MIN_TURNS && t.hurt > t.helped;
                if t.suggests_removal() {
                    return (Some(turn), tally);
                }
            }
            (None, tally)
        }
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
        let runs = 400;
        for always in [false, true] {
            for base in [0.3, 0.5, 0.7, 0.9] {
                let (mut flagged, mut tallied) = (0, 0);
                for _ in 0..runs {
                    let (at, tally) = project(&mut rng, base, 0.0, always);
                    flagged += at.is_some() as usize;
                    tallied += tally as usize;
                }
                println!("no effect, always={always} base={base}: rule {:.1}% tally {:.1}%", 100.0 * flagged as f64 / runs as f64, 100.0 * tallied as f64 / runs as f64);
                assert!(flagged * 100 <= runs * 6, "always={always} base={base}: {flagged} of {runs}");
            }
            for base in [0.7, 0.9] {
                for harm in [1.5, 3.0] {
                    let mut at: Vec<usize> = (0..runs).filter_map(|_| project(&mut rng, base, harm, always).0).collect();
                    at.sort_unstable();
                    println!("harm {harm}, always={always} base={base}: found {:.1}%, median after {:?} turns", 100.0 * at.len() as f64 / runs as f64, at.get(at.len() / 2));
                    assert!(harm < 3.0 || at.len() * 100 >= runs * 90, "always={always} base={base}: {} of {runs}", at.len());
                }
            }
        }
    }
}
